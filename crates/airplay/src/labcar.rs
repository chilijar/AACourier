//! # labcar —— 实验室 AirPlay 车机（rx 侧 / 配件角色模拟）
//!
//! 以 catplay 的 `AirPlayReceiver` + `RtspReceiver` + `TcpHelper` 在回环 TCP 上起一个
//! 全真实现的“车机”：接受手机角色的 RTSP 连接，走完初始 SETUP → `/info` → 事件/
//! keep-alive 通道建立。与 testcar（iAP2 层假车机）分工不同：testcar 骑在裸 TCP 上
//! 模拟链路协议；labcar 是 AirPlay/RTSP 层的同类物，基座是 catplay 的 rx 全真栈。
//!
//! **观测**：`LabSink` 把各阶段回调写入共享的 [`CarReport`]，测试/ demo 据此断言
//! 握手真正走到了哪一步。
//!
//! **身份**：[`CarIdentity`] 注入 `/info` 应答，客户端读到它即证明内容端到端流动。
//!
//! **W4 挂钩**：`AirPlayReceiverSink::open_iap2`（catplay rx 的 `wireless` 标志硬编码
//! 为 true，CarPlay profile 下每次初始 SETUP 都会触发）。W3 先记录探测；W4 在这里
//! 返回挂了 `CourierSession` 的 `CsmSessionBox`，RGI 信件即上 AirPlay 隧道。
//!
//! **协议事实（读码实证）**：catplay rx 的 `ALLOW_PAIR_SETUP_DOWNGRADE = true`——
//! 接收端默认接受明文 SETUP（`et=NONE`，告警“媒体流加密已禁用”）。真实现代车机
//! （v280+ 世代，即无线 CarPlay）在 SETUP 前拒绝未配对请求（catplay 里是那个 const
//! 开关的位置）。因此 labcar 提供三种模式：
//! - [`LabMode::Lenient`]：接受明文（catplay 自测试同款），验证会话管道；
//! - [`LabMode::EnforcePairing`]：sink 级拒绝未配对（模拟 category-3 车机的可观测
//!   行为；注意 catplay rx 在 initial-setup 失败后不释放会话锁，同连接重试可能撞
//!   “session already active”——真实车机在锁前拒绝，无此问题）；
//! - [`LabMode::PrePaired`]：预置双侧 HomeKit 配对记录，走 `/pair-verify` 快路径
//!   （Ed25519 挑战 + 共享密钥），验证加密会话段。

use std::{
    net::{Ipv4Addr, SocketAddr, SocketAddrV4},
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use catplay_carplay::{
    carplay_rx::{
        AirPlayReceiverProfile, AirPlayReceiverSink,
        sink::{AirPlayReceiver, AirPlayServerShared},
    },
    audio::{AudioPlayer, AudioPlayerBox, AudioPlayerEvent, AudioStreamBasicDescription, RingConsumer, RingSegment},
    msg::{AudioFormat, AudioType, Command, CommandChangeMapZoomLevel, CommandRequestSiri, CommandSetNightMode, ControllerFeature, Display, HidDevice, InfoMessageResponse, SiriAction, StreamType},
    rtsp_frame::{HttpStatus, RtspError, RtspResult},
    rtsp_session::{RtspReceiver, RtspReceiverCallback, RtspReceiverEvent, RtspReceiverEventResult},
};
use catplay_hap::HomekitStorageRef;
use catplay_iap2_client::CsmSessionBox;
use catplay_tokio::TcpHelper;
use catplay_util::{AsyncShutdown, EventReconciler, EventSink, EventSleeper, EventToken};
use macaddr::MacAddr6;

use crate::tunnel::{CarCsmSession, CarTunnelMode, CarTunnelReport};

/// 车机侧观测报告（LabSink 的阶段回调写入，测试断言用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarReport {
    /// sink.init 已被调用（会话拿到 handle）。
    pub inited: bool,
    /// 初始 SETUP 阶段到达（on_initial_setup 回调）。
    pub initial_setup: usize,
    /// 初始 SETUP 被本 labcar 拒绝的次数（EnforcePairing 模式）。
    pub setup_rejected: usize,
    /// RTSP 已通过 /pair-verify 切换至加密传输。
    pub verified: bool,
    /// 手机在初始 SETUP 里提供的控制器特征（negotiate_features 的 offered）。
    pub offered_features: Vec<String>,
    /// 已收到手机 `/info` 查询并组装应答（on_info 回调）。
    pub info_served: bool,
    /// RECORD 已到达（会话正式开始）。
    pub recorded: bool,
    /// 车机收到主屏归属于手机的 modesChanged 次数。
    pub controller_screen_updates: usize,
    /// 测试车机按配置拒绝 modesChanged 的次数。
    pub modes_rejected: usize,
    /// 手机请求建立屏幕流的次数（W3 记录探测；Phase 2 起真实收流）。
    pub screen_opened: usize,
    /// 屏幕流统计（Phase 2：LabScreenSink 写入，测试断言用）。
    pub screen: ScreenStats,
    /// 音频流统计（Phase 2：LabAudioPlayer 写入，测试断言用）。
    pub audio: AudioStats,
    /// 手机请求建立 iAP2 隧道（W4 挂钩点；rx 的 wireless=true 下每次初始 SETUP 触发）。
    pub iap2_opened: bool,
    /// 手机请求建立第二路屏幕流（仪表显示屏）的次数；未声明仪表屏的车机恒为 0。
    pub alt_screen_opened: usize,
    /// 手机建立第二路屏幕流时指明的显示 uuid。
    pub alt_screen_uuid: Option<String>,
    /// 第二路屏幕流的统计（与 `screen` 同一套计数，分开设）。
    pub alt_screen: ScreenStats,
}

/// 车机侧屏幕流观测（LabScreenSink 逐帧写入，测试断言用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScreenStats {
    /// 收到的编码器配置次数（push_avcc_config）。
    pub configs: usize,
    /// SPS/PPS 字节数（最近一次配置）。
    pub config_size: Option<usize>,
    /// 配置声明的宽高（最近一次）。
    pub config_wh: Option<(u32, u32)>,
    /// 实际从屏幕配置解出的 hvcC 标志。
    pub hevc: bool,
    /// 收到的帧数。
    pub frames: usize,
    /// 其中关键帧数。
    pub keyframes: usize,
    /// 帧数据总字节数。
    pub bytes: usize,
    /// 结构违规数（配置/帧不以 Annex-B 起始码开头）。
    pub annexb_errors: usize,
}

/// 车机侧音频流观测（LabAudioPlayer 写入，测试断言用）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioStats {
    /// open_audio 次数（媒体/导航流各计一次）。
    pub opens: usize,
    /// 每次 SETUP 实际收到的流类型和线上编码。
    pub formats: Vec<(StreamType, AudioFormat)>,
    /// 时间线锚定事件（首个 UDP 包到达）。
    pub anchors: usize,
    /// Start/Pause/Stop 生命周期事件数。
    pub starts: usize,
    pub stops: usize,
    /// 到达样本数（仅实际 PCM，i16）。
    pub samples: usize,
    /// 到达字节数（样本 × 2）。
    pub bytes: usize,
    /// 主音频流实际解码的 PCM 绝对峰值（静音为零）。
    pub main_peak: u16,
    /// 辅助音频流实际解码的 PCM 绝对峰值（静音为零）。
    pub alt_peak: u16,
    /// 主音频归属变化，true 表示手机角色使用。
    pub controller_updates: Vec<bool>,
    /// 最近一次打开的流（MainAudio/AltAudio）。
    pub last_stream: Option<String>,
}

/// 车机身份（注入 `/info` 应答，用于端到端内容断言）。
#[derive(Debug, Clone, PartialEq)]
pub struct CarIdentity {
    /// 替换实验室车机的音频能力声明，用于重放实车协商。
    pub audio_formats: Option<Vec<catplay_carplay::msg::AudioFormatStruct>>,
    /// 对 modesChanged 返回 409，验证控制请求被拒绝时会话继续。
    pub reject_modes: bool,
    pub manufacturer: String,
    pub model: String,
    /// 指定实验室车机主屏的像素尺寸，默认沿用 catplay 的声明。
    pub main_size: Option<(u32, u32)>,
    /// 主屏单视区，只有对端提出 ViewAreas 才回传。
    pub main_view: Option<(i32, i32)>,
    /// 在初始 SETUP 中接受手机提出的 HEVC 能力。
    pub hevc: bool,
    /// 驾驶员侧与日夜初值，随 `/info` 声明。
    pub right_hand_drive: bool,
    pub night_mode: bool,
}

impl Default for CarIdentity {
    fn default() -> Self {
        Self { audio_formats: None, reject_modes: false, manufacturer: "AACourier".into(), model: "labcar-1".into(), main_size: None, main_view: None, hevc: false, right_hand_drive: false, night_mode: false }
    }
}

/// labcar 的第二路屏幕（仪表显示屏）：`/info` 里多声明一块屏，并在手机提出
/// `altScreen` 时启用它。手机角色据此可以建立 stream 111。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabAltDisplay {
    pub uuid: String,
    pub width: u32,
    pub height: u32,
}

impl Default for LabAltDisplay {
    fn default() -> Self {
        // 与 AA 侧声明的仪表显示屏同尺寸（800x480），仪表画面原样转发、不必缩放
        Self { uuid: "labcar-cluster".into(), width: 800, height: 480 }
    }
}

/// labcar 行为模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LabMode {
    /// 接受明文 SETUP（catplay 自测试同款）。
    #[default]
    Lenient,
    /// 拒绝未配对的初始 SETUP（sink 级模拟 category-3 车机）。
    ///
    /// 判据是共享 HomeKit 存储的 `paired_ids()`——只有 `/pair-setup` 真正落库后才
    /// 放行，比“拒绝第一次”更诚实：没配对成就是进不来。
    EnforcePairing,
    /// 预置配对记录（由调用方提前交叉注册双方身份）。
    PrePaired,
}

/// labcar 启动错误。
#[derive(Debug, thiserror::Error)]
pub enum LabCarError {
    #[error("bind/accept: {0}")]
    Io(#[from] std::io::Error),
    #[error("session: {0}")]
    Session(#[from] RtspError),
}

/// 实验室 AirPlay 车机句柄。
///
/// 须在 tokio 运行时上下文内创建（内部 spawn accept 任务）；持有它即持有监听任务，
/// drop 即清理。[`AsyncShutdown`] 提供显式收尾。
pub struct LabCar {
    helper: TcpHelper<RtspReceiver<LabReceiver>>,
    report: Arc<Mutex<CarReport>>,
    homekit: HomekitStorageRef,
    addr: SocketAddr,
    /// W4：车侧 iAP2 隧道会话的观测报告（open_iap2 建立后填充）。
    tunnel_report: Arc<Mutex<CarTunnelReport>>,
    /// Phase 2：反向输入注入把手（LabSink::init 存入 receiver handle——
    /// send_touch/send_key 经事件通道发 HID 报文给手机）。
    input_handle: Arc<Mutex<Option<catplay_carplay::carplay_rx::AirPlayReceiverHandleRef>>>,
}

/// labcar 的 HID 输入设备（/info 声明与 send_hid_report 引用同一 uuid）。
fn lab_input_device() -> HidDevice {
    HidDevice {
        name: "labcar-touch".into(),
        uuid: "1".into(),
        ..Default::default()
    }
}

impl LabCar {
    /// 默认模式 + 全新内存 HomeKit 存储（车侧隧道为单封信模式）。
    pub fn spawn(mode: LabMode) -> Result<Self, LabCarError> {
        Self::spawn_with(mode, catplay_hap::HomekitStorageFile::memory(), CarIdentity::default())
    }

    /// 指定模式与 HomeKit 存储（车侧隧道为单封信模式）。
    ///
    /// `PrePaired` 模式的存储由调用方提前交叉注册（见测试 `pair_verify_session`）。
    pub fn spawn_with(
        mode: LabMode,
        homekit: HomekitStorageRef,
        identity: CarIdentity,
    ) -> Result<Self, LabCarError> {
        Self::spawn_full(mode, homekit, identity, CarTunnelMode::SingleLetter)
    }

    /// 全参数构造（隧道模式可指定 1b 序列形态）。
    pub fn spawn_full(
        mode: LabMode,
        homekit: HomekitStorageRef,
        identity: CarIdentity,
        tunnel_mode: CarTunnelMode,
    ) -> Result<Self, LabCarError> {
        Self::spawn_inner(mode, homekit, identity, tunnel_mode, None)
    }

    /// 与 [`Self::spawn_full`] 相同，另外声明一块第二路屏幕（仪表显示屏）。
    pub fn spawn_full_with_alt(
        mode: LabMode,
        homekit: HomekitStorageRef,
        identity: CarIdentity,
        tunnel_mode: CarTunnelMode,
        alt: LabAltDisplay,
    ) -> Result<Self, LabCarError> {
        Self::spawn_inner(mode, homekit, identity, tunnel_mode, Some(alt))
    }

    fn spawn_inner(
        mode: LabMode,
        homekit: HomekitStorageRef,
        identity: CarIdentity,
        tunnel_mode: CarTunnelMode,
        alt: Option<LabAltDisplay>,
    ) -> Result<Self, LabCarError> {
        let report = Arc::new(Mutex::new(CarReport::default()));
        let tunnel_report = Arc::new(Mutex::new(CarTunnelReport::default()));
        let input_handle: Arc<Mutex<Option<catplay_carplay::carplay_rx::AirPlayReceiverHandleRef>>> =
            Arc::new(Mutex::new(None));
        let reject_modes = identity.reject_modes;
        let sink = LabSink {
            report: report.clone(),
            identity,
            mode,
            homekit: homekit.clone(),
            tunnel_report: tunnel_report.clone(),
            tunnel_mode,
            input_handle: input_handle.clone(),
            alt,
        };
        let shared = AirPlayServerShared::new();
        let receiver = AirPlayReceiver::new(
            "lo",
            MacAddr6::default(),
            homekit.clone(),
            None,
            shared,
            Box::new(sink),
            AirPlayReceiverProfile::CarPlay,
        );
        let session = RtspReceiver::new(LabReceiver { receiver, mode, reject_modes, report: report.clone() });
        // 绑址可配（LABCAR_BIND=0.0.0.0——模拟器/真机跨网段直连形态：
        // 事件通道是车机监听的独立端口，adb reverse 只映主端口会拒连）。
        // 支持 "IP" 或 "IP:PORT"（默认随机；7000 = AirPlay 标准——盒子/真机
        // 手动连形态需要固定端口）
        let bind_spec = std::env::var("LABCAR_BIND").unwrap_or_default();
        let (ip_s, port_s) = match bind_spec.rsplit_once(':') {
            Some((ip, port)) => (ip.to_string(), port.parse::<u16>().unwrap_or(0)),
            None => (bind_spec.clone(), 0),
        };
        let bind_ip: Ipv4Addr = ip_s
            .parse()
            .ok()
            .unwrap_or(Ipv4Addr::new(127, 0, 0, 1));
        let (helper, addr) = TcpHelper::accept_timeout(
            SocketAddrV4::new(bind_ip, port_s),
            Duration::ZERO, // ZERO = 永久等待，后台异步 accept
            session,
        )?;
        Ok(Self { helper, report, homekit, addr, tunnel_report, input_handle })
    }

    /// 监听地址（传给客户端 connect）。
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 车机侧观测报告快照。
    pub fn report(&self) -> CarReport {
        self.report.lock().unwrap().clone()
    }

    /// W4：车侧 iAP2 隧道观测报告快照（识别/认证/订阅/信件语义校验）。
    pub fn tunnel_report(&self) -> CarTunnelReport {
        self.tunnel_report.lock().unwrap().clone()
    }

    /// Phase 2：反向输入注入器（把手快照的轻量克隆——demo/测试从任意线程注入）。
    pub fn input_injector(&self) -> LabInputInjector {
        LabInputInjector { handle: self.input_handle.clone() }
    }

    /// 车机 HomeKit 存储（配对断言/预配对用）。
    pub fn homekit(&self) -> &HomekitStorageRef {
        &self.homekit
    }
}

/// labcar 反向输入注入器（Phase 2：模拟车机触摸/dpad——经 AirPlay HID
/// 全链路回程到手机泵）。
#[derive(Clone)]
pub struct LabInputInjector {
    handle: Arc<Mutex<Option<catplay_carplay::carplay_rx::AirPlayReceiverHandleRef>>>,
}

impl LabInputInjector {
    /// 模拟车机用户选择投影界面（requestUI）。
    pub fn request_ui(&self) {
        self.request_ui_url("");
    }

    /// 模拟车机请求打开特定 CarPlay 应用。
    pub fn request_ui_url(&self, url: &str) {
        if let Some(handle) = self.handle.lock().unwrap().as_ref() {
            handle.request_ui(url);
        }
    }

    /// 模拟车机的语音键动作（requestSiri）。
    pub fn request_siri(&self, siri_action: SiriAction) {
        if let Some(handle) = self.handle.lock().unwrap().as_ref() {
            handle.send_command_and_forget(Command::RequestSiri(CommandRequestSiri { siri_action }));
        }
    }

    /// Send an instrument-cluster map zoom command as a CarPlay receiver.
    pub fn change_map_zoom_level(&self, uuid: &str, zoom_direction: i64) {
        if let Some(handle) = self.handle.lock().unwrap().as_ref() {
            handle.send_command_and_forget(Command::ChangeMapZoomLevel(CommandChangeMapZoomLevel {
                zoom_direction,
                uuid: uuid.into(),
            }));
        }
    }

    /// Simulate a live day/night update from the car.
    pub fn set_night_mode(&self, night_mode: bool) {
        if let Some(handle) = self.handle.lock().unwrap().as_ref() {
            handle.send_command_and_forget(Command::SetNightMode(CommandSetNightMode { night_mode }));
        }
    }

    /// 模拟触摸（down+up 两报文，5B 绝对坐标形态，800x480 坐标系）。
    /// 会话未建立（init 未到）时静默丢弃。
    pub fn send_touch(&self, x: u16, y: u16) {
        for tip in [0x80u8, 0x00u8] {
            self.send_hid(&[tip, (x & 0xff) as u8, (x >> 8) as u8, (y & 0xff) as u8, (y >> 8) as u8]);
        }
    }

    /// 模拟按键/dpad（press+release 两报文；usage = HID 键盘页用法码）。
    pub fn send_key(&self, usage: u8) {
        self.send_hid(&[usage]);
        self.send_hid(&[0x00]);
    }

    fn send_hid(&self, report: &[u8]) {
        let guard = self.handle.lock().unwrap();
        if let Some(handle) = guard.as_ref() {
            let device = lab_input_device();
            let _ = handle.send_hid_report(std::time::Instant::now(), &device, report);
        }
    }
}

impl AsyncShutdown for LabCar {
    async fn shutdown(&mut self) {
        self.helper.shutdown().await;
    }
}

// 在 catplay 获取初始 SETUP 锁之前拒绝明文，否则升级后第二个 SETUP 会撞锁。
// 预置密钥本身不是本次会话执行过 pair-verify 的证据。
struct LabReceiver {
    reject_modes: bool,
    receiver: AirPlayReceiver,
    mode: LabMode,
    report: Arc<Mutex<CarReport>>,
}

impl RtspReceiverCallback for LabReceiver {}

#[async_trait]
impl EventSink<RtspReceiverEvent<'_>, RtspReceiverEventResult> for LabReceiver {
    async fn on_event<'a>(&mut self, event: RtspReceiverEvent<'a>) -> RtspReceiverEventResult {
        if self.mode == LabMode::PrePaired {
            if let RtspReceiverEvent::Request { request, .. } = &event {
                if self.receiver.pairing.shared_secret().is_none() && request.url != "/pair-verify" {
                    self.report.lock().unwrap().setup_rejected += 1;
                    return RtspReceiverEventResult::new(Err(RtspError::Code(HttpStatus::Forbidden)));
                }
            }
        }
        if self.reject_modes {
            if let RtspReceiverEvent::Request { request, .. } = &event {
                if request.url == "/command" {
                    if let Ok(Command::ModesChanged(_)) = Command::deserialize(request.payload.as_ref()) {
                        self.report.lock().unwrap().modes_rejected += 1;
                        return RtspReceiverEventResult::new(Err(RtspError::Code(HttpStatus::Conflict)));
                    }
                }
            }
        }
        let result = self.receiver.on_event(event).await;
        if result.encrypt_after_response.is_some() {
            self.report.lock().unwrap().verified = true;
        }
        result
    }
}

impl EventSleeper for LabReceiver {
    async fn sleep(&mut self) -> Option<EventToken> {
        self.receiver.sleep().await
    }
}

impl EventReconciler for LabReceiver {
    type Error = RtspError;
    async fn reconcile(&mut self) -> RtspResult<()> {
        self.receiver.reconcile().await
    }
}

impl AsyncShutdown for LabReceiver {
    async fn shutdown(&mut self) {
        self.receiver.shutdown().await;
    }
}

/// LabSink：catplay `AirPlayReceiverSink` 的观测实现。
struct LabSink {
    report: Arc<Mutex<CarReport>>,
    identity: CarIdentity,
    mode: LabMode,
    homekit: HomekitStorageRef,
    /// W4：车侧隧道报告（open_iap2 时接入会话）。
    tunnel_report: Arc<Mutex<CarTunnelReport>>,
    /// 车侧隧道信件接受模式（1a 单封信 / 1b 序列）。
    tunnel_mode: CarTunnelMode,
    /// Phase 2：反向输入把手存档（init 时 receiver 传入）。
    input_handle: Arc<Mutex<Option<catplay_carplay::carplay_rx::AirPlayReceiverHandleRef>>>,
    /// 声明的第二路屏幕（仪表显示屏）；`None` = 这台车机没有仪表屏。
    alt: Option<LabAltDisplay>,
}

impl LabSink {
    fn paired(&self) -> bool {
        !self.homekit.paired_ids().is_empty()
    }
}

#[async_trait]
impl AirPlayReceiverSink for LabSink {
    fn init(&mut self, session: catplay_carplay::carplay_rx::AirPlayReceiverHandleRef) -> RtspResult<()> {
        self.report.lock().unwrap().inited = true;
        // Phase 2：存把手——LabCar::send_touch/send_key 经此发 HID 报文
        self.input_handle.lock().unwrap().replace(session);
        Ok(())
    }

    async fn on_initial_setup(&mut self) -> RtspResult<()> {
        {
            let mut r = self.report.lock().unwrap();
            r.initial_setup += 1;
        }
        if self.mode == LabMode::EnforcePairing && !self.paired() {
            self.report.lock().unwrap().setup_rejected += 1;
            // 403：与真实 category-3 车机对未配对 SETUP 的应答一致
            // （catplay tx 侧据此触发 /pair-setup 升级路径）。
            return Err(RtspError::Code(HttpStatus::Forbidden));
        }
        Ok(())
    }

    async fn negotiate_features(&mut self, offered: &[ControllerFeature]) -> Vec<ControllerFeature> {
        self.report.lock().unwrap().offered_features =
            offered.iter().map(|f| format!("{f:?}")).collect();
        // 只有声明了仪表屏的车机才启用 altScreen——启用了就必须实现 open_alt_screen
        let mut enabled = Vec::new();
        if self.alt.is_some() && offered.contains(&ControllerFeature::AltScreen) {
            enabled.push(ControllerFeature::AltScreen);
        }
        if self.identity.main_view.is_some() && offered.contains(&ControllerFeature::ViewAreas) {
            enabled.push(ControllerFeature::ViewAreas);
        }
        if self.identity.hevc && offered.contains(&ControllerFeature::Hevc) {
            enabled.push(ControllerFeature::Hevc);
        }
        enabled
    }

    async fn on_info(&mut self, info: &mut InfoMessageResponse) {
        info.manufacturer = self.identity.manufacturer.clone();
        info.model = self.identity.model.clone();
        if let Some(formats) = &self.identity.audio_formats { info.audio_formats = formats.clone(); }
        info.right_hand_drive = self.identity.right_hand_drive.into();
        info.night_mode = Some(self.identity.night_mode.into());
        // 手机侧建视频流需要至少一个显示声明（catplay 自测试同款）。
        let mut main = Display::default();
        if let Some((w, h)) = self.identity.main_size {
            main.width_pixels = w;
            main.height_pixels = h;
        }
        if let Some((width_pixels, height_pixels)) = self.identity.main_view {
            if self.report.lock().unwrap().offered_features.iter().any(|f| f == "ViewAreas") {
                main.initial_view_area = Some(0);
                main.view_areas = Some(vec![catplay_carplay::msg::ViewArea {
                    origin_x_pixels: 0, origin_y_pixels: 0, width_pixels, height_pixels,
                    safe_area: None, view_area_status_bar_edge: None,
                }]);
            }
        }
        info.displays.push(main);
        // 第二路屏幕（仪表显示屏）：uuid 不同于主屏，手机据此把它选作 stream 111 的目标
        if let Some(alt) = &self.alt {
            info.displays.push(Display {
                uuid: alt.uuid.clone(),
                uid: Some(alt.uuid.clone()),
                width_pixels: alt.width,
                height_pixels: alt.height,
                width_physical: 150,
                height_physical: 90,
                stream_type: Some(StreamType::AltScreen),
                properties: Some(vec!["Instrument Cluster".into()]),
                ..Default::default()
            });
        }
        // Phase 2：声明 HID 输入设备（触摸/dpad 报文的格式通告——真车同位）
        info.hid_devices.push(lab_input_device());
        self.report.lock().unwrap().info_served = true;
    }

    async fn on_modes(&mut self, modes: &catplay_carplay::modes::AirPlayModeState) {
        let mut r = self.report.lock().unwrap();
        let controller = modes.main_audio.entity() == catplay_carplay::modes::EntityEnum::Controller;
        if r.audio.controller_updates.last() != Some(&controller) {
            r.audio.controller_updates.push(controller);
        }
        if modes.screen.entity() == catplay_carplay::modes::EntityEnum::Controller {
            r.controller_screen_updates += 1;
        }
    }

    async fn on_record(&mut self) -> RtspResult<()> {
        self.report.lock().unwrap().recorded = true;
        Ok(())
    }

    async fn open_screen(&mut self, _latency: Duration) -> RtspResult<catplay_carplay::screen::rx::ScreenReceiverSinkBox> {
        self.report.lock().unwrap().screen_opened += 1;
        // Phase 2：真实收流——观测 sink（配置/帧统计 + Annex-B 结构校验）
        Ok(Box::new(LabScreenSink { report: self.report.clone(), alt: false }))
    }

    async fn open_alt_screen(
        &mut self,
        _latency: Duration,
        uuid: Option<String>,
    ) -> RtspResult<catplay_carplay::screen::rx::ScreenReceiverSinkBox> {
        // 仪表显示屏的第二路屏幕流：统计与主屏分开设
        let mut r = self.report.lock().unwrap();
        r.alt_screen_opened += 1;
        r.alt_screen_uuid = uuid;
        Ok(Box::new(LabScreenSink { report: self.report.clone(), alt: true }))
    }

    async fn open_audio(
        &mut self,
        _latency: Duration,
        stream_type: StreamType,
        _audio_type: AudioType,
        audio_format: AudioFormat,
        _pcm_format: AudioStreamBasicDescription,
        _duplex: bool,
    ) -> RtspResult<AudioPlayerBox<i16>> {
        {
            let mut r = self.report.lock().unwrap();
            r.audio.opens += 1;
            r.audio.formats.push((stream_type, audio_format));
            r.audio.last_stream = Some(format!("{stream_type:?}"));
        }
        // Phase 2：真实收流——观测 player
        Ok(Box::new(LabAudioPlayer { report: self.report.clone(), ring: None, stream_type }))
    }

    async fn open_iap2(&mut self) -> Option<CsmSessionBox> {
        // W4（已接线）：返回车侧 iAP2 会话逻辑（识别声明含 RGI 组件、认证宽放、
        // 0x5200 订阅、信件校验）。catplay receiver 拿到它后在 AirPlay 会话内
        // 建 AsyncClient（server=false 发起链路），iAP2 帧经 IApSendMessage 命令
        // 通道往返——手机侧对端是 tunnel::run_script。
        self.report.lock().unwrap().iap2_opened = true;
        Some(Box::new(CarCsmSession::with_report_and_mode(
            self.tunnel_report.clone(),
            self.tunnel_mode,
        )))
    }
}

impl AsyncShutdown for LabSink {}
impl EventSleeper for LabSink {}
impl EventReconciler for LabSink {
    type Error = RtspError;
}

/// 车机侧屏幕流观测 sink（Phase 2：LabSink::open_screen 返回）。
///
/// catplay ScreenReceiverSession 解密/解包后逐帧回调本 sink——统计 + Annex-B
/// 结构校验（配置与帧都应以起始码开头）。真车对应物是车机的屏幕渲染管线。
struct LabScreenSink {
    report: Arc<Mutex<CarReport>>,
    /// `true` = 第二路屏幕流（仪表显示屏），统计写进 `alt_screen`。
    alt: bool,
}

impl LabScreenSink {
    /// 本路屏幕流的统计。
    fn stats(alt: bool, report: &mut CarReport) -> &mut ScreenStats {
        if alt {
            &mut report.alt_screen
        } else {
            &mut report.screen
        }
    }
}

#[async_trait]
impl catplay_carplay::screen::rx::ScreenReceiverSink for LabScreenSink {
    async fn init(&mut self) -> RtspResult<()> {
        Ok(())
    }

    async fn set_avcc_config(&mut self, config: catplay_carplay::video::AvccConfigExtended) -> RtspResult<()> {
        let mut r = self.report.lock().unwrap();
        let s = Self::stats(self.alt, &mut r);
        s.configs += 1;
        s.config_size = Some(config.avcc.sps_pps.len());
        s.config_wh = Some((config.width, config.height));
        s.hevc = config.hevc;
        if !aahost::video_pipeline::starts_with_start_code(&config.avcc.sps_pps) {
            s.annexb_errors += 1;
        }
        Ok(())
    }

    async fn process_frame(&mut self, frame: catplay_carplay::video::EncodedVideoFrame) -> RtspResult<()> {
        let mut r = self.report.lock().unwrap();
        let s = Self::stats(self.alt, &mut r);
        s.frames += 1;
        s.bytes += frame.data.len();
        if frame.is_keyframe == Some(true) {
            s.keyframes += 1;
        }
        if !aahost::video_pipeline::starts_with_start_code(&frame.data) {
            s.annexb_errors += 1;
        }
        Ok(())
    }
}

impl AsyncShutdown for LabScreenSink {}

/// 车机侧音频流观测 player（Phase 2：`open_audio` 返回）。
///
/// 消费接收环并分流统计真实 PCM，避免把静音、缺口或单路到达当成双流成功。
struct LabAudioPlayer {
    report: Arc<Mutex<CarReport>>,
    ring: Option<RingConsumer<i16>>,
    stream_type: StreamType,
}

impl AudioPlayer for LabAudioPlayer {
    type Sample = i16;

    fn init(&mut self, ring: RingConsumer<i16>, _format: AudioStreamBasicDescription) -> RtspResult<()> {
        self.ring = Some(ring);
        Ok(())
    }

    fn on_event(&mut self, event: AudioPlayerEvent) {
        let mut r = self.report.lock().unwrap();
        match event {
            AudioPlayerEvent::Anchor => r.audio.anchors += 1,
            AudioPlayerEvent::Start => r.audio.starts += 1,
            AudioPlayerEvent::Stop => r.audio.stops += 1,
            AudioPlayerEvent::Pause => {}
            AudioPlayerEvent::AddedDataToRing => {
                if let Some(ring) = self.ring.as_mut() {
                    let available = ring.stat().readable;
                    for segment in ring.iter_segments(available, false) {
                        let RingSegment::Data(pcm) = segment else { continue };
                        r.audio.samples += pcm.len();
                        r.audio.bytes += pcm.len() * 2;
                        let peak = pcm.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0);
                        match self.stream_type {
                            StreamType::MainAudio | StreamType::MainHighAudio => r.audio.main_peak = r.audio.main_peak.max(peak),
                            StreamType::AltAudio => r.audio.alt_peak = r.audio.alt_peak.max(peak),
                            _ => {}
                        }
                    }
                }
            }
        }
    }
}
