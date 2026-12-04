//! 信封成帧与解析（aasdk Messenger/FrameHeader 语义，实抓字节验证）。
//!
//! ```text
//! [1B channelId][1B flags][2B BE frameSize][payload…]
//! FIRST 帧: [1B channelId][1B flags|FIRST][2B BE frameSize][4B BE totalSize][payload…]
//! ```
//!
//! flags 位：`FIRST=1 | LAST=2 | BULK=3(FIRST|LAST) | CONTROL=4 | ENCRYPTED=8`。
//! TLS 阶段的 payload = 原始 TLS 记录序列（一帧可含多条，接收侧按字节流拼接）。

/// 通道 ID（线上的动态编号由 SDP 分配；控制通道恒为 0）。
pub type ChannelId = u8;

/// 控制通道。
pub const CHANNEL_CONTROL: ChannelId = 0;

pub mod flags {
    pub const FIRST: u8 = 1;
    pub const LAST: u8 = 2;
    pub const BULK: u8 = FIRST | LAST;
    pub const CONTROL: u8 = 4;
    pub const ENCRYPTED: u8 = 8;
}

/// 成帧错误。
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum FrameError {
    #[error("帧头不足（{0} < 4）")]
    HeaderTooShort(usize),
    #[error("帧体不足（声明 {0}，实际 {1}）")]
    PayloadTooShort(usize, usize),
}

/// 单帧最大 payload（超限走 FIRST/MIDDLE/LAST 分片，aasdk 同值）。
pub const MAX_FRAME_PAYLOAD: usize = 0xFFFF;

/// 解析出的帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub channel: ChannelId,
    pub flags: u8,
    pub frame_size: usize,
    /// 分片消息的总大小（仅 FIRST 帧有效）。
    pub total_size: Option<usize>,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn is_first(&self) -> bool {
        self.flags & flags::FIRST != 0
    }
    pub fn is_last(&self) -> bool {
        self.flags & flags::LAST != 0
    }
    pub fn is_bulk(&self) -> bool {
        self.flags & flags::BULK == flags::BULK
    }
    pub fn is_encrypted(&self) -> bool {
        self.flags & flags::ENCRYPTED != 0
    }
}

/// 构造单帧（BULK，明文/加密由 flags 决定）。
pub fn build_bulk_frame(channel: ChannelId, flags: u8, payload: &[u8]) -> Vec<u8> {
    debug_assert!(payload.len() <= MAX_FRAME_PAYLOAD);
    let mut out = Vec::with_capacity(4 + payload.len());
    out.push(channel);
    out.push(flags | flags::BULK);
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// 控制消息（channel 0 的 payload）：`[2B BE type][protobuf]`。
pub fn build_control_message(msg_type: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + body.len());
    out.extend_from_slice(&msg_type.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// 从缓冲解析一帧（不消费）。返回 (帧, 消费字节数)。
pub fn parse_frame(buf: &[u8]) -> Result<Option<(Frame, usize)>, FrameError> {
    if buf.len() < 4 {
        return Ok(None);
    }
    let channel = buf[0];
    let fl = buf[1];
    let frame_size = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    // FIRST 分片帧：size 段为扩展形态（2B 帧大小 + 4B 总大小）
    let (header_len, total_size) = if fl & flags::FIRST != 0 && fl & flags::LAST == 0 {
        if buf.len() < 8 {
            return Ok(None);
        }
        (8usize, Some(u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize))
    } else {
        (4usize, None)
    };
    if buf.len() < header_len + frame_size {
        return Ok(None);
    }
    let payload = buf[header_len..header_len + frame_size].to_vec();
    Ok(Some((
        Frame {
            channel,
            flags: fl,
            frame_size,
            total_size,
            payload,
        },
        header_len + frame_size,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 实抓向量：HU→phone VERSION_REQUEST（1.7）。
    /// 信封 ch0 flags=3(BULK) len=6，payload = [type 1][1][7]。
    #[test]
    fn parses_captured_version_request() {
        let bytes = [0x00u8, 0x03, 0x00, 0x06, 0x00, 0x01, 0x00, 0x01, 0x00, 0x07];
        let (frame, used) = parse_frame(&bytes).unwrap().unwrap();
        assert_eq!(used, 10);
        assert_eq!(frame.channel, 0);
        assert!(frame.is_bulk());
        assert!(!frame.is_encrypted());
        assert_eq!(frame.payload, [0x00, 0x01, 0x00, 0x01, 0x00, 0x07]);
        // 消息类型 1（VERSION_REQUEST）+ 版本 (1,7)
        let mt = u16::from_be_bytes([frame.payload[0], frame.payload[1]]);
        assert_eq!(mt, 1);
        let major = u16::from_be_bytes([frame.payload[2], frame.payload[3]]);
        let minor = u16::from_be_bytes([frame.payload[4], frame.payload[5]]);
        assert_eq!((major, minor), (1, 7));
    }

    /// 实抓向量：加密应用数据帧（信封 + TLS record 头）。
    #[test]
    fn parses_captured_encrypted_frame() {
        let bytes = [
            0x02u8, 0x0b, 0x01, 0x19, // ch2 ENCRYPTED|BULK len=281
            0x17, 0x03, 0x03, 0x01, 0x14, // TLS appdata record 头
        ];
        let mut full = bytes.to_vec();
        full.extend_from_slice(&vec![0u8; 276]); // 补齐 record 体
        let (frame, used) = parse_frame(&full).unwrap().unwrap();
        assert_eq!(used, 285);
        assert_eq!(frame.channel, 2);
        assert!(frame.is_encrypted());
        assert!(frame.is_bulk());
        assert_eq!(frame.frame_size, 281);
    }

    /// 实抓向量：握手期 ENCAPSULATED_SSL 帧（ch0 + 多条 TLS 记录拼接的 payload）。
    #[test]
    fn parses_captured_ssl_frame() {
        let bytes = [
            0x00u8, 0x03, 0x09, 0x2d, // ch0 BULK len=2349（ServerHello+Cert 链）
            0x16, 0x03, 0x03, 0x00, 0x5b, // ServerHello record
        ];
        let mut full = bytes.to_vec();
        full.extend_from_slice(&vec![0xaau8; 2344]); // 总长 9+2344 = 2353 = 4+2349
        let (frame, used) = parse_frame(&full).unwrap().unwrap();
        assert_eq!(used, 2353);
        assert_eq!(frame.channel, 0);
        assert_eq!(frame.frame_size, 2349);
        assert!(!frame.is_encrypted());
    }

    #[test]
    fn roundtrip_bulk_frame() {
        let payload = b"hello proto";
        let bytes = build_bulk_frame(0, 0, payload);
        assert_eq!(&bytes[..4], &[0x00, 0x03, 0x00, 0x0b]);
        let (frame, used) = parse_frame(&bytes).unwrap().unwrap();
        assert_eq!(used, bytes.len());
        assert_eq!(frame.payload, payload);
    }

    #[test]
    fn partial_frame_returns_none() {
        let bytes = [0x00u8, 0x03, 0x00, 0x06, 0x00, 0x01];
        assert!(parse_frame(&bytes).unwrap().is_none());
    }

    #[test]
    fn version_request_builder_matches_capture() {
        let payload = build_control_message(1, &[0x00, 0x01, 0x00, 0x07]);
        let frame = build_bulk_frame(CHANNEL_CONTROL, 0, &payload);
        assert_eq!(
            frame,
            vec![0x00, 0x03, 0x00, 0x06, 0x00, 0x01, 0x00, 0x01, 0x00, 0x07]
        );
    }
}
