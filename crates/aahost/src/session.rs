//! 会话层：TCP 连接 → 版本交换 → TLS 隧道 → AUTH_COMPLETE → 控制通道消息泵。
//!
//! 架构（同步 v1，实验室工具形态）：
//! - TLS 骑在**帧隧道内**（不是裸 TCP 上）——`TunnelIo` 实现 Read/Write：
//!   - Write：TLS 层产出累积到缓冲，按模式封装帧（握手期 ENCAPSULATED_SSL /
//!     应用期 ENCRYPTED|channel）
//!   - Read：阻塞收帧；ENCAPSULATED_SSL/ENCRYPTED 帧的 payload 喂 TLS，
//!     其他 PLAIN 控制帧（ping 等）转投侧队列
//! - 通道归属：入站帧的 channel 记录在 `current_in_channel`，SSL 解出的明文
//!   归属最近一帧的通道（TLS 记录不跨帧的实测形态下成立）

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use openssl::pkey::PKey;
use prost::Message as _;
use openssl::ssl::{Ssl, SslContext, SslMethod, SslStream};
use openssl::x509::X509;

use crate::proto;
use crate::wire::{
    self, ChannelId, Frame, CHANNEL_CONTROL, MAX_FRAME_PAYLOAD,
};

/// 控制消息类型（ControlMessageType 枚举的线值）。
pub mod control_msg {
    pub const VERSION_REQUEST: u16 = 1;
    pub const VERSION_RESPONSE: u16 = 2;
    pub const ENCAPSULATED_SSL: u16 = 3;
    pub const AUTH_COMPLETE: u16 = 4;
    pub const SERVICE_DISCOVERY_REQUEST: u16 = 5;
    pub const SERVICE_DISCOVERY_RESPONSE: u16 = 6;
    pub const CHANNEL_OPEN_REQUEST: u16 = 7;
    pub const CHANNEL_OPEN_RESPONSE: u16 = 8;
    pub const PING_REQUEST: u16 = 11;
    pub const PING_RESPONSE: u16 = 12;
    pub const NAV_FOCUS_REQUEST: u16 = 13;
    pub const AUDIO_FOCUS_REQUEST: u16 = 18;
    pub const AUDIO_FOCUS_NOTIFICATION: u16 = 19;
    pub const BYEBYE_REQUEST: u16 = 15;
    pub const BYEBYE_RESPONSE: u16 = 16;
}

/// 仪表显示屏的视频 sink 通道：SDR 服务 10（`display_type = CLUSTER` 的媒体
/// sink，见 [`AaHostSession::set_cluster_display`]）。手机经它送仪表板屏画面。
pub const CLUSTER_VIDEO_CHANNEL: ChannelId = 10;
/// 仪表显示屏的输入通道：SDR 服务 11（方向键、缩放键和副触屏）。
pub const CLUSTER_INPUT_CHANNEL: ChannelId = 11;

/// 仪表显示屏的分辨率。AA 的服务发现只能从这个固定集合里选（aasdk
/// `VideoCodecResolutionType`），手机按选中的分辨率给仪表屏出图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClusterResolution {
    W800H480,
    W1280H720,
    W1920H1080,
    W2560H1440,
    W3840X2160,
}

impl ClusterResolution {
    /// 全部可选的分辨率，从小到大。
    pub const ALL: [ClusterResolution; 5] = [
        ClusterResolution::W800H480,
        ClusterResolution::W1280H720,
        ClusterResolution::W1920H1080,
        ClusterResolution::W2560H1440,
        ClusterResolution::W3840X2160,
    ];

    /// 默认分辨率（没有车机信息可依据时用）。
    pub const DEFAULT: ClusterResolution = ClusterResolution::W800H480;

    /// 像素尺寸。
    pub const fn size(self) -> (u32, u32) {
        match self {
            ClusterResolution::W800H480 => (800, 480),
            ClusterResolution::W1280H720 => (1280, 720),
            ClusterResolution::W1920H1080 => (1920, 1080),
            ClusterResolution::W2560H1440 => (2560, 1440),
            ClusterResolution::W3840X2160 => (3840, 2160),
        }
    }

    /// 服务发现里的取值（`VideoCodecResolutionType`）。
    pub const fn codec_resolution(self) -> i32 {
        1 + self as i32
    }

    /// 给车机的仪表屏挑一个分辨率：取面积不小于它约三分之二的最小一档——AA 的分辨率
    /// 是固定几档，车机仪表屏的尺寸对不上时，宁可让车机把画面略放大，也不让手机
    /// 为一点余量多编码。超过最大一档时用最大一档。
    pub fn for_display(width: u32, height: u32) -> ClusterResolution {
        let area = u64::from(width) * u64::from(height);
        for candidate in Self::ALL {
            let (w, h) = candidate.size();
            if u64::from(w) * u64::from(h) >= area - area / 3 {
                return candidate;
            }
        }
        ClusterResolution::W3840X2160
    }
}

/// AA 主屏的编码档位与实际排版区域。边距以两侧之和写入 SDR。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MainDisplay {
    /// 手机的编码画布。
    pub codec: ClusterResolution,
    visible: (u32, u32),
}

impl From<ClusterResolution> for MainDisplay {
    fn from(codec: ClusterResolution) -> Self {
        Self { codec, visible: codec.size() }
    }
}

impl MainDisplay {
    /// 按车机宽高比在 AA 编码档内取最大的居中矩形；4:2:0 只允许偶数尺寸。
    pub fn fit(codec: ClusterResolution, width: u32, height: u32) -> Self {
        let (w, h) = codec.size();
        if width == 0 || height == 0 {
            return codec.into();
        }
        let even = |n: u32, mul: u32, div: u32| {
            let scaled = (u64::from(n) * u64::from(mul) + u64::from(div)) / (2 * u64::from(div));
            (scaled * 2).min(u64::from(u32::MAX)) as u32
        };
        let visible = (w.min(even(h, width, height)), h.min(even(w, height, width)));
        if visible.0 < 800 || visible.1 < 480 {
            return codec.into();
        }
        Self { codec, visible }
    }

    /// 选能完整容纳车机主屏的最小 AA 编码档，再用边距得到原生像素区域。
    /// 要求 4:2:0 偶数尺寸，超出手机画布范围时由调用方选择等比例方案。
    pub fn native(width: u32, height: u32) -> Option<Self> {
        if width < 800 || height < 480 || (width | height) & 1 != 0 {
            return None;
        }
        let codec = ClusterResolution::ALL.into_iter().find(|codec| {
            let (w, h) = codec.size();
            width <= w && height <= h
        })?;
        Some(Self { codec, visible: (width, height) })
    }

    /// AA 17.8 拒绝 H.264 BP 的 1440p 和 4K；选择这些主屏档位前须确认车机启用了 HEVC。
    pub fn uses_hevc(self) -> bool {
        self.codec > ClusterResolution::W1920H1080
    }

    /// 手机应绘制 UI 并接收触摸的有效区域。
    pub fn visible(self) -> (u32, u32) {
        self.visible
    }
}

/// 运行期间可从其他线程下发的会话控制指令（经 [`AaHostSession::set_control_rx`]
/// 注入，[`AaHostSession::run`] 逐条执行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionControl {
    /// 请手机在视频通道 `channel` 上立刻补发一个关键帧。
    ///
    /// 车机晚于手机接入时用：手机的编码配置与关键帧只在画面流开始时发一次，
    /// 中途接入的车机拿不到。
    VideoKeyframe { channel: ChannelId },
    /// 结束当前会话并立即重建。向手机声明的仪表屏要变时用——声明只能在建链时
    /// 做（见 [`ClusterResolution`]）。
    Reconfigure,
    /// 把当前的导航路线重新发一遍完整的到信件出口（车机在导航进行中接入时用，
    /// 见 [`crate::nav_pipeline::NavPipeline::resync`]）。
    ResendNavigation,
    /// Publish a changed vehicle day/night state on the sensor channel.
    NightMode(bool),
}

/// 会话控制指令的执行结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ControlOutcome {
    Continue,
    /// 当前会话到此为止，调用方应立即重建（见 [`SessionControl::Reconfigure`]）。
    Reconfigure,
}

/// AV 通道消息 ID（0x8000 族，aasdk MediaMessageId）。
pub mod av_msg {
    pub const DATA: u16 = 0x0000;
    pub const CODEC_CONFIG: u16 = 0x0001;
    pub const SETUP_REQUEST: u16 = 0x8000;
    pub const START_INDICATION: u16 = 0x8001;
    pub const STOP_INDICATION: u16 = 0x8002;
    pub const CONFIG: u16 = 0x8003;
    pub const ACK: u16 = 0x8004;
    pub const MICROPHONE_REQUEST: u16 = 0x8005;
    pub const MICROPHONE_RESPONSE: u16 = 0x8006;
    pub const VIDEO_FOCUS_REQUEST: u16 = 0x8007;
    pub const VIDEO_FOCUS_NOTIFICATION: u16 = 0x8008;
}

/// 音频 sink 的流类型（aasdk `service/media/sink/message/AudioStreamType.proto`）。
pub mod audio_stream {
    /// 导航播报。
    pub const GUIDANCE: i32 = 1;
    /// 系统音效。
    pub const SYSTEM_AUDIO: i32 = 2;
    /// 媒体音乐。
    pub const MEDIA: i32 = 3;
    /// 电话通话。
    pub const TELEPHONY: i32 = 4;
}

/// 传感器通道消息 ID（aasdk SensorMessageId，ch1）。
pub mod sensor_msg {
    pub const REQUEST: u16 = 0x8001;
    pub const RESPONSE: u16 = 0x8002;
    pub const BATCH: u16 = 0x8003;
}

/// 输入通道消息 ID（aasdk InputMessageId，ch3）。
pub mod input_msg {
    pub const INPUT_REPORT: u16 = 0x8001;
    pub const KEY_BINDING_REQUEST: u16 = 0x8002;
    pub const KEY_BINDING_RESPONSE: u16 = 0x8003;
}

/// protobuf varint 字段写入（field 编号 + wire type 0）。
fn push_varint_field(out: &mut Vec<u8>, field: u64, v: u64) {
    push_varint(out, (field << 3) | 0);
    push_varint(out, v);
}

/// protobuf 嵌套字段写入（field 编号 + wire type 2）。
fn push_bytes_field(out: &mut Vec<u8>, field: u64, data: &[u8]) {
    push_varint(out, (field << 3) | 2);
    push_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

/// protobuf varint 字段读取（field 编号匹配，wire type 0）。
fn proto_varint(data: &[u8], field: u64) -> Option<u64> {
    let mut i = 0;
    while i < data.len() {
        let key = decode_varint(&data[i..])?;
        i += varint_len(key);
        let (f, wt) = (key >> 3, key & 7);
        if wt == 0 {
            let v = decode_varint(&data[i..])?;
            i += varint_len(v);
            if f == field {
                return Some(v);
            }
        } else if wt == 2 {
            let l = decode_varint(&data[i..])? as usize;
            i += varint_len(l as u64) + l;
        } else {
            return None; // v1 不处理的 wire type
        }
    }
    None
}

fn decode_varint(data: &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for (i, b) in data.iter().take(10).enumerate() {
        v |= ((b & 0x7f) as u64) << (i * 7);
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn varint_len(v: u64) -> usize {
    let mut n = 1;
    let mut x = v >> 7;
    while x > 0 {
        n += 1;
        x >>= 7;
    }
    n
}

fn push_varint(out: &mut Vec<u8>, v: u64) {
    let mut x = v;
    loop {
        let b = (x & 0x7f) as u8;
        x >>= 7;
        if x == 0 {
            out.push(b);
            break;
        }
        out.push(b | 0x80);
    }
}

/// 会话错误。
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("IO: {0}")]
    Io(#[from] std::io::Error),
    #[error("TLS: {0}")]
    Ssl(#[from] openssl::error::ErrorStack),
    #[error("TLS 握手: {0}")]
    Handshake(String),
    #[error("帧错误: {0}")]
    Frame(#[from] wire::FrameError),
    #[error("protobuf 解码: {0}")]
    Proto(#[from] prost::DecodeError),
    #[error("protobuf 编码: {0}")]
    Encode(#[from] prost::EncodeError),
    #[error("协议违例: {0}")]
    Protocol(&'static str),
    #[error("超时（{0:?}）")]
    Timeout(Duration),
}

/// 会话结束原因（[`AaHostSession::run`] 返回前填入报告）。
///
/// 链路层（[`crate::link`]）据此决定重连前是否回收对端：只有协议级失败
/// （停滞 / 错误）才需要，TCP 层断开可以直接重连（模拟器实测 2026-12-13：
/// 正常关闭与 kill -9 之后均无须 force-stop）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionEnd {
    /// 尚未结束（报告的初始值）。
    #[default]
    Running,
    /// 到达运行时限——调用方计划内收尾。
    Deadline,
    /// 对端关闭连接（EOF / 连接被重置 / TLS 流关闭）。
    PeerClosed,
    /// 手机明确请求用户退出或切换设备；无线引导应暂缓主动召回。
    UserDisconnect,
    /// 看门狗：[`AaHostSession::set_stall_timeout`] 窗口内没有任何入站帧。
    Stalled,
    /// 本端主动结束，为的是按新的声明立即重建（[`SessionControl::Reconfigure`]）。
    /// 与 [`SessionEnd::Deadline`] 一样属于计划内收尾：对端没有问题，无须等待、无须回收。
    Reconfigure,
    /// 协议或 IO 错误（细节在 `SessionReport::errors`）。
    Failed,
}

/// 消息日志条目（明文——我方是 TLS 端点）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub dir: Direction,
    pub channel: ChannelId,
    pub msg_type: u16,
    pub size: usize,
    pub encrypted: bool,
}

/// 消息日志的保留上限（环形丢弃最旧条目）。
///
/// 视频流约 60 消息/秒——常驻运行若无限累积，一天即上千万条。
pub const MAX_LOG_ENTRIES: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Tx,
    Rx,
}

/// 会话摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionReport {
    /// Number of microphone PCM packets sent to the phone (never logs samples).
    pub microphone_packets: usize,
    pub version_negotiated: bool,
    pub phone_version: Option<(u16, u16)>,
    pub phone_status: Option<i32>,
    pub tls_established: bool,
    pub auth_complete_sent: bool,
    pub service_discovery_received: bool,
    pub discovery_responded: bool,
    /// 主屏 SETUP 已收到并应答。
    pub main_setup: bool,
    /// 主屏已收到至少一个关键帧。
    pub main_keyframe: bool,
    /// 仅高分辨率首次启动超时；静屏时不启用。
    pub main_start_timeout: bool,
    pub channels_opened: Vec<u8>,
    /// 已开启通道的 GAL 服务类型（ChannelOpenRequest 携带）。
    pub channel_services: Vec<(u8, i32)>,
    pub nav_data_messages: usize,
    /// 导航状态（0x8003 NavigationStatus.status：1=ACTIVE/3=REROUTING…）。
    pub nav_status: i32,
    /// 收到的机动步数（0x8006 NavigationState.steps）。
    pub nav_maneuvers: usize,
    /// 收到的位置/剩余距离拍数（0x8007 CurrentPosition）。
    pub nav_positions: usize,
    /// 手机宣告仪表会话开始的次数（0x8001 InstrumentClusterStart）。
    pub cluster_starts: usize,
    /// 手机宣告仪表会话结束的次数（0x8002 InstrumentClusterStop）。
    pub cluster_stops: usize,
    /// 已弃用的转向 / 距离事件条数（0x8004 / 0x8005，ENUM 型仪表用的消息）。
    pub nav_turn_events: usize,
    pub pings: usize,
    /// 收到的保活应答数（本端主动 PING_REQUEST 的 PING_RESPONSE）。
    pub ping_responses: usize,
    /// Trip→RGI 映射产出的信件数（0x5202+0x5201 编码消息）。
    pub nav_letters: usize,
    /// 结束原因（`run` 返回时填充；未运行过为 [`SessionEnd::Running`]）。
    pub end: SessionEnd,
    pub log: Vec<LogEntry>,
    pub errors: Vec<String>,
}

/// 帧隧道的 TLS 适配器。
struct TunnelIo {
    stream: TcpStream,
    /// 出站模式。
    out_mode: OutMode,
    /// TLS 层产出累积（一帧一 flush）。
    tls_out: Vec<u8>,
    /// 入站密文缓冲（当前帧 payload）。
    in_buf: Vec<u8>,
    in_pos: usize,
    /// 当前入站帧的通道（解出明文的归属）。
    current_in_channel: ChannelId,
    /// 当前入站帧的标志（明文层消息重组按 FIRST/LAST 判边界）。
    current_in_flags: u8,
    /// PLAIN 控制帧侧队列（ping 等与密文交错到达）。
    plain_queue: std::collections::VecDeque<Frame>,
    /// PLAIN 分片重组缓冲（握手期密文层拼接）。
    fragment: Option<Vec<u8>>,
    /// ENCRYPTED 分片的明文层消息重组缓冲（AA 大消息每片独立 TLS 记录，
    /// 消息边界由帧标志承载——见 read_encrypted_message）。
    msg_fragments: std::collections::HashMap<ChannelId, Vec<u8>>,
}

enum OutMode {
    /// 握手期：ch0 ENCAPSULATED_SSL（PLAIN 帧 + [type 3] 前缀）。
    Handshake,
    /// 应用期：ENCRYPTED 帧（无前缀）。
    AppEncrypted(ChannelId),
    /// 应用期 + CONTROL 位（0x0f = ENCRYPTED|CONTROL|BULK）——
    /// 非零通道上的控制帧（ChannelOpenResponse 等）需要此标志，
    /// 否则 Android 不识别为通道控制帧（aa-proxy-rs 实证注释）
    AppEncryptedControl(ChannelId),
}

impl TunnelIo {
    /// 阻塞收一帧，PLAIN 控制帧入侧队列，密文帧入 in_buf。
    /// ENCRYPTED 分片帧逐帧直通（每片独立 TLS 记录，消息边界在明文层重组）；
    /// PLAIN 分片（握手期）在密文层拼接。
    fn pump_frame(&mut self) -> Result<(), SessionError> {
        loop {
            let frame = self.read_one_frame()?;
            // PLAIN 分片消息（FIRST/MIDDLE/LAST）：密文层拼接
            if !frame.is_bulk() && !frame.is_encrypted() {
                let frag = self.fragment.get_or_insert_with(Vec::new);
                frag.extend_from_slice(&frame.payload);
                if frame.is_last() {
                    let whole = self.fragment.take().unwrap();
                    return self.accept_frame(Frame {
                        channel: frame.channel,
                        flags: wire::flags::BULK,
                        frame_size: whole.len(),
                        total_size: None,
                        payload: whole,
                    });
                }
                continue;
            }
            // BULK 或 ENCRYPTED 分片：逐帧直通
            return self.accept_frame(frame);
        }
    }

    fn accept_frame(&mut self, frame: Frame) -> Result<(), SessionError> {
        if frame.channel == CHANNEL_CONTROL && !frame.is_encrypted() {
            // PLAIN 控制帧：握手数据或 ping——握手帧（type 3）喂 TLS，其余侧队列
            let mt = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
            if mt == control_msg::ENCAPSULATED_SSL {
                self.in_buf = frame.payload[2..].to_vec();
                self.in_pos = 0;
                self.current_in_channel = CHANNEL_CONTROL;
                self.current_in_flags = frame.flags;
                Ok(())
            } else {
                self.plain_queue.push_back(frame);
                // 继续收下一帧（调用方在循环里）
                self.pump_frame()
            }
        } else {
            // ENCRYPTED 帧：payload = TLS 记录
            self.in_buf = frame.payload;
            self.in_pos = 0;
            self.current_in_channel = frame.channel;
            self.current_in_flags = frame.flags;
            Ok(())
        }
    }

    fn read_one_frame(&mut self) -> Result<Frame, SessionError> {
        // 读头（4B；FIRST 非 BULK 为 8B）
        let mut header = [0u8; 4];
        self.stream.read_exact(&mut header)?;
        let channel = header[0];
        let fl = header[1];
        let size = u16::from_be_bytes([header[2], header[3]]) as usize;
        let is_first_frag = fl & wire::flags::FIRST != 0 && fl & wire::flags::LAST == 0;
        let mut ext = [0u8; 4];
        if is_first_frag {
            self.stream.read_exact(&mut ext)?;
        }
        let mut payload = vec![0u8; size];
        self.stream.read_exact(&mut payload)?;
        Ok(Frame {
            channel,
            flags: fl,
            frame_size: size,
            total_size: if is_first_frag {
                Some(u32::from_be_bytes(ext) as usize)
            } else {
                None
            },
            payload,
        })
    }

    /// 把累积的 TLS 产出按当前模式封帧发出（读前必发 = flight 完成时机）。
    fn flush_tls_out(&mut self) -> Result<(), SessionError> {
        if self.tls_out.is_empty() {
            return Ok(());
        }
        let data = std::mem::take(&mut self.tls_out);
        let (channel, flags, payload): (ChannelId, u8, Vec<u8>) = match self.out_mode {
            OutMode::Handshake => {
                let mut p = Vec::with_capacity(2 + data.len());
                p.extend_from_slice(&control_msg::ENCAPSULATED_SSL.to_be_bytes());
                p.extend_from_slice(&data);
                (CHANNEL_CONTROL, 0, p)
            }
            OutMode::AppEncrypted(ch) => {
                // 服务层消息（SDR/Ping/AudioFocus/SensorResponse/MediaConfig/…）
                // = aasdk MessageType::SPECIFIC：ENCRYPTED|BULK = 0x0b（不带 CONTROL）
                (ch, wire::flags::ENCRYPTED | wire::flags::BULK, data)
            }
            OutMode::AppEncryptedControl(ch) => {
                // 仅 CHANNEL_OPEN_RESPONSE（aasdk MessageType::CONTROL）：
                // ENCRYPTED|CONTROL|BULK = 0x0f（aa-proxy 实证注释同值）
                (
                    ch,
                    wire::flags::ENCRYPTED | wire::flags::CONTROL | wire::flags::BULK,
                    data,
                )
            }
        };
        if payload.len() > MAX_FRAME_PAYLOAD {
            return Err(SessionError::Protocol("TLS 产出超单帧上限（v1 未分片）"));
        }
        let frame = wire::build_bulk_frame(channel, flags, &payload);
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }
}

impl Read for TunnelIo {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // flight 完成（TLS 要读）→ 先把产出发出去
        self.flush_tls_out().map_err(session_err_to_io)?;
        while self.in_pos >= self.in_buf.len() {
            self.pump_frame().map_err(session_err_to_io)?;
        }
        let n = (buf.len()).min(self.in_buf.len() - self.in_pos);
        buf[..n].copy_from_slice(&self.in_buf[self.in_pos..self.in_pos + n]);
        self.in_pos += n;
        Ok(n)
    }
}

/// SessionError → io::Error 的类型保真转换（socket 超时/again 原样透传，
/// 让上层的轮询判定能识别"本轮无数据"）。
fn session_err_to_io(e: SessionError) -> std::io::Error {
    match e {
        SessionError::Io(ioe) => ioe,
        other => std::io::Error::other(other.to_string()),
    }
}

/// 读路径错误 → 结束原因：TCP 层断开归 [`SessionEnd::PeerClosed`]（直接
/// 重连即可），其余（TLS / 帧 / protobuf 错误）归 [`SessionEnd::Failed`]
/// （对端可能已楔死，重连前须回收）。
fn classify_end(e: &SessionError) -> SessionEnd {
    match e {
        SessionError::Protocol(msg) if *msg == "TLS 流关闭" => SessionEnd::PeerClosed,
        SessionError::Io(ioe) => match ioe.kind() {
            std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::NotConnected => SessionEnd::PeerClosed,
            _ => SessionEnd::Failed,
        },
        _ => SessionEnd::Failed,
    }
}

impl Write for TunnelIo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.tls_out.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

type DisplaySelector = Box<dyn FnOnce(Option<&str>) -> (MainDisplay, u64) + Send>;

/// AA 宿主会话（同步实验室形态）。
pub struct AaHostSession {
    right_hand_drive: bool,
    night_mode: bool,
    sensors_started: bool,
    microphone: Option<std::sync::Arc<crate::microphone::Microphone>>,
    mic_pending: Option<Instant>,
    mic_credit: u32,
    mic_limit: u32,
    mic_session: i32,
    mic_open: bool,
    ssl: SslStream<TunnelIo>,
    report: SessionReport,
    /// 各 AV 通道当前的 START 会话号。ACK 返回本次消费的帧数，不是累计序号。
    av_sessions: std::collections::HashMap<ChannelId, i32>,
    /// ch6 → RGI 信件管道（快照合流 + 映射，nav_pipeline 模块——会话与
    /// 回放/测试共用同一实现）。
    nav_pipeline: crate::nav_pipeline::NavPipeline,
    /// 管道产出待发信件（on_message 的产出，flush 后清）。
    nav_flush_letter: Option<rgi::Letter>,
    /// 信件出口（Live 模式：AirPlay 隧道投递方注入；None 时仅打印 hex）。
    letter_sink: Option<std::sync::mpsc::Sender<rgi::Letter>>,
    /// 视频事件出口（Phase 2：AirPlay 屏幕流转发方注入；None 时仅 AADUMP 落盘）。
    video_sink: Option<std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>>,
    /// 是否向手机声明仪表显示屏（SDR 追加服务 10 / 11）。须在连接前设置——
    /// 改变服务集对手机而言是另一台车机。
    main: MainDisplay,
    display_selector: Option<DisplaySelector>,
    generation: Option<u64>,
    main_setup_at: Option<Instant>,
    on_picture: Option<Box<dyn FnOnce() + Send>>,
    cluster: Option<ClusterResolution>,
    /// 仪表显示屏的视频事件出口（与 `video_sink` 同一事件类型，画面来自
    /// [`CLUSTER_VIDEO_CHANNEL`]）。
    cluster_video_sink: Option<std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>>,
    /// 车机反向输入入口，run 循环按事件选择主屏或仪表通道。
    input_rx: Option<std::sync::mpsc::Receiver<crate::input::InputEvent>>,
    /// 会话控制入口（请手机补发关键帧等；run 泵吸）。
    control_rx: Option<std::sync::mpsc::Receiver<SessionControl>>,
    /// 音频事件出口（Phase 2：ch4/ch5 PCM → AirPlay 音频流转发方）。
    audio_sink: Option<std::sync::mpsc::Sender<crate::audio_pipeline::AudioEvent>>,
    /// 停滞看门狗窗口（None = 不启用；常驻运行由守护进程设置）。
    ///
    /// 语义：车机主动 ping（[`Self::set_ping_interval`]）发出后超过窗口仍无
    /// 应答 = 对端已死而 TCP 未断。
    stall_timeout: Option<Duration>,
    /// 主动保活间隔（None = 不发）。
    ping_interval: Option<Duration>,
    /// 最近一次发出 PING_REQUEST 的时刻。
    last_ping: Instant,
    /// 已发出、尚未收到 PING_RESPONSE 的 ping。
    pending_ping: Option<Instant>,
    /// 逐消息 TX/RX 调试日志开关（视频流下约 120 行/秒——常驻运行关闭）。
    verbose: bool,
    /// SDR 用开发者身份（见 [`Self::set_developer_identity`]）。
    developer_identity: bool,
    /// 实时点击注入文件（每行 "x,y" 触发一次 send_tap；None 时回落到
    /// 环境变量 AATAPFILE）。
    input_file: Option<std::path::PathBuf>,
}

impl AaHostSession {
    /// 连接对端并完成握手序列：版本交换 → TLS → AUTH_COMPLETE。
    pub fn connect(addr: &str, timeout: Duration) -> Result<Self, SessionError> {
        let stream = TcpStream::connect(addr)?;
        Self::from_stream(stream, timeout)
    }

    /// 在已有连接上完成握手（版本交换 → TLS → AUTH_COMPLETE）。
    ///
    /// 会话层与连接方向无关：无论本端是 TCP 客户端（直连 / adb 转发）还是
    /// 服务端（盒子无线形态——手机连入后由本端发起 VERSION_REQUEST），
    /// 入口都是这里。
    pub fn from_stream(stream: TcpStream, timeout: Duration) -> Result<Self, SessionError> {
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;
        Self::handshake(stream)
    }

    /// 设置停滞看门狗：主动 ping 发出后超过 `window` 仍无应答即结束会话
    /// （结束原因 [`SessionEnd::Stalled`]）。`None` 关闭看门狗。
    ///
    /// 不能用"一段时间没有入站帧"判断存活——画面静止时手机不发视频帧，
    /// 且手机不主动 ping 车机（AA 17.8 真机采样：静屏 20s 零 ping 帧）。
    /// 看门狗需要探测信号，须同时启用 [`Self::set_ping_interval`]。
    pub fn set_stall_timeout(&mut self, window: Option<Duration>) {
        self.stall_timeout = window;
    }

    /// 设置主动保活：每 `interval` 发一个 PING_REQUEST（明文 ch0——aasdk
    /// `ControlServiceChannel::sendPingRequest` 同形态）。`None` 关闭。
    pub fn set_ping_interval(&mut self, interval: Option<Duration>) {
        self.ping_interval = interval;
    }

    /// 逐消息 TX/RX 调试日志开关（默认开——demo 形态靠它观察消息流）。
    pub fn set_verbose(&mut self, verbose: bool) {
        self.verbose = verbose;
    }

    /// 让 SDR 使用开发者身份：`make = "Google"` / `model = "Desktop Head Unit"`
    /// （服务集与配置不变）。
    ///
    /// 手机把这两个身份字段认作官方开发用机（DHU）时，才允许**非 Play 安装**
    /// 的应用出现在车机桌面。侧载调试（模拟器上的 amapilot）必须开；Play 安装
    /// 的应用不受影响，量产形态不应冒用该身份。aa-proxy-rs 的 developer mode
    /// 是同款改写。AA 17.8 模拟器实测（2026-12-13）：AACourier 身份下侧载的
    /// amapilot 被 `CAR.VALIDATOR` 拒绝、桌面无图块；改身份后图块出现。
    pub fn set_developer_identity(&mut self, on: bool) {
        self.developer_identity = on;
    }

    /// 设置实时点击注入文件（每行 "x,y" 触发一次 send_tap——宿主输入的
    /// 实时通道，坐标 = 视频流像素系）。`None` 回落到环境变量 AATAPFILE。
    pub fn set_input_file(&mut self, path: Option<std::path::PathBuf>) {
        self.input_file = path;
    }

    /// 看门狗：主动 ping 超时未应答 = 对端已死而 TCP 未断（半开连接、对端
    /// 进程被挂起等）。只有启用主动保活时才有探测信号，看门狗随之生效。
    fn stalled(&self) -> bool {
        match (self.stall_timeout, self.pending_ping) {
            (Some(window), Some(sent)) => sent.elapsed() > window,
            _ => false,
        }
    }

    /// 发一个主动保活 ping（同一时刻只挂一个未应答的 ping）。
    fn send_ping(&mut self) -> Result<(), SessionError> {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.send_plain_control(control_msg::PING_REQUEST, &proto::ping_request_bytes(&proto::PingRequest {
            timestamp: ts as i64,
            ..Default::default()
        })?)?;
        self.pending_ping = Some(Instant::now());
        Ok(())
    }

    fn handshake(stream: TcpStream) -> Result<Self, SessionError> {
        let mut report = SessionReport::default();
        let mut io = TunnelIo {
            stream,
            out_mode: OutMode::Handshake,
            tls_out: Vec::new(),
            in_buf: Vec::new(),
            in_pos: usize::MAX,
            current_in_channel: 0,
            current_in_flags: 0,
            plain_queue: Default::default(),
            fragment: None,
            msg_fragments: Default::default(),
        };

        // ① 版本交换（PLAIN ch0）
        let vr = wire::build_control_message(
            control_msg::VERSION_REQUEST,
            &[
                (crate::AASDK_MAJOR).to_be_bytes(),
                (crate::AASDK_MINOR).to_be_bytes(),
            ]
            .concat(),
        );
        io.stream.write_all(&wire::build_bulk_frame(CHANNEL_CONTROL, 0, &vr))?;
        report.log.push(LogEntry {
            dir: Direction::Tx,
            channel: 0,
            msg_type: control_msg::VERSION_REQUEST,
            size: vr.len(),
            encrypted: false,
        });

        // ② 读版本应答（首帧必为 PLAIN ch0）
        let resp = io.read_one_frame()?;
        if resp.channel != CHANNEL_CONTROL || resp.is_encrypted() {
            return Err(SessionError::Protocol("首帧应为 PLAIN 控制帧"));
        }
        let mt = u16::from_be_bytes([resp.payload[0], resp.payload[1]]);
        if mt != control_msg::VERSION_RESPONSE {
            return Err(SessionError::Protocol("未收到 VERSION_RESPONSE"));
        }
        let major = u16::from_be_bytes([resp.payload[2], resp.payload[3]]);
        let minor = u16::from_be_bytes([resp.payload[4], resp.payload[5]]);
        let status = resp.payload[6] as i8 as i32; // i16 语义
        report.version_negotiated = true;
        report.phone_version = Some((major, minor));
        report.phone_status = Some(status);
        report.log.push(LogEntry {
            dir: Direction::Rx,
            channel: 0,
            msg_type: control_msg::VERSION_RESPONSE,
            size: resp.payload.len(),
            encrypted: false,
        });
        if status != 0 {
            return Err(SessionError::Protocol("版本协商失败"));
        }
        io.in_pos = usize::MAX; // 清空入站状态

        // ③ TLS 握手（HU=client，开发证书）
        let cert = X509::from_pem(crate::HEADUNIT_CRT.as_bytes())?;
        let key = PKey::private_key_from_pem(crate::HEADUNIT_KEY.as_bytes())?;
        let mut ctx = SslContext::builder(SslMethod::tls())?;
        ctx.set_verify(openssl::ssl::SslVerifyMode::NONE); // phone 证书不校验（开发模式）
        // 对端不发 close_notify 直接断 TCP 时按正常 EOF 上报（否则 OpenSSL 3
        // 报 unexpected eof 协议错误——会被误判为需要回收对端的协议级失败）
        ctx.set_options(openssl::ssl::SslOptions::IGNORE_UNEXPECTED_EOF);
        ctx.set_certificate(&cert)?;
        ctx.set_private_key(&key)?;
        let ssl = Ssl::new(&ctx.build())?;
        let mut ssl_stream = match ssl.connect(io) {
            Ok(s) => s,
            Err(openssl::ssl::HandshakeError::SetupFailure(e)) => {
                return Err(SessionError::Ssl(e));
            }
            Err(openssl::ssl::HandshakeError::Failure(mid)) => {
                return Err(SessionError::Handshake(format!("中途失败: {}", mid.error())));
            }
            Err(openssl::ssl::HandshakeError::WouldBlock(_)) => {
                return Err(SessionError::Handshake("意外 WouldBlock（同步阻塞流不应出现）".into()));
            }
        };

        // ④ AUTH_COMPLETE（PLAIN ch0，type 4 + AuthResponse{status:0}）
        let auth = proto::AuthResponse {
            status: proto::MessageStatus::Success as i32,
            ..Default::default()
        };
        let body = proto::auth_response_bytes(&auth)?;
        let msg = wire::build_control_message(control_msg::AUTH_COMPLETE, &body);
        ssl_stream.get_mut().stream.write_all(&wire::build_bulk_frame(
            CHANNEL_CONTROL,
            0,
            &msg,
        ))?;
        report.tls_established = true;
        report.auth_complete_sent = true;
        report.log.push(LogEntry {
            dir: Direction::Tx,
            channel: 0,
            msg_type: control_msg::AUTH_COMPLETE,
            size: msg.len(),
            encrypted: false,
        });

        Ok(Self {
            ssl: ssl_stream,
            report,
            right_hand_drive: false,
            night_mode: false,
            sensors_started: false,
            microphone: None,
            mic_pending: None,
            mic_credit: 0,
            mic_limit: 1,
            mic_session: 0,
            mic_open: false,
            av_sessions: Default::default(),
            nav_pipeline: Default::default(),
            nav_flush_letter: None,
            letter_sink: None,
            video_sink: None,
            main: ClusterResolution::DEFAULT.into(),
            display_selector: None,
            generation: None,
            main_setup_at: None,
            on_picture: None,
            cluster: None,
            cluster_video_sink: None,
            input_rx: None,
            control_rx: None,
            audio_sink: None,
            stall_timeout: None,
            ping_interval: None,
            last_ping: Instant::now(),
            pending_ping: None,
            verbose: true,
            developer_identity: false,
            input_file: None,
        })
    }

    /// 注入信件出口（Live 模式：每封映射产出的信件经此送 AirPlay 隧道投递方）。
    pub fn set_letter_sink(&mut self, sink: std::sync::mpsc::Sender<rgi::Letter>) {
        self.letter_sink = Some(sink);
    }

    /// 记一条错误（上限 256 条——逐消息持续失败时防止无限累积）。
    fn push_error(&mut self, msg: String) {
        if self.report.errors.len() < 256 {
            self.report.errors.push(msg);
        }
    }

    /// 记一条消息日志（环形：超过 [`MAX_LOG_ENTRIES`] 丢弃最旧的）。
    fn push_log(&mut self, entry: LogEntry) {
        if self.report.log.len() >= MAX_LOG_ENTRIES {
            self.report.log.remove(0);
        }
        self.report.log.push(entry);
    }

    /// 注入视频事件出口（Phase 2：ch2 编码配置/帧经此送 AirPlay 屏幕流转发方）。
    pub fn set_video_sink(&mut self, sink: std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>) {
        self.video_sink = Some(sink);
    }

    /// 是否向手机声明仪表显示屏。默认不声明（九服务形态，与 DHU 2.0 实抓一致）；
    /// 声明后 SDR 追加两项服务——仪表显示屏的视频 sink（[`CLUSTER_VIDEO_CHANNEL`]：
    /// 800x480@30，`display_type = CLUSTER`）与它的输入源（[`CLUSTER_INPUT_CHANNEL`]：
    /// 方向键 + 副触屏）。支持仪表板屏的导航 App 会为这块屏单独建会话并推画面。
    pub fn set_cluster_display(&mut self, enabled: bool) {
        self.set_cluster_spec(enabled.then_some(ClusterResolution::DEFAULT));
    }

    /// 向手机声明一块给定分辨率的仪表显示屏（`None` = 不声明）。默认不声明。
    /// 须在连接前设置；分辨率见 [`ClusterResolution`]。
    pub fn set_cluster_spec(&mut self, resolution: Option<ClusterResolution>) {
        self.cluster = resolution;
    }

    /// 注入仪表显示屏的视频事件出口（编码配置 / 帧，形态与主屏相同）。
    pub fn set_cluster_video_sink(
        &mut self,
        sink: std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>,
    ) {
        self.cluster_video_sink = Some(sink);
    }

    /// 按通道取视频事件出口：主屏 → `video_sink`，仪表显示屏 → `cluster_video_sink`。
    fn video_sink_for(
        &self,
        channel: ChannelId,
    ) -> Option<&std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>> {
        if channel == CLUSTER_VIDEO_CHANNEL {
            self.cluster_video_sink.as_ref()
        } else {
            self.video_sink.as_ref()
        }
    }

    /// 注入车机反向输入入口；run 循环逐事件编码 InputReport。
    pub fn set_input_rx(&mut self, rx: std::sync::mpsc::Receiver<crate::input::InputEvent>) {
        self.input_rx = Some(rx);
    }

    /// 注入会话控制入口（其他线程经此下发 [`SessionControl`]；run 循环逐条执行）。
    pub fn set_control_rx(&mut self, rx: std::sync::mpsc::Receiver<SessionControl>) {
        self.control_rx = Some(rx);
    }

    /// 请手机在视频通道上补发一个关键帧：先把画面焦点撤销（NATIVE），随即重新
    /// 授予（PROJECTED），两次都是主动通告（unsolicited）。手机随即停止并重启
    /// 这条画面流，重新发编码配置和关键帧（模拟器实测，见 docs/wireless-protocol.md §8.16）。
    ///
    /// 与 aa-proxy-rs 向手机请求关键帧的做法相同。两帧背靠背发出，手机不会
    /// 停在"无焦点"状态。
    fn request_video_keyframe(&mut self, channel: ChannelId) -> Result<(), SessionError> {
        // VideoFocusNotification{focus = 1, unsolicited = 2}；VideoFocusMode：
        // PROJECTED = 1、NATIVE = 2
        self.send_encrypted(channel, av_msg::VIDEO_FOCUS_NOTIFICATION, &[0x08, 0x02, 0x10, 0x01])?;
        self.send_encrypted(channel, av_msg::VIDEO_FOCUS_NOTIFICATION, &[0x08, 0x01, 0x10, 0x01])?;
        Ok(())
    }

    /// 执行一条会话控制指令。
    fn handle_control(&mut self, cmd: SessionControl) -> Result<ControlOutcome, SessionError> {
        match cmd {
            SessionControl::VideoKeyframe { channel } => {
                self.request_video_keyframe(channel)?;
                if self.verbose {
                    eprintln!("[aahost] 已请手机在 ch{channel} 补发关键帧（画面焦点 NATIVE → PROJECTED）");
                }
            }
            SessionControl::Reconfigure => return Ok(ControlOutcome::Reconfigure),
            SessionControl::NightMode(night) => {
                if self.night_mode != night {
                    self.night_mode = night;
                    if self.sensors_started { self.send_sensor_batch()?; }
                }
            }
            SessionControl::ResendNavigation => {
                if let Some(letter) = self.nav_pipeline.resync() {
                    self.nav_flush_letter = Some(letter);
                    self.flush_nav_snapshot();
                }
            }
        }
        Ok(ControlOutcome::Continue)
    }

    /// 注入音频事件出口（Phase 2：ch4/ch5 PCM 经此送 AirPlay 音频流转发方）。
    pub fn set_audio_sink(&mut self, sink: std::sync::mpsc::Sender<crate::audio_pipeline::AudioEvent>) {
        self.audio_sink = Some(sink);
    }

    /// 发一个反向输入事件（主屏 ch3、仪表屏 ch11，毫秒时戳）。
    pub fn send_input_event(&mut self, ev: &crate::input::InputEvent) -> Result<(), SessionError> {
        let channel = if matches!(ev, crate::input::InputEvent::ClusterKey { .. }) {
            if self.cluster.is_none() || !self.report.channels_opened.contains(&CLUSTER_INPUT_CHANNEL) {
                return Ok(());
            }
            CLUSTER_INPUT_CHANNEL
        } else {
            3
        };
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let body = crate::input::encode_input_report(ts, ev);
        self.send_encrypted(channel, input_msg::INPUT_REPORT, &body)?;
        if std::env::var_os("AAC_INPUT_TRACE").is_some() {
            eprintln!("[aahost] 已发送 ch{channel} INPUT_REPORT（{} 字节）", body.len());
        }
        Ok(())
    }

    /// 导航快照变化 → Trip→RGI 映射 → 编码信件（打印 hex，1c 真数据链的可观测输出；
    /// 注入 letter_sink 时同时投递——AirPlay 隧道的 live 投喂通路）。
    fn flush_nav_snapshot(&mut self) {
        let letter = match self.nav_flush_letter.take() {
            Some(l) => l,
            None => return,
        };
        let encoded = letter.encode();
        if !encoded.is_empty() {
            self.report.nav_letters += encoded.len();
            for e in &encoded {
                eprintln!(
                    "[aahost] RGI 信件 0x{:04X} {}B: {}",
                    e.msg_id,
                    e.payload.len(),
                    e.payload.iter().map(|b| format!("{b:02x}")).collect::<String>()
                );
            }
            if let Some(sink) = &self.letter_sink {
                // 接收端关闭（隧道收尾）时忽略——会话照常收数据
                let _ = sink.send(letter);
            }
        }
    }

    /// 发一拍 SENSOR_BATCH：DRIVING_STATUS=UNRESTRICTED(0) 与当前 NIGHT_MODE。
    ///
    /// SensorBatch：field10 night_mode_data{night_mode}、field13 driving_status_data{status}。
    fn send_sensor_batch(&mut self) -> Result<(), SessionError> {
        let mut night = Vec::new();
        push_varint_field(&mut night, 1, u64::from(self.night_mode));
        let mut driving = Vec::new();
        push_varint_field(&mut driving, 1, 0); // DRIVE_STATUS_UNRESTRICTED
        let mut batch = Vec::new();
        push_bytes_field(&mut batch, 10, &night);
        push_bytes_field(&mut batch, 13, &driving);
        self.send_encrypted(1, sensor_msg::BATCH, &batch)?;
        Ok(())
    }

    /// 发一次触摸点击（DOWN + UP 两条 InputReport，ch3）。
    ///
    /// 坐标系 = 视频流分辨率（SDR 声明的 VideoConfiguration，本配置 800x480）。
    /// InputReport proto：field1 timestamp、field3 touch_event{pointer_data{y,x,id}, action}。
    pub fn send_tap(&mut self, x: u32, y: u32) -> Result<(), SessionError> {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        for action in [0u64, 1u64] {
            // DOWN=0 / UP=1（PointerAction）
            let mut pointer = Vec::new();
            push_varint_field(&mut pointer, 1, x as u64);
            push_varint_field(&mut pointer, 2, y as u64);
            push_varint_field(&mut pointer, 3, 0);
            let mut touch = Vec::new();
            push_bytes_field(&mut touch, 1, &pointer);
            push_varint_field(&mut touch, 3, action);
            let mut report = Vec::new();
            push_varint_field(&mut report, 1, ts + action);
            push_bytes_field(&mut report, 3, &touch);
            self.send_encrypted(3, input_msg::INPUT_REPORT, &report)?;
        }
        Ok(())
    }

    /// 消息泵：跑到时限/断连/停滞。处理 SD 请求、开通道、ping；记录一切明文。
    ///
    /// AADUMP 环境变量：视频流（ch2 DATA/CODEC_CONFIG 的 H264 载荷）写入该文件
    /// （Annex-B 原样追加），供离线解码判读 launcher 画面。
    ///
    /// 返回的报告里 `end` 是结束原因（时限 / 对端关闭 / 停滞看门狗 / 错误）——
    /// 链路层据此选择重连策略。
    pub fn run(&mut self, duration: Duration) -> SessionReport {
        let deadline = Instant::now() + duration;
        let mut last_sensor = Instant::now() - Duration::from_secs(8);
        // 实时点击注入文件：会话期间轮询（每行 "x,y" 触发一次 send_tap）——
        // 宿主输入注入的实时通道（车机屏点击，视频流 800x480 坐标系）。
        // 显式 set_input_file 优先，否则回落环境变量 AATAPFILE
        let tapfile: Option<std::path::PathBuf> = self
            .input_file
            .clone()
            .or_else(|| std::env::var_os("AATAPFILE").map(std::path::PathBuf::from));
        let mut tap_content = String::new();
        self.ssl.get_ref().stream.set_read_timeout(Some(Duration::from_millis(500))).ok();
        let mut end = SessionEnd::Deadline;
        'run: loop {
            if Instant::now() > deadline {
                break;
            }
            if self.main.uses_hevc() && !self.report.main_keyframe
                && self.main_setup_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(12))
            {
                self.report.main_start_timeout = true;
                end = SessionEnd::Reconfigure;
                break;
            }
            // ⓪ 停滞看门狗：主动 ping 超时无应答 = 对端已死而 TCP 未断
            if self.stalled() {
                let idle = self.pending_ping.map(|s| s.elapsed()).unwrap_or_default();
                self.push_error(format!(
                    "看门狗：保活 ping {}s 无应答（窗口 {}s）",
                    idle.as_secs(),
                    self.stall_timeout.map(|w| w.as_secs()).unwrap_or(0)
                ));
                end = SessionEnd::Stalled;
                break;
            }
            // ⓪' 主动保活：按间隔发 PING_REQUEST（同一时刻只挂一个未应答的）
            if let Some(interval) = self.ping_interval {
                if self.pending_ping.is_none() && self.last_ping.elapsed() >= interval {
                    self.last_ping = Instant::now();
                    if let Err(e) = self.send_ping() {
                        self.push_error(format!("PING: {e}"));
                    }
                }
            }
            // ⓪'' 实时点击：注入文件有新行即注入
            if let Some(tf) = tapfile.as_ref() {
                if let Ok(content) = std::fs::read_to_string(tf) {
                    if content != tap_content {
                        tap_content = content.clone();
                        let _ = std::fs::write(tf, "");
                        for line in content.lines().filter(|l| !l.trim().is_empty()) {
                            if let Some((x, y)) = line.trim().split_once(',') {
                                if let (Ok(x), Ok(y)) = (x.trim().parse(), y.trim().parse()) {
                                    let _ = self.send_tap(x, y);
                                    eprintln!("[aahost] TAPFILE ({x},{y}) 已注入");
                                }
                            }
                        }
                    }
                }
            }
            // ⓪'' 反向输入（Phase 2）：AirPlay 车机输入 → ch3 / ch11 InputReport
            //     （触摸/dpad——车机屏/旋钮的回程；take/put 规避借用交叉）
            if self.input_rx.is_some() {
                let rx = self.input_rx.take().expect("input_rx is_some");
                while let Ok(ev) = rx.try_recv() {
                    if let Err(e) = self.send_input_event(&ev) {
                        self.push_error(format!("INPUT: {e}"));
                    }
                }
                self.input_rx = Some(rx);
            }
            // ⓪'' 会话控制（车机接入时请手机补发关键帧等）
            if self.control_rx.is_some() {
                let rx = self.control_rx.take().expect("control_rx is_some");
                let mut reconfigure = false;
                while let Ok(cmd) = rx.try_recv() {
                    match self.handle_control(cmd) {
                        Err(e) => self.push_error(format!("CONTROL: {e}")),
                        Ok(ControlOutcome::Reconfigure) => reconfigure = true,
                        Ok(ControlOutcome::Continue) => {}
                    }
                }
                self.control_rx = Some(rx);
                if reconfigure {
                    end = SessionEnd::Reconfigure;
                    break 'run;
                }
            }
            // ⓪''' 周期传感器拍（10s）：DRIVING_STATUS/NIGHT_MODE 是手机持续消费的状态，
            //     停发会让 AA 回落保守态（launcher 不渲染）
            if self.sensors_started && last_sensor.elapsed() >= Duration::from_secs(10) {
                last_sensor = Instant::now();
                if let Err(e) = self.send_sensor_batch() {
                    self.push_error(format!("SENSOR_BATCH: {e}"));
                }
            }
            // ① 侧队列里的 PLAIN 控制帧
            while let Some(frame) = self.ssl.get_mut().plain_queue.pop_front() {
                if let Err(e) = self.handle_plain_control(frame) {
                    self.push_error(format!("PLAIN 控制消息处理: {e}"));
                }
            }
            if let Err(e) = self.pump_microphone() {
                self.push_error(format!("MIC: {e}"));
                end = classify_end(&e);
                break;
            }
            // 快轮询只用于捕获期间，且只等首字节。读到帧后仍用正常超时读完。
            if (self.mic_open || self.mic_pending.is_some()) && self.ssl.ssl().pending() == 0 {
                let io = self.ssl.get_ref();
                if io.in_pos >= io.in_buf.len() {
                    io.stream.set_read_timeout(Some(Duration::from_millis(10))).ok();
                    let available = io.stream.peek(&mut [0u8]);
                    io.stream.set_read_timeout(Some(Duration::from_millis(500))).ok();
                    if available.is_err_and(|e| matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)) {
                        continue;
                    }
                }
            }
            // ② 密文帧（500ms 读超时轮询，穿插侧队列检查）
            match self.read_encrypted_message() {
                Ok(Some((channel, msg_type, body))) => {
                    self.push_log(LogEntry {
                        dir: Direction::Rx,
                        channel,
                        msg_type,
                        size: body.len(),
                        encrypted: true,
                    });
                    match self.handle_encrypted(channel, msg_type, &body) {
                        Ok(Some(reason)) => {
                            end = reason;
                            break;
                        }
                        Ok(None) => {}
                        Err(e) => self.push_error(format!("ch{channel}/0x{msg_type:04X}: {e}")),
                    }
                }
                Ok(None) => continue, // 读超时，回到循环头
                Err(e) => {
                    // 断连/致命错误 → 结束
                    self.push_error(format!("{e}"));
                    end = classify_end(&e);
                    break;
                }
            }
        }
        if let Some(source) = &self.microphone { source.set_request(None); }
        self.report.end = end;
        self.report.clone()
    }

    /// 读一条加密消息：收帧 → SSL 解密 → 按帧标志重组 → (channel, msg_type, body)。
    ///
    /// AA 大消息（视频帧等）被拆成多个 wire 帧（FIRST/MIDDLE/LAST），每帧独立
    /// TLS 记录；TLS 层按记录解出各段，消息边界由帧标志承载——此处做明文层
    /// 重组（aa-proxy `reassemble_media_packet` 同款语义；同通道控制消息可与
    /// 分片媒体数据交错，fragment 按通道键控天然容忍）。
    fn read_encrypted_message(&mut self) -> Result<Option<(ChannelId, u16, Vec<u8>)>, SessionError> {
        // 供 TLS 的 Read 在无数据时阻塞于 socket（500ms 超时 → WouldBlock）
        let mut buf = vec![0u8; 65536];
        let n = match self.ssl.read(&mut buf) {
            Ok(0) => return Err(SessionError::Protocol("TLS 流关闭")),
            Ok(n) => n,
            Err(e) => {
                // openssl 会把 socket 超时重包装（errno 保留）——三类都按"本轮无数据"处理
                let again = e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut
                    || e.raw_os_error() == Some(11);
                if again {
                    return Ok(None);
                } else if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    return Err(SessionError::Io(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "连接关闭",
                    )));
                } else {
                    return Err(SessionError::Io(e));
                }
            }
        };
        let channel = self.ssl.get_ref().current_in_channel;
        let flags = self.ssl.get_ref().current_in_flags;
        let seg = &buf[..n];
        let is_first = flags & wire::flags::FIRST != 0;
        let is_last = flags & wire::flags::LAST != 0;
        // BULK（FIRST|LAST 同设，含 0x0b/0x0f）= 单帧完整消息
        if is_first && is_last {
            return Ok(Some(self.finish_message(channel, seg)));
        }
        let pending = &mut self.ssl.get_mut().msg_fragments;
        if is_first {
            // 新消息开头只替换本通道残留的半条消息。
            pending.insert(channel, seg.to_vec());
            return Ok(None);
        }
        let Some(frag) = pending.get_mut(&channel) else {
            // 中途接入的尾片与其他通道正在重组的消息无关。
            return Ok(None);
        };
        frag.extend_from_slice(seg);
        if is_last {
            let whole = pending.remove(&channel).unwrap();
            Ok(Some(self.finish_message(channel, &whole)))
        } else {
            Ok(None)
        }
    }

    /// 解出完整消息：[2B msg_type][body]，打 RX 调试日志。
    fn finish_message(&mut self, channel: ChannelId, whole: &[u8]) -> (ChannelId, u16, Vec<u8>) {
        let n = whole.len();
        if n < 2 {
            return (channel, 0, Vec::new());
        }
        if self.verbose {
            eprintln!(
                "[aahost] RX {}B ch{} hex: {}",
                n,
                channel,
                whole[..n.min(48)].iter().map(|b| format!("{b:02x}")).collect::<String>()
            );
        }
        let msg_type = u16::from_be_bytes([whole[0], whole[1]]);
        (channel, msg_type, whole[2..].to_vec())
    }

    /// Attach a microphone source scoped to this phone connection.
    pub fn set_microphone(&mut self, microphone: std::sync::Arc<crate::microphone::Microphone>) {
        self.microphone = Some(microphone);
    }

    fn microphone_response(&mut self, ok: bool) -> Result<(), SessionError> {
        use proto::aap_protobuf::service::media::source::message::MicrophoneResponse;
        self.send_encrypted(9, av_msg::MICROPHONE_RESPONSE, &MicrophoneResponse {
            status: if ok { 0 } else { -7 },
            session_id: Some(self.mic_session),
        }.encode_to_vec())
    }

    fn pump_microphone(&mut self) -> Result<(), SessionError> {
        let Some(source) = self.microphone.clone() else { return Ok(()) };
        if let Some(at) = self.mic_pending {
            let ready = source.readiness();
            if ready.is_some() || at.elapsed() >= Duration::from_secs(2) {
                self.mic_pending = None;
                self.mic_open = ready == Some(true);
                if !self.mic_open { source.set_request(None); }
                self.microphone_response(self.mic_open)?;
            }
        }
        if self.mic_open && source.readiness() == Some(false) {
            self.mic_open = false;
            source.set_request(None);
        }
        if self.mic_open && self.mic_credit > 0 {
            if let Some(samples) = source.pop() {
                let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default().as_micros() as u64;
                let mut body = Vec::with_capacity(8 + samples.len() * 2);
                body.extend_from_slice(&timestamp.to_be_bytes());
                for sample in samples { body.extend_from_slice(&sample.to_le_bytes()); }
                self.send_encrypted(9, av_msg::DATA, &body)?;
                self.mic_credit -= 1;
                self.report.microphone_packets += 1;
            }
        }
        Ok(())
    }

    /// 发一条加密消息（channel + [type][body] 过 TLS）。
    fn send_encrypted(&mut self, channel: ChannelId, msg_type: u16, body: &[u8]) -> Result<(), SessionError> {
        let mut msg = Vec::with_capacity(2 + body.len());
        msg.extend_from_slice(&msg_type.to_be_bytes());
        msg.extend_from_slice(body);
        self.ssl.get_mut().out_mode = OutMode::AppEncrypted(channel);
        self.ssl.write_all(&msg)?;
        // SslStream::flush → 我们的 flush 是 no-op；显式 flush_tls_out
        self.ssl.get_mut().flush_tls_out()?;
        // 调试：TX 对称日志（与 RX 同格式，验证应答确实发出）
        if self.verbose && !(channel == 9 && msg_type == av_msg::DATA) {
            eprintln!(
                "[aahost] TX ch{} type=0x{:04X} {}B hex: {}",
                channel,
                msg_type,
                body.len(),
                msg[..msg.len().min(48)].iter().map(|b| format!("{b:02x}")).collect::<String>()
            );
        }
        self.push_log(LogEntry {
            dir: Direction::Tx,
            channel,
            msg_type,
            size: body.len(),
            encrypted: true,
        });
        Ok(())
    }

    /// 发一条加密控制帧（非零通道需 CONTROL 位 0x0f）。
    fn send_encrypted_control(&mut self, channel: ChannelId, msg_type: u16, body: &[u8]) -> Result<(), SessionError> {
        let mut msg = Vec::with_capacity(2 + body.len());
        msg.extend_from_slice(&msg_type.to_be_bytes());
        msg.extend_from_slice(body);
        self.ssl.get_mut().out_mode = OutMode::AppEncryptedControl(channel);
        self.ssl.write_all(&msg)?;
        self.ssl.get_mut().flush_tls_out()?;
        // 调试：TX 对称日志（CONTROL 帧，验证应答确实发出）
        if self.verbose {
            eprintln!(
                "[aahost] TX ch{} type=0x{:04X} {}B hex: {}",
                channel,
                msg_type,
                body.len(),
                msg[..msg.len().min(48)].iter().map(|b| format!("{b:02x}")).collect::<String>()
            );
        }
        self.push_log(LogEntry {
            dir: Direction::Tx,
            channel,
            msg_type,
            size: body.len(),
            encrypted: true,
        });
        Ok(())
    }

    /// 发一条 PLAIN 控制消息。
    fn send_plain_control(&mut self, msg_type: u16, body: &[u8]) -> Result<(), SessionError> {
        let msg = wire::build_control_message(msg_type, body);
        if self.verbose {
            eprintln!("[aahost] TX ch0 plain type=0x{msg_type:04X} {}B", body.len());
        }
        self.ssl
            .get_mut()
            .stream
            .write_all(&wire::build_bulk_frame(CHANNEL_CONTROL, 0, &msg))?;
        self.push_log(LogEntry {
            dir: Direction::Tx,
            channel: 0,
            msg_type,
            size: msg.len(),
            encrypted: false,
        });
        Ok(())
    }

    /// 收到对保活 ping 的应答。
    fn on_ping_response(&mut self) {
        self.report.ping_responses += 1;
        self.pending_ping = None;
    }

    fn handle_plain_control(&mut self, frame: Frame) -> Result<(), SessionError> {
        let mt = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
        let body = &frame.payload[2..];
        self.push_log(LogEntry {
            dir: Direction::Rx,
            channel: 0,
            msg_type: mt,
            size: body.len(),
            encrypted: false,
        });
        match mt {
            control_msg::PING_REQUEST => {
                let req = proto::PingRequest::decode(body)?;
                let resp = proto::PingResponse {
                    timestamp: req.timestamp,
                    ..Default::default()
                };
                self.report.pings += 1;
                self.send_plain_control(control_msg::PING_RESPONSE, &proto::ping_response_bytes(&resp)?)?;
            }
            control_msg::PING_RESPONSE => {
                self.on_ping_response();
            }
            control_msg::ENCAPSULATED_SSL => {
                // 握手期由 Read 路径处理；此处不应到达
                self.report.errors.push("握手帧误入侧队列".into());
            }
            _ => {
                // 未知 PLAIN 控制消息：记录（NAV_FOCUS_REQUEST 等可能走加密路径）
            }
        }
        Ok(())
    }

    fn handle_encrypted(
        &mut self, channel: ChannelId, msg_type: u16, body: &[u8],
    ) -> Result<Option<SessionEnd>, SessionError> {
        match (channel, msg_type) {
            (CHANNEL_CONTROL, control_msg::BYEBYE_REQUEST) => {
                use proto::aap_protobuf::service::control::message::{ByeByeReason, ByeByeRequest};
                // proto2 枚举默认值恰好是 USER_SELECTION。缺字段或未知值都不是换机意图。
                let mut req = ByeByeRequest { reason: 0 };
                req.merge(body)?;
                let end = match ByeByeReason::try_from(req.reason) {
                    Ok(ByeByeReason::UserSelection | ByeByeReason::DeviceSwitch) => SessionEnd::UserDisconnect,
                    _ => SessionEnd::PeerClosed,
                };
                // ByeByeResponse 为空。手机可能发完就关连接，回写失败也不丢失退出原因。
                if let Err(e) = self.send_encrypted(CHANNEL_CONTROL, control_msg::BYEBYE_RESPONSE, &[]) {
                    self.push_error(format!("ByeByeResponse: {e}"));
                }
                return Ok(Some(end));
            }
            (CHANNEL_CONTROL, control_msg::SERVICE_DISCOVERY_REQUEST) => {
                let req = proto::ServiceDiscoveryRequest::decode(body)?;
                if let Some(select) = self.display_selector.take() {
                    let id = req.phone_info.as_ref().and_then(|p| p.instance_id.as_deref()).filter(|s| !s.is_empty());
                    let (main, generation) = select(id);
                    self.main = main;
                    self.generation = Some(generation);
                }
                self.report.service_discovery_received = true;
                self.send_service_discovery()?;
            }
            (_, control_msg::CHANNEL_OPEN_REQUEST) => {
                // 通道开请求到达在**目标通道**上（ch1-9，不是 ch0）——帧头通道即线上编号
                let req = proto::ChannelOpenRequest::decode(body)?;
                let wire_channel = channel;
                self.report.channels_opened.push(wire_channel);
                self.report
                    .channel_services
                    .push((wire_channel, req.service_id));
                let resp = proto::ChannelOpenResponse {
                    status: proto::MessageStatus::Success as i32,
                    ..Default::default()
                };
                // 应答发在目标通道上 + CONTROL 标志（0x0f）——
                // 非零通道的控制帧需要 CONTROL 位，否则 Android 不识别
                // （aa-proxy-rs 实证："Without CONTROL, Android may not treat
                //   our CHANNEL_OPEN_RESPONSE as a channel-control frame"）
                self.send_encrypted_control(
                    channel,
                    control_msg::CHANNEL_OPEN_RESPONSE,
                    &proto::channel_open_response_bytes(&resp)?,
                )?;
            }
            (CHANNEL_CONTROL, control_msg::PING_REQUEST) => {
                let req = proto::PingRequest::decode(body)?;
                let resp = proto::PingResponse {
                    timestamp: req.timestamp,
                    ..Default::default()
                };
                self.report.pings += 1;
                self.send_encrypted(
                    CHANNEL_CONTROL,
                    control_msg::PING_RESPONSE,
                    &proto::ping_response_bytes(&resp)?,
                )?;
            }
            (CHANNEL_CONTROL, control_msg::PING_RESPONSE) => {
                self.on_ping_response();
            }
            (CHANNEL_CONTROL, control_msg::AUDIO_FOCUS_REQUEST) => {
                // 手机请求音频焦点 → 回应镜像状态（RELEASE→LOSS(3)；GAIN 类→GAIN(1)）。
                // 之前恒回 GAIN 导致 0x12 风暴（手机重复请求释放确认，10k+/30s 实测）
                let req = proto::aap_protobuf::service::control::message::AudioFocusRequest::decode(body)?;
                if std::env::var_os("AAC_AUDIO_TRACE").is_some() {
                    eprintln!("[audio] AA focus request={}", req.audio_focus_type);
                }
                let state = match req.audio_focus_type {
                    4 => 3, // RELEASE → LOSS
                    _ => 1,      // GAIN 系 → GAIN
                };
                let resp = proto::aap_protobuf::service::control::message::AudioFocusNotification {
                    focus_state: state,
                    unsolicited: Some(false),
                };
                self.send_encrypted(
                    CHANNEL_CONTROL,
                    control_msg::AUDIO_FOCUS_NOTIFICATION,
                    &proto::audio_focus_notification_bytes(&resp)?,
                )?;
            }
            (CHANNEL_CONTROL, control_msg::NAV_FOCUS_REQUEST) => {
                // 手机请求导航焦点 → 授予 PROJECTED
                let resp = proto::NavFocusNotification {
                    focus_type: proto::NavFocusType::NavFocusProjected as i32,
                    ..Default::default()
                };
                self.send_encrypted(
                    CHANNEL_CONTROL,
                    14, // MESSAGE_NAV_FOCUS_NOTIFICATION
                    &proto::nav_focus_notification_bytes(&resp)?,
                )?;
            }
            (9, av_msg::SETUP_REQUEST) => {
                self.send_encrypted(9, av_msg::CONFIG, &[0x08, 0x02, 0x10, 0x02, 0x18, 0x00])?;
            }
            (9, av_msg::MICROPHONE_REQUEST) => {
                use proto::aap_protobuf::service::media::source::message::MicrophoneRequest;
                let request = MicrophoneRequest::decode(body)?;
                eprintln!("[mic] AA request open={}", request.open);
                if !request.open {
                    self.mic_open = false;
                    self.mic_pending = None;
                    if let Some(source) = &self.microphone { source.set_request(None); }
                    self.microphone_response(true)?;
                } else if self.mic_open {
                    self.microphone_response(true)?;
                } else if self.mic_pending.is_none() {
                    if let Some(source) = &self.microphone {
                        self.mic_session = self.mic_session.wrapping_add(1);
                        self.mic_limit = request.max_unacked.unwrap_or(2).clamp(1, 5) as u32;
                        self.mic_credit = self.mic_limit;
                        let at = Instant::now();
                        source.set_request(Some(at));
                        self.mic_pending = Some(at);
                    } else {
                        self.microphone_response(false)?;
                    }
                }
            }
            (9, av_msg::ACK) => {
                use proto::aap_protobuf::service::media::source::message::Ack;
                let ack = Ack::decode(body)?;
                if ack.session_id == self.mic_session {
                    self.mic_credit = self.mic_credit.saturating_add(ack.ack.unwrap_or(1)).min(self.mic_limit);
                }
            }
            // AV 通道 setup 请求（ch2 视频 H264 / ch4 导航语音 / ch5 媒体音频 PCM /
            // 仪表显示屏视频——同一套应答）
            (2 | 4 | 5 | CLUSTER_VIDEO_CHANNEL, av_msg::SETUP_REQUEST) => {
                // 回 Config(0x8003)——DHU 实测形态：`08 02 10 02 18 00`，
                // Config proto 权威语义（aasdk media/shared/message/Config.proto）：
                //   field1 status=2（STATUS_READY）、field2 max_unacked=2、
                //   field3 configuration_indices=[0]（选 SDR 声明的第 0 号配置）
                // 帧类型 = SPECIFIC（aasdk VideoMediaSinkService::sendChannelSetupResponse）
                let config = vec![0x08, 0x02, 0x10, 0x02, 0x18, 0x00];
                self.send_encrypted(channel, av_msg::CONFIG, &config)?;
                if channel == 2 {
                    self.report.main_setup = true;
                    self.main_setup_at.get_or_insert_with(Instant::now);
                }
                // 视频通道：DHU 实测在 CONFIG 后**主动**宣告焦点
                // （VideoFocusNotification{PROJECTED, unsolicited=true}，gdb dump
                // tx-15 `8008 0801 1001`）——授权后的正式流程手机不发 REQUEST
                // 等宿主宣告（焦点是宿主权威）；无授权的降级流程手机才发 REQUEST
                if channel == 2 {
                    let focus = vec![0x08, 0x01, 0x10, 0x01];
                    self.send_encrypted(2, av_msg::VIDEO_FOCUS_NOTIFICATION, &focus)?;
                }
                if channel == CLUSTER_VIDEO_CHANNEL {
                    // 仪表显示屏同理：配置就绪后主动宣告焦点（DHU 2.1 的仪表板屏
                    // 配置 StartupFocus=true——手机只在焦点授予后才为这块屏出画面）
                    let focus = vec![0x08, 0x01, 0x10, 0x01];
                    self.send_encrypted(CLUSTER_VIDEO_CHANNEL, av_msg::VIDEO_FOCUS_NOTIFICATION, &focus)?;
                }
            }
            // ch1 传感器请求：手机请求 HU 提供传感器数据
            // （实测 type=13 DRIVING_STATUS / type=10 NIGHT_MODE，period=0 尽快）
            (1, sensor_msg::REQUEST) => {
                // SensorRequest{type, min_update_period} → SensorResponse{status}
                // status=0 = STATUS_SUCCESS（aasdk shared/MessageStatus.proto）
                // 帧类型 = SPECIFIC（服务消息，非通道控制）
                let resp = vec![0x08, 0x00];
                self.send_encrypted(1, sensor_msg::RESPONSE, &resp)?;
                // 立即跟一拍 SENSOR_BATCH（驾驶状态 + 当前日夜）：
                // 无驾驶状态数据 AA 卡保守加载画面（launcher 不渲染 app 列表，实测）
                self.sensors_started = true;
                self.send_sensor_batch()?;
            }
            // AV 流开始（手机→HU）：Start{session_id, configuration_index}
            (2 | 4 | 5 | CLUSTER_VIDEO_CHANNEL, av_msg::START_INDICATION) => {
                // proto: field1 session_id(varint)、field2 configuration_index(varint)
                let sid = proto_varint(body, 1).unwrap_or(0);
                if matches!(channel, 4 | 5) && std::env::var_os("AAC_AUDIO_TRACE").is_some() {
                    eprintln!("[audio] AA ch{channel} START config={:?}", proto_varint(body, 2));
                }
                self.av_sessions.insert(channel, sid as i32);
            }
            (2 | 4 | 5 | CLUSTER_VIDEO_CHANNEL, av_msg::STOP_INDICATION) => {
                if matches!(channel, 4 | 5) && std::env::var_os("AAC_AUDIO_TRACE").is_some() {
                    eprintln!("[audio] AA ch{channel} STOP");
                }
                self.av_sessions.remove(&channel);
            }
            // AV 编码器配置（SPS/PPS）：AADUMP 落盘（Annex-B 原样）
            (2 | 4 | 5 | CLUSTER_VIDEO_CHANNEL, av_msg::CODEC_CONFIG) => {
                if channel == 2 || channel == CLUSTER_VIDEO_CHANNEL {
                    // Phase 2：视频事件出口（编码配置 → AirPlay 屏幕流转发方）
                    if let (Some(ev), Some(sink)) = (
                        crate::video_pipeline::on_av_message(channel, msg_type, body),
                        self.video_sink_for(channel),
                    ) {
                        let ev = match (channel, self.generation, ev) {
                            (2, Some(generation), crate::video_pipeline::VideoEvent::Config(data)) => {
                                crate::video_pipeline::VideoEvent::MainConfig { display: self.main, generation, data }
                            }
                            (_, _, ev) => ev,
                        };
                        let _ = sink.send(ev);
                    }
                    if channel == 2 {
                    if let Some(path) = std::env::var("AADUMP").ok() {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                            let _ = f.write_all(body);
                        }
                    }
                    }
                }
            }
            // AV 数据消息：完成重组后才确认一次，不逐片确认。
            (2 | 4 | 5 | CLUSTER_VIDEO_CHANNEL, av_msg::DATA) => {
                // AADUMP：视频流落盘（Annex-B 原样，跳过 DATA 头 8B 时戳）
                if channel == 2 && body.len() > 8 {
                    if let Some(path) = std::env::var("AADUMP").ok() {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                            let _ = f.write_all(&body[8..]);
                        }
                    }
                }
                if let Some(&sid) = self.av_sessions.get(&channel) {
                    // S25 AA 18.1：累计值达到 4096 后拆链，音频和视频均可独立触发。
                    let mut ack = Vec::with_capacity(4);
                    push_varint_field(&mut ack, 1, sid as u64);
                    push_varint_field(&mut ack, 2, 1);
                    self.send_encrypted(channel, av_msg::ACK, &ack)?;
                }
                // Phase 2：视频事件出口（帧 → AirPlay 屏幕流转发方；主屏与仪表显示屏）
                if let Some(ev) = crate::video_pipeline::video_event(
                    channel, msg_type, body, channel == 2 && self.main.uses_hevc(),
                ) {
                    if channel == 2 && matches!(ev, crate::video_pipeline::VideoEvent::Frame { is_keyframe: true, .. }) {
                        self.report.main_keyframe = true;
                        if let Some(notify) = self.on_picture.take() { notify(); }
                    }
                    if let Some(sink) = self.video_sink_for(channel) { let _ = sink.send(ev); }
                }
                // Phase 2：音频事件出口（ch4 导航/ch5 媒体 PCM → AirPlay 音频流）
                if let (Some(ev), Some(sink)) = (
                    crate::audio_pipeline::on_av_message(channel, msg_type, body),
                    self.audio_sink.as_ref(),
                ) {
                    let _ = sink.send(ev);
                }
            }
            // ch2 / 仪表显示屏视频焦点请求：手机请求投屏焦点（mode=1 PROJECTED）
            (2 | CLUSTER_VIDEO_CHANNEL, av_msg::VIDEO_FOCUS_REQUEST) => {
                // VideoFocusRequestNotification{mode, reason} → 回 VideoFocusNotification：
                // focus=1（VIDEO_FOCUS_PROJECTED 授予）+ unsolicited=false
                // 帧类型 = SPECIFIC（aasdk VideoMediaSinkService::sendVideoFocusIndication）
                let resp = vec![0x08, 0x01, 0x10, 0x00];
                self.send_encrypted(channel, av_msg::VIDEO_FOCUS_NOTIFICATION, &resp)?;
            }
            // ch3（主屏）/ ch11（仪表显示屏）按键绑定请求：手机声明它可注入的键码表
            (3 | CLUSTER_INPUT_CHANNEL, input_msg::KEY_BINDING_REQUEST) => {
                if std::env::var_os("AAC_INPUT_TRACE").is_some() {
                    use proto::aap_protobuf::service::media::sink::message::KeyBindingRequest;
                    if let Ok(request) = KeyBindingRequest::decode(body) {
                        eprintln!("[aahost] ch{channel} 绑定旋钮={} 确认={} 方向键={}",
                            request.keycodes.contains(&65536), request.keycodes.contains(&23),
                            (19..=22).all(|key| request.keycodes.contains(&key)));
                    }
                }
                // KeyBindingRequest{keycodes} → KeyBindingResponse{status=0}
                // 帧类型 = SPECIFIC（aasdk InputSourceService 49/62 行）
                let resp = vec![0x08, 0x00];
                self.send_encrypted(channel, input_msg::KEY_BINDING_RESPONSE, &resp)?;
            }
            // ch6 导航状态（Trip 数据，NavigationStatusMessageId 族）——结构化解码
            // + Trip→RGI 映射（1c 真数据链：ch6 语义 → rgi::aa_trip → 信件字节）
            // 消息 ID 权威语义（aasdk NavigationStatusMessageId + 实测）：
            //   0x8003 NAVIGATION_STATUS{status: 0=UNAVAILABLE/1=ACTIVE/2=INACTIVE/3=REROUTING}
            //   0x8006 NAVIGATION_STATE{steps{maneuver{type}, road{name}, cue{alternate_text}}, destinations}
            //   0x8007 NAVIGATION_CURRENT_POSITION{step_distance{distance{meters,display_value,display_units}, time_to_step_seconds}}
            (6, 0x8001..=0x8007) => {
                // ch6 NavigationStatus 族 → NavPipeline（与回放/测试共用实现）。
                // 观测日志与 report 计数保留在会话层（协议侧职责）
                match msg_type {
                    // 仪表会话起止：手机在支持图像的仪表上开始 / 停止投送（无需应答）
                    0x8001 => {
                        self.report.cluster_starts += 1;
                        eprintln!("[aahost] NAV 仪表：手机开始仪表会话（InstrumentClusterStart）");
                    }
                    0x8002 => {
                        self.report.cluster_stops += 1;
                        eprintln!("[aahost] NAV 仪表：手机结束仪表会话（InstrumentClusterStop）");
                    }
                    // 已弃用的转向 / 距离事件（ENUM 型仪表消费）：只计数
                    0x8004 | 0x8005 => {
                        self.report.nav_turn_events += 1;
                    }
                    0x8003 => {
                        use proto::aap_protobuf::service::navigationstatus::message::NavigationStatus;
                        if let Ok(m) = NavigationStatus::decode(body) {
                            let s = match m.status {
                                1 => "ACTIVE", 2 => "INACTIVE", 3 => "REROUTING", _ => "UNAVAILABLE",
                            };
                            self.report.nav_status = m.status;
                            eprintln!("[aahost] NAV 状态: {s}");
                        }
                    }
                    0x8006 => {
                        use proto::aap_protobuf::service::navigationstatus::message::NavigationState;
                        if let Ok(m) = NavigationState::decode(body) {
                            for step in &m.steps {
                                let mtype = step.maneuver.as_ref().and_then(|x| x.r#type).unwrap_or(0);
                                let road = step.road.as_ref().and_then(|r| r.name.clone());
                                let cue = step.cue.as_ref().and_then(|c| c.alternate_text.first().cloned());
                                let lanes: Vec<String> = step
                                    .lanes
                                    .iter()
                                    .map(|l| {
                                        format!(
                                            "{:?}",
                                            l.lane_directions.iter().map(|d| (d.shape, d.is_highlighted)).collect::<Vec<_>>()
                                        )
                                    })
                                    .collect();
                                eprintln!(
                                    "[aahost] NAV step 机动=type:{mtype} 道路={road:?} 提示={cue:?} 车道={lanes:?} ({}B)",
                                    body.len()
                                );
                            }
                            self.report.nav_maneuvers += 1;
                        }
                    }
                    0x8007 => {
                        use proto::aap_protobuf::service::navigationstatus::message::NavigationCurrentPosition;
                        if let Ok(m) = NavigationCurrentPosition::decode(body) {
                            if let Some(sd) = m.step_distance.as_ref() {
                                let meters = sd.distance.as_ref().and_then(|d| d.meters).unwrap_or(0);
                                let secs = sd.time_to_step_seconds.unwrap_or(0);
                                eprintln!("[aahost] NAV 位置: 剩余 {meters}m ETA {secs}s");
                            }
                            self.report.nav_positions += 1;
                        }
                    }
                    _ => {}
                }
                // AACH6DUMP=<file>：ch6 原始消息落盘（与回放 fixture 同一容器格式，
                // `nav_pipeline::load_replay` 可读）——实抓字段形状用
                if let Ok(path) = std::env::var("AACH6DUMP") {
                    use std::io::Write as _;
                    let mut record = Vec::with_capacity(6 + body.len());
                    record.extend_from_slice(&msg_type.to_be_bytes());
                    record.extend_from_slice(&(body.len() as u32).to_be_bytes());
                    record.extend_from_slice(body);
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                        let _ = f.write_all(&record);
                    }
                }
                if let Some(letter) = self.nav_pipeline.on_message(msg_type, body) {
                    self.nav_flush_letter = Some(letter);
                    self.flush_nav_snapshot();
                }
            }
            _ => {
                // 其余未知消息：v1 记录
                if self.report.channels_opened.contains(&channel) {
                    self.report.nav_data_messages += 1;
                }
            }
        }
        Ok(None)
    }

    /// 驾驶员侧在 SDR 中声明，需在运行本次 AA 会话前指定。
    pub fn set_right_hand_drive(&mut self, right_hand_drive: bool) {
        self.right_hand_drive = right_hand_drive;
    }

    /// 本次 AA 会话开始时的日夜状态。
    pub fn set_initial_night_mode(&mut self, night_mode: bool) {
        self.night_mode = night_mode;
    }

    /// 在手机发来服务发现请求时选择主屏配置。只有偏好匹配可使用这个可选实例标识。
    pub fn set_display_selector(&mut self, selector: impl FnOnce(Option<&str>) -> (MainDisplay, u64) + Send + 'static) {
        self.display_selector = Some(Box::new(selector));
    }

    /// 第一个主屏关键帧到达时通知引导进程；普通 TCP 连接或仅建链不算投影成功。
    pub fn on_first_picture(&mut self, callback: impl FnOnce() + Send + 'static) {
        self.on_picture = Some(Box::new(callback));
    }

    /// 设置主屏分辨率；视频配置与触摸范围使用同一档。
    pub fn set_main_resolution(&mut self, resolution: ClusterResolution) {
        self.main = resolution.into();
    }

    /// 在服务发现前同步主屏编码档位及有效画幅。
    pub fn set_main_display(&mut self, display: MainDisplay) {
        self.main = display;
    }

    /// 主屏的视频配置：800x480@60fps H264_BP、密度 160（DHU 623B 实抓同值）。
    /// 仪表显示屏沿用同一配置，只把帧率改成 30。
    fn main_video_config() -> proto::aap_protobuf::service::media::sink::message::VideoConfiguration {
        use proto::aap_protobuf::service::media::shared::message::UiConfig;
        proto::aap_protobuf::service::media::sink::message::VideoConfiguration {
            codec_resolution: Some(1),   // VIDEO_800x480
            frame_rate: Some(1),         // VIDEO_FPS_60
            width_margin: Some(0),
            height_margin: Some(0),
            density: Some(160),
            decoder_additional_depth: Some(0),
            viewing_distance: Some(500),
            pixel_aspect_ratio_e4: Some(10000),
            real_density: Some(160),
            video_codec_type: Some(3),   // MEDIA_CODEC_VIDEO_H264_BP
            ui_config: Some(UiConfig::default()),
        }
    }

    /// 构造并发送服务发现响应（九服务全集 + 导航 IMAGE 型）。
    /// 构造我方 SDR（默认形态）——服务集/配置逐字段对齐 DHU 623B 实抓
    /// （手机已验证接受的形态），身份换 AACourier。
    ///
    /// 字段值出处：fixtures/dhu-sdr.bin 的字段级解析（wireless-protocol.md §8.2
    /// 记录）+ aasdk proto 权威语义：
    /// - 9 服务：sensor(1: location/night/driving) / video(2: 800x480@60 H264
    ///   density160) / input(3: 键码表 + 触屏 800x480) / 导航播报(4: GUIDANCE，
    ///   PCM 16k/48k 单声道) / 媒体音乐(5: MEDIA，PCM 48k 双声道) /
    ///   navstatus(6: IMAGE 型 500ms) / phone(7: 空声明) / vendor(8: 白名单) /
    ///   mic source(9: PCM 16k)
    /// - PingConfiguration{3000, 1000, 200, 5}
    fn build_our_sdr(
        developer_identity: bool,
        main: MainDisplay,
        cluster: Option<ClusterResolution>,
        right_hand_drive: bool,
    ) -> proto::ServiceDiscoveryResponse {
        use proto::aap_protobuf::service::control::message::{
            ConnectionConfiguration, HeadUnitInfo, PingConfiguration,
        };
        use proto::aap_protobuf::service::media::shared::message::AudioConfiguration;
        use proto::aap_protobuf::service::media::sink::MediaSinkService;
        use proto::aap_protobuf::service::media::source::MediaSourceService;
        use proto::aap_protobuf::service::inputsource::InputSourceService;
        use proto::aap_protobuf::service::inputsource::input_source_service::TouchScreen;
        use proto::aap_protobuf::service::navigationstatus::NavigationStatusService;
        use proto::aap_protobuf::service::phonestatus::PhoneStatusService;
        let (make, model) = if developer_identity {
            (crate::DEVELOPER_MAKE, crate::DEVELOPER_MODEL)
        } else {
            ("AACourier", "courier-host")
        };
        use proto::aap_protobuf::service::sensorsource::message::Sensor;
        use proto::aap_protobuf::service::sensorsource::SensorSourceService;
        use proto::aap_protobuf::service::vendorextension::VendorExtensionService;
        use proto::aap_protobuf::service::Service;

        // ① sensor（服务 1）：location + night mode + driving status
        let sensor = SensorSourceService {
            sensors: vec![
                Sensor { sensor_type: 1 },
                Sensor { sensor_type: 10 },
                Sensor { sensor_type: 13 },
            ],
            location_characterization: Some(256),
            supported_fuel_types: vec![1],
            ..Default::default()
        };

        // ② 主屏使用车机宽高比；仪表屏独立声明，不继承主屏留白。
        let (width, height) = main.visible();
        let (w, h) = main.codec.size();
        let mut video_config = Self::main_video_config();
        video_config.codec_resolution = Some(main.codec.codec_resolution());
        if main.uses_hevc() {
            video_config.frame_rate = Some(2); // VIDEO_FPS_30
            video_config.video_codec_type = Some(7); // MEDIA_CODEC_VIDEO_H265
        }
        if (w, h) != (width, height) {
            use proto::aap_protobuf::service::media::shared::message::Insets;
            let (dx, dy) = (w - width, h - height);
            let (left, top) = ((dx / 2) & !1, (dy / 2) & !1);
            video_config.width_margin = Some(dx);
            video_config.height_margin = Some(dy);
            video_config.ui_config.get_or_insert_default().margins = Some(Insets {
                left: Some(left), right: Some(dx - left),
                top: Some(top), bottom: Some(dy - top),
            });
        }
        let video = MediaSinkService {
            available_type: main.uses_hevc().then_some(7),
            video_configs: vec![video_config],
            display_id: Some(0),
            display_type: Some(0),           // DISPLAY_TYPE_MAIN
            ..Default::default()
        };

        // ③ input（服务 3）：键码表 = DHU 实抓的 38 键码 ∪ CarPlay HID 翻译表
        //    能产出的全部键码（媒体 / 音量 / 语音 / 导航 / 文字输入——
        //    crate::input::translated_keycodes）。手机只接受已声明的键码。
        let mut keycodes: Vec<i32> = vec![
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
            21, 22, 23, 81, 84, 85, 87, 88, 126, 127, 268, 269, 270, 271, 65536,
            65537, 65538, 65540,
        ];
        keycodes.extend(crate::input::translated_keycodes());
        keycodes.sort_unstable();
        keycodes.dedup();
        let input = InputSourceService {
            keycodes_supported: keycodes,
            touchscreen: vec![TouchScreen {
                width: width as i32,
                height: height as i32,
                r#type: Some(2),             // RESISTIVE（对齐 DHU 声明值）
                is_secondary: Some(false),
            }],
            display_id: Some(0),
            ..Default::default()
        };

        // ④/⑤ 音频 sink（服务 4/5）。audio_type = AA `AudioStreamType`
        //    （GUIDANCE=1 / SYSTEM_AUDIO=2 / MEDIA=3 / TELEPHONY=4）：
        //    服务 4 = 导航播报（16k/48k 单声道），服务 5 = 媒体音乐（48k 双声道）。
        //    2026-12-13 真机更正：此前把两者标反（见 audio_pipeline 模块文档）。
        let guidance_audio = MediaSinkService {
            available_type: Some(1),           // PCM
            audio_type: Some(audio_stream::GUIDANCE),
            audio_configs: vec![
                AudioConfiguration { sampling_rate: 16000, number_of_bits: 16, number_of_channels: 1 },
                AudioConfiguration { sampling_rate: 48000, number_of_bits: 16, number_of_channels: 1 },
            ],
            ..Default::default()
        };
        let media_audio = MediaSinkService {
            available_type: Some(1),
            audio_type: Some(audio_stream::MEDIA),
            audio_configs: vec![AudioConfiguration {
                sampling_rate: 48000,
                number_of_bits: 16,
                number_of_channels: 2,
            }],
            ..Default::default()
        };

        // ⑥ 导航状态（服务 6）：IMAGE 型 500ms（DHU 同款声明）
        let nav = NavigationStatusService {
            minimum_interval_ms: 500,
            r#type: 1,                         // IMAGE
            image_options: Some(
                proto::aap_protobuf::service::navigationstatus::navigation_status_service::ImageOptions {
                    height: 100,
                    width: 100,
                    colour_depth_bits: 16,
                },
            ),
        };

        // ⑦ phone（服务 7）：空声明（占位，DHU 同款）
        let phone = PhoneStatusService::default();

        // ⑧ vendor（服务 8）：DHU 的 example 白名单原样（协议兼容占位）
        let vendor = VendorExtensionService {
            name: "com.example.android.projection".into(),
            package_white_list: vec!["com.example.echovendor".into()],
            data: None,
        };

        // ⑨ mic source（服务 9）：PCM 16k 单声道
        let mic = MediaSourceService {
            available_type: Some(1),
            audio_config: Some(AudioConfiguration {
                sampling_rate: 16000,
                number_of_bits: 16,
                number_of_channels: 1,
            }),
            available_while_in_call: None,
        };

        let mut channels = vec![
            Service { id: 1, sensor_source_service: Some(sensor), ..Default::default() },
            Service { id: 2, media_sink_service: Some(video), ..Default::default() },
            Service { id: 3, input_source_service: Some(input), ..Default::default() },
            Service { id: 4, media_sink_service: Some(guidance_audio), ..Default::default() },
            Service { id: 5, media_sink_service: Some(media_audio), ..Default::default() },
            Service { id: 6, navigation_status_service: Some(nav), ..Default::default() },
            Service { id: 7, phone_status_service: Some(phone), ..Default::default() },
            Service { id: 8, vendor_extension_service: Some(vendor), ..Default::default() },
            Service { id: 9, media_source_service: Some(mic), ..Default::default() },
        ];
        if let Some(resolution) = cluster {
            // ⑩/⑪ 仪表显示屏（可选）：display_id = 1、display_type = CLUSTER 的第二个
            // 视频 sink + 它的输入源（方向键 + 副触屏）。形态对齐 DHU 2.1 的
            // 仪表板屏配置（800x480@30）与 aa-proxy-rs 的 display injection；
            // 分辨率取调用方指定的那一档。
            let (width, height) = resolution.size();
            channels.push(Service {
                id: CLUSTER_VIDEO_CHANNEL as i32,
                media_sink_service: Some(MediaSinkService {
                    available_type: Some(3), // H264_BP
                    video_configs: vec![proto::aap_protobuf::service::media::sink::message::VideoConfiguration {
                        codec_resolution: Some(resolution.codec_resolution()),
                        frame_rate: Some(2), // VIDEO_FPS_30
                        ..Self::main_video_config()
                    }],
                    display_id: Some(1),
                    display_type: Some(1), // DISPLAY_TYPE_CLUSTER
                    ..Default::default()
                }),
                ..Default::default()
            });
            channels.push(Service {
                id: CLUSTER_INPUT_CHANNEL as i32,
                input_source_service: Some(InputSourceService {
                    keycodes_supported: vec![
                        19, 20, 21, 22, 23, // 方向键 + 确认
                        crate::input::ZOOM_IN_KEYCODE as i32,
                        crate::input::ZOOM_OUT_KEYCODE as i32,
                    ],
                    touchscreen: vec![TouchScreen {
                        width: width as i32,
                        height: height as i32,
                        r#type: Some(2),
                        is_secondary: Some(true),
                    }],
                    display_id: Some(1),
                    ..Default::default() },
                ),
                ..Default::default()
            });
        }
        proto::ServiceDiscoveryResponse {
            channels,
            // 身份：AACourier（非 DHU 伪装；deprecated 字段同步填齐——部分
            // AA 版本仍读旧字段）。开发者身份只换品牌/型号四处
            make: Some(make.into()),
            model: Some(model.into()),
            year: Some("2026".into()),
            vehicle_id: Some("aacourier-0001-0001-0001-000000000001".into()),
            driver_position: Some(i32::from(right_hand_drive)),
             head_unit_make: Some(make.into()),
             head_unit_model: Some(model.into()),
            head_unit_software_build: Some("2026-12-04".into()),
            head_unit_software_version: Some("0.1.0".into()),
            session_configuration: Some(0),
            display_name: Some("AACourier".into()),
            probe_for_support: Some(false),
            can_play_native_media_during_vr: None,
            connection_configuration: Some(ConnectionConfiguration {
                ping_configuration: Some(PingConfiguration {
                    timeout_ms: Some(3000),
                    interval_ms: Some(1000),
                    high_latency_threshold_ms: Some(200),
                    tracked_ping_count: Some(5),
                }),
                ..Default::default()
            }),
            headunit_info: Some(HeadUnitInfo {
                make: Some(make.into()),
                model: Some(model.into()),
                year: Some("2026".into()),
                vehicle_id: Some("aacourier-0001-0001-0001-000000000001".into()),
                head_unit_make: Some(make.into()),
                head_unit_model: Some(model.into()),
                head_unit_software_build: Some("2026-12-04".into()),
                head_unit_software_version: Some("0.1.0".into()),
            }),
        }
    }

    fn send_service_discovery(&mut self) -> Result<(), SessionError> {
        // AASDR 环境变量：默认 `ours`（我方构造——pi 板形态的正式身份，真机
        // 验收过的九服务形态）；`dhu` = 重放 gdb 抓取的 623B 对照资产（A/B 基线）
        let body: Vec<u8> = if std::env::var("AASDR").as_deref() == Ok("dhu") {
            // fixtures 文件含 [00 06] 消息类型前缀（gdb 从 encryptionPipeline 抓的原始形态），
            // send_encrypted 会自己加前缀——跳过头 2 字节
            let bytes = include_bytes!("../fixtures/dhu-sdr.bin");
            bytes[2..].to_vec()
        } else {
            let sdr = Self::build_our_sdr(self.developer_identity, self.main, self.cluster, self.right_hand_drive);
            proto::service_discovery_response_bytes(&sdr)?
        };
        self.report.discovery_responded = true;
        self.send_encrypted(CHANNEL_CONTROL, control_msg::SERVICE_DISCOVERY_RESPONSE, &body)?;
        // DHU 时序（gdb 实测）：SDR 后主动发 AUDIO_FOCUS_NOTIFICATION(state=3)
        let focus = proto::aap_protobuf::service::control::message::AudioFocusNotification {
            focus_state: 3,
            unsolicited: Some(false),
        };
        self.send_encrypted(
            CHANNEL_CONTROL,
            control_msg::AUDIO_FOCUS_NOTIFICATION,
            &proto::audio_focus_notification_bytes(&focus)?,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod sdr_tests {
    use super::*;

    /// 把 SDR 构造逻辑抽出来供测试（与 send_service_discovery 同源）。
    fn build_sdr() -> proto::ServiceDiscoveryResponse {
        use proto::aap_protobuf::service as svc;
        proto::ServiceDiscoveryResponse {
            channels: vec![
                svc::Service {
                    id: 12, // aasdk ChannelId::NAVIGATION_STATUS
                    navigation_status_service: Some(svc::navigationstatus::NavigationStatusService {
                        minimum_interval_ms: 1000,
                        r#type: 2,
                        image_options: None,
                    }),
                    ..Default::default()
                },
                svc::Service {
                    id: 1, // aasdk ChannelId::SENSOR（DHU 2.0 实测同值）
                    sensor_source_service: Some(svc::sensorsource::SensorSourceService {
                        sensors: vec![
                            svc::sensorsource::message::Sensor { sensor_type: 1 },  // LOCATION（手机必需）
                            svc::sensorsource::message::Sensor { sensor_type: 10 }, // NIGHT_MODE
                            svc::sensorsource::message::Sensor { sensor_type: 13 }, // DRIVING_STATUS
                        ],
                        location_characterization: Some(256),
                        supported_fuel_types: vec![1],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                svc::Service {
                    id: 8, // aasdk ChannelId::INPUT_SOURCE
                    input_source_service: Some(svc::inputsource::InputSourceService {
                        touchscreen: vec![svc::inputsource::input_source_service::TouchScreen {
                            width: 800,
                            height: 480,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                svc::Service {
                    id: 3, // aasdk ChannelId::MEDIA_SINK_VIDEO
                    media_sink_service: Some(svc::media::sink::MediaSinkService {
                        available_type: Some(3),
                        available_while_in_call: Some(true),
                        video_configs: vec![svc::media::sink::message::VideoConfiguration {
                            codec_resolution: Some(1),
                            frame_rate: Some(2),
                            width_margin: Some(0),
                            height_margin: Some(0),
                            density: Some(160),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            ],
            driver_position: Some(0),
            display_name: Some("AACourier".into()),
            probe_for_support: Some(false),
            ..Default::default()
        }
    }

    #[test]
    fn sdr_encodes_and_dumps() {
        use prost::Message as _;
        let resp = build_sdr();
        let bytes = resp.encode_to_vec();
        println!("SDR {} bytes: {}", bytes.len(), bytes.iter().map(|b| format!("{b:02x}")).collect::<String>());
        assert!(bytes.len() > 80); // 精简构造（省略部分服务字段），足够验证结构
        // 回环解码（构造集已对齐 DHU：nav id=6, sensor id=1, input id=3, video id=2）
        let back = proto::ServiceDiscoveryResponse::decode(bytes.as_slice()).unwrap();
        assert_eq!(back.channels.len(), 4);
        assert!(back.channels.iter().all(|c| c.id >= 1 && c.id <= 12));
    }

    #[test]
    fn native_sdr_matches_both_physical_dimensions() {
        let main = MainDisplay::native(2732, 794).unwrap();
        let sdr = AaHostSession::build_our_sdr(false, main, None, false);
        let sink = sdr.channels[1].media_sink_service.as_ref().unwrap();
        let cfg = &sink.video_configs[0];
        assert_eq!((cfg.codec_resolution, cfg.frame_rate), (Some(5), Some(2)));
        assert_eq!((sink.available_type, cfg.video_codec_type), (Some(7), Some(7)));
        let edges = cfg.ui_config.as_ref().unwrap().margins.as_ref().unwrap();
        assert_eq!((edges.left, edges.right), (Some(554), Some(554)));
        assert_eq!((edges.top, edges.bottom), (Some(682), Some(684)));
        assert_eq!(cfg.width_margin, Some(1108));
        assert_eq!(cfg.height_margin, Some(1366));
        let touch = &sdr.channels[2].input_source_service.as_ref().unwrap().touchscreen[0];
        assert_eq!((touch.width, touch.height), (2732, 794));
        assert_eq!(MainDisplay::native(1920, 720).unwrap().codec, ClusterResolution::W1920H1080);
        assert!(MainDisplay::native(4096, 1080).is_none());
        assert!(MainDisplay::native(2731, 794).is_none());
    }

    #[test]
    fn wide_sdr_matches_the_visible_screen_without_cropping_cluster() {
        use prost::Message;
        let main = MainDisplay::fit(ClusterResolution::W1920H1080, 2732, 794);
        let sdr = AaHostSession::build_our_sdr(false, main, Some(ClusterResolution::W1920H1080), false);
        let decoded = proto::ServiceDiscoveryResponse::decode(sdr.encode_to_vec().as_slice()).unwrap();
        let config = |i: usize| &decoded.channels[i].media_sink_service.as_ref().unwrap().video_configs[0];
        assert_eq!((config(1).codec_resolution, config(1).height_margin), (Some(3), Some(522)));
        let insets = config(1).ui_config.as_ref().unwrap().margins.as_ref().unwrap();
        assert_eq!((insets.top, insets.bottom), (Some(260), Some(262)));
        assert_eq!(config(9).height_margin, Some(0));
        let touch = &decoded.channels[2].input_source_service.as_ref().unwrap().touchscreen[0];
        assert_eq!((touch.width, touch.height), (1920, 558));
        assert_eq!(MainDisplay::fit(main.codec, 0, 0).visible(), (1920, 1080));
    }

    /// 我方完整构造（AASDR=ours 路径）与 DHU 623B 重放的 A/B：服务集一致、
    /// 身份字段区分。真机已验证两形态均被 AA 17.8 接受（九通道全开 +
    /// 视频流 + ch6 真数据 + 车侧 RGI 校验全过，2026-12-04）。
    #[test]
    fn our_sdr_full_form_matches_dhu_service_set() {
        use prost::Message as _;
        let ours = AaHostSession::build_our_sdr(false, ClusterResolution::DEFAULT.into(), None, false);
        let bytes = ours.encode_to_vec();
        // 编码体量与 DHU 623B 同量级（同服务集 + 完整身份字段）
        assert!(
            bytes.len() > 400,
            "完整构造应有 DHU 同级体量，实际 {}B",
            bytes.len()
        );
        // 服务集：1-9 全声明（与 DHU 623B 一致）
        let ids: Vec<i32> = ours.channels.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7, 8, 9]);
        // 关键服务配置抽查（视频 H264 800x480、导航状态 500ms、传感器三件套）
        let video = ours.channels.iter().find(|c| c.id == 2).unwrap();
        let vc = video.media_sink_service.as_ref().unwrap().video_configs[0].clone();
        assert_eq!(vc.codec_resolution, Some(1)); // VIDEO_800x480
        assert_eq!(vc.video_codec_type, Some(3)); // H264_BP
        let nav = ours.channels.iter().find(|c| c.id == 6).unwrap();
        let ns = nav.navigation_status_service.as_ref().unwrap();
        assert_eq!(ns.minimum_interval_ms, 500);
        let sensor = ours.channels.iter().find(|c| c.id == 1).unwrap();
        let ss = sensor.sensor_source_service.as_ref().unwrap();
        let types: Vec<i32> = ss.sensors.iter().map(|s| s.sensor_type).collect();
        assert_eq!(types, vec![1, 10, 13]); // location / night / driving
        // 身份：AACourier（非 DHU 伪装）
        assert_eq!(ours.make.as_deref(), Some("AACourier"));
        assert_eq!(ours.model.as_deref(), Some("courier-host"));
        assert_eq!(ours.display_name.as_deref(), Some("AACourier"));
        // 音频通道语义（2026-12-13 真机更正）：服务 4 = 导航播报、服务 5 = 媒体。
        // 与 DHU 623B 实抓逐项对上，并钉住通道 → 流类型的对应关系。
        let audio_type = |sdr: &proto::ServiceDiscoveryResponse, id: i32| -> i32 {
            sdr.channels
                .iter()
                .find(|c| c.id == id)
                .and_then(|c| c.media_sink_service.as_ref())
                .and_then(|m| m.audio_type)
                .unwrap_or(-1)
        };
        assert_eq!(audio_type(&ours, 4), audio_stream::GUIDANCE, "服务 4 应是导航播报");
        assert_eq!(audio_type(&ours, 5), audio_stream::MEDIA, "服务 5 应是媒体音乐");
        let dhu_bytes = include_bytes!("../fixtures/dhu-sdr.bin");
        let dhu_now = proto::ServiceDiscoveryResponse::decode(&dhu_bytes[2..]).unwrap();
        assert_eq!(audio_type(&dhu_now, 4), audio_stream::GUIDANCE, "DHU 实抓：服务 4 = GUIDANCE");
        assert_eq!(audio_type(&dhu_now, 5), audio_stream::MEDIA, "DHU 实抓：服务 5 = MEDIA");
        // 管道层的通道归属与之一致
        let sample = [0u8; 10];
        assert!(matches!(
            crate::audio_pipeline::on_av_message(4, 0x0000, &sample),
            Some(crate::audio_pipeline::AudioEvent::Guidance { .. })
        ));
        assert!(matches!(
            crate::audio_pipeline::on_av_message(5, 0x0000, &sample),
            Some(crate::audio_pipeline::AudioEvent::Media { .. })
        ));
        // DHU 重放资产保持可解码（A/B 基线）
        let dhu = include_bytes!("../fixtures/dhu-sdr.bin");
        let dhu_dec = proto::ServiceDiscoveryResponse::decode(&dhu[2..]).unwrap();
        assert_eq!(dhu_dec.channels.len(), 9);
        assert_eq!(dhu_dec.make.as_deref(), Some("Google"));
    }

    /// 仪表屏的分辨率可以指定：服务 10 的 `codec_resolution` 与输入源的副触屏尺寸随之变化。
    #[test]
    fn cluster_display_resolution_is_configurable() {
        let ours = AaHostSession::build_our_sdr(false, ClusterResolution::DEFAULT.into(), Some(ClusterResolution::W1280H720), false);
        let sink = ours.channels[9].media_sink_service.as_ref().expect("服务 10 是媒体 sink");
        assert_eq!(sink.video_configs[0].codec_resolution, Some(2), "VIDEO_1280x720");
        let input = ours.channels[10].input_source_service.as_ref().expect("服务 11 是输入源");
        assert_eq!((input.touchscreen[0].width, input.touchscreen[0].height), (1280, 720));
    }

    /// 给车机的仪表屏挑分辨率：AA 只有固定几档，取面积不小于它约三分之二的最小一档。
    #[test]
    fn cluster_resolution_is_chosen_from_the_fixed_set() {
        assert_eq!(ClusterResolution::for_display(800, 480), ClusterResolution::W800H480);
        assert_eq!(ClusterResolution::for_display(1088, 480), ClusterResolution::W800H480, "面积不到最小一档的 1.5 倍");
        assert_eq!(ClusterResolution::for_display(1440, 540), ClusterResolution::W1280H720);
        assert_eq!(ClusterResolution::for_display(1920, 720), ClusterResolution::W1280H720);
        assert_eq!(ClusterResolution::for_display(1920, 1080), ClusterResolution::W1920H1080);
        assert_eq!(ClusterResolution::for_display(3840, 2160), ClusterResolution::W3840X2160);
        assert_eq!(ClusterResolution::for_display(7680, 4320), ClusterResolution::W3840X2160, "超过最大一档");
        assert_eq!(ClusterResolution::W800H480.codec_resolution(), 1);
        assert_eq!(ClusterResolution::W3840X2160.codec_resolution(), 5);
    }

    /// 仪表显示屏声明：在九服务之后追加服务 10（视频 sink：display_id=1、
    /// display_type=CLUSTER、800x480@30 H264）与 11（输入源：方向键 + 副触屏）；
    /// 原有九项不变。
    #[test]
    fn cluster_display_appends_video_and_input_services() {
        use prost::Message as _;
        let ours = AaHostSession::build_our_sdr(false, ClusterResolution::DEFAULT.into(), Some(ClusterResolution::DEFAULT), false);
        let ids: Vec<i32> = ours.channels.iter().map(|c| c.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]);
        let cluster = &ours.channels[9];
        let sink = cluster.media_sink_service.as_ref().expect("服务 10 应是媒体 sink");
        assert_eq!(sink.display_id, Some(1));
        assert_eq!(sink.display_type, Some(1), "DISPLAY_TYPE_CLUSTER");
        assert_eq!(sink.available_type, Some(3), "H264_BP");
        let cfg = &sink.video_configs[0];
        assert_eq!((cfg.codec_resolution, cfg.frame_rate, cfg.video_codec_type), (Some(1), Some(2), Some(3)));
        let input = &ours.channels[10];
        let source = input.input_source_service.as_ref().expect("服务 11 应是输入源");
        assert_eq!(source.display_id, Some(1));
        assert_eq!(source.keycodes_supported, vec![19, 20, 21, 22, 23, 168, 169]);
        assert_eq!(source.touchscreen[0].is_secondary, Some(true));
        // 主屏不受影响；SDR 可编码
        let main = ours.channels[1].media_sink_service.as_ref().unwrap();
        assert_eq!((main.display_id, main.display_type), (Some(0), Some(0)));
        assert!(ours.encode_to_vec().len() > 400);
    }

    /// 开发者身份：只换品牌/型号（含 headunit_info 旧字段），服务集与
    /// AACourier 身份逐项一致。
    #[test]
    fn developer_identity_only_swaps_make_and_model() {
        let ours = AaHostSession::build_our_sdr(false, ClusterResolution::DEFAULT.into(), None, false);
        let dev = AaHostSession::build_our_sdr(true, ClusterResolution::DEFAULT.into(), None, false);
        assert_eq!(dev.make.as_deref(), Some(crate::DEVELOPER_MAKE));
        assert_eq!(dev.model.as_deref(), Some(crate::DEVELOPER_MODEL));
        assert_eq!(dev.head_unit_make.as_deref(), Some(crate::DEVELOPER_MAKE));
        assert_eq!(dev.head_unit_model.as_deref(), Some(crate::DEVELOPER_MODEL));
        let info = dev.headunit_info.as_ref().unwrap();
        assert_eq!(info.make.as_deref(), Some(crate::DEVELOPER_MAKE));
        assert_eq!(info.model.as_deref(), Some(crate::DEVELOPER_MODEL));
        assert_eq!(info.head_unit_make.as_deref(), Some(crate::DEVELOPER_MAKE));
        assert_eq!(info.head_unit_model.as_deref(), Some(crate::DEVELOPER_MODEL));
        // 服务集不变
        let ids = |s: &proto::ServiceDiscoveryResponse| {
            s.channels.iter().map(|c| c.id).collect::<Vec<i32>>()
        };
        assert_eq!(ids(&ours), ids(&dev));
        assert_eq!(dev.channels.len(), 9);
        assert_eq!(dev.display_name.as_deref(), Some("AACourier"));
        assert_eq!(ours.make.as_deref(), Some("AACourier"));
        assert_eq!(ours.model.as_deref(), Some("courier-host"));
    }
}
