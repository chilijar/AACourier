//! 无感建链：把"拿到一条可握手的 AA 会话"变成常驻、自愈的动作。
//!
//! 会话层（[`crate::session`]）与承载方向无关——它只要求一条 `TcpStream`。
//! 本模块负责会话之前的那一段：
//!
//! | 形态 | [`LinkStrategy`] | 对端如何可达 |
//! |---|---|---|
//! | 模拟器 / 调试手机（开发验证） | [`LinkStrategy::Adb`] | AA 开发版 head unit server 监听设备 5277；`adb forward` 到本地端口后连入（adbd 以 shell/root 身份转发，绕过 18.1+ 的本地 uid 过滤）。server 由本模块自动拉起、楔死后自动回收 |
//! | 对端已是 TCP 服务端 | [`LinkStrategy::Connect`] | 直连 |
//! | 盒子无线形态（手机连入） | [`LinkStrategy::Listen`] | 本端监听，手机经蓝牙/WiFi 引导后连入。AA 协议角色不变——仍由本端发起 VERSION_REQUEST |
//!
//! [`LinkSupervisor`] = 建链策略 + 自愈阶梯 + 退避：
//!
//! ```text
//! acquire(): [回收对端?] → bring-up → 连接 + 握手
//!                                      └─ 失败 → 回收对端 → 再试一次 → 仍失败才报错
//! release(): 会话结束原因 → 下次 acquire 前是否回收对端 + 退避时长
//! ```
//!
//! **回收是例外路径，不是常态**：模拟器实测（2026-12-13）TCP 层断开——正常关闭
//! 与 kill -9——之后都可以直接重连；只有协议级失败会话（断流 / 裸 TCP 探测 /
//! 错 flag 的帧）会让 head unit server 的单连接槽楔死，那时才需要
//! force-stop + 重启。所以本模块只在 *握手失败* 或 *协议级结束* 时回收。

use std::ffi::OsString;
use std::io::{self, Read};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::session::{AaHostSession, SessionEnd};

/// AA App 包名。
pub const GEARHEAD: &str = "com.google.android.projection.gearhead";

/// 开发版 head unit server 的服务组件（`am start-foreground-service` 直启，
/// 免去设置页的开发者模式解锁与菜单点击）。
///
/// 组件 `exported=false`：只有 root 身份的 adbd 能直启（userdebug 模拟器先
/// `adb root`；user 构型的真机不可 root，此路不通）。
pub const HU_SERVICE: &str =
    "com.google.android.projection.gearhead/.companion.DeveloperHeadUnitNetworkService";

/// 开发版 head unit server 在设备上的监听端口。
pub const HU_PORT: u16 = 5277;

/// 点掉首连授权页后、回收对端前的等待（给手机落盘授权的时间）。
const ONBOARD_SETTLE: Duration = Duration::from_secs(3);

/// 建链错误。
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// adb 不可用 / 命令失败 / 超时（带原始输出，便于判读）。
    #[error("adb: {0}")]
    Adb(String),
    /// 没有可用的在线设备。
    #[error("没有在线的 adb 设备")]
    NoDevice,
    /// 监听形态下时限内没有手机连入（不是故障——继续等）。
    #[error("{0}s 内无手机连入")]
    NoPeer(u64),
    /// IO 错误。
    #[error("IO: {0}")]
    Io(#[from] io::Error),
    /// 连接建立但握手失败。
    #[error("会话握手: {0}")]
    Session(#[from] crate::session::SessionError),
}

/// adb 操作面（命令行实现见 [`CliAdb`]；测试注入脚本化假实现）。
pub trait Adb: Send {
    /// 在线设备列表：`(序列号, 状态)`。
    fn devices(&self) -> Result<Vec<(String, String)>, LinkError>;
    /// `adb -s <serial> shell <cmd>`，返回合并的 stdout + stderr（不按退出码判错——
    /// 判定一律看实际效果，例如端口是否监听）。
    fn shell(&self, serial: &str, cmd: &str) -> Result<String, LinkError>;
    /// `adb -s <serial> forward tcp:<local> tcp:<remote>`（幂等）。
    fn forward(&self, serial: &str, local: u16, remote: u16) -> Result<(), LinkError>;
    /// `adb root`（user 构型返回说明文字而非失败——由调用方按后续效果判断）。
    fn root(&self) -> Result<String, LinkError>;
    /// `adb -s <serial> wait-for-device`。
    fn wait_for_device(&self, serial: &str) -> Result<(), LinkError>;
}

/// 命令行 adb（带超时——设备离线时 adb 可能长时间阻塞）。
#[derive(Debug, Clone)]
pub struct CliAdb {
    program: OsString,
}

impl Default for CliAdb {
    fn default() -> Self {
        Self::new()
    }
}

impl CliAdb {
    pub fn new() -> Self {
        Self { program: "adb".into() }
    }

    /// 指定 adb 可执行文件路径。
    pub fn with_program(program: impl Into<OsString>) -> Self {
        Self { program: program.into() }
    }

    fn run(&self, args: &[&str], timeout: Duration) -> Result<(bool, String), LinkError> {
        let mut child = Command::new(&self.program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| LinkError::Adb(format!("无法启动 {:?}: {e}", self.program)))?;
        // 管道由独立线程排空（输出超过管道缓冲时 wait 会死锁）
        let mut out = child.stdout.take().expect("piped");
        let mut err = child.stderr.take().expect("piped");
        let t_out = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = out.read_to_end(&mut b);
            b
        });
        let t_err = std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = err.read_to_end(&mut b);
            b
        });
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(LinkError::Adb(format!(
                            "`adb {}` 超时（{}s）",
                            args.join(" "),
                            timeout.as_secs()
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(LinkError::Adb(format!("adb wait: {e}"))),
            }
        };
        let stdout = t_out.join().unwrap_or_default();
        let stderr = t_err.join().unwrap_or_default();
        let mut text = String::from_utf8_lossy(&stdout).into_owned();
        let stderr = String::from_utf8_lossy(&stderr);
        if !stderr.trim().is_empty() {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(stderr.trim_end());
        }
        Ok((status.success(), text))
    }
}

impl Adb for CliAdb {
    fn devices(&self) -> Result<Vec<(String, String)>, LinkError> {
        let (_, text) = self.run(&["devices"], Duration::from_secs(30))?;
        Ok(parse_devices(&text))
    }

    fn shell(&self, serial: &str, cmd: &str) -> Result<String, LinkError> {
        let (_, text) = self.run(&["-s", serial, "shell", cmd], Duration::from_secs(30))?;
        Ok(text)
    }

    fn forward(&self, serial: &str, local: u16, remote: u16) -> Result<(), LinkError> {
        let (ok, text) = self.run(
            &["-s", serial, "forward", &format!("tcp:{local}"), &format!("tcp:{remote}")],
            Duration::from_secs(30),
        )?;
        if ok && !text.to_ascii_lowercase().contains("error") {
            Ok(())
        } else {
            Err(LinkError::Adb(format!("forward tcp:{local} → tcp:{remote} 失败：{}", text.trim())))
        }
    }

    fn root(&self) -> Result<String, LinkError> {
        let (_, text) = self.run(&["root"], Duration::from_secs(30))?;
        Ok(text)
    }

    fn wait_for_device(&self, serial: &str) -> Result<(), LinkError> {
        self.run(&["-s", serial, "wait-for-device"], Duration::from_secs(60))?;
        Ok(())
    }
}

/// 解析 `adb devices` 输出：`<serial>\t<state>` 行（跳过标题行）。
pub fn parse_devices(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let serial = it.next()?;
            let state = it.next()?;
            (serial != "List").then(|| (serial.to_string(), state.to_string()))
        })
        .collect()
}

/// 从 uiautomator 导出的界面树里找 `continue_button` 的中心点。
///
/// 节点形如 `<node … resource-id="…/continue_button" … bounds="[x1,y1][x2,y2]" …/>`。
pub fn continue_button_center(xml: &str) -> Option<(u32, u32)> {
    let node = xml.split('<').find(|n| n.contains("continue_button") && n.contains("bounds="))?;
    let bounds = node.split("bounds=\"").nth(1)?;
    let (p1, rest) = bounds.trim_start_matches('[').split_once("][")?;
    let p2 = rest.split_once(']').map(|(p, _)| p)?;
    let pt = |p: &str| -> Option<(u32, u32)> {
        let (x, y) = p.split_once(',')?;
        Some((x.parse().ok()?, y.parse().ok()?))
    };
    let (x1, y1) = pt(p1)?;
    let (x2, y2) = pt(p2)?;
    Some(((x1 + x2) / 2, (y1 + y2) / 2))
}

/// 端口监听表（`ss -tln` / `netstat -tln` 输出）里是否有监听 `port` 的行。
///
/// 本地地址列的形态随工具与协议族变化（`*:5277`、`[::ffff:127.0.0.1]:5277`、
/// `127.0.0.1:5277`），统一按"空白分隔字段以 `:<port>` 结尾"匹配。
pub fn is_listening(text: &str, port: u16) -> bool {
    let suffix = format!(":{port}");
    text.lines().any(|line| line.split_whitespace().any(|f| f.ends_with(&suffix)))
}

/// 建链策略：对端如何可达。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkStrategy {
    /// adb 转发（模拟器 / 调试手机）。
    Adb {
        /// 目标设备序列号；`None` = 恰有一台在线设备时自动选取。
        serial: Option<String>,
        /// 本地转发端口（`adb forward tcp:<local_port> tcp:5277`）。
        local_port: u16,
        /// 自动拉起 / 回收设备上的 head unit server。`false` = 只做端口转发，
        /// 不碰 AA 进程（server 由外部管理时用）。
        bringup: bool,
    },
    /// 直连对端（对端已是 TCP 服务端）。
    Connect(SocketAddr),
    /// 本端监听，等手机连入（盒子无线形态）。
    Listen(SocketAddr),
}

/// 指数退避。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    base: Duration,
    max: Duration,
    cur: Duration,
}

impl Backoff {
    pub fn new(base: Duration, max: Duration) -> Self {
        Self { base, max, cur: base }
    }

    /// 会话建立成功后复位。
    pub fn reset(&mut self) {
        self.cur = self.base;
    }

    /// 取当前等待时长，并把下一次翻倍（封顶 `max`）。
    pub fn next(&mut self) -> Duration {
        let wait = self.cur;
        self.cur = std::cmp::min(self.cur.saturating_mul(2), self.max);
        wait
    }
}

/// 建链统计。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LinkStats {
    /// `acquire` 调用次数。
    pub attempts: usize,
    /// 握手成功的会话数。
    pub sessions: usize,
    /// 回收对端 head unit server 的次数（force-stop + 重启）。
    pub recycles: usize,
    /// 拉起 head unit server 的次数。
    pub bringups: usize,
}

/// 链路 supervisor：建链策略 + 自愈阶梯 + 退避。
pub struct LinkSupervisor<A: Adb = CliAdb> {
    strategy: LinkStrategy,
    adb: A,
    /// Listen 形态的监听套接字（跨会话保持）。
    listener: Option<TcpListener>,
    /// 下次 acquire 前须回收对端（协议级失败的后果）。
    recycle_pending: bool,
    backoff: Backoff,
    /// 建链统计。
    pub stats: LinkStats,
}

impl LinkSupervisor<CliAdb> {
    pub fn new(strategy: LinkStrategy) -> Self {
        Self::with_adb(strategy, CliAdb::new())
    }
}

impl<A: Adb> LinkSupervisor<A> {
    /// 用自定义 adb 实现构造（测试注入）。
    pub fn with_adb(strategy: LinkStrategy, adb: A) -> Self {
        Self {
            strategy,
            adb,
            listener: None,
            recycle_pending: false,
            backoff: Backoff::new(Duration::from_secs(1), Duration::from_secs(15)),
            stats: LinkStats::default(),
        }
    }

    pub fn strategy(&self) -> &LinkStrategy {
        &self.strategy
    }

    /// 设置退避曲线（首次等待 / 上限）。
    pub fn set_backoff(&mut self, base: Duration, max: Duration) {
        self.backoff = Backoff::new(base, max);
    }

    /// adb 形态且开启自动拉起时返回 `(serial, local_port)`。
    fn managed_adb(&self) -> Option<(&Option<String>, u16)> {
        match &self.strategy {
            LinkStrategy::Adb { serial, local_port, bringup: true } => Some((serial, *local_port)),
            _ => None,
        }
    }

    /// 建立一条会话（含 bring-up、首连授权与一次"回收后重试"）。
    ///
    /// `timeout` 是握手阶段的 IO 超时；Listen 形态下也是单次等待手机连入的
    /// 时限（超时返回 [`LinkError::NoPeer`]——调用方继续调用即可）。
    pub fn acquire(&mut self, timeout: Duration) -> Result<AaHostSession, LinkError> {
        self.stats.attempts += 1;
        let mut recycled = false;
        let mut onboarded = false;
        loop {
            if self.recycle_pending {
                self.recycle()?;
                self.recycle_pending = false;
            }
            self.bringup()?;
            match self.open(timeout) {
                Ok(session) => {
                    // 首连授权页出现在手机上时点掉它，并重开一次投影
                    // （授权前启动的那个投影生命周期不干净——见 onboard）
                    if !onboarded && self.managed_adb().is_some() {
                        let want = self.managed_adb().map(|(s, _)| s.clone()).flatten();
                        let serial = self.device(want.as_deref())?;
                        if self.onboard(&serial)? {
                            onboarded = true;
                            drop(session);
                            self.recycle_pending = true;
                            continue;
                        }
                    }
                    self.backoff.reset();
                    self.stats.sessions += 1;
                    return Ok(session);
                }
                Err(e) if !recycled && self.managed_adb().is_some() => {
                    eprintln!("[link] 建链失败（{e}）——回收 head unit server 后重试一次");
                    recycled = true;
                    self.recycle_pending = true;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// 会话结束后的处置：决定下次建链前是否回收对端，并返回建议的等待时长
    /// （`Duration::ZERO` = 计划内收尾，无须等待）。
    pub fn release(&mut self, end: SessionEnd) -> Duration {
        // 计划内的收尾（到时限 / 本端为换声明而重建）：对端没有问题，不等待、不回收
        if matches!(end, SessionEnd::Deadline | SessionEnd::Reconfigure) {
            return Duration::ZERO;
        }
        let wait = self.backoff.next();
        if self.managed_adb().is_some()
            && matches!(end, SessionEnd::Stalled | SessionEnd::Failed)
        {
            // 协议级失败：对端的单连接槽大概率已楔死，下次建链前回收
            self.recycle_pending = true;
        }
        wait
    }

    /// 首连授权（onboarding）：新"车机"第一次连接时，手机弹出 AA 的欢迎 /
    /// 授权页（`PreflightPhoneWelcomeActivity`），不点 Continue 投影就卡在
    /// 加载。adb 形态把这一下自动化：页面在前台就用 uiautomator 定位
    /// `continue_button` 并点击。返回是否点了。
    ///
    /// 授权按车机身份各自保存一次（换身份会再弹）；点完须重开投影——
    /// 授权前启动的那个投影里，导航 App 到宿主的内部绑定是坏的
    /// （实测 `Could not retrieve host while dispatching call updateTrip`）。
    fn onboard(&self, serial: &str) -> Result<bool, LinkError> {
        const WELCOME: &str = "PreflightPhoneWelcomeActivity";
        std::thread::sleep(Duration::from_millis(1500));
        let top = self.adb.shell(serial, "dumpsys activity activities | grep -m1 topResumedActivity")?;
        if !top.contains(WELCOME) {
            return Ok(false);
        }
        eprintln!("[link] 手机上是 Android Auto 首连授权页——自动点 Continue");
        let dump = "/sdcard/aacourier-ui.xml";
        self.adb.shell(serial, &format!("uiautomator dump {dump}"))?;
        let xml = self.adb.shell(serial, &format!("cat {dump}"))?;
        let Some((x, y)) = continue_button_center(&xml) else {
            eprintln!("[link] 授权页里没找到 continue_button——留给手动处理");
            return Ok(false);
        };
        self.adb.shell(serial, &format!("input tap {x} {y}"))?;
        eprintln!("[link] 已点击 Continue（{x}, {y}）——授权后重开投影");
        // 等手机把授权落盘再回收（回收会 force-stop AA；授权本身跨 force-stop 保存）
        std::thread::sleep(ONBOARD_SETTLE);
        Ok(true)
    }

    /// 给手机连入用的监听地址（仅 Listen 形态；bring-up 之前为 None）。
    pub fn listen_addr(&self) -> Option<SocketAddr> {
        self.listener.as_ref().and_then(|l| l.local_addr().ok())
    }

    /// 提前执行 bring-up（不建连）。Listen 形态用它先拿到监听地址，再等
    /// 手机连入后调用 [`Self::acquire`]。
    pub fn prepare(&mut self) -> Result<(), LinkError> {
        self.bringup()
    }

    /// 让对端可达：adb 形态拉起 server + 端口转发；Listen 形态绑定监听。
    fn bringup(&mut self) -> Result<(), LinkError> {
        let (serial, local_port, bringup) = match &self.strategy {
            LinkStrategy::Adb { serial, local_port, bringup } => {
                (serial.clone(), *local_port, *bringup)
            }
            LinkStrategy::Connect(_) => return Ok(()),
            LinkStrategy::Listen(addr) => {
                if self.listener.is_none() {
                    let l = TcpListener::bind(addr)?;
                    l.set_nonblocking(true)?;
                    eprintln!("[link] 监听 {addr}（等待手机连入）");
                    self.listener = Some(l);
                }
                return Ok(());
            }
        };
        let serial = self.device(serial.as_deref())?;
        if bringup {
            self.ensure_server(&serial)?;
        }
        self.adb.forward(&serial, local_port, HU_PORT)
    }

    /// 连接 + 握手。
    fn open(&mut self, timeout: Duration) -> Result<AaHostSession, LinkError> {
        let stream = match &self.strategy {
            LinkStrategy::Adb { local_port, .. } => {
                TcpStream::connect(("127.0.0.1", *local_port))?
            }
            LinkStrategy::Connect(addr) => TcpStream::connect(addr)?,
            LinkStrategy::Listen(_) => self.accept(timeout)?,
        };
        AaHostSession::from_stream(stream, timeout).map_err(LinkError::Session)
    }

    /// 等手机连入（整体时限 `timeout`）。
    fn accept(&self, timeout: Duration) -> Result<TcpStream, LinkError> {
        let listener = self.listener.as_ref().expect("bringup 已绑定");
        let deadline = Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok((stream, peer)) => {
                    stream.set_nonblocking(false)?;
                    eprintln!("[link] 手机连入：{peer}");
                    return Ok(stream);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() > deadline {
                        return Err(LinkError::NoPeer(timeout.as_secs()));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// 选取目标设备（`want` = 指定序列号；None = 恰有一台在线设备时自动选取）
    /// 并等它启动完成。
    fn device(&self, want: Option<&str>) -> Result<String, LinkError> {
        let devices = self.adb.devices()?;
        let online: Vec<String> = devices
            .iter()
            .filter(|(_, state)| state == "device")
            .map(|(serial, _)| serial.clone())
            .collect();
        let serial = match want {
            Some(s) => {
                if !online.iter().any(|o| o == s) {
                    return Err(LinkError::Adb(format!("设备 {s} 不在线（在线：{online:?}）")));
                }
                s.to_string()
            }
            None => match online.as_slice() {
                [only] => only.clone(),
                [] => return Err(LinkError::NoDevice),
                many => {
                    return Err(LinkError::Adb(format!(
                        "多台设备在线（{many:?}），须指定 serial"
                    )))
                }
            },
        };
        self.wait_boot(&serial)?;
        Ok(serial)
    }

    fn wait_boot(&self, serial: &str) -> Result<(), LinkError> {
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let out = self.adb.shell(serial, "getprop sys.boot_completed")?;
            if out.trim() == "1" {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(LinkError::Adb(format!("设备 {serial} 在 180s 内未完成启动")));
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    /// 确保 head unit server 在监听：已在听则不动；否则直启，被拒（非 root
    /// adbd）时 `adb root` 后重试。
    fn ensure_server(&mut self, serial: &str) -> Result<(), LinkError> {
        if self.server_listening(serial)? {
            return Ok(());
        }
        self.stats.bringups += 1;
        match self.start_server(serial) {
            Ok(()) => Ok(()),
            Err(first) => {
                eprintln!("[link] head unit server 直启未成（{first}）——adb root 后重试");
                self.adb.root()?;
                self.adb.wait_for_device(serial)?;
                self.start_server(serial)
            }
        }
    }

    fn server_listening(&self, serial: &str) -> Result<bool, LinkError> {
        let out = self
            .adb
            .shell(serial, "ss -tln 2>/dev/null || netstat -tln 2>/dev/null")?;
        Ok(is_listening(&out, HU_PORT))
    }

    /// 直启 head unit server 并等它开始监听。
    ///
    /// 判定看效果（端口是否监听）而非命令输出；但 `am` 明确报错时立即失败——
    /// 非 root 的 adbd 启动非导出组件会被拒，不必空等轮询窗口。
    fn start_server(&self, serial: &str) -> Result<(), LinkError> {
        let out = self
            .adb
            .shell(serial, &format!("am start-foreground-service -n {HU_SERVICE}"))?;
        if let Some(err) = out.lines().find(|l| l.trim_start().starts_with("Error")) {
            return Err(LinkError::Adb(err.trim().to_string()));
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.server_listening(serial)? {
                eprintln!("[link] head unit server 已在监听 {HU_PORT}");
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(LinkError::Adb(format!(
                    "head unit server 未监听 {HU_PORT}（am 输出：{}）",
                    out.trim()
                )));
            }
            std::thread::sleep(Duration::from_millis(300));
        }
    }

    /// 回收 head unit server：force-stop AA → 重新拉起（楔死的单连接槽只有
    /// 进程重启才释放）。
    fn recycle(&mut self) -> Result<(), LinkError> {
        let (serial, local_port) = match self.managed_adb() {
            Some((serial, port)) => (serial.clone(), port),
            None => return Ok(()),
        };
        self.stats.recycles += 1;
        let serial = match serial {
            Some(s) => s,
            None => self.device(None)?,
        };
        eprintln!("[link] 回收 head unit server（force-stop + 重启）");
        self.adb
            .shell(&serial, &format!("am force-stop {GEARHEAD}"))?;
        std::thread::sleep(Duration::from_millis(1500));
        self.start_server(&serial)?;
        self.adb.forward(&serial, local_port, HU_PORT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实抓向量：userdebug 模拟器 `adb devices`。
    #[test]
    fn parses_adb_devices_output() {
        let text = "List of devices attached\nemulator-5554\tdevice\n";
        assert_eq!(parse_devices(text), vec![("emulator-5554".to_string(), "device".to_string())]);
    }

    /// 非 device 态（offline / unauthorized）不算在线。
    #[test]
    fn devices_output_keeps_state_for_filtering() {
        let text = "List of devices attached\nemu\toffline\npixel\tdevice\n";
        let d = parse_devices(text);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].1, "offline");
        assert_eq!(d[1].1, "device");
    }

    /// 实抓向量：模拟器 AA 17.8 的 head unit server 监听 `*:5277`，
    /// 以及 IPv4 映射地址形态（同一台设备上其它监听项）。
    #[test]
    fn detects_listening_port_across_address_forms() {
        let out = "State       Recv-Q Send-Q Local Address:Port               Peer Address:Port              \n\
                   Cannot open netlink socket: Permission denied\n\
                   LISTEN      0      0       [::ffff:127.0.0.1]:40147                    *:*                  \n\
                   LISTEN      0      50           *:5277                     *:*                  \n";
        assert!(is_listening(out, 5277));
        assert!(is_listening(out, 40147));
        assert!(!is_listening(out, 5277 + 1));
        assert!(!is_listening(out, 527));
    }

    /// 端口是前缀时不误判（`:52770` 不含 `:5277` 监听）。
    #[test]
    fn listening_check_is_not_prefix_match() {
        let out = "LISTEN 0 128 *:52770 *:*\n";
        assert!(!is_listening(out, 5277));
    }

    /// 实抓向量：AA 17.8 首连授权页的 uiautomator 导出（2026-12-13，模拟器
    /// 1080x2400）——Continue 按钮中心 (865, 2190)。
    #[test]
    fn finds_continue_button_in_consent_dialog_dump() {
        let xml = "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n<hierarchy rotation=\"0\">\n  <node index=\"0\" text=\"\" resource-id=\"com.google.android.projection.gearhead:id/exit_button\" class=\"android.widget.Button\" bounds=\"[786,926][1017,1052]\" />\n  <node index=\"2\" text=\"Continue\" resource-id=\"com.google.android.projection.gearhead:id/continue_button\" class=\"android.widget.Button\" clickable=\"true\" bounds=\"[714,2127][1017,2253]\" />\n</hierarchy>\n";
        assert_eq!(continue_button_center(xml), Some((865, 2190)));
        assert_eq!(continue_button_center("<node bounds=\"[0,0][1,1]\" />"), None, "没有该按钮");
        assert_eq!(continue_button_center(""), None);
    }

    #[test]
    fn backoff_doubles_then_caps_and_resets() {
        let mut b = Backoff::new(Duration::from_secs(1), Duration::from_secs(5));
        assert_eq!(b.next(), Duration::from_secs(1));
        assert_eq!(b.next(), Duration::from_secs(2));
        assert_eq!(b.next(), Duration::from_secs(4));
        assert_eq!(b.next(), Duration::from_secs(5));
        assert_eq!(b.next(), Duration::from_secs(5));
        b.reset();
        assert_eq!(b.next(), Duration::from_secs(1));
    }

    /// release 的处置表：计划内收尾不等待不回收；对端关闭只退避；协议级
    /// 失败（adb 受管形态）额外挂起回收。
    #[test]
    fn release_policy_by_end_reason() {
        use crate::session::SessionEnd;
        let mut sup: LinkSupervisor<crate::link::CliAdb> = LinkSupervisor::new(LinkStrategy::Connect(
            "127.0.0.1:1".parse().unwrap(),
        ));
        assert_eq!(sup.release(SessionEnd::Deadline), Duration::ZERO);
        assert!(!sup.recycle_pending);
        assert_eq!(sup.release(SessionEnd::PeerClosed), Duration::from_secs(1));
        assert!(!sup.recycle_pending);
        assert_eq!(sup.release(SessionEnd::Stalled), Duration::from_secs(2));
        assert!(!sup.recycle_pending, "非 adb 受管形态无从回收");

        let mut sup = LinkSupervisor::new(LinkStrategy::Adb {
            serial: None,
            local_port: 5278,
            bringup: true,
        });
        assert_eq!(sup.release(SessionEnd::PeerClosed), Duration::from_secs(1));
        assert!(!sup.recycle_pending, "TCP 层断开直接重连即可");
        assert_eq!(sup.release(SessionEnd::Failed), Duration::from_secs(2));
        assert!(sup.recycle_pending, "协议级失败 → 下次建链前回收");
    }
}
