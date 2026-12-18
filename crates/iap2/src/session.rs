//! Courier 发送会话状态机：信封的驱动器（含完整识别/认证握手）。
//!
//! 纯字节逻辑、无 I/O——传输层（TCP 实验室模式 / USB / 无线隧道）喂数据进来、
//! 把 `Event::Out` 写出去。职责：
//! - 流式收包（残包缓冲、DETECT 前导容忍、坏头跳过），维护 seq/ack
//! - 链路建立：收到车机 SYN → 回 SYN-ACK → 自动发起认证（0xAA00）
//! - 认证宽放：收到证书/签名不验证，走完 0xAA02 → 0xAA05 流程
//! - 识别：0x1D00 → 收 0x1D01（解析车机能力，含 RGI 组件与容量）→ 0x1D02
//! - RGI 订阅控制（0x5200/0x5203）；把 `rgi::Letter` 打成链路包序列
//!
//! 握手为自动驱动：传输层只需"feed 收到的字节 + 写出全部 Out 事件"，
//! 0xAA00→0xAA02→0xAA05→0x1D00→0x1D02 的每一步都由收到的对端消息触发。
//! 兼容模式：未经链路握手直接收到 0x5200 也接受（内存单测/极简对端用）。

use crate::identify::{
    self, IdentInfo, default_challenge, ident_msg_id, msg_id as auth_msg_id,
    parse_ident_info,
};
use crate::link::{Link, RxPump, CTL_ACK, CTL_SYN, SYN_PARAMS};
use crate::msg::{CtlMessage, StartRouteGuidance, parse_ctl};
use crate::wifi::{self, WifiConfig};
use rgi::letter::{EncodedMessage, Letter};

/// 会话事件：上层（传输层/调度器）消费。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// 需要写往对端的字节（SYN-ACK / 裸 ACK / 握手消息等）。
    Out(Vec<u8>),
    /// 收到车机 SYN 并已回 SYN-ACK + 发起认证（0xAA00）。
    LinkEstablished,
    /// 收到车机签名应答并已回 0xAA05 + 0x1D00（宽放认证完成）。
    Authenticated,
    /// 收到车机 Identify 声明并已回 0x1D02。
    Identified(IdentInfo),
    /// 车机请求开始接收导航引导。
    Subscribed(StartRouteGuidance),
    /// 车机请求停止。
    Unsubscribed,
    /// 车机取消识别（0x1D05）：会话应拆除。
    Cancelled,
    /// 无线配对：车机交出 WiFi 配置（0x5703，识别后自动请求所得）。
    WifiConfigReceived(WifiConfig),
    /// 其他收到的控制消息。
    Received { id: u16, body: Vec<u8> },
}

/// 发送会话。
///
/// `sess` 为链路头中的会话字节（控制会话 = 1，对齐 carplayd 真机用法）。
pub struct CourierSession {
    link: Link,
    sess: u8,
    wireless_bootstrap: bool,
    pending_syn_ack: Option<u8>,
    identify_first: bool,
    wireless_authenticated: bool,
    subscribed: bool,
    identified: bool,
    pump: RxPump,
    /// 最近一次解析的 Identify 声明（容量约束供发送器查询）。
    ident: Option<IdentInfo>,
}

impl CourierSession {
    /// 控制会话 ID = 1（carplayd 真机驱动用法）。
    pub const CONTROL_SESS: u8 = 1;

    pub fn new() -> Self {
        Self {
            link: Link::new(),
            sess: Self::CONTROL_SESS,
            wireless_bootstrap: false,
            pending_syn_ack: None,
            identify_first: false,
            wireless_authenticated: false,
            subscribed: false,
            identified: false,
            pump: RxPump::new(),
            ident: None,
        }
    }

    /// 兼容旧签名：指定会话字节构造。
    pub fn with_sess(sess: u8) -> Self {
        Self { sess, ..Self::new() }
    }

    /// 蓝牙引导：接受对端的控制会话编号，等 SYN-ACK 确认后再发送认证请求。
    pub fn wireless_bootstrap(identify_first: bool) -> Self {
        Self { wireless_bootstrap: true, identify_first, ..Self::new() }
    }

    /// RGI 是否处于订阅态（决定信件是否该发）。
    pub fn subscribed(&self) -> bool {
        self.subscribed
    }

    /// 识别是否完成。
    pub fn identified(&self) -> bool {
        self.identified
    }

    /// 车机 Identify 声明（RGI 能力与容量上限）。
    pub fn ident_info(&self) -> Option<&IdentInfo> {
        self.ident.as_ref()
    }

    /// 累计丢弃的坏字节数（监控用）。
    pub fn corrupt_bytes(&self) -> usize {
        self.pump.skipped
    }

    fn out_msg(&mut self, msg_id: u16, body: &[u8]) -> Event {
        Event::Out(self.link.build_msg(self.sess, msg_id, body))
    }

    /// 通知车机无线 CarPlay 可用，车机可以回 StartSession。
    pub fn wireless_carplay_available(&mut self) -> Vec<u8> {
        let mut wireless = rgi::tlv::TlvBuf::new();
        wireless.push_bool(0, true);
        let mut body = rgi::tlv::TlvBuf::new();
        body.push_group(1, &wireless);
        self.link.build_msg(self.sess, 0x4300, body.as_bytes())
    }

    fn request_wifi_if_supported(&mut self, events: &mut Vec<Event>) {
        if self.ident.as_ref().is_some_and(|i| i.sendmsgs.contains(&wifi::msg_id::WIFI_CONFIG)) {
            events.push(self.out_msg(wifi::msg_id::REQUEST_WIFI_CONFIG, &wifi::build_request_wifi_config()));
        }
    }

    /// 喂入收到的原始字节（可为残包/合并包/夹杂 DETECT 前导）。返回事件序列。
    /// 未构成完整帧的数据留在内部缓冲等待后续字节。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.pump.push(bytes);
        let mut events = Vec::new();
        while let Some(rx) = self.pump.next_packet(&mut self.link) {
            if rx.ctl & CTL_SYN != 0 {
                if rx.ctl & CTL_ACK == 0 {
                    // 车机 SYN → SYN-ACK + 发起认证
                    if self.wireless_bootstrap {
                        // SYN 固定头 10 字节，后接 (ID, 类型, 版本) 三元组；类型 0 是控制会话。
                        let mut params = rx.payload.get(..10).unwrap_or_default().to_vec();
                        let Some(sessions) = rx.payload.get(10..) else { continue };
                        if sessions.len() % 3 != 0 {
                            continue;
                        }
                        let mut control = sessions.chunks_exact(3).filter(|s| s[0] != 0 && s[1] == 0);
                        let Some(session) = control.next() else { continue };
                        if control.next().is_some() {
                            continue;
                        }
                        self.identified = false;
                        self.ident = None;
                        self.wireless_authenticated = false;
                        self.sess = session[0];
                        params.extend_from_slice(session);
                        self.pending_syn_ack = Some(self.link.my_seq);
                        events.push(Event::Out(self.link.build_syn_ack(&params)));
                    } else {
                        events.push(Event::Out(self.link.build_syn_ack(&SYN_PARAMS)));
                        events.push(Event::LinkEstablished);
                        events.push(self.out_msg(auth_msg_id::REQUEST_AUTH_CERT, &identify::build_request_cert()));
                    }
                }
                continue;
            }
            if self.wireless_bootstrap {
                if let Some(seq) = self.pending_syn_ack {
                    if rx.ctl & CTL_ACK == 0 || rx.ack != seq {
                        continue;
                    }
                    self.pending_syn_ack = None;
                    events.push(Event::LinkEstablished);
                    if self.identify_first {
                        events.push(self.out_msg(ident_msg_id::START_IDENTIFICATION, &identify::build_start_identification()));
                    } else {
                        events.push(self.out_msg(auth_msg_id::REQUEST_AUTH_CERT, &identify::build_request_cert()));
                    }
                }
                if rx.payload.is_empty() || rx.sess != self.sess {
                    continue;
                }
            }
            // 数据帧：回裸 ACK（不消耗 seq）
            events.push(Event::Out(self.link.build_ack()));
            let Some(mid) = crate::link::parse_msg_id(&rx.payload) else {
                continue;
            };
            let body = rx.payload[6..].to_vec();
            match mid {
                auth_msg_id::AUTH_CERT => {
                    // 先识别的 DiPlay 路径使用 MFi v3，要求 32 字节摘要。
                    let legacy = default_challenge();
                    let v3 = [legacy, legacy].concat();
                    let challenge = if self.identify_first { &v3[..] } else { &legacy[..] };
                    events.push(self.out_msg(
                        auth_msg_id::REQUEST_AUTH_CHALLENGE_RESPONSE,
                        &identify::build_challenge(challenge),
                    ));
                }
                auth_msg_id::AUTH_RESPONSE => {
                    // 收到签名（不验证）→ 宣告成功并发起识别
                    events.push(self.out_msg(
                        auth_msg_id::AUTH_SUCCEEDED,
                        &identify::build_auth_succeeded(),
                    ));
                    self.wireless_authenticated = true;
                    events.push(Event::Authenticated);
                    if self.identify_first {
                        self.request_wifi_if_supported(&mut events);
                    } else {
                        events.push(self.out_msg(ident_msg_id::START_IDENTIFICATION, &identify::build_start_identification()));
                    }
                }
                ident_msg_id::IDENTIFICATION_INFORMATION => {
                    // 车机能力声明 → 解析 + 接受
                    let info = parse_ident_info(&body);
                    self.identified = true;
                    self.ident = Some(info.clone());
                    events.push(self.out_msg(
                        ident_msg_id::IDENTIFICATION_ACCEPTED,
                        &identify::build_identification_accepted(),
                    ));
                    events.push(Event::Identified(info));
                    if self.identify_first && !self.wireless_authenticated {
                        events.push(self.out_msg(auth_msg_id::REQUEST_AUTH_CERT, &identify::build_request_cert()));
                    } else {
                        self.request_wifi_if_supported(&mut events);
                    }
                }
                ident_msg_id::CANCEL_IDENTIFICATION => {
                    self.subscribed = false;
                    self.identified = false;
                    events.push(Event::Cancelled);
                }
                wifi::msg_id::WIFI_CONFIG => {
                    // 车机交出 WiFi 配置（无线配对）
                    if let Some(cfg) = wifi::parse_wifi_config(&body) {
                        events.push(Event::WifiConfigReceived(cfg));
                    }
                }
                _ => {
                    // RGI 订阅控制与其他消息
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
                    } else {
                        events.push(Event::Received { id: mid, body });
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

impl Default for CourierSession {
    fn default() -> Self {
        Self::new()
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

    /// 模拟车机发来的 0x5200（真机实证形态：component=42 + presence 勾选）。
    fn car_subscribe() -> Vec<u8> {
        let body: [u8; 14] = [
            0x00, 0x06, 0x00, 0x00, 0x00, 0x2a, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02,
        ];
        let mut car = Link::new();
        car.build_msg(1, msg_id::START_ROUTE_GUIDANCE_UPDATES, &body)
    }

    fn car_stop() -> Vec<u8> {
        let mut car = Link::new();
        car.build_msg(1, msg_id::STOP_ROUTE_GUIDANCE_UPDATES, &[])
    }

    /// 车机侧完整握手序列：SYN → 证书 → 签名 → Identify → 订阅。
    fn car_full_handshake() -> Vec<Vec<u8>> {
        let mut car = Link::new();
        let mut out = vec![car.build_syn(&SYN_PARAMS)];
        // 0xAA01 证书
        let mut cert = TlvBuf::new();
        cert.push_raw(0, &[0xAA; 8]);
        out.push(car.build_msg(1, auth_msg_id::AUTH_CERT, cert.as_bytes()));
        // 0xAA03 签名（随便签）
        let mut sig = TlvBuf::new();
        sig.push_raw(0, &[0x55; 20]);
        out.push(car.build_msg(1, auth_msg_id::AUTH_RESPONSE, sig.as_bytes()));
        // 0x1D01 Identify
        out.push(car.build_msg(1, ident_msg_id::IDENTIFICATION_INFORMATION, &ident_body()));
        // 0x5200 订阅（真机形态）
        let body: [u8; 14] = [
            0x00, 0x06, 0x00, 0x00, 0x00, 0x2a, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02,
        ];
        out.push(car.build_msg(1, msg_id::START_ROUTE_GUIDANCE_UPDATES, &body));
        out
    }

    fn ident_body() -> Vec<u8> {
        let mut t = TlvBuf::new();
        t.push_utf8(crate::identify::pid_ident::NAME, "TestCar");
        t.push_utf8(crate::identify::pid_ident::MANUFACTURER, "BMW");
        t.push_u16_array(
            crate::identify::pid_ident::MESSAGES_SENT_BY_ACCESSORY,
            &[0x5000, 0x5200, 0x5203],
        );
        t.push_u16_array(
            crate::identify::pid_ident::MESSAGES_RECEIVED_FROM_DEVICE,
            &[0x5001, 0x5201, 0x5202],
        );
        let mut g = TlvBuf::new();
        g.push_u16(crate::identify::pid_rg_comp::IDENTIFIER, 42);
        g.push_u16(crate::identify::pid_rg_comp::MAX_CURRENT_ROAD_NAME_LENGTH, 48);
        g.push_u16(crate::identify::pid_rg_comp::MAX_GUIDANCE_MANEUVER_STORAGE_CAPACITY, 32);
        t.push_group(crate::identify::pid_ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT, &g);
        t.into_bytes()
    }

    #[test]
    fn full_handshake_then_subscribe() {
        let mut me = CourierSession::new();
        let packets = car_full_handshake();
        let mut saw = Vec::new();
        for p in &packets {
            for ev in me.feed(p) {
                match ev {
                    Event::Out(_) => {}
                    other => saw.push(other),
                }
            }
        }
        // 事件序列：LinkEstablished → Authenticated → Identified → Subscribed
        assert!(matches!(saw[0], Event::LinkEstablished));
        assert!(matches!(saw[1], Event::Authenticated));
        match &saw[2] {
            Event::Identified(info) => {
                assert_eq!(info.name.as_deref(), Some("TestCar"));
                assert!(info.rgi_supported());
                assert_eq!(
                    info.rgi_component.as_ref().unwrap().max_guidance_maneuver_storage_capacity,
                    Some(32)
                );
            }
            other => panic!("unexpected: {other:?}"),
        }
        assert!(matches!(saw[3], Event::Subscribed(_)));
        assert!(me.identified());
        assert!(me.subscribed());
        // 信件可发
        assert_eq!(me.pack_letter(&fixed_letter()).len(), 3);
    }

    #[test]
    fn handshake_out_bytes_are_well_formed() {
        let mut me = CourierSession::new();
        let packets = car_full_handshake();
        // 我方发出的每个 Out 消息都能被对端 Link 解析
        let mut car = Link::new();
        let mut ids = Vec::new();
        for p in &packets {
            for ev in me.feed(p) {
                if let Event::Out(b) = ev {
                    if let Some(rx) = car.parse(&b) {
                        if let Some(mid) = crate::link::parse_msg_id(&rx.payload) {
                            ids.push(mid);
                        }
                    }
                }
            }
        }
        // 0xAA00 → 0xAA02 → 0xAA05 → 0x1D00 → 0x1D02（+ 4 个裸 ACK 不产生消息 ID）
        assert_eq!(
            ids,
            vec![
                auth_msg_id::REQUEST_AUTH_CERT,
                auth_msg_id::REQUEST_AUTH_CHALLENGE_RESPONSE,
                auth_msg_id::AUTH_SUCCEEDED,
                ident_msg_id::START_IDENTIFICATION,
                ident_msg_id::IDENTIFICATION_ACCEPTED,
            ]
        );
    }

    #[test]
    fn wifi_handover_after_identify() {
        let mut me = CourierSession::new();
        let mut car = Link::new();
        // 车机 SYN
        me.feed(&car.build_syn(&SYN_PARAMS));
        // 认证
        me.feed(&{
            let mut cert = TlvBuf::new();
            cert.push_raw(0, &[0xAA; 8]);
            car.build_msg(1, auth_msg_id::AUTH_CERT, cert.as_bytes())
        });
        let evs = me.feed(&{
            let mut sig = TlvBuf::new();
            sig.push_raw(0, &[0x55; 20]);
            car.build_msg(1, auth_msg_id::AUTH_RESPONSE, sig.as_bytes())
        });
        // 我方此时应已发出 0xAA05 + 0x1D00
        // 车机 Identify：声明无线能力（sendmsgs 含 0x5703）
        let mut ident = TlvBuf::new();
        ident.push_utf8(crate::identify::pid_ident::NAME, "TestCar-Wireless");
        ident.push_u16_array(
            crate::identify::pid_ident::MESSAGES_SENT_BY_ACCESSORY,
            &[0x5200, 0x5703],
        );
        ident.push_u16_array(
            crate::identify::pid_ident::MESSAGES_RECEIVED_FROM_DEVICE,
            &[0x5201, 0x5702],
        );
        let evs2 = me.feed(&car.build_msg(
            1,
            ident_msg_id::IDENTIFICATION_INFORMATION,
            ident.as_bytes(),
        ));
        // 识别后应自动发出 0x1D02 + 0x5702（识别接受 + WiFi 请求）
        let mut car2 = Link::new();
        let mut out_ids = Vec::new();
        for ev in evs.iter().chain(evs2.iter()) {
            if let Event::Out(b) = ev {
                if let Some(rx) = car2.parse(b) {
                    if let Some(mid) = crate::link::parse_msg_id(&rx.payload) {
                        out_ids.push(mid);
                    }
                }
            }
        }
        assert!(out_ids.contains(&ident_msg_id::IDENTIFICATION_ACCEPTED));
        assert!(out_ids.contains(&crate::wifi::msg_id::REQUEST_WIFI_CONFIG));
        // 车机交出 WiFi 配置
        let mut w = TlvBuf::new();
        w.push_utf8(crate::wifi::pid_wifi::SSID, "BMW-CarPlay-5G");
        w.push_utf8(crate::wifi::pid_wifi::PASSPHRASE, "test-pass-123");
        w.push_u8(crate::wifi::pid_wifi::SECURITY_TYPE, 2);
        w.push_u8(crate::wifi::pid_wifi::CHANNEL, 149);
        let evs3 = me.feed(&car.build_msg(1, crate::wifi::msg_id::WIFI_CONFIG, w.as_bytes()));
        match evs3.iter().find(|e| matches!(e, Event::WifiConfigReceived(_))) {
            Some(Event::WifiConfigReceived(cfg)) => {
                assert_eq!(cfg.ssid, "BMW-CarPlay-5G");
                assert_eq!(cfg.passphrase.as_deref(), Some("test-pass-123"));
                assert_eq!(cfg.channel, Some(149));
            }
            _ => panic!("期待 WifiConfigReceived: {evs3:?}"),
        }
    }

    #[test]
    fn full_loop_subscribe_send_unsubscribe() {
        let mut me = CourierSession::new();

        let evs = me.feed(&car_subscribe());
        assert!(me.subscribed());
        assert!(evs.iter().any(|e| matches!(e, Event::Subscribed(_))));
        assert!(matches!(&evs[0], Event::Out(b) if b.len() == 9));

        let packets = me.pack_letter(&fixed_letter());
        assert_eq!(packets.len(), 3);

        let mut car = Link::new();
        let ids: Vec<u16> = packets
            .iter()
            .filter_map(|p| {
                let rx = car.parse(p)?;
                crate::link::parse_msg_id(&rx.payload)
            })
            .collect();
        assert_eq!(ids, vec![0x5202, 0x5204, 0x5201]);

        let evs = me.feed(&car_stop());
        assert!(!me.subscribed());
        assert!(evs.iter().any(|e| matches!(e, Event::Unsubscribed)));
    }

    #[test]
    fn feed_handles_coalesced_packets() {
        let mut me = CourierSession::new();
        let mut bytes = DETECT.to_vec();
        bytes.extend_from_slice(&car_subscribe());
        let stop = car_stop();
        bytes.extend_from_slice(&stop);
        let evs = me.feed(&bytes);
        assert!(evs.iter().any(|e| matches!(e, Event::Subscribed(_))));
        assert!(evs.iter().any(|e| matches!(e, Event::Unsubscribed)));
        assert!(!me.subscribed());
        assert_eq!(me.corrupt_bytes(), 0, "DETECT 应被吞掉");
    }

    #[test]
    fn partial_packets_are_held_until_complete() {
        let mut me = CourierSession::new();
        let pkt = car_subscribe();
        let evs = me.feed(&pkt[..pkt.len() / 2]);
        assert!(evs.is_empty());
        assert!(!me.subscribed());
        me.feed(&pkt[pkt.len() / 2..]);
        assert!(me.subscribed());
    }

    #[test]
    fn garbage_is_skipped_not_panicking() {
        let mut me = CourierSession::new();
        let evs = me.feed(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(evs.is_empty());
        assert_eq!(me.corrupt_bytes(), 4);
        me.feed(&car_subscribe());
        assert!(me.subscribed());
    }

    #[test]
    fn cancel_identification_resets() {
        let mut me = CourierSession::new();
        let mut car = Link::new();
        me.feed(&car.build_syn(&SYN_PARAMS));
        let cancel = car.build_msg(1, ident_msg_id::CANCEL_IDENTIFICATION, &[]);
        let evs = me.feed(&cancel);
        assert!(evs.iter().any(|e| matches!(e, Event::Cancelled)));
        assert!(!me.identified());
        let _ = pid_start::COMPONENT_ID;
    }
}
