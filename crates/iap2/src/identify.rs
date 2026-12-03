//! 识别与认证面：0xAA00~0xAA05 认证、0x1D00~0x1D05 识别（手机侧义务）。
//!
//! 流程（对端为车机/配件，参照 carplayd state.rs 配件侧状态机的镜像）：
//! ```text
//! 车机: DETECT + SYN ──→ 手机: SYN-ACK
//! 手机: 0xAA00 请求证书 ──→ 车机: 0xAA01 证书
//! 手机: 0xAA02 挑战     ──→ 车机: 0xAA03 签名应答
//! 手机: 0xAA05 认证成功（我们的策略：跳过对车机签名的验证，宽放认证）
//! 手机: 0x1D00 开始识别 ──→ 车机: 0x1D01 IdentifyInformation（能力声明，含 RGI）
//! 手机: 0x1D02 识别接受 ──→ 车机进入 Identified，随后发 0x5200 订阅
//! ```
//! 消息 ID 与参数 ID 来自 carplayd `spec.rs`（Apple 权威规格解码，公有领域）。

use rgi::msg::msg_id as rgi_msg_id;
use rgi::tlv::parse_groups;

/// 认证面消息 ID（0xAA0x，Device/手机发出为主）。
pub mod msg_id {
    /// RequestAuthenticationCertificate — 手机→车机，1 参数。
    pub const REQUEST_AUTH_CERT: u16 = 0xAA00;
    /// AuthenticationCertificate — 车机→手机，1 参数。
    pub const AUTH_CERT: u16 = 0xAA01;
    /// RequestAuthenticationChallengeResponse — 手机→车机，1 参数（挑战值）。
    pub const REQUEST_AUTH_CHALLENGE_RESPONSE: u16 = 0xAA02;
    /// AuthenticationResponse — 车机→手机，1 参数（签名应答）。
    pub const AUTH_RESPONSE: u16 = 0xAA03;
    /// AuthenticationFailed — 手机→车机，0 参数。
    pub const AUTH_FAILED: u16 = 0xAA04;
    /// AuthenticationSucceeded — 手机→车机，0 参数。
    pub const AUTH_SUCCEEDED: u16 = 0xAA05;
}

/// 识别面消息 ID（0x1D0x）。
pub mod ident_msg_id {
    /// StartIdentification — 手机→车机，0 参数（空体）。
    pub const START_IDENTIFICATION: u16 = 0x1D00;
    /// IdentificationInformation — 车机→手机，能力声明。
    pub const IDENTIFICATION_INFORMATION: u16 = 0x1D01;
    /// IdentificationAccepted — 手机→车机，0 参数（空体）。
    pub const IDENTIFICATION_ACCEPTED: u16 = 0x1D02;
    /// IdentificationRejected — 手机→车机（我们不会发：宽放策略下不拒绝车机身份）。
    pub const IDENTIFICATION_REJECTED: u16 = 0x1D03;
    /// CancelIdentification — 车机→手机，会话取消。
    pub const CANCEL_IDENTIFICATION: u16 = 0x1D05;
}

/// IdentificationInformation（0x1D01）的参数 ID（Apple 名）。
pub mod pid_ident {
    pub const NAME: u16 = 0;
    pub const MODEL_IDENTIFIER: u16 = 1;
    pub const MANUFACTURER: u16 = 2;
    pub const SERIAL_NUMBER: u16 = 3;
    pub const FIRMWARE_VERSION: u16 = 4;
    pub const HARDWARE_VERSION: u16 = 5;
    /// 车机可发送的消息 ID 列表（u16[]）。
    pub const MESSAGES_SENT_BY_ACCESSORY: u16 = 6;
    /// 车机可接收的消息 ID 列表（u16[]）。
    pub const MESSAGES_RECEIVED_FROM_DEVICE: u16 = 7;
    /// RouteGuidanceDisplayComponent 组件组（含容量声明）。
    pub const ROUTE_GUIDANCE_DISPLAY_COMPONENT: u16 = 30;
}

/// RouteGuidanceDisplayComponent（param 30 组）的子参数 ID。
pub mod pid_rg_comp {
    pub const IDENTIFIER: u16 = 0;
    pub const NAME: u16 = 1;
    pub const MAX_CURRENT_ROAD_NAME_LENGTH: u16 = 2;
    pub const MAX_DESTINATION_NAME_LENGTH: u16 = 3;
    pub const MAX_AFTER_MANEUVER_ROAD_NAME_LENGTH: u16 = 4;
    pub const MAX_MANEUVER_DESCRIPTION_LENGTH: u16 = 5;
    pub const MAX_GUIDANCE_MANEUVER_STORAGE_CAPACITY: u16 = 6;
    pub const MAX_LANE_GUIDANCE_DESCRIPTION_LENGTH: u16 = 7;
    pub const MAX_LANE_GUIDANCE_STORAGE_CAPACITY: u16 = 8;
}

/// 车机 Identify 声明解析结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdentInfo {
    pub name: Option<String>,
    pub model: Option<String>,
    pub manufacturer: Option<String>,
    pub serial: Option<String>,
    pub firmware: Option<String>,
    pub hardware: Option<String>,
    /// 车机声明的可发送消息 ID（0x5200 在其中 = 它会主动订阅 RGI）。
    pub sendmsgs: Vec<u16>,
    /// 车机声明的可接收消息 ID。
    pub recvmsgs: Vec<u16>,
    /// RGI 显示组件声明（组件 id + 容量上限，发送端硬约束）。
    pub rgi_component: Option<RgiComponent>,
}

/// RGI 显示组件能力。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RgiComponent {
    pub identifier: u16,
    pub name: Option<String>,
    pub max_current_road_name_length: Option<u16>,
    pub max_destination_name_length: Option<u16>,
    pub max_after_maneuver_road_name_length: Option<u16>,
    pub max_maneuver_description_length: Option<u16>,
    /// 机动缓存槽数（Audi 实例 32）。
    pub max_guidance_maneuver_storage_capacity: Option<u16>,
    pub max_lane_guidance_description_length: Option<u16>,
    /// 车道事件窗口（Audi 实例 6）。
    pub max_lane_guidance_storage_capacity: Option<u16>,
}

impl IdentInfo {
    /// 车机是否声明了 RGI 能力（能发 0x5200 且能收 0x5201/0x5202）。
    pub fn rgi_supported(&self) -> bool {
        self.sendmsgs.contains(&rgi_msg_id::START_ROUTE_GUIDANCE_UPDATES)
            && (self.recvmsgs.contains(&rgi_msg_id::ROUTE_GUIDANCE_UPDATE)
                || self
                    .recvmsgs
                    .contains(&rgi_msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION))
    }
}

/// 解析 0x1D01 消息体（TLV 组序列，须先剥掉 6 字节控制头）。边界安全，坏字段忽略。
pub fn parse_ident_info(body: &[u8]) -> IdentInfo {
    let mut out = IdentInfo::default();
    let Ok(groups) = parse_groups(body) else {
        return out;
    };
    for (pid, val) in groups {
        let s = || String::from_utf8(val.to_vec()).ok();
        let be16_list = || {
            val.chunks(2)
                .filter(|c| c.len() == 2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect()
        };
        match pid {
            pid_ident::NAME => out.name = s(),
            pid_ident::MODEL_IDENTIFIER => out.model = s(),
            pid_ident::MANUFACTURER => out.manufacturer = s(),
            pid_ident::SERIAL_NUMBER => out.serial = s(),
            pid_ident::FIRMWARE_VERSION => out.firmware = s(),
            pid_ident::HARDWARE_VERSION => out.hardware = s(),
            pid_ident::MESSAGES_SENT_BY_ACCESSORY => out.sendmsgs = be16_list(),
            pid_ident::MESSAGES_RECEIVED_FROM_DEVICE => out.recvmsgs = be16_list(),
            pid_ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT => {
                out.rgi_component = Some(parse_rg_component(val));
            }
            _ => {}
        }
    }
    out
}

fn parse_rg_component(val: &[u8]) -> RgiComponent {
    let mut c = RgiComponent::default();
    let Ok(subs) = parse_groups(val) else {
        return c;
    };
    let u16v = |v: &[u8]| (v.len() == 2).then(|| u16::from_be_bytes([v[0], v[1]]));
    for (pid, v) in subs {
        match pid {
            pid_rg_comp::IDENTIFIER => c.identifier = u16v(v).unwrap_or(0),
            pid_rg_comp::NAME => c.name = String::from_utf8(v.to_vec()).ok(),
            pid_rg_comp::MAX_CURRENT_ROAD_NAME_LENGTH => c.max_current_road_name_length = u16v(v),
            pid_rg_comp::MAX_DESTINATION_NAME_LENGTH => c.max_destination_name_length = u16v(v),
            pid_rg_comp::MAX_AFTER_MANEUVER_ROAD_NAME_LENGTH => {
                c.max_after_maneuver_road_name_length = u16v(v);
            }
            pid_rg_comp::MAX_MANEUVER_DESCRIPTION_LENGTH => {
                c.max_maneuver_description_length = u16v(v);
            }
            pid_rg_comp::MAX_GUIDANCE_MANEUVER_STORAGE_CAPACITY => {
                c.max_guidance_maneuver_storage_capacity = u16v(v);
            }
            pid_rg_comp::MAX_LANE_GUIDANCE_DESCRIPTION_LENGTH => {
                c.max_lane_guidance_description_length = u16v(v);
            }
            pid_rg_comp::MAX_LANE_GUIDANCE_STORAGE_CAPACITY => {
                c.max_lane_guidance_storage_capacity = u16v(v);
            }
            _ => {}
        }
    }
    c
}

// ---------- 手机侧发送体构造 ----------

use rgi::tlv::TlvBuf;

/// 0xAA00 RequestAuthenticationCertificate 体：pid 0 = 认证类型（0）。
pub fn build_request_cert() -> Vec<u8> {
    let mut t = TlvBuf::new();
    t.push_u8(0, 0);
    t.into_bytes()
}

/// 0xAA02 RequestAuthenticationChallengeResponse 体：pid 0 = 挑战字节。
/// 宽放认证：挑战内容任意（车机签名，我方不验证）。
pub fn build_challenge(challenge: &[u8]) -> Vec<u8> {
    let mut t = TlvBuf::new();
    t.push_raw(0, challenge);
    t.into_bytes()
}

/// 0xAA05 AuthenticationSucceeded 体：空。
pub fn build_auth_succeeded() -> Vec<u8> {
    Vec::new()
}

/// 0x1D00 StartIdentification 体：空（Apple 规格 0 参数）。
pub fn build_start_identification() -> Vec<u8> {
    Vec::new()
}

/// 0x1D02 IdentificationAccepted 体：空（Apple 规格 0 参数）。
pub fn build_identification_accepted() -> Vec<u8> {
    Vec::new()
}

/// 宽放认证的默认挑战值（16 字节）。
pub fn default_challenge() -> [u8; 16] {
    [0x41, 0x41, 0x43, 0x6f, 0x75, 0x72, 0x69, 0x65, 0x72, 0x21, 0x52, 0x47, 0x49, 0x00, 0x00, 0x01]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_ident_body() -> Vec<u8> {
        let mut t = TlvBuf::new();
        t.push_utf8(pid_ident::NAME, "TestCar");
        t.push_utf8(pid_ident::MODEL_IDENTIFIER, "MGU-42");
        t.push_utf8(pid_ident::MANUFACTURER, "BMW");
        t.push_utf8(pid_ident::FIRMWARE_VERSION, "1.0.0");
        t.push_u16_array(pid_ident::MESSAGES_SENT_BY_ACCESSORY, &[0x5000, 0x5200, 0x5203]);
        t.push_u16_array(pid_ident::MESSAGES_RECEIVED_FROM_DEVICE, &[0x5001, 0x5201, 0x5202]);
        // param 30: RGI 组件 + 容量
        let mut g = TlvBuf::new();
        g.push_u16(pid_rg_comp::IDENTIFIER, 42);
        g.push_utf8(pid_rg_comp::NAME, "RouteGuidance");
        g.push_u16(pid_rg_comp::MAX_CURRENT_ROAD_NAME_LENGTH, 48);
        g.push_u16(pid_rg_comp::MAX_GUIDANCE_MANEUVER_STORAGE_CAPACITY, 32);
        g.push_u16(pid_rg_comp::MAX_LANE_GUIDANCE_STORAGE_CAPACITY, 6);
        t.push_group(pid_ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT, &g);
        t.into_bytes()
    }

    #[test]
    fn parse_ident_info_full() {
        let info = parse_ident_info(&sample_ident_body());
        assert_eq!(info.name.as_deref(), Some("TestCar"));
        assert_eq!(info.manufacturer.as_deref(), Some("BMW"));
        assert_eq!(info.sendmsgs, vec![0x5000, 0x5200, 0x5203]);
        assert_eq!(info.recvmsgs, vec![0x5001, 0x5201, 0x5202]);
        assert!(info.rgi_supported());
        let c = info.rgi_component.as_ref().unwrap();
        assert_eq!(c.identifier, 42);
        assert_eq!(c.max_current_road_name_length, Some(48));
        assert_eq!(c.max_guidance_maneuver_storage_capacity, Some(32));
        assert_eq!(c.max_lane_guidance_storage_capacity, Some(6));
        assert_eq!(c.max_destination_name_length, None);
    }

    #[test]
    fn parse_ident_info_no_rgi() {
        let mut t = TlvBuf::new();
        t.push_utf8(pid_ident::NAME, "PlainCar");
        t.push_u16_array(pid_ident::MESSAGES_SENT_BY_ACCESSORY, &[0x5000]);
        t.push_u16_array(pid_ident::MESSAGES_RECEIVED_FROM_DEVICE, &[0x5001]);
        let info = parse_ident_info(&t.into_bytes());
        assert!(!info.rgi_supported());
        assert!(info.rgi_component.is_none());
    }

    #[test]
    fn challenge_body_shape() {
        let ch = default_challenge();
        let body = build_challenge(&ch);
        let groups = parse_groups(&body).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, 0);
        assert_eq!(groups[0].1, ch);
    }
}
