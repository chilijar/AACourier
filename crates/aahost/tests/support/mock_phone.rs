//! 假手机：AA 协议"手机侧"（head unit server 角色）的独立实现，供集成测试
//! 脱离模拟器验证宿主侧的握手、分片重组与四流接收。
//!
//! 刻意不复用 `aahost::wire` / `session` 的成帧代码——两边各写各的，线格式
//! 才算被交叉验证过（与 testcar ↔ courier 的关系相同）。线格式依据：
//! aasdk Messenger + 本仓实抓向量（`wire.rs` 单测）。
//!
//! 行为对齐真机（模拟器 AA 17.8，2026-12-13 观察）：
//! - TLS 1.2（HU 为客户端，持 aasdk 开发证书；本侧证书自签——HU 不校验）
//! - 一帧一条 TLS 记录；大消息按 FIRST/MIDDLE/LAST 分片，每片独立记录
//! - 握手后流程：AUTH_COMPLETE → SDR_REQUEST → 九个通道的 ChannelOpenRequest →
//!   SENSOR_REQUEST / SETUP_REQUEST → 收到 Config 后发 Start 与媒体流
//! - 手机**不主动 ping**：保活 ping 由车机发起（明文 ch0），本侧应答
//!   （`set_paused` 后不应答 = 模拟对端已死而 TCP 未断）

#![allow(dead_code)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use openssl::bn::BigNum;
use prost::Message as _;
use openssl::pkey::{PKey, Private};
use openssl::rsa::Rsa;
use openssl::ssl::{
    Ssl, SslContext, SslContextBuilder, SslMethod, SslStream, SslVersion,
};
use openssl::x509::{X509Builder, X509NameBuilder};

// ─── 线格式常量 ───────────────────────────────────────────────────────────

const FIRST: u8 = 0x01;
const LAST: u8 = 0x02;
const BULK: u8 = FIRST | LAST;
const CONTROL: u8 = 0x04;
const ENCRYPTED: u8 = 0x08;

const VERSION_REQUEST: u16 = 1;
const VERSION_RESPONSE: u16 = 2;
const ENCAPSULATED_SSL: u16 = 3;
const AUTH_COMPLETE: u16 = 4;
const SDR_REQUEST: u16 = 5;
const SDR_RESPONSE: u16 = 6;
const CHANNEL_OPEN_REQUEST: u16 = 7;
const CHANNEL_OPEN_RESPONSE: u16 = 8;
const PING_REQUEST: u16 = 11;
const PING_RESPONSE: u16 = 12;

const AV_DATA: u16 = 0x0000;
const AV_CODEC_CONFIG: u16 = 0x0001;
const AV_SETUP_REQUEST: u16 = 0x8000;
const AV_START_INDICATION: u16 = 0x8001;
const AV_CONFIG: u16 = 0x8003;
const AV_STOP_INDICATION: u16 = 0x8002;
const AV_VIDEO_FOCUS_NOTIFICATION: u16 = 0x8008;
const AV_ACK: u16 = 0x8004;
const SENSOR_REQUEST: u16 = 0x8001;
const SENSOR_RESPONSE: u16 = 0x8002;
const INPUT_REPORT: u16 = 0x8001;

// ─── 成帧（独立实现） ─────────────────────────────────────────────────────

struct RawFrame {
    channel: u8,
    flags: u8,
    payload: Vec<u8>,
}

/// 带缓冲的帧读取：读超时打断半帧时不丢已收字节（`read_exact` 做不到）。
struct FrameReader {
    buf: Vec<u8>,
    pos: usize,
}

impl FrameReader {
    fn new() -> Self {
        Self { buf: Vec::new(), pos: 0 }
    }

    /// 从缓冲头部尝试解析一帧：返回 (帧, 消费字节数)；数据不足返回 None。
    fn try_parse(&self) -> Option<(RawFrame, usize)> {
        let b = &self.buf[self.pos..];
        if b.len() < 4 {
            return None;
        }
        let channel = b[0];
        let flags = b[1];
        let frame_size = u16::from_be_bytes([b[2], b[3]]) as usize;
        let first_fragment = flags & FIRST != 0 && flags & LAST == 0;
        let header_len = if first_fragment { 8 } else { 4 };
        if first_fragment && b.len() < 8 {
            return None;
        }
        if b.len() < header_len + frame_size {
            return None;
        }
        Some((
            RawFrame {
                channel,
                flags,
                payload: b[header_len..header_len + frame_size].to_vec(),
            },
            header_len + frame_size,
        ))
    }

    fn read_frame(&mut self, stream: &mut TcpStream) -> io::Result<RawFrame> {
        loop {
            if let Some((frame, used)) = self.try_parse() {
                self.pos += used;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
                return Ok(frame);
            }
            let mut tmp = [0u8; 65536];
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "连接关闭"));
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }
}

fn write_frame(
    stream: &mut TcpStream,
    channel: u8,
    flags: u8,
    payload: &[u8],
    total_size: Option<u32>,
) -> io::Result<()> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.push(channel);
    out.push(flags);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    if let Some(t) = total_size {
        out.extend_from_slice(&t.to_be_bytes());
    }
    out.extend_from_slice(payload);
    stream.write_all(&out)
}

// ─── TLS 之下的帧承载（HU 侧 TunnelIo 的镜像） ────────────────────────────

#[derive(Clone, Copy)]
enum OutMode {
    /// 握手期：ch0 明文帧，载荷 = [0x0003][TLS 记录]。
    Handshake,
    /// 应用期：ENCRYPTED 帧，载荷 = TLS 记录。
    Encrypted { channel: u8, control: bool },
}

struct PhoneIo {
    stream: TcpStream,
    reader: FrameReader,
    /// TLS 层产出累积（一帧一 flush）。
    out: Vec<u8>,
    out_mode: OutMode,
    /// 当前入站帧的 TLS 记录。
    in_buf: Vec<u8>,
    in_pos: usize,
    cur_channel: u8,
    cur_flags: u8,
    /// 到达的明文控制帧（AUTH_COMPLETE / 明文 ping）。
    plain: VecDeque<RawFrame>,
    /// 分片消息的明文层重组缓冲（按通道键控）。
    frag: Option<(u8, Vec<u8>)>,
}

/// 把 TLS 记录流切成单条记录（`[1B type][2B ver][2B len][body]`）。
fn tls_records(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 5 <= data.len() {
        let len = u16::from_be_bytes([data[i + 3], data[i + 4]]) as usize;
        let end = (i + 5 + len).min(data.len());
        out.push(&data[i..end]);
        i = end;
    }
    out
}

impl PhoneIo {
    fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            reader: FrameReader::new(),
            out: Vec::new(),
            out_mode: OutMode::Handshake,
            in_buf: Vec::new(),
            in_pos: 0,
            cur_channel: 0,
            cur_flags: 0,
            plain: VecDeque::new(),
            frag: None,
        }
    }

    /// 把累积的 TLS 产出按当前模式封帧发出（TLS 要读之前必发 = flight 完成）。
    fn flush(&mut self) -> io::Result<()> {
        if self.out.is_empty() {
            return Ok(());
        }
        let data = std::mem::take(&mut self.out);
        for rec in tls_records(&data) {
            match self.out_mode {
                OutMode::Handshake => {
                    let mut p = Vec::with_capacity(2 + rec.len());
                    p.extend_from_slice(&ENCAPSULATED_SSL.to_be_bytes());
                    p.extend_from_slice(rec);
                    write_frame(&mut self.stream, 0, BULK, &p, None)?;
                }
                OutMode::Encrypted { channel, control } => {
                    let flags = ENCRYPTED | BULK | if control { CONTROL } else { 0 };
                    write_frame(&mut self.stream, channel, flags, rec, None)?;
                }
            }
        }
        self.stream.flush()
    }
}

impl Read for PhoneIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.flush()?;
        while self.in_pos >= self.in_buf.len() {
            let f = self.reader.read_frame(&mut self.stream)?;
            let is_handshake = f.channel == 0
                && f.flags & ENCRYPTED == 0
                && f.payload.len() >= 2
                && f.payload[..2] == ENCAPSULATED_SSL.to_be_bytes();
            if is_handshake {
                self.in_buf = f.payload[2..].to_vec();
                self.in_pos = 0;
            } else if f.channel == 0 && f.flags & ENCRYPTED == 0 {
                // 其余明文控制帧：转交协议循环，继续取下一帧
                self.plain.push_back(f);
                continue;
            } else {
                self.in_buf = f.payload;
                self.in_pos = 0;
            }
            self.cur_channel = f.channel;
            self.cur_flags = f.flags;
        }
        let n = buf.len().min(self.in_buf.len() - self.in_pos);
        buf[..n].copy_from_slice(&self.in_buf[self.in_pos..self.in_pos + n]);
        self.in_pos += n;
        Ok(n)
    }
}

impl Write for PhoneIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.out.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn is_retryable(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted
    ) || e.raw_os_error() == Some(11)
}

// ─── 自签证书（TLS 1.2 服务端） ───────────────────────────────────────────

fn server_context() -> &'static SslContext {
    static CTX: OnceLock<SslContext> = OnceLock::new();
    CTX.get_or_init(|| {
        let rsa = Rsa::generate(2048).expect("rsa");
        let pkey: PKey<Private> = PKey::from_rsa(rsa).expect("pkey");
        let mut name = X509NameBuilder::new().expect("name");
        name.append_entry_by_text("CN", "mock-phone").expect("cn");
        let name = name.build();
        let mut builder = X509Builder::new().expect("x509");
        builder.set_version(2).expect("version");
        let serial = BigNum::from_dec_str("20261213").expect("bn");
        builder
            .set_serial_number(serial.to_asn1_integer().expect("int").as_ref())
            .expect("serial");
        builder.set_subject_name(&name).expect("subject");
        builder.set_issuer_name(&name).expect("issuer");
        builder.set_pubkey(&pkey).expect("pubkey");
        builder
            .set_not_before(openssl::asn1::Asn1Time::days_from_now(0).expect("time").as_ref())
            .expect("not_before");
        builder
            .set_not_after(openssl::asn1::Asn1Time::days_from_now(3650).expect("time").as_ref())
            .expect("not_after");
        builder.sign(&pkey, openssl::hash::MessageDigest::sha256()).expect("sign");
        let cert = builder.build();

        let mut b = SslContextBuilder::new(SslMethod::tls()).expect("ctx");
        b.set_certificate(&cert).expect("cert");
        b.set_private_key(&pkey).expect("key");
        // 对齐真机形态：TLS 1.2
        b.set_min_proto_version(Some(SslVersion::TLS1_2)).expect("min");
        b.set_max_proto_version(Some(SslVersion::TLS1_2)).expect("max");
        b.build()
    })
}

// ─── 观测与控制 ───────────────────────────────────────────────────────────

/// 假手机的观测记录（测试断言用）。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PhoneObs {
    /// 接受的 TCP 连接数。
    pub connections: usize,
    /// 完成 AUTH_COMPLETE 的会话数。
    pub authed: usize,
    /// 收到的 SDR 应答原始字节。
    pub sdr_response: Option<Vec<u8>>,
    /// 每次 SDR 选择的主屏档位与视频格式，按建链顺序。
    pub main_configs: Vec<(i32, i32)>,
    /// 收到 ChannelOpenResponse 的通道（按到达顺序）。
    pub channels_opened: Vec<u8>,
    /// 已应答的 ping 数。
    pub pings_answered: usize,
    /// 加密控制通道上收到的 ByeByeResponse 消息体。
    pub goodbye_responses: Vec<Vec<u8>>,
    /// 收到的 ACK：(通道, 会话号, ack 字段)，以手机视角检查音频流控。
    pub acks: Vec<(u8, u64, u64)>,
    pub sensor_responses: usize,
    pub sensor_batches: Vec<Vec<u8>>,
    pub configs: usize,
    /// Ch9 response and audio bodies, in wire order.
    pub microphone: Vec<(u16, Vec<u8>)>,
    /// 收到的 ch3 InputReport 数（宿主 → 手机 的反向输入）。
    pub input_reports: usize,
    pub cluster_input_reports: Vec<Vec<u8>>,
    /// 主屏按键绑定应答：(通道, 消息体)。
    pub key_binding_responses: Vec<(u8, Vec<u8>)>,
    /// 正常走完收尾的会话数。
    pub sessions_closed: usize,
    /// 收到的画面焦点通告：(通道, 消息体)，按到达顺序。
    pub focus_notifications: Vec<(u8, Vec<u8>)>,
    /// 因焦点 NATIVE → PROJECTED 交替而重启画面流的次数（= 宿主请手机补发关键帧）。
    pub video_restarts: usize,
}

/// 发给假手机连接线程的指令。
pub enum Cmd {
    /// 在指定通道上发一条消息（大消息自动分片）。
    Send { channel: u8, control: bool, msg_type: u16, body: Vec<u8> },
    /// 人工安排独立 TLS 记录的 AA 分片顺序。
    Fragment { channel: u8, flags: u8, total: Option<u32>, data: Vec<u8> },
    /// 主动断开当前连接（模拟手机端用户断开）。
    Close,
}

struct Inner {
    obs: Mutex<PhoneObs>,
    /// 楔死模式：接受连接但不应答（裸 TCP 探测占用单连接槽之后的形态）。
    wedged: AtomicBool,
    reject_hevc: AtomicBool,
    /// 暂停：不再发 ping 与媒体流，但保持连接（停滞看门狗的触发源）。
    paused: AtomicBool,
    stop: AtomicBool,
    cmd_tx: Mutex<Option<std::sync::mpsc::Sender<Cmd>>>,
}

/// 假手机（AA 手机侧，TCP 服务端）。
pub struct MockPhone {
    pub addr: SocketAddr,
    inner: Arc<Inner>,
}

impl MockPhone {
    /// 起一个监听随机本地端口的假手机。
    pub fn spawn() -> Self {
        Self::spawn_on("127.0.0.1:0".parse().unwrap())
    }

    pub fn spawn_on(addr: SocketAddr) -> Self {
        let listener = TcpListener::bind(addr).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("addr");
        let inner = Arc::new(Inner {
            obs: Mutex::new(PhoneObs::default()),
            wedged: AtomicBool::new(false),
            reject_hevc: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            cmd_tx: Mutex::new(None),
        });
        let inner2 = Arc::clone(&inner);
        std::thread::spawn(move || loop {
            if inner2.stop.load(Ordering::Relaxed) {
                return;
            }
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nodelay(true).expect("nodelay");
                    handle_connection(stream, &inner2);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(_) => return,
            }
        });
        Self { addr, inner }
    }

    /// 以"手机连入宿主监听"形态跑一轮：本端作 TCP 客户端连到 `hu`，随后
    /// 仍扮演协议上的手机侧（盒子无线形态的连接方向）。
    pub fn connect_to(&self, hu: SocketAddr) {
        self.connect_when_ready(hu, Duration::ZERO);
    }

    /// 与守护进程并发启动，监听建立之前的连接拒绝允许重试；不额外开探测连接。
    pub fn connect_when_ready(&self, hu: SocketAddr, timeout: Duration) {
        let start = Instant::now();
        let stream = loop {
            match TcpStream::connect(hu) {
                Ok(stream) => break stream,
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused && start.elapsed() < timeout => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("connect to HU listener: {e}"),
            }
        };
        stream.set_nodelay(true).expect("nodelay");
        let inner = Arc::clone(&self.inner);
        std::thread::spawn(move || handle_connection(stream, &inner));
    }

    pub fn set_wedged(&self, wedged: bool) {
        self.inner.wedged.store(wedged, Ordering::Relaxed);
    }

    pub fn reject_hevc(&self) {
        self.inner.reject_hevc.store(true, Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        self.inner.paused.store(paused, Ordering::Relaxed);
    }

    pub fn obs(&self) -> PhoneObs {
        self.inner.obs.lock().unwrap().clone()
    }

    fn command(&self, cmd: Cmd) {
        let tx = self.inner.cmd_tx.lock().unwrap();
        if let Some(tx) = tx.as_ref() {
            let _ = tx.send(cmd);
        }
    }

    /// 让手机在指定通道上发一条消息。
    pub fn send(&self, channel: u8, control: bool, msg_type: u16, body: Vec<u8>) {
        self.command(Cmd::Send { channel, control, msg_type, body });
    }

    pub fn fragment(&self, channel: u8, flags: u8, total: Option<u32>, data: Vec<u8>) {
        self.command(Cmd::Fragment { channel, flags, total, data });
    }

    /// 手机主动断开。
    pub fn close(&self) {
        self.command(Cmd::Close);
    }

    /// 等到观测记录满足条件，或超时返回 false。
    pub fn wait_for(&self, timeout: Duration, f: impl Fn(&PhoneObs) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if f(&self.obs()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        f(&self.obs())
    }
}

impl Drop for MockPhone {
    fn drop(&mut self) {
        self.inner.stop.store(true, Ordering::Relaxed);
    }
}

// ─── 手机侧协议流程 ───────────────────────────────────────────────────────

/// ChannelOpenRequest：`sint32 priority = 1`（zigzag）、`int32 service_id = 2`。
fn channel_open_request(service_id: u8) -> Vec<u8> {
    vec![0x08, 0x00, 0x10, service_id]
}

fn handle_connection(mut stream: TcpStream, inner: &Inner) {
    stream.set_read_timeout(Some(Duration::from_millis(100))).expect("read timeout");
    stream.set_write_timeout(Some(Duration::from_secs(5))).expect("write timeout");
    inner.obs.lock().unwrap().connections += 1;

    // ① 版本交换（明文 ch0）
    let mut reader = FrameReader::new();
    let first = loop {
        match reader.read_frame(&mut stream) {
            Ok(f) => break f,
            Err(e) if is_retryable(&e) => {
                if inner.stop.load(Ordering::Relaxed) {
                    return;
                }
            }
            Err(_) => return,
        }
    };
    assert_eq!(first.channel, 0, "VERSION_REQUEST 应在 ch0");
    assert_eq!(&first.payload[..2], &VERSION_REQUEST.to_be_bytes());
    if inner.wedged.load(Ordering::Relaxed) {
        // 楔死槽位：接受后不应答，稍后直接断开
        std::thread::sleep(Duration::from_millis(300));
        return;
    }
    // 版本 (1,7)，status 0
    write_frame(&mut stream, 0, BULK, &[0x00, 0x02, 0x00, 0x01, 0x00, 0x07, 0x00], None)
        .expect("version response");

    // ② TLS（手机 = 服务端）
    let mut phone = match Ssl::new(server_context()).expect("ssl").accept(PhoneIo::new(stream)) {
        Ok(s) => s,
        Err(_) => return,
    };

    let (tx, rx) = std::sync::mpsc::channel::<Cmd>();
    *inner.cmd_tx.lock().unwrap() = Some(tx);

    let mut authed = false;
    let mut opened = 0usize;
    let mut started = false;
    let mut close_requested = false;
    // 服务发现里列出的通道数，以及其中是否有仪表显示屏（服务 10）
    let mut expected_opened = 9usize;
    let mut cluster_opened = false;
    let mut unsupported = false;
    let mut focus_native = false;
    'session: loop {
        if inner.stop.load(Ordering::Relaxed) {
            break;
        }
        // 测试注入的指令
        while let Ok(cmd) = rx.try_recv() {
            match cmd {
                Cmd::Send { channel, control, msg_type, body } => {
                    if phone_send(&mut phone, channel, control, msg_type, &body).is_err() {
                        break 'session;
                    }
                }
                Cmd::Fragment { channel, flags, total, data } => {
                    if phone.write_all(&data).is_err() {
                        break 'session;
                    }
                    let io = phone.get_mut();
                    let record = std::mem::take(&mut io.out);
                    if write_frame(&mut io.stream, channel, flags | ENCRYPTED, &record, total).is_err() {
                        break 'session;
                    }
                }
                Cmd::Close => {
                    close_requested = true;
                    break 'session;
                }
            }
        }
        // 真机形态：手机不主动 ping（存活探测由车机发起，本侧只应答）
        let paused = inner.paused.load(Ordering::Relaxed);
        // 明文控制帧（AUTH_COMPLETE / 明文 ping）
        let (mut plain_auth, mut plain_ping) = (false, false);
        while let Some(f) = phone.get_mut().plain.pop_front() {
            let mt = u16::from_be_bytes([f.payload[0], f.payload[1]]);
            match mt {
                AUTH_COMPLETE => plain_auth = true,
                PING_REQUEST => plain_ping = true,
                _ => {}
            }
        }
        if plain_ping && !paused {
            // PingResponse{timestamp = 1}
            write_frame(&mut phone.get_mut().stream, 0, BULK, &[0x00, 0x0c, 0x08, 0x01], None)
                .expect("plain ping response");
            inner.obs.lock().unwrap().pings_answered += 1;
        }
        if plain_auth && !authed {
            authed = true;
            inner.obs.lock().unwrap().authed += 1;
            // ServiceDiscoveryRequest（字段全可选——空消息）
            if phone_send(&mut phone, 0, false, SDR_REQUEST, &[]).is_err() {
                break;
            }
        }
        let (channel, msg_type, body) = match phone_read(&mut phone) {
            Ok(Some(m)) => m,
            Ok(None) => continue,
            Err(_) => break,
        };
        let send = |phone: &mut SslStream<PhoneIo>, ch: u8, ctl: bool, mt: u16, body: &[u8]| {
            phone_send(phone, ch, ctl, mt, body).is_ok()
        };
        match (channel, msg_type) {
            (0, SDR_RESPONSE) => {
                // 服务发现里列出的通道依次开（请求到达在目标通道上，带 CONTROL 位）。
                // 真机如此：宿主声明了仪表显示屏时，服务 10、11 也会被打开
                let ids: Vec<u8> =
                    aahost::proto::ServiceDiscoveryResponse::decode(body.as_slice())
                        .map(|sdr| {
                            if let Some(config) = sdr.channels.iter().find(|c| c.id == 2)
                                .and_then(|c| c.media_sink_service.as_ref()).and_then(|m| m.video_configs.first()) {
                                let codec = config.video_codec_type.unwrap_or_default();
                                unsupported = codec == 7 && inner.reject_hevc.load(Ordering::Relaxed);
                                inner.obs.lock().unwrap().main_configs.push((config.codec_resolution.unwrap_or_default(), codec));
                            }
                            sdr.channels.iter().filter_map(|c| u8::try_from(c.id).ok()).collect()
                        })
                        .unwrap_or_else(|_| (1..=9).collect());
                inner.obs.lock().unwrap().sdr_response = Some(body);
                expected_opened = ids.len();
                cluster_opened = ids.contains(&10);
                for sid in ids {
                    if !send(&mut phone, sid, true, CHANNEL_OPEN_REQUEST, &channel_open_request(sid)) {
                        break 'session;
                    }
                }
            }
            (_, CHANNEL_OPEN_RESPONSE) => {
                inner.obs.lock().unwrap().channels_opened.push(channel);
                opened += 1;
                if opened == expected_opened {
                    // 视频 / 媒体 / 导航三个 sink 的 Setup，另发按键绑定和传感器请求
                    let requests: [(u8, u16, &[u8]); 5] = [
                        (2, AV_SETUP_REQUEST, &[0x08, 0x05]), // MEDIA_CODEC_VIDEO_H264_BP
                        (4, AV_SETUP_REQUEST, &[0x08, 0x02]), // MEDIA_CODEC_AUDIO_PCM
                        (5, AV_SETUP_REQUEST, &[0x08, 0x02]),
                        (3, 0x8002, &[0x0a, 0x01, 0x55]), // KeyBindingRequest: packed MEDIA_PLAY_PAUSE
                        (1, SENSOR_REQUEST, &[0x08, 0x0d, 0x10, 0x00]), // DRIVING_STATUS
                    ];
                    for (ch, mt, body) in requests {
                        if !send(&mut phone, ch, false, mt, body) {
                            break 'session;
                        }
                    }
                    if cluster_opened && !send(&mut phone, 10, false, AV_SETUP_REQUEST, &[0x08, 0x05]) {
                        break 'session;
                    }
                }
            }
            // 画面焦点通告（宿主 → 手机）。先 NATIVE 再 PROJECTED 的两次主动通告 =
            // 请手机补发关键帧：真机实测（AA 17.8）手机随即 StopIndication →
            // StartIndication → 重新发编码配置 → 关键帧，这里照此回应。
            (2, AV_VIDEO_FOCUS_NOTIFICATION) => {
                inner.obs.lock().unwrap().focus_notifications.push((channel, body.clone()));
                if body == [0x08, 0x02, 0x10, 0x01] {
                    focus_native = true;
                } else if body == [0x08, 0x01, 0x10, 0x01] && focus_native {
                    focus_native = false;
                    inner.obs.lock().unwrap().video_restarts += 1;
                    let restarted = phone_send(&mut phone, 2, false, AV_STOP_INDICATION, &[]).is_ok()
                        && phone_send(&mut phone, 2, false, AV_START_INDICATION, &[0x08, 0x01, 0x10, 0x00]).is_ok()
                        && replay_video(&mut phone);
                    if !restarted {
                        break 'session;
                    }
                }
            }
            (2, AV_CONFIG) => {
                inner.obs.lock().unwrap().configs += 1;
                // 真机错误 2/13 的时序：已开通道、收到 Config，但没有 Start 就结束。
                if unsupported { break; }
                if !started {
                    started = true;
                    if !start_and_stream(&mut phone) {
                        break;
                    }
                }
            }
            (_, AV_ACK) => {
                let sid = proto_varint(&body, 1).expect("ACK 缺少 session_id");
                let ack = proto_varint(&body, 2).unwrap_or(0);
                inner.obs.lock().unwrap().acks.push((channel, sid, ack));
            }
            (1, SENSOR_RESPONSE) => inner.obs.lock().unwrap().sensor_responses += 1,
            (1, 0x8003) => inner.obs.lock().unwrap().sensor_batches.push(body),
            (0, 16) => inner.obs.lock().unwrap().goodbye_responses.push(body),
            (0, PING_RESPONSE) => inner.obs.lock().unwrap().pings_answered += 1,
            (3, 0x8003) => inner.obs.lock().unwrap().key_binding_responses.push((channel, body)),
            (9, 0x8006 | 0) => inner.obs.lock().unwrap().microphone.push((msg_type, body)),
            (3, INPUT_REPORT) => inner.obs.lock().unwrap().input_reports += 1,
            (11, INPUT_REPORT) => inner.obs.lock().unwrap().cluster_input_reports.push(body),
            _ => {}
        }
    }
    if close_requested {
        inner.obs.lock().unwrap().sessions_closed += 1;
    }
}

/// 读 protobuf 的一个 varint 字段（其余字段跳过——wire type 0 与 2）。
fn proto_varint(data: &[u8], field: u64) -> Option<u64> {
    let mut i = 0;
    while i < data.len() {
        let (key, n) = read_varint(&data[i..])?;
        i += n;
        if key & 7 == 0 {
            let (v, n) = read_varint(&data[i..])?;
            i += n;
            if key >> 3 == field {
                return Some(v);
            }
        } else if key & 7 == 2 {
            let (len, n) = read_varint(&data[i..])?;
            i += n + len as usize;
        } else {
            return None;
        }
    }
    None
}

fn read_varint(data: &[u8]) -> Option<(u64, usize)> {
    let mut v = 0u64;
    for (i, b) in data.iter().take(10).enumerate() {
        v |= ((b & 0x7f) as u64) << (i * 7);
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

/// 发 Start 并推送真机 fixture 流（视频 ch2 / 音频 ch4+ch5 / 导航 ch6）。
fn start_and_stream(phone: &mut SslStream<PhoneIo>) -> bool {
    let start = |phone: &mut SslStream<PhoneIo>, channel: u8, session_id: u8| {
        phone_send(phone, channel, false, AV_START_INDICATION, &[0x08, session_id, 0x10, 0x00])
            .is_ok()
    };
    if !(start(phone, 2, 1) && start(phone, 4, 2) && start(phone, 5, 3)) {
        return false;
    }
    for (mid, body) in aahost::nav_pipeline::load_replay(include_bytes!("../../fixtures/video-replay.bin")) {
        if phone_send(phone, 2, false, mid, &body).is_err() {
            return false;
        }
    }
    let audio = aahost::nav_pipeline::load_replay(include_bytes!("../../fixtures/audio-replay.bin"));
    for (i, (mid, body)) in audio.into_iter().enumerate() {
        // 容器不带通道标记——前 6 条 ch4 导航播报、其余 ch5 媒体音乐（fixture 写入序）
        if phone_send(phone, if i < 6 { 4 } else { 5 }, false, mid, &body).is_err() {
            return false;
        }
    }
    for (mid, body) in aahost::nav_pipeline::load_replay(include_bytes!("../../fixtures/nav-replay.bin")) {
        if phone_send(phone, 6, false, mid, &body).is_err() {
            return false;
        }
    }
    true
}

/// 重发一遍视频素材（编码配置 + 关键帧 + 帧）——手机重新获得画面焦点后的形态。
fn replay_video(phone: &mut SslStream<PhoneIo>) -> bool {
    for (mid, body) in aahost::nav_pipeline::load_replay(include_bytes!("../../fixtures/video-replay.bin")) {
        if phone_send(phone, 2, false, mid, &body).is_err() {
            return false;
        }
    }
    true
}

/// TLS 之下的帧读写。
fn phone_read(phone: &mut SslStream<PhoneIo>) -> io::Result<Option<(u8, u16, Vec<u8>)>> {
    let mut buf = [0u8; 65536];
    let n = match phone.read(&mut buf) {
        Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "TLS 流关闭")),
        Ok(n) => n,
        Err(e) if is_retryable(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let channel = phone.get_ref().cur_channel;
    let flags = phone.get_ref().cur_flags;
    let seg = &buf[..n];
    let is_first = flags & FIRST != 0;
    let is_last = flags & LAST != 0;
    if is_first && is_last {
        return Ok(Some(split_message(channel, seg)));
    }
    if is_first {
        phone.get_mut().frag = Some((channel, seg.to_vec()));
        return Ok(None);
    }
    let pending = phone.get_mut().frag.take();
    match pending {
        Some((c, mut f)) if c == channel => {
            f.extend_from_slice(seg);
            if is_last {
                Ok(Some(split_message(channel, &f)))
            } else {
                phone.get_mut().frag = Some((c, f));
                Ok(None)
            }
        }
        _ => Ok(None),
    }
}

fn split_message(channel: u8, whole: &[u8]) -> (u8, u16, Vec<u8>) {
    let mt = u16::from_be_bytes([whole[0], whole[1]]);
    (channel, mt, whole[2..].to_vec())
}

/// 发一条消息：小消息单帧（BULK），大消息分片——每片一条 TLS 记录 = 一个
/// wire 帧（AA 大消息的线上形态）。
fn phone_send(
    phone: &mut SslStream<PhoneIo>,
    channel: u8,
    control: bool,
    msg_type: u16,
    body: &[u8],
) -> io::Result<()> {
    let mut msg = Vec::with_capacity(2 + body.len());
    msg.extend_from_slice(&msg_type.to_be_bytes());
    msg.extend_from_slice(body);
    const CHUNK: usize = 8000; // 远小于 TLS 记录上限（16384）——一次 write 恰一条记录
    phone.get_mut().out_mode = OutMode::Encrypted { channel, control };
    if msg.len() <= CHUNK {
        phone.write_all(&msg)?;
        return phone.get_mut().flush();
    }
    let total = msg.len() as u32;
    let mut chunks = msg.chunks(CHUNK).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        phone.write_all(chunk)?;
        let io = phone.get_mut();
        let record = std::mem::take(&mut io.out);
        let last = chunks.peek().is_none();
        let mut flags = ENCRYPTED | if control { CONTROL } else { 0 };
        if first {
            flags |= FIRST;
        }
        if last {
            flags |= LAST;
        }
        write_frame(&mut io.stream, channel, flags, &record, first.then_some(total))?;
        first = false;
    }
    phone.get_mut().stream.flush()
}
