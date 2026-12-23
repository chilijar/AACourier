//! CarPlay 连线：守护进程以手机角色（AirPlay 发送方）连车机、握手、保持、断线重连。
//!
//! pi 板形态**第二步的第一段**：只建立连接，不向车机发送任何媒体或信件。
//!
//! ```text
//! 打开配对记录 ─▶ 连车机：已知车机走 /pair-verify 快路径；否则完整引导
//!                 （明文 SETUP → 被拒则 /pair-setup 配对 → /info → 事件 / 保活通道）
//!            ─▶ iAP2 控制隧道握手（车机在会话建立后立刻发起链路握手并等待
//!               识别与认证——不应答它会一直重发）：识别 → 认证 → 保持
//!            ─▶ 关闭 ─▶ 退避 ─▶ 重连（连上后退避复位）
//! ```
//!
//! 配了 [`CarLinkConfig::forward`] 时，会话上跑的不是只握手的隧道，而是转发泵
//! （[`airplay::tunnel::run_full`]）：主屏画面 → 屏幕流、音频 → 媒体 / 导航流、
//! 导航信件 → iAP2 控制隧道、车机按键与触摸 → 手机的输入通道；数据经
//! [`crate::forward::ForwardHub`] 从 AA 侧送来。仪表显示屏的画面不在此列。
//!
//! 对端可以是实验室车机（[`airplay::labcar`]）或真实车机，本模块不区分；
//! 会话引导由 [`airplay::client`] 完成，隧道握手由 [`airplay::tunnel`] 完成。
//!
//! 收尾只用 drop，不调 catplay 的 `shutdown()`（其 abort→await().unwrap()
//! 会因 JoinError::Cancelled 恐慌——vendor 已知问题，零改动原则下绕开）。

mod video_survey;

use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::cluster::ClusterPlan;
use crate::video_policy::Screen;
use crate::identity::{publish, PinnedCar};
use airplay::discover::{CarEndpoint, ControlService};
use catplay_carplay::common::AirPlayFeature;
use crate::forward::ForwardHub;
use aahost::session::{ClusterResolution, MainDisplay};
use airplay::client::{self, Session, SessionSummary};
use catplay_carplay::carplay_tx::AirPlayTransmitter;
use catplay_carplay::msg::{ControllerFeature, Display, StreamType};
use catplay_hap::{HomekitStorageFile, HomekitStorageRef};
use uuid::Uuid;

/// 停止请求的轮询间隔（会话关闭由 catplay 的事件通道推送，只有停止请求需要轮询）。
const STOP_POLL: Duration = Duration::from_millis(200);
/// iAP2 隧道的运行上限（"一直保持"用足够大的值；真正的结束条件是会话关闭）。
const TUNNEL_FOREVER: Duration = Duration::from_secs(3600 * 24 * 365);
/// 退避倍增的封顶指数（再往上直接取上限）。
const BACKOFF_STEPS: u32 = 6;
/// 等手机会话按车机的仪表屏重建的最长时间；超时就先转发主屏。
const PHONE_REBUILD_WAIT: Duration = Duration::from_secs(5);

/// 车机定位方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CarTarget {
    /// 固定地址（AirPlay RTSP 端口，CarPlay 车机通常是 7000）。
    Address(SocketAddr),
    /// mDNS 发现：每次连接前扫描 `_airplay._tcp`，优先已配对身份，首配时只接受唯一的车载端点。
    Discover { iface: String },
}

/// 连线配置。
#[derive(Debug, Clone)]
pub struct CarLinkConfig {
    /// 车机定位方式。
    pub target: CarTarget,
    /// HomeKit 配对记录文件：本机身份 + 已配对的车机。`None` = 仅内存，
    /// 进程重启后配对关系丢失。
    pub pairing_file: Option<PathBuf>,
    /// 单次连接（含可能的配对）的时限。
    pub connect_timeout: Duration,
    /// mDNS 发现的扫描窗口。
    pub discover_timeout: Duration,
    /// 重连退避的起点与上限（逐次倍增）。
    pub retry_min: Duration,
    pub retry_max: Duration,
    /// 给出即在车机会话上转发 AA 侧的数据（画面 / 仪表画面 / 声音 / 信件 / 反向输入）；
    /// `None` = 只握手，不发送任何内容。
    pub forward: Option<Arc<ForwardHub>>,
    /// 仪表屏声明的协调：车机会话建立后，把车机的仪表屏告诉手机会话那一侧，
    /// 手机会话的声明与之不符时请它重建，重建好再转发（见 [`crate::cluster`]）。
    /// `None` = 不协调。
    pub cluster: Option<Arc<ClusterPlan>>,
}

impl CarTarget {
    /// 用法说明里的一行描述。
    pub fn describe(&self) -> String {
        match self {
            CarTarget::Address(addr) => format!("固定地址 {addr}"),
            CarTarget::Discover { iface } => format!("mDNS 发现（接口 {iface}）"),
        }
    }
}

/// iAP2 控制隧道的握手进度（按推进顺序排列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TunnelStage {
    /// 链路握手进行中：车机尚未回应识别声明。
    Handshaking,
    /// 车机已回应识别声明（0x1D01），认证尚未完成。
    Identified,
    /// 认证完成——车机把本机当作已识别、已认证的设备。
    Authenticated,
}

/// 连线状态快照（心跳与测试读取）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CarStatus {
    /// 正在建立会话（第 n 次尝试，从 1 起）。
    Connecting { attempt: u32 },
    /// 会话在线。`subscribed` = 车机已订阅导航信件；`forwarding` = 这条会话
    /// 在转发 AA 侧数据（此时握手进度不单独跟踪）。
    Connected {
        since: Instant,
        summary: SessionSummary,
        endpoint: String,
        stage: TunnelStage,
        subscribed: bool,
        forwarding: bool,
    },
    /// 会话断开（或从未连上），等待重连。
    Retrying { attempt: u32, wait: Duration, reason: String },
}

/// 守护进程的 CarPlay 连线（独立线程 + 单线程 tokio 运行时）。
///
/// 与 AA 侧的建链互不影响：手机没连上时车机会话照常保持，车机不在时
/// AA 侧照常接收。
pub struct CarLink {
    status: Arc<Mutex<CarStatus>>,
    stop: Arc<AtomicBool>,
    /// 建立成功的车机会话数（跨重连累计）。
    sessions: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

/// 连线状态的只读把手（心跳线程用；不持有线程，不负责停止）。
#[derive(Clone)]
pub struct CarLinkHandle {
    status: Arc<Mutex<CarStatus>>,
}

impl CarLinkHandle {
    /// 心跳里的一行摘要。
    pub fn snapshot(&self) -> String {
        snapshot_of(&self.status.lock().unwrap())
    }
}

impl CarLink {
    /// 启动连线线程。返回后状态即刻可读（首次连接在后台进行）。
    pub fn spawn(cfg: CarLinkConfig) -> Self {
        let status = Arc::new(Mutex::new(CarStatus::Connecting { attempt: 0 }));
        let stop = Arc::new(AtomicBool::new(false));
        let sessions = Arc::new(AtomicU32::new(0));
        let thread = std::thread::Builder::new()
            .name("carlink".into())
            .spawn({
                let status = Arc::clone(&status);
                let stop = Arc::clone(&stop);
                let sessions = Arc::clone(&sessions);
                move || run(cfg, status, stop, sessions)
            })
            .expect("spawn carlink");
        Self { status, stop, sessions, thread: Some(thread) }
    }

    /// 当前状态。
    pub fn status(&self) -> CarStatus {
        self.status.lock().unwrap().clone()
    }

    /// 建立成功的车机会话数。
    pub fn sessions(&self) -> u32 {
        self.sessions.load(Ordering::Relaxed)
    }

    /// 心跳用的只读把手。
    pub fn handle(&self) -> CarLinkHandle {
        CarLinkHandle { status: Arc::clone(&self.status) }
    }

    /// 停止连线线程并等它退出。
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for CarLink {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 主循环：连接 → 保持 → 退避重连，直到收到停止请求。
fn run(
    cfg: CarLinkConfig,
    status: Arc<Mutex<CarStatus>>,
    stop: Arc<AtomicBool>,
    sessions: Arc<AtomicU32>,
) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async move {
        let mut trial = if let Some(output) = video_survey::Survey::pending(&cfg) {
            tokio::select! {
                trial = video_survey::run(&cfg, output) => trial,
                _ = wait_stop(&stop) => return,
            }
        } else { None };
        let mut attempt: u32 = 0;
        let mut pending = None;
        while !stopped(&stop) {
            attempt += 1;
            set(&status, CarStatus::Connecting { attempt });
            let outcome = tokio::select! {
                result = connect_once(&cfg, trial.take(), pending.take()) => Some(result),
                _ = wait_stop(&stop) => None,
            };
            let Some(result) = outcome else { break };
            let reason = match result {
                Ok((session, summary, endpoint, control, car_id)) => {
                    attempt = 0;
                    sessions.fetch_add(1, Ordering::Relaxed);
                    set(
                        &status,
                        CarStatus::Connected {
                            since: Instant::now(),
                            summary: summary.clone(),
                            endpoint: endpoint.clone(),
                            stage: TunnelStage::Handshaking,
                            subscribed: false,
                            forwarding: cfg.forward.is_some(),
                        },
                    );
                    eprintln!(
                        "[aacourier] 车机会话建立：{endpoint}｜厂商 {}｜型号 {}｜显示 {} 个｜特征 {:?}",
                        summary.car_manufacturer, summary.car_model, summary.displays, summary.enabled_features
                    );
                    let active = hold(&session, &stop, &status, cfg.forward.as_ref(), cfg.cluster.as_ref(), car_id);
                    tokio::pin!(active);
                    if let (Some(mut service), Some(id)) = (control, car_id) {
                        let mut last = None;
                        let reason = loop {
                            tokio::select! {
                                end = &mut active => break end,
                                _ = service.next_invite() => {
                                    last = Some(Instant::now());
                                    eprintln!("[aacourier] 同一车机重复邀请，保持现有投影");
                                }
                            }
                        };
                        if let Some(at) = last {
                            pending = Some(RepeatInvite { service, id, at });
                        }
                        reason
                    } else {
                        active.await
                    }
                }
                Err(error) => {
                    eprintln!("[aacourier] 车机连接未成：{}", clip(&error));
                    HoldEnd::Closed(error)
                }
            };
            if let HoldEnd::Stopped = reason {
                break;
            }
            let wait = backoff(&cfg, attempt);
            set(&status, CarStatus::Retrying {
                attempt: attempt + 1,
                wait,
                reason: match &reason {
                    HoldEnd::Closed(text) => clip(text),
                    HoldEnd::Stopped => String::new(),
                },
            });
            eprintln!("[aacourier] 车机会话结束：{}｜{}s 后重连", clip(&reason.to_string()), wait.as_secs());
            wait_stop_for(&stop, wait).await;
        }
    });
}

/// 在线保持的结束方式。
#[derive(Debug, Clone, PartialEq, Eq)]
enum HoldEnd {
    /// 会话被对端或网络关闭（或出错）。
    Closed(String),
    /// 本端请求停止。
    Stopped,
}

impl std::fmt::Display for HoldEnd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HoldEnd::Closed(text) => write!(f, "{text}"),
            HoldEnd::Stopped => write!(f, "本端停止"),
        }
    }
}

// 只用静态、原点对齐的单视区。多视区依赖 updateViewArea，不能把初始值当作永久布局。
fn main_extent(display: &Display, enabled: bool) -> (u32, u32) {
    let canvas = (display.width_pixels, display.height_pixels);
    if !enabled || display.initial_view_area.unwrap_or(0) != 0 { return canvas; }
    let Some([view]) = display.view_areas.as_deref() else { return canvas };
    let (w, h) = (view.width_pixels, view.height_pixels);
    if view.origin_x_pixels != 0 || view.origin_y_pixels != 0 || w < 800 || h < 480
        || w as u32 > canvas.0 || h as u32 > canvas.1 || (w | h) & 1 != 0 {
        return canvas;
    }
    (w as u32, h as u32)
}

/// 在线保持：跑 iAP2 控制隧道，直到会话关闭或收到停止请求。配了转发则跑
/// 转发泵，否则只握手。
async fn hold(
    session: &Session,
    stop: &AtomicBool,
    status: &Arc<Mutex<CarStatus>>,
    forward: Option<&Arc<ForwardHub>>,
    cluster: Option<&Arc<ClusterPlan>>,
    car_id: Option<Uuid>,
) -> HoldEnd {
    let Some(hub) = forward else {
        return hold_idle(session, stop, status).await;
    };
    // 先让手机会话按这台车机的仪表屏来声明，再开始转发——需要重建的话，这时车机
    // 屏幕上还没有我们的画面
    let info = session.info_cached();
    hub.set_night_mode(info.night_mode.as_ref().is_some_and(|mode| mode.to_bool()));
    let alt = car_cluster(session);
    let mut main = ClusterResolution::DEFAULT.into();
    if let Some(plan) = cluster {
        let views = session.enabled_features().contains(&ControllerFeature::ViewAreas);
        let (width, height) = session.info_cached().displays.first().map(|d| {
            let extent = main_extent(d, views);
            eprintln!("[aacourier] 主屏几何 {}，viewAreas={views}，静态排版 {extent:?}",
                      video_survey::geometry(d));
            extent
        }).unwrap_or((800, 480));
        let hevc = session.enabled_features().contains(&ControllerFeature::Hevc);
        let screen = Screen { id: car_id, width, height, hevc };
        if plan.screen(screen, alt.as_ref().map(|(_, r)| *r), info.right_hand_drive.to_bool()) {
            align_phone_session(plan, hub, stop).await;
        }
        main = plan.wanted().main;
        eprintln!("[aacourier] 车机主屏 {width}x{height}，HEVC={hevc}，初选 {main:?}");
        if !plan.is_matched() {
            return if stopped(stop) { HoldEnd::Stopped } else { HoldEnd::Closed("手机显示配置尚未就绪".into()) };
        }
    }
    let end = hold_forward(session, stop, cluster, hub, main, alt).await;
    if let Some(plan) = cluster { plan.set_online(false); }
    end
}

/// 把车机的仪表屏记进 [`ClusterPlan`]；手机的当前会话与之不符时请它重建，并等它
/// 重建完成（最多 [`PHONE_REBUILD_WAIT`]，或直到收到停止请求）。
async fn align_phone_session(
    plan: &ClusterPlan,
    hub: &ForwardHub,
    stop: &AtomicBool,
) {
    eprintln!("[aacourier] 车机显示配置与手机会话的声明不一致：请手机会话重建后再转发");
    if !hub.request_reconfigure() {
        eprintln!("[aacourier] 没有手机会话可请求，直接转发");
        return;
    }
    let start = Instant::now();
    while !plan.is_matched() {
        if stopped(stop) || start.elapsed() >= PHONE_REBUILD_WAIT {
            eprintln!("[aacourier] 没等到手机会话重建完成");
            return;
        }
        tokio::time::sleep(STOP_POLL).await;
    }
    eprintln!("[aacourier] 旧显示配置已退出，可以启动转发（{}ms）", start.elapsed().as_millis());
}

/// 在线保持（只握手）：直到会话关闭或收到停止请求。
async fn hold_idle(session: &Session, stop: &AtomicBool, status: &Arc<Mutex<CarStatus>>) -> HoldEnd {
    let tunnel = airplay::tunnel::run_idle(session, TUNNEL_FOREVER, |report| on_tunnel_progress(status, report));
    tokio::pin!(tunnel);
    let result = tokio::select! {
        result = &mut tunnel => result,
        _ = wait_stop(stop) => return HoldEnd::Stopped,
    };
    match result {
        Err(airplay::tunnel::TunnelError::Closed) => HoldEnd::Closed("车机端会话关闭".into()),
        Err(error) => HoldEnd::Closed(error.to_string()),
        // run_idle 的循环只经错误出口离开；走到这里意味着上游改了语义
        Ok(_) => HoldEnd::Closed("iAP2 隧道结束".into()),
    }
}

/// 在线保持（转发）：在会话上跑转发泵，直到会话关闭或收到停止请求。
async fn hold_forward(
    session: &Session,
    stop: &AtomicBool,
    plan: Option<&Arc<ClusterPlan>>,
    hub: &Arc<ForwardHub>,
    main: MainDisplay,
    // 车机的仪表显示屏（uuid + 分辨率）：有就把仪表画面转发过去，没有则丢弃
    alt: Option<(String, ClusterResolution)>,
) -> HoldEnd {
    let alt_display = alt.as_ref().map(|(uuid, _)| uuid.clone());
    if let Some((uuid, resolution)) = &alt {
        let (width, height) = resolution.size();
        eprintln!("[aacourier] 车机有仪表显示屏（uuid {uuid}，{width}x{height}）：仪表画面转发到它");
    }
    // 每次运行一组新通道；车机回传的输入经桥送进 AA 会话的输入入口
    let feed = hub.open();
    // 车机在导航进行中才接入时，之后到达的导航信件只有距离更新：请手机会话先把
    // 当前路线完整地重发一遍（车机订阅之前的信件会在通道里等它）
    hub.request_navigation_resend();
    let bridge = feed.input_rx;
    let hub_for_input = Arc::clone(hub);
    std::thread::spawn(move || {
        for event in bridge {
            // 手机掉线时丢弃当下的输入，保留桥以便下一次手机会话继续接收。
            let _ = hub_for_input.send_input(event);
        }
    });
    // 转发泵拿到编码配置却在等关键帧时（手机先于车机建链），请手机补发。
    // 参数是车机请求关键帧时指明的显示 uuid：指向仪表屏的请求请手机在仪表
    // 那一路补发，其余都在主屏
    let ask = |cluster: bool| {
        let sent =
            if cluster { hub.request_cluster_keyframe() } else { hub.request_video_keyframe() };
        eprintln!(
            "[aacourier] 转发泵在等{}关键帧：{}",
            if cluster { "仪表屏" } else { "主屏" },
            if sent { "已请手机补发" } else { "没有手机会话可请求" }
        );
        sent
    };
    // 主屏的转发泵用：车机指明了仪表屏的 uuid 时请手机在仪表那一路补发
    let request_keyframe =
        |display: Option<&str>| ask(is_cluster_request(alt_display.as_deref(), display));
    // 仪表画面的转发泵用：一律请手机在仪表那一路补发
    let request_cluster_keyframe = |_: Option<&str>| ask(true);
    let resync = || { hub.request_navigation_resend(); };
    let marker = Mutex::new(crate::identity::Online::default());
    let online = |ready| {
        marker.lock().unwrap().set("car-online", ready);
        if let Some(plan) = plan { plan.set_online(ready); }
    };
    let picture = |generation| {
        if let Some(plan) = plan { plan.pushed(generation); }
    };
    let video_failed = |generation| {
        if plan.is_some_and(|plan| plan.car_video_failed(generation)) {
            hub.request_reconfigure();
        }
    };
    let microphone = || hub.microphone.lock().unwrap().clone();
    let night_mode = |night| hub.set_night_mode(night);
    let pump = airplay::tunnel::run_full(
        session,
        feed.letters,
        Some((feed.video, airplay::video::VideoRelayConfig {
            width: main.codec.size().0, height: main.codec.size().1,
            main_display: Some(main), ..Default::default()
        })),
        Some(feed.input_tx),
        Some(feed.audio),
        TUNNEL_FOREVER,
        Some(airplay::tunnel::ForwardControl {
            alt_display: alt_display.as_deref(),
            keyframe: &request_keyframe, resync: &resync, online: &online,
            picture: &picture, video_failed: &video_failed, microphone: &microphone, night_mode: &night_mode,
        }),
    );
    tokio::pin!(pump);
    // 仪表画面的转发泵与主屏的并行；车机没有仪表屏时它永远不结束
    let alt_pump: std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<airplay::video::VideoReport, airplay::video::VideoError>> + Send>,
    > = match alt_display.clone() {
        Some(uuid) => {
            let (width, height) = alt.as_ref().map(|(_, r)| r.size()).unwrap_or((800, 480));
            Box::pin(airplay::tunnel::run_alt_screen(
                session,
                feed.cluster,
                airplay::video::VideoRelayConfig { width, height, ..Default::default() },
                Some(uuid),
                Some(&request_cluster_keyframe),
                TUNNEL_FOREVER,
            ))
        }
        None => Box::pin(std::future::pending()),
    };
    tokio::pin!(alt_pump);
    let mut alt_running = alt_display.is_some();
    let mut confirm = tokio::time::interval(Duration::from_secs(1));
    let result = loop {
        tokio::select! {
            result = &mut pump => break result,
            _ = confirm.tick(), if plan.is_some() => {
                if let Some(plan) = plan { plan.confirm(); }
            }
            result = &mut alt_pump, if alt_running => {
                // 仪表那一路收尾不影响主屏的转发
                alt_running = false;
                match result {
                    Ok(report) => eprintln!(
                        "[aacourier] 仪表画面转发收尾：{} 帧、请手机补发关键帧 {} 次",
                        report.frames_pushed, report.keyframe_requests
                    ),
                    Err(error) => eprintln!("[aacourier] 仪表画面转发结束：{error}"),
                }
            }
            _ = wait_stop(stop) => {
                hub.close();
                return HoldEnd::Stopped;
            }
        }
    };
    hub.close();
    match result {
        Ok(report) => {
            eprintln!(
                "[aacourier] 转发泵收尾：画面 {} 帧、导航信件 {} 条、音频 媒体 {}/导航 {} 样本、请手机补发关键帧 {} 次",
                report.video.frames_pushed,
                report.tunnel.letters_sent,
                report.audio.media_samples,
                report.audio.guidance_samples,
                report.video.keyframe_requests
            );
            HoldEnd::Closed("转发源已关闭".into())
        }
        Err(airplay::tunnel::TunnelError::Closed) => HoldEnd::Closed("车机端会话关闭".into()),
        Err(error) => HoldEnd::Closed(error.to_string()),
    }
}

/// 车机的仪表显示屏：`/info` 里 uuid 不同于主屏的显示，且车机启用了 `altScreen`。
/// 返回它的 uuid 和给它挑的分辨率（[`ClusterResolution::for_display`]）。两者缺一
/// 都返回 `None`——这时不向手机声明仪表屏，仪表画面也不转发。
fn car_cluster(session: &Session) -> Option<(String, ClusterResolution)> {
    let info = session.info_cached();
    if !session.enabled_features().contains(&ControllerFeature::AltScreen) {
        return None;
    }
    let display = cluster_display(&info.displays)?;
    // 仪表一路固定 H.264，不继承主屏的 HEVC 能力。
    let resolution = ClusterResolution::for_display(display.width_pixels, display.height_pixels)
        .min(ClusterResolution::W1920H1080);
    Some((display.uuid.clone(), resolution))
}

/// 多个副屏时以车机显式用途为准。没有唯一目标就只投主屏，不按 /info 顺序猜。
fn cluster_display(displays: &[Display]) -> Option<&Display> {
    let (main, rest) = displays.split_first()?;
    let candidates = rest.iter().filter(|d| {
        !d.uuid.is_empty() && d.uuid != main.uuid && d.width_pixels > 0 && d.height_pixels > 0
            && matches!(d.stream_type, None | Some(StreamType::AltScreen))
    });
    let mut named = candidates.clone().filter(|d| d.properties.as_ref().is_some_and(|props| {
        props.iter().any(|p| p.eq_ignore_ascii_case("Instrument Cluster"))
    }));
    if let Some(display) = named.next() {
        return named.next().is_none().then_some(display);
    }
    let mut candidates = candidates;
    let first = candidates.next()?;
    if candidates.next().is_some() {
        eprintln!("[aacourier] 多个副屏无法唯一识别仪表，本次只转发主屏");
        return None;
    }
    Some(first)
}

/// 一次关键帧请求是否该请手机在仪表那一路补发：车机在 `forceKeyFrame` 里指明的
/// 显示 uuid 就是仪表屏时才是；车机没有指明（`None`）、或指向别的显示，都是主屏。
fn is_cluster_request(alt_display: Option<&str>, display: Option<&str>) -> bool {
    alt_display.is_some_and(|uuid| Some(uuid) == display)
}

/// 隧道握手的里程碑（识别 / 认证 / 订阅各报一次）：更新状态并记日志。
fn on_tunnel_progress(status: &Arc<Mutex<CarStatus>>, report: &airplay::tunnel::TunnelReport) {
    let mut guard = status.lock().unwrap();
    let CarStatus::Connected { stage, subscribed, .. } = &mut *guard else { return };
    let before = (*stage, *subscribed);
    *stage = if report.authenticated {
        TunnelStage::Authenticated
    } else if report.identified {
        TunnelStage::Identified
    } else {
        *stage
    };
    *subscribed |= report.subscribed;
    // 每个里程碑只在跨过的那一刻记一次日志（订阅到达时认证早已完成）
    if before.0 < TunnelStage::Identified && *stage == TunnelStage::Identified {
        eprintln!(
            "[aacourier] iAP2 隧道：车机已回应识别（车机侧导航信件能力：{}，声明接收 {} 种消息）",
            if report.car_rgi_supported { "有" } else { "无" },
            report.recv_msgs.len()
        );
    }
    if before.0 < TunnelStage::Authenticated && *stage == TunnelStage::Authenticated {
        eprintln!("[aacourier] iAP2 隧道：认证完成");
    }
    if !before.1 && *subscribed {
        eprintln!("[aacourier] iAP2 隧道：车机已订阅导航信件（本段不投递）");
    }
}

/// 按已保存的身份选车。Bonjour 名字和 pi 都是提示，不能替代 /pair-verify。
fn pick_car<'a>(
    cars: &'a [CarEndpoint],
    paired: &HashSet<Uuid>,
    note: &PairingNote,
) -> Result<(&'a CarEndpoint, Option<Uuid>), String> {
    let mut known = Vec::new();
    let mut fresh = Vec::new();
    for car in cars {
        if !car.features.contains(AirPlayFeature::SCREEN) {
            continue;
        }
        // pi 有值时不能因同名就把它当作另一台已绑定车机。
        let id = car.pairing_id.or_else(|| note.lookup(&car.instance));
        if let Some(id) = id.filter(|id| paired.contains(id)) {
            let rank = note.entries.iter().rposition(|(_, old)| *old == id);
            known.push((rank, car.pairing_id.is_some(), car, id));
        } else if car.advertises_carplay() {
            fresh.push(car);
        }
    }
    if let Some((_, _, car, id)) = known.into_iter().max_by_key(|(rank, pi, _, _)| (*rank, *pi)) {
        return Ok((car, Some(id)));
    }
    if !paired.is_empty() {
        return Err("未发现已配对车机，等待其上线；添加新车请显式指定地址".into());
    }
    match fresh.as_slice() {
        [car] => Ok((car, None)),
        [] => Err("未发现声明 CarPlay 能力的车机".into()),
        _ => Err("发现多台未配对车机，请显式指定地址首配".into()),
    }
}

// 只给紧随其后的一次重试，覆盖实车约 25s 断线、2s 退避和 5s 发现窗口。
struct RepeatInvite {
    service: ControlService,
    id: Uuid,
    at: Instant,
}

fn matching_repeat(previous: (Uuid, std::net::IpAddr, Instant), known: Option<Uuid>,
                   peer: std::net::IpAddr, now: Instant) -> bool {
    known == Some(previous.0) && peer == previous.1
        && now.saturating_duration_since(previous.2) < Duration::from_secs(40)
}

/// 一次连接尝试。已知车机验证失败不降级到自动重新配对。
async fn connect_once(cfg: &CarLinkConfig, offer: Option<&[ControllerFeature]>, repeat: Option<RepeatInvite>) -> Result<(Session, SessionSummary, String, Option<ControlService>, Option<Uuid>), String> {
    let storage = open_storage(cfg.pairing_file.as_deref())?;
    let note_path = cfg.pairing_file.as_deref().map(cars_note_path);
    let mut note = note_path.as_deref().map(PairingNote::load).unwrap_or_default();
    let paired: HashSet<Uuid> = storage.paired_ids().into_iter().collect();
    let mut control = None;
    let (addr, key, known) = match &cfg.target {
        CarTarget::Address(addr) => {
            let key = addr.to_string();
            let known = note.lookup(&key).filter(|id| paired.contains(id)).or_else(|| {
                // 兼容只有一条配对、尚未建立备忘的旧部署。
                (note.entries.is_empty() && paired.len() == 1).then(|| *paired.iter().next().unwrap())
            });
            (*addr, key, known)
        }
        CarTarget::Discover { iface } => {
            let cars = airplay::discover::scan_airplay(iface, cfg.discover_timeout)
                .await
                .map_err(|error| error.to_string())?;
            let (car, known) = pick_car(&cars, &paired, &note)?;
            if car.features.contains(AirPlayFeature::CARPLAY_CONTROL) {
                if let (Ok(ip), Ok(id)) = (std::env::var("AAC_CAR_LOCAL_IP"), std::env::var("AAC_CAR_BT_ID")) {
                    let local = ip.parse().map_err(|_| "车侧 Wi-Fi 地址无效")?;
                    control = if let Some(old) = repeat.filter(|r| matching_repeat(
                        (r.id, r.service.peer(), r.at), known, car.addr.ip(), Instant::now())) {
                        eprintln!("[aacourier] 沿用同一车机近期重复邀请，重新验证配对");
                        Some(old.service)
                    } else {
                        Some(ControlService::invited(iface, local, &id, car.addr.ip())
                            .await.map_err(|e| format!("发布 CarPlay Control 失败：{e}"))?)
                    };
                }
            }
            (car.addr, car.instance.clone(), known)
        }
    };
    let session = match known {
        Some(id) => {
            let pinned = PinnedCar::new(storage.clone(), id);
            let session = match offer {
                Some(features) => client::connect_with_features(
                    addr, pinned.clone(), Some(id), cfg.connect_timeout, features.to_vec(),
                ).await,
                None => client::connect_known(addr, pinned.clone(), id, cfg.connect_timeout).await,
            }.map_err(|e| e.to_string())?;
            if !pinned.key_consulted() {
                return Err("已配对车机未执行身份验证，拒绝明文会话".into());
            }
            session
        }
        None if offer.is_some() => return Err("能力对照仅使用已配对车机".into()),
        None => client::connect(addr, storage.clone(), cfg.connect_timeout).await.map_err(|e| e.to_string())?,
    };
    let id = known.or_else(|| storage.paired_ids().into_iter().find(|id| !paired.contains(id)));
    if matches!(cfg.target, CarTarget::Discover { .. }) && id.is_none() {
        return Err("自动发现的车机未完成配对；明文实验室车机请指定地址".into());
    }
    let summary = client::summarize(&session);
    if let (Some(path), Some(id)) = (note_path.as_deref().filter(|_| offer.is_none()), id) {
        note.record(path, &key, id);
        let info = session.info_cached();
        let displays: Vec<_> = info.displays.iter().map(|d| serde_json::json!({
            "uuid": d.uuid, "width": d.width_pixels, "height": d.height_pixels,
        })).collect();
        let profile = serde_json::json!({
            "role": "carplay_headunit", "homekit_id": id.to_string(), "endpoint": addr.to_string(),
            "key": key, "manufacturer": summary.car_manufacturer, "model": summary.car_model,
            "displays": displays, "features": summary.enabled_features,
        });
        let file = path.with_extension(format!("car-{id}.json"));
        if let Err(e) = publish(&file, profile.to_string().as_bytes(), true) {
            eprintln!("[aacourier] 保存车机档案失败：{e}");
        }
    }
    let endpoint = if key == addr.to_string() { key } else { format!("{key} @ {addr}") };
    // 明文实验室接收器也可由共享网络的蓝牙车侧档案区分。优先已验证的 HomeKit 身份。
    let car_id = id.or_else(|| std::env::var("AAC_CAR_PROFILE").ok()?.parse().ok());
    Ok((session, summary, endpoint, control, car_id))
}

/// 打开配对记录：文件（不存在则新建身份）或内存。
fn open_storage(path: Option<&Path>) -> Result<HomekitStorageRef, String> {
    match path {
        Some(path) if fs::metadata(path).is_ok_and(|m| m.len() == 0) => Err("车机配对文件为空，保留现场等待恢复".into()),
        Some(path) => HomekitStorageFile::file_try(&path.to_string_lossy())
            .map_err(|error| format!("配对记录 {} 打不开：{error}", path.display())),
        None => Ok(HomekitStorageFile::memory()),
    }
}

/// 第 n 次失败后的等待：从 `retry_min` 起逐次倍增，封顶 `retry_max`。
fn backoff(cfg: &CarLinkConfig, failures: u32) -> Duration {
    let factor = 1u32 << failures.saturating_sub(1).min(BACKOFF_STEPS);
    cfg.retry_min.saturating_mul(factor).min(cfg.retry_max)
}

/// 配对备忘文件：配对记录文件旁的 `<文件名>.cars`。
fn cars_note_path(pairing_file: &Path) -> PathBuf {
    PathBuf::from(format!("{}.cars", pairing_file.to_string_lossy()))
}

/// "哪台车机对应哪个 HomeKit 身份"的备忘。
///
/// 重连已配对的车机必须带它的 HomeKit UUID 才能走 `/pair-verify` 快路径，
/// 而 `/info` 应答里没有这个 UUID，所以首次配对成功后由本模块记下来。
/// 每行 `<键><制表符><UUID>`；同一键再次记录时覆盖。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct PairingNote {
    entries: Vec<(String, Uuid)>,
}

impl PairingNote {
    /// 读入备忘；文件不存在或某行无法解析时跳过该行。
    fn load(path: &Path) -> Self {
        let text = fs::read_to_string(path).unwrap_or_default();
        let entries = text
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter_map(|(key, id)| Some((key.to_string(), Uuid::parse_str(id).ok()?)))
            .collect();
        Self { entries }
    }

    fn lookup(&self, key: &str) -> Option<Uuid> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, id)| *id)
    }

    /// 记录并写回文件（写失败只影响下次是否走快路径，不视为错误）。
    fn record(&mut self, path: &Path, key: &str, id: Uuid) {
        if key.is_empty() || key.chars().any(char::is_control) {
            return;
        }
        self.entries.retain(|(k, _)| k != key);
        self.entries.push((key.to_string(), id));
        let text: String = self
            .entries
            .iter()
            .map(|(k, id)| format!("{k}\t{id}\n"))
            .collect();
        if let Err(error) = publish(path, text.as_bytes(), true) {
            eprintln!("[aacourier] 配对备忘 {} 写入失败：{error}", path.display());
        }
    }
}

/// 状态的一行摘要。
fn snapshot_of(status: &CarStatus) -> String {
    match status {
        CarStatus::Connecting { attempt } => format!("车机 连接中（第 {attempt} 次）"),
        CarStatus::Connected { since, summary, stage, subscribed, forwarding, .. } => {
            let tunnel = match stage {
                TunnelStage::Handshaking => "iAP2 握手中".to_string(),
                TunnelStage::Identified => "iAP2 已识别".to_string(),
                TunnelStage::Authenticated if *subscribed => "iAP2 已认证，车机已订阅导航".to_string(),
                TunnelStage::Authenticated => "iAP2 已认证".to_string(),
            };
            let tunnel = if *forwarding { "转发中（画面 / 声音 / 导航信件）".to_string() } else { tunnel };
            format!(
                "车机 已在线 {}s（{} {}，{} 个显示，{tunnel}）",
                since.elapsed().as_secs(),
                summary.car_manufacturer,
                summary.car_model,
                summary.displays
            )
        }
        CarStatus::Retrying { attempt, wait, reason } => {
            format!("车机 未连接（{}），{}s 后重连（第 {attempt} 次）", clip(reason), wait.as_secs())
        }
    }
}

fn set(status: &Arc<Mutex<CarStatus>>, next: CarStatus) {
    *status.lock().unwrap() = next;
}

fn stopped(stop: &AtomicBool) -> bool {
    stop.load(Ordering::Relaxed)
}

/// 等到停止请求出现（供 `select!` 取消进行中的连接）。
async fn wait_stop(stop: &AtomicBool) {
    while !stopped(stop) {
        tokio::time::sleep(STOP_POLL).await;
    }
}

/// 等待一段时间，但停止请求出现时提前返回。
async fn wait_stop_for(stop: &AtomicBool, duration: Duration) {
    let start = Instant::now();
    while !stopped(stop) && start.elapsed() < duration {
        tokio::time::sleep(STOP_POLL.min(duration.saturating_sub(start.elapsed()))).await;
    }
}

/// 错误文本压到一行、限长（心跳与日志用）。
fn clip(text: &str) -> String {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= 200 {
        flat
    } else {
        flat.chars().take(199).collect::<String>() + "…"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_use_negotiated_static_origin_view() {
        use catplay_carplay::msg::ViewArea;
        let mut d = Display { width_pixels: 2736, height_pixels: 800, initial_view_area: Some(0),
            view_areas: Some(vec![ViewArea { origin_x_pixels: 0, origin_y_pixels: 0,
                width_pixels: 2736, height_pixels: 798, safe_area: None, view_area_status_bar_edge: None }]),
            ..Display::default() };
        assert_eq!(main_extent(&d, false), (2736, 800));
        assert_eq!(main_extent(&d, true), (2736, 798));
        for (x, h) in [(1, 798), (0, -2), (0, 802), (0, 799)] {
            let v = &mut d.view_areas.as_mut().unwrap()[0];
            v.origin_x_pixels = x;
            v.height_pixels = h;
            assert_eq!(main_extent(&d, true), (2736, 800));
        }
        let views = d.view_areas.as_mut().unwrap();
        views[0].height_pixels = 798;
        views.push(views[0].clone());
        assert_eq!(main_extent(&d, true), (2736, 800));
    }

    #[test]
    fn repeat_invitation_is_short_lived_and_scoped_to_verified_car() {
        let id = Uuid::new_v4();
        let ip = "192.0.2.3".parse().unwrap();
        let t = Instant::now();
        let first = (id, ip, t);
        let retry = t + Duration::from_secs(32);
        assert!(matching_repeat(first, Some(id), ip, retry));
        assert!(!matching_repeat(first, None, ip, retry));
        assert!(!matching_repeat(first, Some(Uuid::new_v4()), ip, retry));
        assert!(!matching_repeat(first, Some(id), "192.0.2.4".parse().unwrap(), retry));
        assert!(!matching_repeat(first, Some(id), ip, t + Duration::from_secs(40)));
    }

    #[test]
    fn ambiguous_secondary_displays_do_not_route_by_order() {
        let mut displays = [Display::default(), Display::default(), Display::default()];
        for (i, (w, h)) in [(2732, 794), (1920, 900), (1930, 716)].into_iter().enumerate() {
            displays[i].uuid = i.to_string();
            displays[i].width_pixels = w;
            displays[i].height_pixels = h;
        }
        assert!(cluster_display(&displays).is_none());
        displays[2].properties = Some(vec!["Instrument Cluster".into()]);
        assert_eq!(cluster_display(&displays).unwrap().uuid, "2");
        displays.swap(1, 2);
        assert_eq!(cluster_display(&displays).unwrap().uuid, "2");
        displays[2].properties = Some(vec!["Instrument Cluster".into()]);
        assert!(cluster_display(&displays).is_none());
    }

    fn cfg() -> CarLinkConfig {
        CarLinkConfig {
            target: CarTarget::Address("127.0.0.1:7000".parse().unwrap()),
            pairing_file: None,
            connect_timeout: Duration::from_secs(30),
            discover_timeout: Duration::from_secs(5),
            retry_min: Duration::from_secs(1),
            retry_max: Duration::from_secs(20),
            forward: None,
            cluster: None,
        }
    }

    #[test]
    fn discovery_pins_identity_not_name_and_ignores_non_car_screens() {
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let mut note = PairingNote::default();
        note.entries.push(("car".into(), id));
        let tv = CarEndpoint {
            instance: "TV".into(), model: "screen".into(), pairing_id: None,
            addr: "127.0.0.1:7000".parse().unwrap(), features: AirPlayFeature::SCREEN,
        };
        let stranger = CarEndpoint {
            instance: "car".into(), pairing_id: Some(other),
            features: AirPlayFeature::SCREEN | AirPlayFeature::CAR, ..tv.clone()
        };
        let renamed = CarEndpoint { instance: "new name".into(), pairing_id: Some(id), ..stranger.clone() };
        let paired = HashSet::from([id]);
        assert!(pick_car(&[tv.clone(), stranger.clone()], &paired, &note).is_err());
        let cars = [tv, stranger, renamed];
        assert_eq!(pick_car(&cars, &paired, &note).unwrap(), (&cars[2], Some(id)));
        assert!(pick_car(&cars, &HashSet::new(), &PairingNote::default()).is_err());
        assert_eq!(pick_car(&cars[..2], &HashSet::new(), &PairingNote::default()).unwrap(), (&cars[1], None));
        assert!(pick_car(&cars[..1], &HashSet::new(), &note).is_err());
    }

    /// 退避：从起点倍增到上限后不再增长；第 0 次（连上过）不等待。
    #[test]
    fn backoff_doubles_until_cap() {
        assert_eq!(backoff(&cfg(), 0), Duration::from_secs(1));
        assert_eq!(backoff(&cfg(), 1), Duration::from_secs(1));
        assert_eq!(backoff(&cfg(), 3), Duration::from_secs(4));
        assert_eq!(backoff(&cfg(), 5), Duration::from_secs(16));
        assert_eq!(backoff(&cfg(), 6), Duration::from_secs(20));
        assert_eq!(backoff(&cfg(), 40), Duration::from_secs(20));
    }

    /// 配对备忘：按键查找、同键覆盖、坏行跳过。
    #[test]
    fn pairing_note_round_trips_and_overrides() {
        let dir = std::env::temp_dir().join(format!("aacourier-note-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pairing.cars");
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let other = Uuid::new_v4();

        let mut note = PairingNote::default();
        note.record(&path, "car one", first);
        note.record(&path, "10.0.0.5:7000", other);
        assert_eq!(note.lookup("car one"), Some(first));
        assert_eq!(note.lookup("missing"), None);

        note.record(&path, "car one", second);
        let loaded = PairingNote::load(&path);
        assert_eq!(loaded.lookup("car one"), Some(second), "同键覆盖后写回");
        assert_eq!(loaded.lookup("10.0.0.5:7000"), Some(other));
        assert_eq!(loaded.entries.len(), 2);

        std::fs::write(&path, "garbage\nalso garbage\n10.0.0.9:7000\tnot-a-uuid\n").unwrap();
        assert_eq!(PairingNote::load(&path), PairingNote::default(), "坏行跳过");
        assert_eq!(PairingNote::load(&dir.join("absent")), PairingNote::default(), "文件不存在 = 空");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 备忘文件名与状态摘要的文本形态。
    #[test]
    fn note_path_and_snapshot_text() {
        assert_eq!(cars_note_path(Path::new("/var/lib/aac/pairing")), PathBuf::from("/var/lib/aac/pairing.cars"));
        let summary = SessionSummary {
            car_manufacturer: "AACourier".into(),
            car_model: "labcar-1".into(),
            displays: 1,
            enabled_features: vec![],
        };
        let mut connected = CarStatus::Connected {
            since: Instant::now(),
            summary,
            endpoint: "127.0.0.1:7000".into(),
            stage: TunnelStage::Handshaking,
            subscribed: false,
            forwarding: false,
        };
        let text = snapshot_of(&connected);
        assert!(text.contains("iAP2 握手中"), "{text}");
        assert!(TunnelStage::Handshaking < TunnelStage::Identified && TunnelStage::Identified < TunnelStage::Authenticated);
        // 隧道里程碑只改动握手进度，不影响其余字段
        on_tunnel_progress(
            &Arc::new(Mutex::new(CarStatus::Connecting { attempt: 1 })),
            &airplay::tunnel::TunnelReport { identified: true, ..Default::default() },
        );
        let shared = Arc::new(Mutex::new(connected.clone()));
        on_tunnel_progress(
            &shared,
            &airplay::tunnel::TunnelReport { identified: true, ..Default::default() },
        );
        on_tunnel_progress(
            &shared,
            &airplay::tunnel::TunnelReport {
                identified: true,
                authenticated: true,
                subscribed: true,
                ..Default::default()
            },
        );
        connected = shared.lock().unwrap().clone();
        let text = snapshot_of(&connected);
        assert!(text.ends_with("iAP2 已认证，车机已订阅导航）"), "{text}");
        assert!(text.starts_with("车机 已在线 ") && text.contains("AACourier labcar-1，1 个显示"), "{text}");
        assert_eq!(CarTarget::Address("127.0.0.1:7000".parse().unwrap()).describe(), "固定地址 127.0.0.1:7000");
        assert_eq!(clip("a\n  b   c"), "a b c");
        assert_eq!(clip(&"x".repeat(300)).chars().count(), 200);
    }

    /// 车机请求关键帧时指明的显示 uuid 决定请手机在哪一路补发。
    #[test]
    fn keyframe_requests_are_routed_by_the_display_the_car_named() {
        let alt = Some("labcar-cluster");
        assert!(is_cluster_request(alt, Some("labcar-cluster")), "指向仪表屏");
        assert!(!is_cluster_request(alt, Some("main-uuid")), "指向别的显示 → 主屏");
        assert!(!is_cluster_request(alt, None), "没有指明 → 主屏");
        assert!(!is_cluster_request(None, Some("labcar-cluster")), "车机没有仪表屏 → 主屏");
    }
}
