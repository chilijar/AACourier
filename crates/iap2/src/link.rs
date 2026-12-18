//! iAP2 链路层：SOP 成帧、补码校验和、seq/ack 窗口。
//!
//! 移植自 carplayd `crates/iap2-core/src/link.rs`（公有领域，LGPL 无涉，可自由吸收），
//! 按真机抓包验证过的实现逐字节对齐；差异：`parse` 剥掉载荷尾部的校验字节，向上一律交付
//! 干净载荷（参照实现保留尾字节、由上层规避，本实现从约定上消除该坑）。
//!
//! 包布局：
//! ```text
//! [SOP1=FF][SOP2=5A][len BE16][ctl][seq][ack][sess][hdr_cks]   (9 字节头)
//! [payload...][payload_cks]                                     (仅 len > 9)
//! ```
//! `len` 为整包长度；裸 ACK 仅含头（len=9），不消耗 seq。

/// SOP1。
pub const SOP1: u8 = 0xFF;
/// SOP2。
pub const SOP2: u8 = 0x5A;
/// SYN 控制位。
pub const CTL_SYN: u8 = 0x80;
/// ACK 控制位。
pub const CTL_ACK: u8 = 0x40;

/// 固定 6 字节 detect 前导（`FF 55 02 00 EE 10`）——不是链路包，SYN 之前发送。
pub const DETECT: [u8; 6] = [0xFF, 0x55, 0x02, 0x00, 0xEE, 0x10];

/// 16 字节 SYN 链路参数（真机抓包向量：max pkt/重传/累积 ACK 时序）。
pub const SYN_PARAMS: [u8; 16] = [
    1, 32, 0x10, 0x00, 0x07, 0xD0, 0x07, 0xD0, 30, 6, 1, 0, 1, 2, 1, 1,
];

/// 补码校验和：`(0x100 - (Σ bytes & 0xff)) & 0xff`。
pub fn cks(b: &[u8]) -> u8 {
    let sum: u32 = b.iter().map(|&x| x as u32).sum();
    ((0x100 - (sum & 0xff)) & 0xff) as u8
}

/// 收到的链路包（已解析头，载荷为去掉尾部校验字节的干净字节）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rx {
    pub ctl: u8,
    pub seq: u8,
    pub ack: u8,
    pub sess: u8,
    pub payload: Vec<u8>,
}

impl Rx {
    /// SYN+ACK 同置——链路建立完成的 SYN-ACK。
    pub fn is_syn_ack(&self) -> bool {
        (self.ctl & 0xC0) == 0xC0
    }
}

/// 链路端点：我方出向 seq 与对端最近 seq（回显为 ack）。
#[derive(Debug, Default)]
pub struct Link {
    pub my_seq: u8,
    pub peer_seq: u8,
}

impl Link {
    pub fn new() -> Self {
        Self::default()
    }

    /// 构造携带 16 字节链路参数的 SYN 包（消耗一个 seq）。
    pub fn build_syn(&mut self, params: &[u8; 16]) -> Vec<u8> {
        let total = 9 + 16 + 1;
        let mut pkt = vec![
            SOP1, SOP2, (total >> 8) as u8, (total & 0xff) as u8, CTL_SYN, self.my_seq, 0, 0,
        ];
        self.my_seq = self.my_seq.wrapping_add(1);
        pkt.push(cks(&pkt[..8]));
        pkt.extend_from_slice(params);
        pkt.push(cks(params));
        pkt
    }

    /// 构造 SYN-ACK（SYN|ACK 同置，链路建立应答，消耗一个 seq）。
    /// 手机角色收到车机 SYN 后以此应答。
    pub fn build_syn_ack(&mut self, params: &[u8]) -> Vec<u8> {
        let total = 9 + params.len() + 1;
        let mut pkt = vec![
            SOP1,
            SOP2,
            (total >> 8) as u8,
            (total & 0xff) as u8,
            CTL_SYN | CTL_ACK,
            self.my_seq,
            self.peer_seq,
            0,
        ];
        self.my_seq = self.my_seq.wrapping_add(1);
        pkt.push(cks(&pkt[..8]));
        pkt.extend_from_slice(params);
        pkt.push(cks(params));
        pkt
    }

    /// 构造控制会话消息包（消耗一个 seq）。
    pub fn build_msg(&mut self, sess: u8, msg_id: u16, body: &[u8]) -> Vec<u8> {
        let payload = msg_payload(msg_id, body);
        let total = 9 + payload.len() + 1;
        let mut pkt = vec![
            SOP1,
            SOP2,
            (total >> 8) as u8,
            (total & 0xff) as u8,
            CTL_ACK,
            self.my_seq,
            self.peer_seq,
            sess,
        ];
        self.my_seq = self.my_seq.wrapping_add(1);
        pkt.push(cks(&pkt[..8]));
        pkt.extend_from_slice(&payload);
        pkt.push(cks(&payload));
        pkt
    }

    /// 构造裸 ACK——仅 9 字节头，不消耗 seq（回显 `my_seq-1`）。
    pub fn build_ack(&self) -> Vec<u8> {
        let mut a = vec![
            SOP1,
            SOP2,
            0,
            9,
            CTL_ACK,
            self.my_seq.wrapping_sub(1),
            self.peer_seq,
            0,
        ];
        a.push(cks(&a[..8]));
        a
    }

    /// 解析缓冲区中的**第一个**链路包并记录对端 seq。
    /// `None`：非合法 SOP 帧——过短、魔数不符、声明长度越界、头/载荷校验失败。
    /// 载荷校验字节被验证后**剥除**，`Rx.payload` 即干净载荷。
    pub fn parse(&mut self, b: &[u8]) -> Option<Rx> {
        let pkt = b.get(..self.packet_len_checked(b)?)?;
        if cks(&pkt[..8]) != pkt[8] {
            return None;
        }
        let payload = if pkt.len() > 9 {
            let body = &pkt[9..];
            let (data, sum_byte) = body.split_at(body.len() - 1);
            if cks(data) != sum_byte[0] {
                return None;
            }
            data.to_vec()
        } else {
            Vec::new()
        };
        let rx = Rx { ctl: pkt[4], seq: pkt[5], ack: pkt[6], sess: pkt[7], payload };
        self.peer_seq = rx.seq;
        Some(rx)
    }

    fn packet_len_checked(&self, b: &[u8]) -> Option<usize> {
        if b.len() < 9 || b[0] != SOP1 || b[1] != SOP2 {
            return None;
        }
        let declared = ((b[2] as usize) << 8) | b[3] as usize;
        if declared < 9 || declared > b.len() {
            return None;
        }
        Some(declared)
    }
}

/// 控制会话载荷：`[40 40][total BE16][msg_id BE16][body]`，`total = 6 + body.len()`。
pub fn msg_payload(msg_id: u16, body: &[u8]) -> Vec<u8> {
    let total = 6 + body.len();
    let mut pl = vec![
        0x40,
        0x40,
        (total >> 8) as u8,
        (total & 0xff) as u8,
        (msg_id >> 8) as u8,
        (msg_id & 0xff) as u8,
    ];
    pl.extend_from_slice(body);
    pl
}

/// 取缓冲区中第一个链路包的字节长度（声明长度），用于逐包走完合并读。
pub fn packet_len(b: &[u8]) -> Option<usize> {
    if b.len() < 9 || b[0] != SOP1 || b[1] != SOP2 {
        return None;
    }
    let declared = ((b[2] as usize) << 8) | b[3] as usize;
    if declared < 9 || declared > b.len() {
        return None;
    }
    Some(declared)
}

/// 缓冲区帧头状态（流式接收用：区分"等更多字节"与"跳过坏头"）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameState {
    /// 完整帧可解析，携带其长度。
    Complete(usize),
    /// 帧头或帧体尚未到齐，等待更多字节。
    Incomplete,
    /// 非帧数据，调用方应跳过。
    Skip,
}

/// 判定缓冲区开头的帧状态。DETECT 前缀的部分到达按 Incomplete 等待。
pub fn frame_state(b: &[u8]) -> FrameState {
    if b.is_empty() {
        return FrameState::Incomplete;
    }
    if b[0] != SOP1 {
        return FrameState::Skip;
    }
    if b.len() >= 2 && b[1] == SOP2 {
        if b.len() < 9 {
            return FrameState::Incomplete;
        }
        let declared = ((b[2] as usize) << 8) | b[3] as usize;
        if declared < 9 {
            return FrameState::Skip;
        }
        if b.len() < declared {
            return FrameState::Incomplete;
        }
        return FrameState::Complete(declared);
    }
    // b[0]==FF：DETECT 前缀（FF 55…）部分到达则等待
    if b.len() < 2 {
        return FrameState::Incomplete;
    }
    let detect_prefix = DETECT.len().min(b.len());
    if b[..detect_prefix] == DETECT[..detect_prefix] && b.len() < DETECT.len() {
        return FrameState::Incomplete;
    }
    FrameState::Skip
}

/// 流式接收泵：缓冲字节、走完整帧、容忍 DETECT 前导与坏头，供会话层与车机侧测试共用。
#[derive(Debug, Default)]
pub struct RxPump {
    buf: Vec<u8>,
    /// 累计跳过的坏字节数（监控用）。
    pub skipped: usize,
}

impl RxPump {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.buf.extend_from_slice(chunk);
    }

    pub fn buffered(&self) -> usize {
        self.buf.len()
    }

    /// 取出下一个完整帧并解析（跳过 DETECT/坏头/坏校验包）。
    /// `None` = 需要更多字节。
    pub fn next_packet(&mut self, link: &mut Link) -> Option<Rx> {
        loop {
            if self.buf.starts_with(&DETECT) {
                self.buf.drain(..DETECT.len());
                continue;
            }
            match frame_state(&self.buf) {
                FrameState::Incomplete => return None,
                FrameState::Skip => {
                    self.buf.remove(0);
                    self.skipped += 1;
                }
                FrameState::Complete(len) => {
                    let pkt: Vec<u8> = self.buf.drain(..len).collect();
                    match link.parse(&pkt) {
                        Some(rx) => return Some(rx),
                        None => {
                            self.skipped += len; // 校验失败，整包丢弃
                        }
                    }
                }
            }
        }
    }
}

/// 从控制会话载荷解析消息 ID（`40 40` 前缀，≥6 字节）。
pub fn parse_msg_id(payload: &[u8]) -> Option<u16> {
    if payload.len() < 6 || payload[0] != 0x40 || payload[1] != 0x40 {
        return None;
    }
    Some(((payload[4] as u16) << 8) | payload[5] as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_device_vectors() {
        // 真机抓包：SYN 头校验和 0x0D，SYN 参数校验和 0xF7。
        assert_eq!(cks(&[0xFF, 0x5A, 0x00, 0x1A, 0x80, 0x00, 0x00, 0x00]), 0x0D);
        assert_eq!(cks(&SYN_PARAMS), 0xF7);
    }

    #[test]
    fn build_syn_matches_captured_bytes() {
        // 真机观测的完整 26 字节 SYN。
        let expected: [u8; 26] = [
            0xFF, 0x5A, 0x00, 0x1A, 0x80, 0x00, 0x00, 0x00, 0x0D, 0x01, 0x20, 0x10, 0x00, 0x07,
            0xD0, 0x07, 0xD0, 0x1E, 0x06, 0x01, 0x00, 0x01, 0x02, 0x01, 0x01, 0xF7,
        ];
        let mut link = Link::new();
        assert_eq!(link.build_syn(&SYN_PARAMS), expected);
        assert_eq!(link.my_seq, 1);
    }

    #[test]
    fn msg_payload_roundtrip() {
        let pl = msg_payload(0x5201, &[1, 2, 3]);
        assert_eq!(pl, vec![0x40, 0x40, 0x00, 0x09, 0x52, 0x01, 1, 2, 3]);
        assert_eq!(parse_msg_id(&pl), Some(0x5201));
        assert_eq!(parse_msg_id(&[0x40, 0x41]), None);
    }

    #[test]
    fn parse_strips_trailing_checksum() {
        let mut a = Link::new();
        let mut b = Link::new();
        // a 发消息给 b
        let pkt = a.build_msg(0, 0x5201, &[0x11, 0x22]);
        let rx = b.parse(&pkt).unwrap();
        assert_eq!(rx.payload, vec![0x40, 0x40, 0x00, 0x08, 0x52, 0x01, 0x11, 0x22]);
        assert_eq!(parse_msg_id(&rx.payload), Some(0x5201));
        // 剥头取体
        assert_eq!(&rx.payload[6..], &[0x11, 0x22]);
        assert_eq!(b.peer_seq, rx.seq);
    }

    #[test]
    fn corrupted_packet_rejected() {
        let mut a = Link::new();
        let mut pkt = a.build_msg(0, 0x5201, &[9]);
        pkt[10] ^= 0xFF; // 破坏载荷
        let mut b = Link::new();
        assert!(b.parse(&pkt).is_none());
    }

    #[test]
    fn coalesced_packets_walkable() {
        let mut a = Link::new();
        let p1 = a.build_msg(0, 0x5201, &[1]);
        let p2 = a.build_msg(0, 0x5202, &[2]);
        let mut both = p1.clone();
        both.extend_from_slice(&p2);
        let mut b = Link::new();
        let l1 = packet_len(&both).unwrap();
        let rx1 = b.parse(&both).unwrap();
        assert_eq!(parse_msg_id(&rx1.payload), Some(0x5201));
        let rest = &both[l1..];
        let rx2 = b.parse(rest).unwrap();
        assert_eq!(parse_msg_id(&rx2.payload), Some(0x5202));
    }

    #[test]
    fn bare_ack_is_header_only() {
        let mut link = Link::new();
        link.my_seq = 3;
        link.peer_seq = 7;
        let a = link.build_ack();
        assert_eq!(a.len(), 9);
        assert_eq!(a[5], 2, "ack 回显 my_seq-1");
        assert_eq!(a[6], 7, "ack 携带 peer_seq");
        assert_eq!(a[8], cks(&a[..8]));
    }
}
