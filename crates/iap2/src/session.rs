//! Courier 发送会话状态机：信封的驱动器。
//!
//! 纯字节逻辑、无 I/O——传输层（TCP 实验室模式 / USB / 无线隧道，后续 crate）喂数据进来、
//! 把 `Event::Out` 写出去。职责：
//! - 收包（支持合并读逐包走）、回裸 ACK、维护 seq/ack
//! - 识别 RGI 订阅控制（0x5200/0x5203）
//! - 把 `rgi::Letter` 打成链路包序列（0x5202 → 0x5204 → 0x5201 顺序由 rgi crate 保证）

use crate::link::{Link, packet_len};
use crate::msg::{CtlMessage, StartRouteGuidance, parse_ctl};
use rgi::letter::{EncodedMessage, Letter};

/// 会话事件：上层（传输层/调度器）消费。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 需要写往对端的字节（ACK 等）。
    Out(Vec<u8>),
    /// 车机请求开始接收导航引导。
    Subscribed(StartRouteGuidance),
    /// 车机请求停止。
    Unsubscribed,
    /// 其他收到的控制消息（Identify/认证等，会话建立阶段后续实现）。
    Received { id: u16, body: Vec<u8> },
    /// 校验失败/非帧数据被丢弃（计数监控用）。
    Corrupt,
}

/// 发送会话。
///
/// `sess` 为链路头中的会话字节（控制会话 ID，接入真实 mock 车时对齐其取值）。
pub struct CourierSession {
    link: Link,
    sess: u8,
    subscribed: bool,
    corrupt: u32,
}

impl CourierSession {
    pub fn new(sess: u8) -> Self {
        Self { link: Link::new(), sess, subscribed: false, corrupt: 0 }
    }

    /// RGI 是否处于订阅态（决定信件是否该发）。
    pub fn subscribed(&self) -> bool {
        self.subscribed
    }

    pub fn corrupt_count(&self) -> u32 {
        self.corrupt
    }

    /// 喂入收到的原始字节（可为合并的多包）。逐包处理，返回事件序列。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        let mut events = Vec::new();
        let mut rest = bytes;
        while !rest.is_empty() {
            let Some(len) = packet_len(rest) else {
                // 非 SOP 开头：丢弃整个剩余缓冲（sync 损坏，等下一个帧头）。
                self.corrupt += 1;
                break;
            };
            let Some(rx) = self.link.parse(rest) else {
                self.corrupt += 1;
                break;
            };
            // 每个收到的包都回裸 ACK（不消耗 seq）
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
            rest = &rest[len..];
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
        // 有 ACK 要回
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
        // 两包 → 2 个 ACK + Subscribed + Unsubscribed
        assert_eq!(
            evs.iter()
                .filter(|e| matches!(e, Event::Out(_)))
                .count(),
            2
        );
        assert!(evs.iter().any(|e| matches!(e, Event::Subscribed(_))));
        assert!(evs.iter().any(|e| matches!(e, Event::Unsubscribed)));
        assert!(!me.subscribed());
    }

    #[test]
    fn garbage_is_counted_not_panicking() {
        let mut me = CourierSession::new(0);
        let evs = me.feed(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(evs.is_empty());
        assert_eq!(me.corrupt_count(), 1);
        // 后续正常包仍可处理
        me.feed(&car_subscribe());
        assert!(me.subscribed());
    }
}
