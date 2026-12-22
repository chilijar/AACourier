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

/// 蓝牙引导中等待车机确认的链路参数。保留应答，重传时沿用原序号。
struct PendingOffer {
    peer_seq: u8,
    seq: u8,
    reply: Vec<u8>,
    countered: bool,
}

/// 发送会话。
///
/// `sess` 为链路头中的会话字节（控制会话 = 1，对齐 carplayd 真机用法）。
pub struct CourierSession {
    link: Link,
    sess: u8,
    wireless_bootstrap: bool,
    device_uuid: Option<String>,
    pending_syn_ack: Option<PendingOffer>,
    identify_first: bool,
    auth_v3: bool,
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
            device_uuid: None,
            pending_syn_ack: None,
            identify_first: false,
            auth_v3: false,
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
        Self::wireless_bootstrap_with_order(identify_first, identify_first)
    }

    /// 蓝牙引导：分别指定识别顺序和认证挑战版本，用于对照测试。
    pub fn wireless_bootstrap_with_order(identify_first: bool, auth_v3: bool) -> Self {
        Self { wireless_bootstrap: true, identify_first, auth_v3, ..Self::new() }
    }

    /// 设置本次蓝牙引导使用的设备 UUID；只向声明接收 0x4E0C 的配件通告。
    pub fn set_device_uuid(&mut self, uuid: String) {
        self.device_uuid = Some(uuid);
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

    /// Wi-Fi 凭据交付后通告可用性。BMW 未列出 0x4300，仍沿用实车出画的序列。
    pub fn wireless_carplay_available(&mut self) -> Vec<u8> {
        let mut wireless = rgi::tlv::TlvBuf::new();
        wireless.push_bool(0, true);
        let mut body = rgi::tlv::TlvBuf::new();
        body.push_group(1, &wireless);
        self.link.build_msg(self.sess, 0x4300, body.as_bytes())
    }

    fn send_wireless_updates(&mut self, events: &mut Vec<Event>) {
        let Some(info) = &self.ident else { return };
        let offers_wifi = info.sendmsgs.contains(&wifi::msg_id::WIFI_CONFIG);
        // BMW 在普通蓝牙和 CarPlay 两种识别声明中都接收设备 UUID 和状态，
        // 只有后者另行声明 0x5702/03。按声明发送，不以连接方向推断。
        let wants_uuid = info.recvmsgs.contains(&identify::msg_id::DEVICE_UUID_UPDATE);
        let wants_status = info.recvmsgs.contains(&wifi::msg_id::WIRELESS_CARPLAY_UPDATE);
        if self.wireless_bootstrap && self.wireless_authenticated {
            if let Some(uuid) = self.device_uuid.as_deref().filter(|_| wants_uuid) {
                let mut body = rgi::tlv::TlvBuf::new();
                body.push_utf8(0, uuid);
                events.push(self.out_msg(identify::msg_id::DEVICE_UUID_UPDATE, body.as_bytes()));
            }
            if wants_status {
                events.push(self.out_msg(
                    wifi::msg_id::WIRELESS_CARPLAY_UPDATE,
                    &wifi::build_wireless_carplay_update(),
                ));
            }
        }
        if offers_wifi {
            events.push(self.out_msg(wifi::msg_id::REQUEST_WIFI_CONFIG, &wifi::build_request_wifi_config()));
        }
    }

    // 手机角色：收到车机的 SYN-ACK 是对方提出新参数，只有车机最终 ACK 才算完成。
    fn wireless_offer(&mut self, rx: &crate::link::Rx) -> Option<Event> {
        let counter = rx.is_syn_ack();
        if rx.sess != 0 {
            return None;
        }
        if let Some(pending) = &self.pending_syn_ack {
            if pending.peer_seq == rx.seq && pending.countered == counter {
                return Some(Event::Out(pending.reply.clone()));
            }
        }
        if counter {
            let pending = self.pending_syn_ack.as_ref()?;
            if pending.countered || rx.ack != pending.seq || rx.seq != pending.peer_seq.wrapping_add(1) {
                return None;
            }
        }
        // 固定头 10 字节，后接 (ID, 类型, 版本) 三元组。只允许一个控制会话。
        let sessions = rx.payload.get(10..)?;
        if sessions.len() % 3 != 0 {
            return None;
        }
        let mut control = sessions.chunks_exact(3).filter(|s| s[1] == 0);
        let session = control.next()?;
        if session[0] == 0 || control.next().is_some() {
            return None;
        }
        let mut params = rx.payload[..10].to_vec();
        if counter {
            // 首选只协商控制会话；对端再次提出完整列表时，可保留文件和 EA 的会话编号。
            let mut ids = [false; 256];
            for entry in sessions.chunks_exact(3) {
                let id = entry[0] as usize;
                if id == 0 || ids[id] || !matches!((entry[1], entry[2]), (0 | 1, 1 | 2) | (2, 1)) {
                    return None;
                }
                ids[id] = true;
            }
            params.extend_from_slice(sessions);
        } else {
            params.extend_from_slice(session);
        }
        self.identified = false;
        self.ident = None;
        self.wireless_authenticated = false;
        self.sess = session[0];
        let seq = self.link.my_seq;
        let reply = self.link.build_syn_ack(&params);
        self.pending_syn_ack = Some(PendingOffer {
            peer_seq: rx.seq, seq, reply: reply.clone(), countered: counter,
        });
        Some(Event::Out(reply))
    }

    /// 喂入收到的原始字节（可为残包/合并包/夹杂 DETECT 前导）。返回事件序列。
    /// 未构成完整帧的数据留在内部缓冲等待后续字节。
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.pump.push(bytes);
        let mut events = Vec::new();
        while let Some(rx) = self.pump.next_packet(&mut self.link) {
            if rx.ctl & CTL_SYN != 0 {
                if self.wireless_bootstrap {
                    events.extend(self.wireless_offer(&rx));
                } else if rx.ctl & CTL_ACK == 0 {
                    events.push(Event::Out(self.link.build_syn_ack(&SYN_PARAMS)));
                    events.push(Event::LinkEstablished);
                    events.push(self.out_msg(auth_msg_id::REQUEST_AUTH_CERT, &identify::build_request_cert()));
                }
                continue;
            }
            if self.wireless_bootstrap {
                if let Some(pending) = &self.pending_syn_ack {
                    if rx.ctl != CTL_ACK || rx.ack != pending.seq || !rx.payload.is_empty() || rx.sess != 0 {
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
                    // MFi v3 要求 32 字节摘要。
                    let legacy = default_challenge();
                    let v3 = [legacy, legacy].concat();
                    let challenge = if self.auth_v3 { &v3[..] } else { &legacy[..] };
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
                        self.send_wireless_updates(&mut events);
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
                        self.send_wireless_updates(&mut events);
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

    #[test]
    fn wireless_waits_for_final_ack_after_bmw_counteroffer() {
        // BMW RFCOMM 实抓，剥除 RFCOMM 头尾。
        let syn = [
            0xff, 0x5a, 0, 0x1d, 0x80, 0x5e, 0, 0, 0xac, 1, 5, 8, 0, 5, 0xdc,
            0, 0x49, 5, 3, 1, 0, 1, 2, 1, 2, 3, 2, 1, 0xb3,
        ];
        let syn_ack = [
            0xff, 0x5a, 0, 0x1d, 0xc0, 0x5f, 0, 0, 0x6b, 1, 5, 8, 0, 5, 0xdc,
            0, 0x49, 5, 3, 1, 0, 1, 2, 1, 2, 3, 2, 1, 0xb3,
        ];
        let mut session = CourierSession::wireless_bootstrap(false);
        assert_eq!(session.feed(&syn), [Event::Out(vec![
            0xff, 0x5a, 0, 0x17, 0xc0, 0, 0x5e, 0, 0x72, 1, 5, 8, 0, 5, 0xdc,
            0, 0x49, 5, 3, 1, 0, 1, 0xbe,
        ])]);
        let mut wrong_ack = syn_ack;
        wrong_ack[6] = 1;
        wrong_ack[8] -= 1;
        assert!(session.feed(&wrong_ack).is_empty());
        let counter = session.feed(&syn_ack);
        let [Event::Out(reply)] = counter.as_slice() else {
            panic!("unexpected counteroffer events: {counter:?}");
        };
        let mut car = Link::new();
        let offer = car.parse(reply).unwrap();
        assert!(offer.is_syn_ack());
        assert_eq!((offer.seq, offer.ack), (1, 0x5f));
        assert_eq!(offer.payload, &syn_ack[9..28]);
        assert_eq!(session.feed(&syn_ack), counter);
        // 以下由模拟车机补齐：旧的 ACK 无效，确认完整列表后才允许首条控制消息。
        car.my_seq = 0x60;
        car.peer_seq = 0;
        assert!(session.feed(&car.build_ack()).is_empty());
        car.peer_seq = 1;
        let events = session.feed(&car.build_ack());
        let [Event::LinkEstablished, Event::Out(request)] = events.as_slice() else {
            panic!("unexpected handshake events: {events:?}");
        };
        let request = Link::new().parse(request).unwrap();
        assert_eq!((request.seq, request.ack, request.sess), (2, 0x5f, 1));
        assert_eq!(crate::link::parse_msg_id(&request.payload), Some(auth_msg_id::REQUEST_AUTH_CERT));
        assert!(session.feed(&syn_ack).is_empty());
    }

    #[test]
    fn bmw_final_ack_requests_full_certificate_without_serial_flag() {
        // 实车抓包：SYN、完整的反提案、车机确认第二次 SYN-ACK 的裸 ACK。
        let frames = [
            0xff, 0x5a, 0, 0x1d, 0x80, 0x8f, 0, 0, 0x7b, 1, 5, 8, 0, 5, 0xdc,
            0, 0x49, 5, 3, 1, 0, 1, 2, 1, 2, 3, 2, 1, 0xb3,
            0xff, 0x5a, 0, 0x1d, 0xc0, 0x90, 0, 0, 0x3a, 1, 5, 8, 0, 5, 0xdc,
            0, 0x49, 5, 3, 1, 0, 1, 2, 1, 2, 3, 2, 1, 0xb3,
            0xff, 0x5a, 0, 9, 0x40, 0x90, 1, 0, 0xcd,
        ];
        let mut session = CourierSession::wireless_bootstrap_with_order(false, true);
        let events = session.feed(&frames);
        let [Event::Out(_), Event::Out(_), Event::LinkEstablished, Event::Out(request)] = events.as_slice() else {
            panic!("unexpected negotiation: {events:?}");
        };
        let rx = Link::new().parse(request).unwrap();
        assert_eq!((rx.seq, rx.ack, rx.sess), (2, 0x90, 1));
        assert_eq!(rx.payload, [0x40, 0x40, 0, 6, 0xaa, 0]);
        // 序列号不是证书，不能推进到挑战或认证成功。
        let mut car = Link { my_seq: 0x91, peer_seq: 2 };
        let mut serial = TlvBuf::new();
        serial.push_raw(0, &[0x42; 16]);
        let events = session.feed(&car.build_msg(1, 0xaa06, serial.as_bytes()));
        assert!(matches!(events.as_slice(), [Event::Out(ack), Event::Received { id: 0xaa06, .. }] if ack.len() == 9));
    }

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
    fn bmw_wireless_status_is_independent_of_wifi_configuration() {
        // BMW 0x1D01 实抓的参数 6、7，去掉了设备标识等无关字段。
        let caps = [
            0, 32, 0, 6, 0x50, 0, 0x50, 2, 0x50, 3, 0x68, 0, 0x68, 2, 0x68, 3,
            0x4c, 0, 0x4c, 2, 0x4c, 3, 0x4c, 5, 0x4c, 7, 0xae, 0, 0xae, 2, 0xea, 3,
            0, 28, 0, 7, 0x4e, 9, 0x4e, 10, 0x4e, 11, 0x4e, 12, 0x50, 1, 0x68, 1,
            0x4c, 1, 0x4c, 4, 0x4e, 13, 0xae, 1, 0xea, 0, 0xea, 1,
        ];
        for identify_first in [false, true] {
            let mut session = CourierSession::wireless_bootstrap_with_order(identify_first, true);
            let mut car = Link::new();
            session.feed(&car.build_syn(&SYN_PARAMS));
            session.feed(&car.build_ack());
            let mut emitted = Vec::new();
            let ident = (0x1d01, &caps[..]);
            let cert = (0xaa01, &[0, 5, 0, 0, 1][..]);
            let response = (0xaa03, &[0, 5, 0, 0, 2][..]);
            let steps = if identify_first { [ident, cert, response] } else { [cert, response, ident] };
            for (id, body) in steps {
                for event in session.feed(&car.build_msg(1, id, body)) {
                    if let Event::Out(bytes) = event {
                        let packet = car.parse(&bytes).unwrap();
                        if let Some(mid) = crate::link::parse_msg_id(&packet.payload) {
                            if mid == 0x4e0d {
                                assert_eq!(packet.sess, 1);
                                assert_eq!(packet.payload, [0x40, 0x40, 0, 11, 0x4e, 13, 0, 5, 0, 0, 1]);
                            }
                            emitted.push(mid);
                        }
                    }
                }
            }
            let expected = if identify_first {
                [0x1d02, 0xaa00, 0xaa02, 0xaa05, 0x4e0d]
            } else {
                [0xaa02, 0xaa05, 0x1d00, 0x1d02, 0x4e0d]
            };
            assert_eq!(emitted, expected);
        }
    }

    #[test]
    fn bmw_carplay_identification_announces_uuid_before_status_and_wifi_request() {
        // 加入手机侧 CarPlay EIR 后，BMW 0x1D01 实抓的消息列表（参数 6、7）。
        let caps = [
            0, 36, 0, 6, 0x50, 0, 0x50, 2, 0x50, 3, 0x68, 0, 0x68, 2, 0x68, 3,
            0x4c, 0, 0x4c, 2, 0x4c, 3, 0x4c, 5, 0x4c, 7, 0xae, 0, 0xae, 2, 0xea, 3,
            0x57, 3, 0xaa, 6, 0, 30, 0, 7, 0x4e, 9, 0x4e, 10, 0x4e, 11, 0x4e, 12,
            0x50, 1, 0x68, 1, 0x4c, 1, 0x4c, 4, 0x4e, 13, 0xae, 1, 0xea, 0, 0xea, 1, 0x57, 2,
        ];
        let mut session = CourierSession::wireless_bootstrap_with_order(false, true);
        let uuid = "013D26DA-09FC-49C0-9DFD-C4579EE63050";
        session.set_device_uuid(uuid.into());
        let mut car = Link::new();
        session.feed(&car.build_syn(&SYN_PARAMS));
        session.feed(&car.build_ack());
        session.feed(&car.build_msg(1, 0xaa01, &[0, 5, 0, 0, 1]));
        session.feed(&car.build_msg(1, 0xaa03, &[0, 5, 0, 0, 2]));
        let mut messages = Vec::new();
        for event in session.feed(&car.build_msg(1, 0x1d01, &caps)) {
            if let Event::Out(data) = event {
                let rx = car.parse(&data).unwrap();
                if let Some(id) = crate::link::parse_msg_id(&rx.payload) {
                    if id == 0x4e0c {
                        assert_eq!(&rx.payload[6..10], &[0, 41, 0, 0]);
                        assert_eq!(&rx.payload[10..], format!("{uuid}\0").as_bytes());
                    }
                    messages.push(id);
                }
            }
        }
        assert_eq!(messages, [0x1d02, 0x4e0c, 0x4e0d, 0x5702]);
        let frame = session.wireless_carplay_available();
        assert_eq!(car.parse(&frame).unwrap().payload,
                   [0x40, 0x40, 0, 15, 0x43, 0, 0, 9, 0, 1, 0, 5, 0, 0, 1]);
    }

    #[test]
    fn diplay_and_legacy_receivers_keep_start_session_handover() {
        // DiPlay 0x1D01 参数 6、7；同时使用 0x4E0D 和 0x4300/01。
        let send = [0xaa01, 0xaa03, 0x5000, 0x5002, 0x5200, 0x5203, 0xae00, 0xae02,
                    0x4157, 0x4159, 0x4154, 0x4156, 0x4301, 0x5703];
        let recv = [0xaa00, 0xaa02, 0xaa04, 0xaa05, 0xea00, 0xea01, 0x5001, 0x5201,
                    0x5202, 0x5204, 0xae01, 0x4158, 0x4155, 0x4300, 0x4e0d, 0x4e0e, 0x5702];
        for (tx, rx) in [
            (&send[..], &recv[..]), (&[0x5703], &[0x5702]),
            (&[0x4301, 0x5703], &[0x4e0d, 0x5702]), (&[0x5703], &[0x4300, 0x4e0d, 0x5702]),
        ] {
            let mut session = CourierSession::wireless_bootstrap_with_order(true, true);
            let mut car = Link::new();
            session.feed(&car.build_syn(&SYN_PARAMS));
            session.feed(&car.build_ack());
            let mut ident = TlvBuf::new();
            ident.push_u16_array(6, tx);
            ident.push_u16_array(7, rx);
            session.feed(&car.build_msg(1, 0x1d01, ident.as_bytes()));
            session.feed(&car.build_msg(1, 0xaa01, &[0, 5, 0, 0, 1]));
            session.feed(&car.build_msg(1, 0xaa03, &[0, 5, 0, 0, 2]));
            let frame = session.wireless_carplay_available();
            assert_eq!(car.parse(&frame).unwrap().payload,
                       [0x40, 0x40, 0, 15, 0x43, 0, 0, 9, 0, 1, 0, 5, 0, 0, 1]);
        }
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
