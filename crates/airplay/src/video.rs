//! # video — Phase 2：AA 视频流 → CarPlay 屏幕流转发
//!
//! AACourier 的另一半主张：中控屏显示完整 AA 生态。数据通路：
//!
//! ```text
//! aahost（ch2，AA 宿主）                     AirPlay 手机角色
//!   CODEC_CONFIG(0x0001) Annex-B SPS/PPS ──→ VideoEvent::Config
//!   DATA(0x0000) [4B 帧号][Annex-B 一帧] ──→ VideoEvent::Frame
//!                                             │
//!                     setup_screen(latency) ← ┘（RTSP SETUP → 车机 open_screen）
//!                                             │
//!   push_avcc_config(AvccConfigExtended)  ← Config 事件（sps_pps 原样 Annex-B）
//!   push_frame(EncodedVideoFrame)         ← Frame 事件（pts = now + latency）
//!                                             │
//!                                             ▼
//!                        catplay screen_tx（加密/打包内部处理）→ 车机屏幕
//! ```
//!
//! 关键对齐（catplay 源码 + 自测试实证）：
//! - **data 直接吃 Annex-B**——aahost ch2 的原生形态，零转码转发；
//! - **先配置后帧**：`push_frame` 在无 `push_avcc_config` 时返回 `NotConfigured`；
//! - **首帧须关键帧**：`needs_keyframe`（IDR = NAL type 5，见
//!   [`aahost::video_pipeline::is_keyframe_annexb`]）；
//! - **pts 是绝对 Instant**（"already adjusted by media clock"）——AA 帧号 →
//!   时钟对齐是后续精修项，v1 用到达时刻 + latency。
//!
//! 两种承载形态共用 [`VideoPump`]（转发核心）：
//! - [`run_video`]：独立泵（视频单流——本模块自带 pop_command 应答循环）；
//! - [`crate::tunnel::run_full`]：合并泵（iAP2 信件 + 视频同一 AirPlay 会话，
//!   **真车形态**——pop_command 由隧道泵独占，视频事件并入选择循环）。

use std::time::{Duration, Instant};

use bytes::BytesMut;
use catplay_carplay::{
    carplay_tx::{AirPlayTransmitter, AirPlayTransmitterProxyRef, TeardownGuard},
    screen::tx::{ScreenTransmitError, ScreenTransmitProxy, ScreenTransmitSink as _},
    video::{AvccConfig, AvccConfigExtended, EncodedVideoFrame, Pts},
};
use tokio::sync::mpsc;

use aahost::video_pipeline::VideoEvent;

/// 转发参数（v1：分辨率与 AA SDR 声明一致；时钟对齐进 v2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoRelayConfig {
    pub width: u32,
    pub height: u32,
    /// 屏幕流延迟（RTSP SETUP 声明 + pts 前移量；catplay 自测试 70-75ms 形态）。
    pub latency: Duration,
}

impl Default for VideoRelayConfig {
    fn default() -> Self {
        Self { width: 800, height: 480, latency: Duration::from_millis(75) }
    }
}

/// 转发观测报告（手机侧）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoReport {
    /// `push_avcc_config` 成功（至少一次）。
    pub configured: bool,
    pub frames_pushed: usize,
    pub keyframes_pushed: usize,
    pub bytes_pushed: usize,
    /// 被拒/丢弃帧（配置前到达，或 needs_keyframe 拒收）。
    pub frames_skipped: usize,
    /// 请手机补发关键帧的次数（承载泵经 `keyframe_request` 入口发出）。
    pub keyframe_requests: usize,
}

/// 转发错误。
#[derive(Debug)]
pub enum VideoError {
    /// RTSP 命令通道关闭（会话结束）。
    Closed,
    /// 超时（deadline 兜底唤醒，见泵注释）。
    Timeout(Duration),
    /// `setup_screen` 失败。
    Setup(RtspError),
    /// 屏幕流发送失败（Closed 之外的 ScreenTransmitError）。
    Send(ScreenTransmitError),
}

impl std::fmt::Display for VideoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Closed => write!(f, "RTSP 命令通道已关"),
            Self::Timeout(d) => write!(f, "转发超时 {d:?}"),
            Self::Setup(e) => write!(f, "setup_screen 失败: {e}"),
            Self::Send(e) => write!(f, "屏幕流发送失败: {e}"),
        }
    }
}
impl std::error::Error for VideoError {}

use catplay_carplay::rtsp_frame::RtspError;

/// 视频转发核心（可嵌入任意泵循环）。
///
/// 持有 [`TeardownGuard`]（drop 即流 TEARDOWN）；事件处理内联更新
/// [`VideoReport`]。**不碰 pop_command**——命令循环归承载泵所有（合并泵
/// 形态下隧道独占；独立形态见 [`run_video`]）。
pub struct VideoPump {
    screen: TeardownGuard<ScreenTransmitProxy>,
    cfg: VideoRelayConfig,
    report: VideoReport,
    /// pts 锚定（首帧 AA 时戳 → 墙钟；v2 对齐，见 on_event 文档）。
    ts_anchor: Option<(u64, Instant)>,
}

impl VideoPump {
    /// 建屏幕流（RTSP SETUP → 车机 open_screen）。
    pub async fn start(
        transmitter: &AirPlayTransmitterProxyRef,
        cfg: VideoRelayConfig,
    ) -> Result<Self, VideoError> {
        let screen = transmitter.setup_screen(cfg.latency).await.map_err(VideoError::Setup)?;
        Ok(Self::with_screen(screen, cfg))
    }

    /// 建第二路屏幕流（车机的仪表显示屏，stream 111）：RTSP SETUP → 车机
    /// `open_alt_screen`。`uuid` 是车机 `/info` 里这块屏的标识。
    pub async fn start_alt(
        transmitter: &AirPlayTransmitterProxyRef,
        cfg: VideoRelayConfig,
        uuid: Option<String>,
    ) -> Result<Self, VideoError> {
        let screen = transmitter.setup_alt_screen(cfg.latency, uuid).await.map_err(VideoError::Setup)?;
        Ok(Self::with_screen(screen, cfg))
    }

    fn with_screen(screen: TeardownGuard<ScreenTransmitProxy>, cfg: VideoRelayConfig) -> Self {
        Self { screen, cfg, report: VideoReport::default(), ts_anchor: None }
    }

    /// 处理一个视频事件（配置 → push_avcc_config；帧 → push_frame）。
    ///
    /// 致命错误（流已关等）上抛；可恢复形态（配置前乱序帧、车机要关键帧）
    /// 计入 `frames_skipped` 吞掉——流不断。
    ///
    /// **pts 对齐 v2**：AA 呈现时戳（µs 单调——DATA 头）锚定墙钟（首帧
    /// 对齐），后续按差值外推 + latency；外推早于当下的帧（传输抖动）下限
    /// 钳到 now——即到即播。v1 的恒 `now + latency` 形态在到达突发时会
    /// 突发显示，v2 保持源侧节奏。
    pub async fn on_event(&mut self, ev: VideoEvent) -> Result<(), VideoError> {
        match ev {
            VideoEvent::Config(sps_pps) => {
                let config = AvccConfigExtended {
                    hevc: false,
                    avcc: AvccConfig { nal_size_len: 4, sps_pps },
                    video_latency: self.cfg.latency,
                    width: self.cfg.width,
                    height: self.cfg.height,
                    respect_timestamps: true,
                };
                // 相同配置 catplay 侧自动去重（last_config 比对）
                self.screen.push_avcc_config(config).map_err(VideoError::Send)?;
                self.report.configured = true;
            }
            VideoEvent::Frame { pts_us, data, is_keyframe } => {
                if !self.report.configured {
                    // 配置未到（乱序/丢失）：跳帧保流（车机也收不了——NotConfigured）
                    self.report.frames_skipped += 1;
                    return Ok(());
                }
                // v2 pts：AA 时戳锚定 + latency，过到即钳 now（见 on_event 文档）
                let anchor = self.ts_anchor.get_or_insert((pts_us, Instant::now()));
                let due =
                    anchor.1 + Duration::from_micros(pts_us.saturating_sub(anchor.0)) + self.cfg.latency;
                let frame = EncodedVideoFrame {
                    pts: Pts(due.max(Instant::now())),
                    width: self.cfg.width,
                    height: self.cfg.height,
                    data: BytesMut::from(data.as_slice()),
                    config: None,
                    nal_offsets: None,
                    is_keyframe: Some(is_keyframe),
                    header_buf: BytesMut::new(),
                    chacha_tag_buf: BytesMut::new(),
                };
                match self.screen.push_frame(frame).await {
                    Ok(()) => {
                        self.report.frames_pushed += 1;
                        self.report.bytes_pushed += data.len();
                        if is_keyframe {
                            self.report.keyframes_pushed += 1;
                        }
                    }
                    // 车机请求关键帧而我们还没送 IDR：丢弃该帧（源侧下一
                    // 关键帧恢复）——回放/真流首帧必为 IDR，正常不会走到
                    Err((ScreenTransmitError::NeedsKeyframe, _)) => {
                        self.report.frames_skipped += 1;
                    }
                    Err((e, _)) => return Err(VideoError::Send(e)),
                }
            }
        }
        Ok(())
    }

    /// 待发帧数（发送队列长度——收尾排空判据）。
    pub fn queue_len(&self) -> usize {
        self.screen.queue_len()
    }

    /// 记一次"请手机补发关键帧"（承载泵发出请求时调用，计入报告）。
    pub fn note_keyframe_request(&mut self) {
        self.report.keyframe_requests += 1;
    }

    /// 泵已拿到编码配置、却还没有关键帧可送：此时收到的帧都会被拒收，车机上
    /// 没有画面。车机晚于手机接入时就是这样（手机的编码配置与关键帧只在画面流
    /// 开始时发一次）——承载泵据此请手机补发。
    pub fn waiting_for_keyframe(&self) -> bool {
        self.report.configured && self.screen.needs_keyframe()
    }

    /// 观测报告快照。
    pub fn report(&self) -> &VideoReport {
        &self.report
    }

    /// 消费泵取终态报告（drop 泵即流 TEARDOWN）。
    pub fn into_report(self) -> VideoReport {
        self.report
    }
}

/// 独立转发泵（视频单流）：`setup_screen` → 事件 → push，源尽收尾。
///
/// 泵纪律对齐 [`crate::tunnel::run_live`] 的教训：**超时判定在循环顶、唤醒靠
/// select**，故必须有绝对 deadline 兜底分支——否则事件源静默 + 车机无命令时
/// 死等（隧道泵同款 bug，2026-12-04 gdb 实证）。事件通道关闭（源尽）即收尾。
pub async fn run_video(
    transmitter: &AirPlayTransmitterProxyRef,
    mut events: mpsc::Receiver<VideoEvent>,
    cfg: VideoRelayConfig,
    timeout: Duration,
) -> Result<VideoReport, VideoError> {
    let mut pump = VideoPump::start(transmitter, cfg).await?;

    let deadline = Instant::now() + timeout;
    let mut events_open = true;

    loop {
        if Instant::now() > deadline {
            return Err(VideoError::Timeout(timeout));
        }

        // 多路：RTSP 命令进站（恒应答——视频单流不消费命令内容）、视频事件、
        // 绝对 deadline 兜底
        let ev = tokio::select! {
            cmd = transmitter.pop_command() => match cmd {
                Some(mut p) => {
                    p.respond_ok();
                    None
                }
                None => return Err(VideoError::Closed),
            },
            ev = events.recv(), if events_open => match ev {
                Some(ev) => Some(ev),
                None => {
                    events_open = false;
                    None
                }
            },
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => None,
        };

        // 源尽（aahost 结束/回放喂完）：等发送队列清空再收尾（在途帧到车机）
        if !events_open {
            if pump.queue_len() == 0 {
                break;
            }
            continue;
        }

        if let Some(ev) = ev {
            pump.on_event(ev).await?;
        }
    }

    Ok(pump.into_report())
}
