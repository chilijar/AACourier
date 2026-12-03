//! Courier 发送会话状态机：信封的驱动器。
//!
//! 纯字节逻辑、无 I/O——传输层（TCP 实验室模式 / USB / 无线隧道）喂数据进来、
//! 把 `Event::Out` 写出去。职责：
//! - 流式收包（残包缓冲、DETECT 前导容忍、坏头跳过），维护 seq/ack
//! - 链路建立：收到车机 SYN → 回 SYN-ACK
//! - 数据帧回裸 ACK；识别 RGI 订阅控制（0x5200/0x5203）
//! - 把 `rgi::Letter` 打成链路包序列（0x5202 → 0x5204 → 0x5201 顺序由 rgi crate 保证）

use crate::link::{Link, RxPump, CTL_ACK, CTL_SYN, SYN_PARAMS};
use crate::msg::{CtlMessage, StartRouteGuidance, parse_ctl};
use rgi::letter::{EncodedMessage, Letter};

/// 会话事件：上层（传输层/调度器）消费。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 需要写往对端的字节（SYN-ACK / 裸 ACK 等）。
    Out(Vec<u8>),
    /// 收到车机 SYN 并已回 SYN-ACK：链路建立。
    LinkEstablished,
    /// 车机请求开始接收导航引导。
    Subscribed(StartRouteGuidance),
    /// 车机请求停止。
    Unsubscribed,
    /// 其他收到的控制消息（Identify/认证等，会话建立阶段后续实现）。
    Received { id: u16, body: Vec<u8> },
}

/// 发送会话。
///
/// `sess` 为链路头中的会话字节（控制会话 ID，接入真实 mock 车时对齐其取值）。
pub struct CourierSession {
    link: Link,
    sess: u8,
    subscribed: bool,
    pump: RxPump,
}

impl CourierSession {
    pub fn new(sess: u8) -> Self {
        Self { link: Link::new(), sess, subscribed: false, pump: RxPump::new() }
    }

    /// RGI 是否处于订阅态（决定信件是否该发）。
    pub fn subscribed(&self) -> bool {
        self.subscribed
    }

    /// 累计丢弃的坏字节数（监控用）。
    pub fn corrupt_bytes(&self) -> usize {
        self.pump.skipped
    }

    /// 喂入收到的原始字节（可为残包/合并包/夹杂 DETECT 前导）。返回事件序列。
    /// 未构成完整帧的数据留在内部缓冲等待后续字节。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.pump.push(bytes);
        let mut events = Vec::new();
        while let Some(rx) = self.pump.next_packet(&mut self.link) {
            if rx.ctl & CTL_SYN != 0 {
                // 链路建立阶段
                if rx.ctl & CTL_ACK == 0 {
                    // 车机 SYN → 回 SYN-ACK（不回裸 ACK）
                    events.push(Event::Out(self.link.build_syn_ack(&SYN_PARAMS)));
                    events.push(Event::LinkEstablished);
                }
                // SYN-ACK（我方不主动发 SYN）：忽略
            } else {
                // 数据帧：回裸 ACK（不消耗 seq）
                events.push(Event::Out(self.link.build_ack()));
                if let Some(msg) = parse_ctl(&rx.payload) {
                    match msg {
                        CtlMessage::StartRouteGuidance(s) => {
                            self.subscribed = true;
                            events.push(Event::Subscribed(s));
                        }
                        CtlMessage::StopRouteGuidance => {
                            self.subscribed = false;
                            events.push(Event::Unsubscribed);
                        }
                        CtlMessage::Other { id, body } => {
                            events.push(Event::Received { id, body });
                        }
                    }
                }
            }
        }
        events
    }

    /// 把一封信打成链路包序列（调用方按序写往对端）。
    /// **仅应在订阅态调用**（未订阅时车机会丢弃；状态机不强制，由调度器把关）。
    pub fn pack_letter(&mut self, letter: &Letter) -> Vec<Vec<u8>> {
        letter
            .encode()
            .into_iter()
            .map(|EncodedMessage { msg_id, payload }| {
                self.link.build_msg(self.sess, msg_id, &payload)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{DETECT, Link};
    use crate::msg::pid_start;
    use rgi::letter::fixed_letter;
    use rgi::msg::msg_id;
    use rgi::tlv::TlvBuf;

    /// 用对端 Link 模拟车机发来的 0x5200。
    fn car_subscribe() -> Vec<u8> {
        let mut car = Link::new();
        let mut body = TlvBuf::new();
        body.push_u16(pid_start::COMPONENT_ID, 42);
        body.push_bool(pid_start::SOURCE_SUPPORTS_RG, true);
        car.build_msg(0, msg_id::START_ROUTE_GUIDANCE_UPDATES, body.as_bytes())
    }

    fn car_stop() -> Vec<u8> {
        let mut car = Link::new();
        car.build_msg(0, msg_id::STOP_ROUTE_GUIDANCE_UPDATES, &[])
    }

    #[test]
    fn full_loop_subscribe_send_unsubscribe() {
        let mut me = CourierSession::new(0);

        // 车机订阅
        let evs = me.feed(&car_subscribe());
        assert!(me.subscribed());
        assert!(matches!(evs[1], Event::Subscribed(_)));
        assert!(matches!(&evs[0], Event::Out(b) if b.len() == 9));

        // 发信（固定信件：3 条消息 → 3 个链路包）
        let packets = me.pack_letter(&fixed_letter());
        assert_eq!(packets.len(), 3);

        // 用对端 Link 收信，逐包解出并核对消息 ID 顺序
        let mut car = Link::new();
        let ids: Vec<u16> = packets
            .iter()
            .filter_map(|p| {
                let rx = car.parse(p)?;
                crate::link::parse_msg_id(&rx.payload)
            })
            .collect();
        assert_eq!(ids, vec![0x5202, 0x5204, 0x5201]);

        // 停订
        let evs = me.feed(&car_stop());
        assert!(!me.subscribed());
        assert!(evs.iter().any(|e| matches!(e, Event::Unsubscribed)));
    }

    #[test]
    fn feed_handles_coalesced_packets() {
        let mut me = CourierSession::new(0);
        let mut bytes = car_subscribe();
        let stop = car_stop();
        bytes.extend_from_slice(&stop);
        let evs = me.feed(&bytes);
        assert_eq!(evs.iter().filter(|e| matches!(e, Event::Out(_))).count(), 2);
        assert!(evs.iter().any(|e| matches!(e, Event::Subscribed(_))));
        assert!(evs.iter().any(|e| matches!(e, Event::Unsubscribed)));
        assert!(!me.subscribed());
    }

    #[test]
    fn partial_packets_are_held_until_complete() {
        let mut me = CourierSession::new(0);
        let pkt = car_subscribe();
        // 先喂前半
        let evs = me.feed(&pkt[..pkt.len() / 2]);
        assert!(evs.is_empty());
        assert!(!me.subscribed());
        // 再喂后半
        me.feed(&pkt[pkt.len() / 2..]);
        assert!(me.subscribed());
    }

    #[test]
    fn detect_preamble_then_syn_handshake() {
        let mut me = CourierSession::new(0);
        let mut car = Link::new();
        // 车机：DETECT 前导 + SYN
        let mut bytes = DETECT.to_vec();
        bytes.extend_from_slice(&car.build_syn(&SYN_PARAMS));
        let evs = me.feed(&bytes);
        // 期待：SYN-ACK（26 字节）+ LinkEstablished，无裸 ACK
        assert!(evs.iter().any(|e| matches!(e, Event::LinkEstablished)));
        let synack = evs
            .iter()
            .find_map(|e| match e {
                Event::Out(b) => Some(b.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(synack.len(), 26);
        assert_eq!(synack[4] & 0xC0, 0xC0, "SYN|ACK 同置");
        // DETECT 被吞、不进坏字节计数
        assert_eq!(me.corrupt_bytes(), 0);
        // 之后正常控制消息仍可处理
        me.feed(&car_subscribe());
        assert!(me.subscribed());
    }

    #[test]
    fn garbage_is_skipped_not_panicking() {
        let mut me = CourierSession::new(0);
        let evs = me.feed(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(evs.is_empty());
        assert_eq!(me.corrupt_bytes(), 4);
        // 后续正常包仍可处理
        me.feed(&car_subscribe());
        assert!(me.subscribed());
    }
}
