//! 守护主循环：建链 → 接收 → 断线处置 → 重连，直到运行时限。
//!
//! ```text
//! ┌─ acquire（bring-up → 连接 → 握手；失败时回收对端重试一次）─┐
//! │ 失败：退避后重来                                          │
//! └─ 成功 ─▶ 接上接收出口 ─▶ 会话运行 ─▶ 结束原因？            │
//!                                        │ 计划内（到时限）→ 退出 │
//!                                        │ 其余 → release（是否回收对端 + 退避时长）→ 重连
//! ```

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aahost::link::{LinkError, LinkStats, LinkSupervisor};
use aahost::session::SessionEnd;

use crate::carlink::{CarLink, CarLinkConfig, CarLinkHandle};
use crate::cluster::ClusterPlan;
use crate::config::Config;
use crate::forward::ForwardHub;
use crate::sinks::Sinks;

/// 握手 / 单次等待手机连入的时限（真机握手远小于 1s；对端楔死时不应久等）。
const IO_TIMEOUT: Duration = Duration::from_secs(10);
/// 建链失败后的固定等待。
const RETRY_WAIT: Duration = Duration::from_secs(2);
/// 单次 `run` 的上限（"一直运行"用足够大的值，避免 Instant 加法溢出）。
const FOREVER: Duration = Duration::from_secs(3600 * 24 * 365);
/// 车机会话的单次连接时限（含可能的首次配对）。
const CAR_CONNECT_TIMEOUT: Duration = Duration::from_secs(60);
/// mDNS 发现车机的扫描窗口。
const CAR_DISCOVER_TIMEOUT: Duration = Duration::from_secs(5);
/// 车机断线后的重连退避：起点与上限（逐次倍增）。
const CAR_RETRY_MIN: Duration = Duration::from_secs(2);
const CAR_RETRY_MAX: Duration = Duration::from_secs(30);

/// 链路状态（心跳线程读取）。
#[derive(Debug, Default)]
struct LinkState {
    /// 当前会话的建立时刻（未连接为 None）。
    connected_since: Mutex<Option<Instant>>,
}

/// 一次守护运行的结果。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunSummary {
    /// 运行时长。
    pub ran: Duration,
    /// 握手成功的会话数。
    pub sessions: usize,
    /// 建链尝试次数。
    pub attempts: usize,
    /// 回收对端 head unit server 的次数。
    pub recycles: usize,
    /// 最后一个会话的结束原因。
    pub last_end: Option<SessionEnd>,
    /// 建立成功的车机会话（CarPlay / AirPlay）数；未启用 CarPlay 连线时为 0。
    pub car_sessions: u32,
}

impl From<&LinkStats> for RunSummary {
    fn from(s: &LinkStats) -> Self {
        Self { attempts: s.attempts, sessions: s.sessions, recycles: s.recycles, ..Default::default() }
    }
}

/// 运行守护进程，直到 [`Config::run_for`] 时限（`None` = 一直运行）。
pub fn run(cfg: Config) -> RunSummary {
    let stats = Sinks::new();
    let state = Arc::new(LinkState::default());
    // AA 侧出口 → 车机会话的转发桥（未配 --car-forward 时桥上没有车机会话，
    // 事件只落盘与计数）
    let hub = Arc::new(ForwardHub::default());
    // 仪表屏的声明跟着车机走（--cluster-display 手动指定时，没有车机信息也声明）
    let plan = Arc::new(ClusterPlan::new(cfg.cluster_display));
    if let Some(dir) = cfg.car_pairing.as_deref().and_then(|path| path.parent()) {
        plan.set_directory(dir.to_owned());
    }
    eprintln!(
        "[aacourier] 仪表屏声明：{}",
        if cfg.cluster_display { "手动指定（没有车机信息时也声明）" } else { "跟随车机——车机有仪表屏才向手机声明" }
    );
    // CarPlay 连线（--car）：独立线程，与下面的 AA 建链互不影响。这一段
    // 只连车机并完成 iAP2 握手；四路出口接到这条会话上是第二步的后续工作。
    let mut car = cfg.car.as_ref().map(|target| {
        eprintln!("[aacourier] CarPlay 连线启动：{}", target.describe());
        CarLink::spawn(CarLinkConfig {
            target: target.clone(),
            pairing_file: cfg.car_pairing.clone(),
            connect_timeout: CAR_CONNECT_TIMEOUT,
            discover_timeout: CAR_DISCOVER_TIMEOUT,
            retry_min: CAR_RETRY_MIN,
            retry_max: CAR_RETRY_MAX,
            forward: cfg.car_forward.then(|| Arc::clone(&hub)),
            cluster: Some(Arc::clone(&plan)),
        })
    });
    if cfg.car_forward {
        eprintln!("[aacourier] 转发开启：主屏画面、声音、导航信件经车机会话送出，车机按键回传手机");
    }
    let car_handle: Option<CarLinkHandle> = car.as_ref().map(CarLink::handle);
    {
        let heartbeat_cfg = cfg.clone();
        let stats = Arc::clone(&stats.stats);
        let state = Arc::clone(&state);
        std::thread::Builder::new()
            .name("heartbeat".into())
            .spawn(move || heartbeat(&heartbeat_cfg, &state, &stats, &car_handle))
            .expect("spawn heartbeat");
    }

    // 车机侧输入注入（车机按键 / 触摸的模拟入口；真车上由 CarPlay HID 通路
    // 喂同一个入口）。发送端按会话更换，断开期间的输入直接丢弃。
    // 车机按键（转发泵解码后）与注入文件共用这一个入口
    let input_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<aahost::input::InputEvent>>>> =
        Arc::clone(&hub.input);
    // AA 会话的控制入口（请手机补发关键帧）：转发泵与注入文件共用，按会话更换
    let control_tx: Arc<Mutex<Option<std::sync::mpsc::Sender<aahost::session::SessionControl>>>> =
        Arc::clone(&hub.control);
    if let Some(path) = cfg.input_file.clone() {
        crate::input::spawn(path, Arc::clone(&input_tx), Arc::clone(&control_tx));
        eprintln!("[aacourier] 车机输入注入：监听文件 {}", cfg.input_file.as_ref().unwrap().display());
    }

    let start = Instant::now();
    let expired = || cfg.run_for.is_some_and(|d| start.elapsed() >= d);
    let mut summary = RunSummary::default();
    // 建链方式里可能带着本端监听地址——先执行 bring-up 把它打印出来
    // 共享模式下，过早开放监听会触发无线 AA 在 /info 到达前按默认单屏启动。
    // 等待有界；车机迟到时仍沿用原来的重配路径。
    if cfg.car_forward && cfg.car.is_some() && std::env::var_os("AAC_CAR_LOCAL_IP").is_some() {
        let timeout = cfg.run_for.unwrap_or(FOREVER).min(Duration::from_secs(15));
        if !plan.wait_for_displays(timeout) {
            eprintln!("[aacourier] 等待车机显示配置超时，先开放手机监听");
        }
    }
    let mut sup = LinkSupervisor::new(cfg.link.clone());
    if let Err(e) = sup.prepare() {
        eprintln!("[aacourier] 初始 bring-up 未成：{e}（稍后随建链重试）");
    }
    if let Some(addr) = sup.listen_addr() {
        eprintln!("[aacourier] 监听 {addr}，等待手机连入…");
    }
    eprintln!(
        "[aacourier] 启动：建链方式 {:?}｜车机身份 {}",
        cfg.link,
        if cfg.developer_identity.unwrap_or(false) { "开发者身份（DHU）" } else { "AACourier" }
    );

    loop {
        if expired() {
            break;
        }
        let mut session = match sup.acquire(IO_TIMEOUT) {
            Ok(s) => s,
            Err(LinkError::NoPeer(_)) => continue, // 监听形态：没有手机不是故障，继续等
            Err(e) => {
                eprintln!("[aacourier] 建链未成：{e}——{}s 后重试", RETRY_WAIT.as_secs());
                std::thread::sleep(RETRY_WAIT);
                continue;
            }
        };
        session.set_verbose(cfg.verbose);
        session.set_developer_identity(cfg.developer_identity.unwrap_or(false));
        // 仪表屏声明：按车机报告的来。建链期间车机的信息变了的话，这个会话不用
        let declared = plan.wanted();
        session.set_main_display(declared.main);
        session.set_cluster_spec(declared.cluster);
        session.set_right_hand_drive(declared.right_hand_drive);
        if !plan.phone_session_started(declared) {
            eprintln!("[aacourier] 手机建链期间车机的显示配置变了：这个会话不用，立即重建");
            drop(session);
            plan.phone_session_ended();
            std::thread::sleep(RETRY_WAIT);
            continue;
        }
        session.set_ping_interval(Some(cfg.ping_interval));
        session.set_stall_timeout(Some(cfg.stall_timeout));
        {
            let (tx, rx) = std::sync::mpsc::channel();
            session.set_input_rx(rx);
            *input_tx.lock().unwrap() = Some(tx);
        }
        {
            let (tx, rx) = std::sync::mpsc::channel();
            session.set_control_rx(rx);
            session.set_initial_night_mode(hub.start_phone_control(tx));
        }
        if cfg.car_forward {
            let microphone = Arc::new(aahost::microphone::Microphone::default());
            session.set_microphone(microphone.clone());
            *hub.microphone.lock().unwrap() = Some(microphone);
        }
        let online = Arc::new(Mutex::new(crate::identity::Online::default()));
        let picture = online.clone();
        session.on_first_picture(move || picture.lock().unwrap().set("aa-online", true));
        if cfg.car_forward {
            let hint = sup.listen_addr().and_then(|_| crate::identity::phone_hint());
            let select = plan.clone();
            session.set_display_selector(move |instance| {
                let id = instance.map(crate::video_policy::phone_id).or(hint);
                let (main, generation) = select.choose(id);
                let (width, height) = main.codec.size();
                let (vw, vh) = main.visible();
                eprintln!("[aacourier] 向手机声明主屏（编码 {width}x{height}，有效 {vw}x{vh}，{}，{}）",
                    if main.uses_hevc() { "HEVC" } else { "H.264" },
                    if instance.is_some() { "AA 偏好" } else if hint.is_some() { "WPP 偏好" } else { "临时偏好" });
                (main, generation)
            });
        }
        let video_threads = stats.attach(&cfg, &mut session, &hub);
        *state.connected_since.lock().unwrap() = Some(Instant::now());
        // 无线引导进程只用本次新产生的完成事件；监听、SYN 或 WPP 成功都不代表 AA 握手通过。
        let wireless = sup.listen_addr().zip(std::env::var_os("AAC_RUNTIME_DIR")).and_then(|(addr, dir)| {
            let dir = std::path::PathBuf::from(dir);
            let event = format!("{addr} {}", uuid::Uuid::new_v4());
            if let Err(e) = crate::identity::publish(&dir.join("aa-ready"), event.as_bytes(), false) {
                eprintln!("[aacourier] AA 建链通知失败：{e}");
                return None;
            }
            Some((dir, event))
        });
        let nth = sup.stats.sessions;
        eprintln!(
            "[aacourier] 会话 #{nth} 建立（{} 个通道待开）",
            9 + if declared.cluster.is_some() { 2 } else { 0 }
        );
        if !cfg.car_forward {
            eprintln!("[aacourier] 向手机声明主屏 {:?}", declared.main);
        }
        if let Some(resolution) = declared.cluster {
            let (width, height) = resolution.size();
            eprintln!("[aacourier] 向手机声明了仪表显示屏（{width}x{height}）");
        }

        let budget = match cfg.run_for {
            Some(d) => d.saturating_sub(start.elapsed()),
            None => FOREVER,
        };
        let report = session.run(budget);
        // 在释放 TCP 之前通知，避免引导进程先看到空闲而召回旧手机。
        let notification = match report.end {
            SessionEnd::UserDisconnect => Some("aa-switch"),
            SessionEnd::Reconfigure => Some("aa-reconfigure"),
            _ => None,
        };
        if let (Some(name), Some((dir, event))) = (notification, wireless) {
            if let Err(e) = crate::identity::publish(&dir.join(name), event.as_bytes(), false) {
                eprintln!("[aacourier] {name} 通知失败：{e}");
            }
        }
        drop(session);
        drop(online);
        // 旧视频出口不得跨过清空边界，把旧手机的 SPS 留给新会话。
        for thread in video_threads { let _ = thread.join(); }
        hub.clear_video_configs();
        plan.finish(&report);
        if report.end == SessionEnd::Reconfigure {
            eprintln!("[aacourier] 手机会话为按车机重新声明显示配置而结束，随即重建");
        }
        *hub.microphone.lock().unwrap() = None;
        *input_tx.lock().unwrap() = None;
        *control_tx.lock().unwrap() = None;
        *state.connected_since.lock().unwrap() = None;

        summary.sessions += 1;
        summary.last_end = Some(report.end);
        eprintln!(
            "[aacourier] 会话 #{nth} 结束：{:?}｜通道 {:?}｜信件 {}｜{}",
            report.end,
            report.channels_opened,
            report.nav_letters,
            stats.stats.snapshot()
        );
        if !report.errors.is_empty() {
            eprintln!("[aacourier] 会话错误（{} 条，前 3 条）：{:?}", report.errors.len(), &report.errors[..report.errors.len().min(3)]);
        }
        if report.end == SessionEnd::Deadline && expired() {
            break;
        }
        let wait = sup.release(report.end);
        eprintln!("[aacourier] {}s 后重连", wait.as_secs());
        std::thread::sleep(wait);
    }
    summary.ran = start.elapsed();
    summary.attempts = sup.stats.attempts;
    summary.recycles = sup.stats.recycles;
    if let Some(link) = car.as_mut() {
        summary.car_sessions = link.sessions();
        link.stop();
    }
    summary
}

/// 心跳：按配置间隔打印一行链路与接收状态。
fn heartbeat(
    cfg: &Config,
    state: &LinkState,
    stats: &crate::sinks::Stats,
    car: &Option<CarLinkHandle>,
) {
    loop {
        std::thread::sleep(cfg.heartbeat);
        let link = match *state.connected_since.lock().unwrap() {
            Some(since) => format!("已连接 {}s", since.elapsed().as_secs()),
            None => "待命（未连接）".to_string(),
        };
        let mut line = format!("AA {link}｜{}", stats.snapshot());
        if let Some(car) = car {
            line.push('｜');
            line.push_str(&car.snapshot());
        }
        eprintln!("[aacourier] 心跳：{line}");
    }
}
