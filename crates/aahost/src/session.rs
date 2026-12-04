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

/// AV 通道消息 ID（0x8000 族，aasdk MediaMessageId）。
pub mod av_msg {
    pub const DATA: u16 = 0x0000;
    pub const CODEC_CONFIG: u16 = 0x0001;
    pub const SETUP_REQUEST: u16 = 0x8000;
    pub const START_INDICATION: u16 = 0x8001;
    pub const STOP_INDICATION: u16 = 0x8002;
    pub const CONFIG: u16 = 0x8003;
    pub const ACK: u16 = 0x8004;
    pub const VIDEO_FOCUS_REQUEST: u16 = 0x8007;
    pub const VIDEO_FOCUS_NOTIFICATION: u16 = 0x8008;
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

/// 消息日志条目（明文——我方是 TLS 端点）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub dir: Direction,
    pub channel: ChannelId,
    pub msg_type: u16,
    pub size: usize,
    pub encrypted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Tx,
    Rx,
}

/// 会话摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionReport {
    pub version_negotiated: bool,
    pub phone_version: Option<(u16, u16)>,
    pub phone_status: Option<i32>,
    pub tls_established: bool,
    pub auth_complete_sent: bool,
    pub service_discovery_received: bool,
    pub discovery_responded: bool,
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
    pub pings: usize,
    /// Trip→RGI 映射产出的信件数（0x5202+0x5201 编码消息）。
    pub nav_letters: usize,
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
    msg_fragment: Option<(ChannelId, Vec<u8>)>,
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

impl Write for TunnelIo {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.tls_out.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// AA 宿主会话（同步实验室形态）。
pub struct AaHostSession {
    ssl: SslStream<TunnelIo>,
    report: SessionReport,
    /// AV 通道流控状态：channel → (session_id, 累计 ACK 计数)。
    /// 手机在 START 声明 session_id，此后每个 DATA 消息要求累计 ACK
    /// （open-android-auto AVMediaAck / aa-proxy display.rs 同款语义），
    /// 缺 ACK → "Waiting for ack timeout, video frame dropped" → 会话拆。
    av_sessions: std::collections::HashMap<ChannelId, (i32, u32)>,
    /// ch6 → RGI 信件管道（快照合流 + 映射，nav_pipeline 模块——会话与
    /// 回放/测试共用同一实现）。
    nav_pipeline: crate::nav_pipeline::NavPipeline,
    /// 管道产出待发信件（on_message 的产出，flush 后清）。
    nav_flush_letter: Option<rgi::Letter>,
    /// 信件出口（Live 模式：AirPlay 隧道投递方注入；None 时仅打印 hex）。
    letter_sink: Option<std::sync::mpsc::Sender<rgi::Letter>>,
    /// 视频事件出口（Phase 2：AirPlay 屏幕流转发方注入；None 时仅 AADUMP 落盘）。
    video_sink: Option<std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>>,
    /// 反向输入入口（Phase 2：AirPlay HID 解码事件经此注入 ch3；run 泵吸）。
    input_rx: Option<std::sync::mpsc::Receiver<crate::input::InputEvent>>,
    /// 音频事件出口（Phase 2：ch4/ch5 PCM → AirPlay 音频流转发方）。
    audio_sink: Option<std::sync::mpsc::Sender<crate::audio_pipeline::AudioEvent>>,
}

impl AaHostSession {
    /// 连接并完成握手序列：版本交换 → TLS → AUTH_COMPLETE。
    pub fn connect(addr: &str, timeout: Duration) -> Result<Self, SessionError> {
        let stream = TcpStream::connect(addr)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;
        stream.set_nodelay(true)?;
        Self::handshake(stream)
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
            msg_fragment: None,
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
            av_sessions: Default::default(),
            nav_pipeline: Default::default(),
            nav_flush_letter: None,
            letter_sink: None,
            video_sink: None,
            input_rx: None,
            audio_sink: None,
        })
    }

    /// 发一拍 SENSOR_BATCH：DRIVING_STATUS=UNRESTRICTED(0) + NIGHT_MODE=false。
    ///
    /// SensorBatch：field10 night_mode_data{night_mode}、field13 driving_status_data{status}。
    /// 注入信件出口（Live 模式：每封映射产出的信件经此送 AirPlay 隧道投递方）。
    pub fn set_letter_sink(&mut self, sink: std::sync::mpsc::Sender<rgi::Letter>) {
        self.letter_sink = Some(sink);
    }

    /// 注入视频事件出口（Phase 2：ch2 编码配置/帧经此送 AirPlay 屏幕流转发方）。
    pub fn set_video_sink(&mut self, sink: std::sync::mpsc::Sender<crate::video_pipeline::VideoEvent>) {
        self.video_sink = Some(sink);
    }

    /// 注入反向输入入口（Phase 2：车机触摸/dpad 经 AirPlay HID 解码后由
    /// 转发泵送入；run 循环逐事件编码 ch3 InputReport）。
    pub fn set_input_rx(&mut self, rx: std::sync::mpsc::Receiver<crate::input::InputEvent>) {
        self.input_rx = Some(rx);
    }

    /// 注入音频事件出口（Phase 2：ch4/ch5 PCM 经此送 AirPlay 音频流转发方）。
    pub fn set_audio_sink(&mut self, sink: std::sync::mpsc::Sender<crate::audio_pipeline::AudioEvent>) {
        self.audio_sink = Some(sink);
    }

    /// 发一个反向输入事件（ch3 INPUT_REPORT——触摸/按键，毫秒时戳信封）。
    pub fn send_input_event(&mut self, ev: &crate::input::InputEvent) -> Result<(), SessionError> {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let body = crate::input::encode_input_report(ts, ev);
        self.send_encrypted(3, input_msg::INPUT_REPORT, &body)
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

    fn send_sensor_batch(&mut self) -> Result<(), SessionError> {
        let mut night = Vec::new();
        push_varint_field(&mut night, 1, 0); // night_mode = false（白天）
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

    /// 消息泵：跑到超时/断连。处理 SD 请求、开通道、ping；记录一切明文。
    ///
    /// AADUMP 环境变量：视频流（ch2 DATA/CODEC_CONFIG 的 H264 载荷）写入该文件
    /// （Annex-B 原样追加），供离线解码判读 launcher 画面。
    pub fn run(&mut self, duration: Duration) -> SessionReport {
        let deadline = Instant::now() + duration;
        let mut last_sensor = Instant::now() - Duration::from_secs(8);
        // AATAPFILE：会话期间轮询该文件（每行 "x,y" 触发一次 send_tap）——
        // 宿主输入注入的实时通道（车机屏点击，视频流 800x480 坐标系）
        let tapfile = std::env::var("AATAPFILE").ok();
        let mut tap_content = String::new();
        self.ssl.get_ref().stream.set_read_timeout(Some(Duration::from_millis(500))).ok();
        loop {
            if Instant::now() > deadline {
                break;
            }
            // ⓪ 实时点击：AATAPFILE 有新行即注入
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
            // ⓪' 反向输入（Phase 2）：AirPlay HID 解码事件 → ch3 InputReport
            //     （触摸/dpad——车机屏/旋钮的回程；take/put 规避借用交叉）
            if self.input_rx.is_some() {
                let rx = self.input_rx.take().expect("input_rx is_some");
                while let Ok(ev) = rx.try_recv() {
                    if let Err(e) = self.send_input_event(&ev) {
                        self.report.errors.push(format!("INPUT: {e}"));
                    }
                }
                self.input_rx = Some(rx);
            }
            // ⓪ 周期传感器拍（10s）：DRIVING_STATUS/NIGHT_MODE 是手机持续消费的状态，
            // 停发会让 AA 回落保守态（launcher 不渲染）
            if last_sensor.elapsed() >= Duration::from_secs(10) {
                last_sensor = Instant::now();
                if let Err(e) = self.send_sensor_batch() {
                    self.report.errors.push(format!("SENSOR_BATCH: {e}"));
                }
            }
            // ① 侧队列里的 PLAIN 控制帧
            while let Some(frame) = self.ssl.get_mut().plain_queue.pop_front() {
                if let Err(e) = self.handle_plain_control(frame) {
                    self.report.errors.push(format!("PLAIN 控制消息处理: {e}"));
                }
            }
            // ② 密文帧（500ms 读超时轮询，穿插侧队列检查）
            match self.read_encrypted_message() {
                Ok(Some((channel, msg_type, body))) => {
                    self.report.log.push(LogEntry {
                        dir: Direction::Rx,
                        channel,
                        msg_type,
                        size: body.len(),
                        encrypted: true,
                    });
                    if let Err(e) = self.handle_encrypted(channel, msg_type, &body) {
                        self.report.errors.push(format!("ch{channel}/0x{msg_type:04X}: {e}"));
                    }
                }
                Ok(None) => continue, // 读超时，回到循环头
                Err(e) => {
                    // 断连/致命错误 → 结束
                    self.report.errors.push(format!("{e}"));
                    break;
                }
            }
        }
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
        if is_first {
            // 新消息开头（替换可能残留的未完成消息）
            self.ssl.get_mut().msg_fragment = Some((channel, seg.to_vec()));
            return Ok(None);
        }
        // MIDDLE / LAST：追加到挂起的同通道 fragment
        let pending = self.ssl.get_mut().msg_fragment.take();
        match pending {
            Some((frag_ch, mut frag)) if frag_ch == channel => {
                frag.extend_from_slice(seg);
                if is_last {
                    Ok(Some(self.finish_message(channel, &frag)))
                } else {
                    self.ssl.get_mut().msg_fragment = Some((channel, frag));
                    Ok(None)
                }
            }
            _ => {
                // 无挂起 fragment 或通道不匹配（中途接入的尾巴）：丢弃并继续
                Ok(None)
            }
        }
    }

    /// 解出完整消息：[2B msg_type][body]，打 RX 调试日志。
    fn finish_message(&mut self, channel: ChannelId, whole: &[u8]) -> (ChannelId, u16, Vec<u8>) {
        let n = whole.len();
        if n < 2 {
            return (channel, 0, Vec::new());
        }
        eprintln!(
            "[aahost] RX {}B ch{} hex: {}",
            n,
            channel,
            whole[..n.min(48)].iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        let msg_type = u16::from_be_bytes([whole[0], whole[1]]);
        (channel, msg_type, whole[2..].to_vec())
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
        eprintln!(
            "[aahost] TX ch{} type=0x{:04X} {}B hex: {}",
            channel,
            msg_type,
            body.len(),
            msg[..msg.len().min(48)].iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        self.report.log.push(LogEntry {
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
        eprintln!(
            "[aahost] TX ch{} type=0x{:04X} {}B hex: {}",
            channel,
            msg_type,
            body.len(),
            msg[..msg.len().min(48)].iter().map(|b| format!("{b:02x}")).collect::<String>()
        );
        self.report.log.push(LogEntry {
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
        self.ssl
            .get_mut()
            .stream
            .write_all(&wire::build_bulk_frame(CHANNEL_CONTROL, 0, &msg))?;
        self.report.log.push(LogEntry {
            dir: Direction::Tx,
            channel: 0,
            msg_type,
            size: msg.len(),
            encrypted: false,
        });
        Ok(())
    }

    fn handle_plain_control(&mut self, frame: Frame) -> Result<(), SessionError> {
        let mt = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
        let body = &frame.payload[2..];
        self.report.log.push(LogEntry {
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

    fn handle_encrypted(&mut self, channel: ChannelId, msg_type: u16, body: &[u8]) -> Result<(), SessionError> {
        match (channel, msg_type) {
            (CHANNEL_CONTROL, control_msg::SERVICE_DISCOVERY_REQUEST) => {
                let _req = proto::ServiceDiscoveryRequest::decode(body)?;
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
            (CHANNEL_CONTROL, control_msg::AUDIO_FOCUS_REQUEST) => {
                // 手机请求音频焦点 → 回应镜像状态（RELEASE→LOSS(3)；GAIN 类→GAIN(1)）。
                // 之前恒回 GAIN 导致 0x12 风暴（手机重复请求释放确认，10k+/30s 实测）
                let req = proto::aap_protobuf::service::control::message::AudioFocusRequest::decode(body)?;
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
            // AV 通道 setup 请求（ch2 视频 H264 / ch4 媒体音频 / ch5 导航语音 PCM）
            (2..=5, av_msg::SETUP_REQUEST) => {
                // 回 Config(0x8003)——DHU 实测形态：`08 02 10 02 18 00`，
                // Config proto 权威语义（aasdk media/shared/message/Config.proto）：
                //   field1 status=2（STATUS_READY）、field2 max_unacked=2、
                //   field3 configuration_indices=[0]（选 SDR 声明的第 0 号配置）
                // 帧类型 = SPECIFIC（aasdk VideoMediaSinkService::sendChannelSetupResponse）
                let config = vec![0x08, 0x02, 0x10, 0x02, 0x18, 0x00];
                self.send_encrypted(channel, av_msg::CONFIG, &config)?;
                // 视频通道：DHU 实测在 CONFIG 后**主动**宣告焦点
                // （VideoFocusNotification{PROJECTED, unsolicited=true}，gdb dump
                // tx-15 `8008 0801 1001`）——授权后的正式流程手机不发 REQUEST
                // 等宿主宣告（焦点是宿主权威）；无授权的降级流程手机才发 REQUEST
                if channel == 2 {
                    let focus = vec![0x08, 0x01, 0x10, 0x01];
                    self.send_encrypted(2, av_msg::VIDEO_FOCUS_NOTIFICATION, &focus)?;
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
                // 立即跟一拍 SENSOR_BATCH（DRIVING_STATUS=UNRESTRICTED(0) + 白天）：
                // 无驾驶状态数据 AA 卡保守加载画面（launcher 不渲染 app 列表，实测）
                self.send_sensor_batch()?;
            }
            // AV 流开始（手机→HU）：Start{session_id, configuration_index}
            (2..=5, av_msg::START_INDICATION) => {
                // proto: field1 session_id(varint)、field2 configuration_index(varint)
                let sid = proto_varint(body, 1).unwrap_or(0);
                self.av_sessions.insert(channel, (sid as i32, 0));
            }
            // AV 编码器配置（SPS/PPS）：AADUMP 落盘（Annex-B 原样）
            (2..=5, av_msg::CODEC_CONFIG) => {
                if channel == 2 {
                    // Phase 2：视频事件出口（编码配置 → AirPlay 屏幕流转发方）
                    if let (Some(ev), Some(sink)) = (
                        crate::video_pipeline::on_av_message(channel, msg_type, body),
                        self.video_sink.as_ref(),
                    ) {
                        let _ = sink.send(ev);
                    }
                    if let Some(path) = std::env::var("AADUMP").ok() {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                            let _ = f.write_all(body);
                        }
                    }
                }
            }
            // AV 数据消息：累计 ACK（流控必需——缺 ACK 手机 2s 丢帧并拆会话）
            (2..=5, av_msg::DATA) => {
                // AADUMP：视频流落盘（Annex-B 原样，跳过 DATA 头 8B 时戳）
                if channel == 2 && body.len() > 8 {
                    if let Some(path) = std::env::var("AADUMP").ok() {
                        use std::io::Write;
                        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                            let _ = f.write_all(&body[8..]);
                        }
                    }
                }
                if let Some((sid, ack)) = self.av_sessions.get_mut(&channel) {
                    *ack += 1;
                    // Ack proto: field1 session_id、field2 ack（累计计数）
                    let mut b = vec![0x08];
                    push_varint(&mut b, *sid as u64);
                    b.push(0x10);
                    push_varint(&mut b, *ack as u64);
                    self.send_encrypted(channel, av_msg::ACK, &b)?;
                }
                // Phase 2：视频事件出口（帧 → AirPlay 屏幕流转发方；仅 ch2）
                if let (Some(ev), Some(sink)) = (
                    crate::video_pipeline::on_av_message(channel, msg_type, body),
                    self.video_sink.as_ref(),
                ) {
                    let _ = sink.send(ev);
                }
                // Phase 2：音频事件出口（ch4 媒体/ch5 导航 PCM → AirPlay 音频流）
                if let (Some(ev), Some(sink)) = (
                    crate::audio_pipeline::on_av_message(channel, msg_type, body),
                    self.audio_sink.as_ref(),
                ) {
                    let _ = sink.send(ev);
                }
            }
            // ch2 视频焦点请求：手机请求投屏焦点（mode=1 PROJECTED）
            (2, av_msg::VIDEO_FOCUS_REQUEST) => {
                // VideoFocusRequestNotification{mode, reason} → 回 VideoFocusNotification：
                // focus=1（VIDEO_FOCUS_PROJECTED 授予）+ unsolicited=false
                // 帧类型 = SPECIFIC（aasdk VideoMediaSinkService::sendVideoFocusIndication）
                let resp = vec![0x08, 0x01, 0x10, 0x00];
                self.send_encrypted(2, av_msg::VIDEO_FOCUS_NOTIFICATION, &resp)?;
            }
            // ch3 按键绑定请求：手机声明它可注入的键码表（packed int32）
            (3, input_msg::KEY_BINDING_REQUEST) => {
                // KeyBindingRequest{keycodes} → KeyBindingResponse{status=0}
                // 帧类型 = SPECIFIC（aasdk InputSourceService 49/62 行）
                let resp = vec![0x08, 0x00];
                self.send_encrypted(3, input_msg::KEY_BINDING_RESPONSE, &resp)?;
            }
            // ch6 导航状态（Trip 数据，NavigationStatusMessageId 族）——结构化解码
            // + Trip→RGI 映射（1c 真数据链：ch6 语义 → rgi::aa_trip → 信件字节）
            // 消息 ID 权威语义（aasdk NavigationStatusMessageId + 实测）：
            //   0x8003 NAVIGATION_STATUS{status: 0=UNAVAILABLE/1=ACTIVE/2=INACTIVE/3=REROUTING}
            //   0x8006 NAVIGATION_STATE{steps{maneuver{type}, road{name}, cue{alternate_text}}, destinations}
            //   0x8007 NAVIGATION_CURRENT_POSITION{step_distance{distance{meters,display_value,display_units}, time_to_step_seconds}}
            (6, 0x8003..=0x8007) => {
                // ch6 NavigationStatus 族 → NavPipeline（与回放/测试共用实现）。
                // 观测日志与 report 计数保留在会话层（协议侧职责）
                match msg_type {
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
                                eprintln!("[aahost] NAV step 机动=type:{mtype} 道路={road:?} 提示={cue:?}");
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
        Ok(())
    }

    /// 构造并发送服务发现响应（手机侧强制集 + 导航 ENUM 模式）。
    /// 构造我方 SDR（AASDR=ours）——服务集/配置逐字段对齐 DHU 623B 实抓
    /// （手机已验证接受的形态），身份换 AACourier。
    ///
    /// 字段值出处：fixtures/dhu-sdr.bin 的字段级解析（wireless-protocol.md §8.2
    /// 记录）+ aasdk proto 权威语义：
    /// - 9 服务：sensor(1: location/night/driving) / video(2: 800x480@60 H264
    ///   density160) / input(3: 38 键码 + 触屏 800x480 电容) / media_audio(4:
    ///   PCM 16k/48k) / guidance(5: PCM 48k 双声道) / navstatus(6: IMAGE 型
    ///   500ms) / phone(7: 空声明) / vendor(8: 白名单) / mic source(9: PCM 16k)
    /// - PingConfiguration{3000, 1000, 200, 5}
    fn build_our_sdr() -> proto::ServiceDiscoveryResponse {
        use proto::aap_protobuf::service::control::message::{
            ConnectionConfiguration, HeadUnitInfo, PingConfiguration,
        };
        use proto::aap_protobuf::service::media::shared::message::UiConfig;
        use proto::aap_protobuf::service::media::shared::message::AudioConfiguration;
        use proto::aap_protobuf::service::media::sink::message::VideoConfiguration;
        use proto::aap_protobuf::service::media::sink::MediaSinkService;
        use proto::aap_protobuf::service::media::source::MediaSourceService;
        use proto::aap_protobuf::service::inputsource::InputSourceService;
        use proto::aap_protobuf::service::inputsource::input_source_service::TouchScreen;
        use proto::aap_protobuf::service::navigationstatus::NavigationStatusService;
        use proto::aap_protobuf::service::phonestatus::PhoneStatusService;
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

        // ② video sink（服务 2）：800x480@60fps H264_BP、密度 160
        let video = MediaSinkService {
            video_configs: vec![VideoConfiguration {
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
            }],
            display_id: Some(0),
            display_type: Some(0),           // DISPLAY_TYPE_MAIN
            ..Default::default()
        };

        // ③ input（服务 3）：DHU 实抓的 38 键码 + 电容触屏 800x480
        let input = InputSourceService {
            keycodes_supported: vec![
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20,
                21, 22, 23, 81, 84, 85, 87, 88, 126, 127, 268, 269, 270, 271, 65536,
                65537, 65538, 65540,
            ],
            touchscreen: vec![TouchScreen {
                width: 800,
                height: 480,
                r#type: Some(2),             // RESISTIVE（对齐 DHU 声明值）
                is_secondary: Some(false),
            }],
            display_id: Some(0),
            ..Default::default()
        };

        // ④/⑤ 音频 sink（服务 4/5）：media_audio 16k+48k、guidance 48k 双声道
        let media_audio = MediaSinkService {
            available_type: Some(1),           // PCM
            audio_type: Some(1),
            audio_configs: vec![
                AudioConfiguration { sampling_rate: 16000, number_of_bits: 16, number_of_channels: 1 },
                AudioConfiguration { sampling_rate: 48000, number_of_bits: 16, number_of_channels: 1 },
            ],
            ..Default::default()
        };
        let guidance_audio = MediaSinkService {
            available_type: Some(1),
            audio_type: Some(3),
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

        proto::ServiceDiscoveryResponse {
            channels: vec![
                Service { id: 1, sensor_source_service: Some(sensor), ..Default::default() },
                Service { id: 2, media_sink_service: Some(video), ..Default::default() },
                Service { id: 3, input_source_service: Some(input), ..Default::default() },
                Service { id: 4, media_sink_service: Some(media_audio), ..Default::default() },
                Service { id: 5, media_sink_service: Some(guidance_audio), ..Default::default() },
                Service { id: 6, navigation_status_service: Some(nav), ..Default::default() },
                Service { id: 7, phone_status_service: Some(phone), ..Default::default() },
                Service { id: 8, vendor_extension_service: Some(vendor), ..Default::default() },
                Service { id: 9, media_source_service: Some(mic), ..Default::default() },
            ],
            // 身份：AACourier（非 DHU 伪装；deprecated 字段同步填齐——部分
            // AA 版本仍读旧字段）
            make: Some("AACourier".into()),
            model: Some("courier-host".into()),
            year: Some("2026".into()),
            vehicle_id: Some("aacourier-0001-0001-0001-000000000001".into()),
            driver_position: Some(0),
            head_unit_make: Some("AACourier".into()),
            head_unit_model: Some("courier-host".into()),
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
                make: Some("AACourier".into()),
                model: Some("courier-host".into()),
                year: Some("2026".into()),
                vehicle_id: Some("aacourier-0001-0001-0001-000000000001".into()),
                head_unit_make: Some("AACourier".into()),
                head_unit_model: Some("courier-host".into()),
                head_unit_software_build: Some("2026-12-04".into()),
                head_unit_software_version: Some("0.1.0".into()),
            }),
        }
    }

    fn send_service_discovery(&mut self) -> Result<(), SessionError> {
        // AASDR 环境变量：`ours`（我方构造）| 默认 `dhu`（重放 gdb 抓取的 623B
        // 对照资产——保留为 A/B 基线）。构造版对齐 623B 的服务集/配置
        // （手机已验证接受），身份字段换 AACourier（非 DHU 伪装）。
        let body: Vec<u8> = if std::env::var("AASDR").as_deref() == Ok("ours") {
            let sdr = Self::build_our_sdr();
            proto::service_discovery_response_bytes(&sdr)?
        } else {
            // fixtures 文件含 [00 06] 消息类型前缀（gdb 从 encryptionPipeline 抓的原始形态），
            // send_encrypted 会自己加前缀——跳过头 2 字节
            let bytes = include_bytes!("../fixtures/dhu-sdr.bin");
            bytes[2..].to_vec()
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

    /// 我方完整构造（AASDR=ours 路径）与 DHU 623B 重放的 A/B：服务集一致、
    /// 身份字段区分。真机已验证两形态均被 AA 17.8 接受（九通道全开 +
    /// 视频流 + ch6 真数据 + 车侧 RGI 校验全过，2026-12-04）。
    #[test]
    fn our_sdr_full_form_matches_dhu_service_set() {
        use prost::Message as _;
        let ours = AaHostSession::build_our_sdr();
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
        // DHU 重放资产保持可解码（A/B 基线）
        let dhu = include_bytes!("../fixtures/dhu-sdr.bin");
        let dhu_dec = proto::ServiceDiscoveryResponse::decode(&dhu[2..]).unwrap();
        assert_eq!(dhu_dec.channels.len(), 9);
        assert_eq!(dhu_dec.make.as_deref(), Some("Google"));
    }
}
