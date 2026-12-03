//! 控制消息层：RGI 订阅控制（0x5200/0x5203）的解析。
//!
//! 车机→手机方向（我方接收）。0x5200 的 TLV 定义来自 mib2q `rgd_tlv.h`
//! （`RGD_START_TLV_*`，与 Apple 规格交叉验证）；0x5203 无参数体。

use crate::link::parse_msg_id;
use rgi::tlv::parse_groups;

/// `StartRouteGuidanceUpdates`（0x5200）解析结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartRouteGuidance {
    pub component_id: u16,
    /// 车机侧声明的源名。
    pub source_name: Option<String>,
    pub source_supports_rg: bool,
    pub supports_exit_info: bool,
}

/// 解析后的控制消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CtlMessage {
    /// 0x5200：车机请求开始接收导航引导。
    StartRouteGuidance(StartRouteGuidance),
    /// 0x5203：车机请求停止。
    StopRouteGuidance,
    /// 其他消息（Identify/认证等，后续会话层实现）。
    Other { id: u16, body: Vec<u8> },
}

/// 0x5200 StartRouteGuidanceUpdates 的参数 ID（mib2q `RGD_START_TLV_*`）。
pub mod pid_start {
    pub const COMPONENT_ID: u16 = 0x0000;
    pub const SOURCE_NAME: u16 = 0x0001;
    pub const SOURCE_SUPPORTS_RG: u16 = 0x0002;
    pub const SUPPORTS_EXIT_INFO: u16 = 0x0003;
}

pub mod msg_id {
    pub use rgi::msg::msg_id::{
        START_ROUTE_GUIDANCE_UPDATES, STOP_ROUTE_GUIDANCE_UPDATES,
    };
}

/// 从干净的控制会话载荷（`[40 40][total][msg_id][body]`）解析出消息。
pub fn parse_ctl(payload: &[u8]) -> Option<CtlMessage> {
    let id = parse_msg_id(payload)?;
    let body = payload.get(6..)?;
    match id {
        msg_id::START_ROUTE_GUIDANCE_UPDATES => {
            Some(CtlMessage::StartRouteGuidance(parse_start(body)))
        }
        msg_id::STOP_ROUTE_GUIDANCE_UPDATES => Some(CtlMessage::StopRouteGuidance),
        _ => Some(CtlMessage::Other { id, body: body.to_vec() }),
    }
}

/// 解析 0x5200 体（TLV 组序列）。缺省字段取默认值，坏字段忽略（车端允许瘦字段）。
fn parse_start(body: &[u8]) -> StartRouteGuidance {
    let mut out = StartRouteGuidance {
        component_id: 0,
        source_name: None,
        source_supports_rg: false,
        supports_exit_info: false,
    };
    let Ok(groups) = parse_groups(body) else {
        return out;
    };
    for (pid, val) in groups {
        match pid {
            pid_start::COMPONENT_ID if val.len() >= 2 => {
                out.component_id = u16::from_be_bytes([val[0], val[1]]);
            }
            pid_start::SOURCE_NAME => {
                out.source_name = String::from_utf8(val.to_vec()).ok();
            }
            pid_start::SOURCE_SUPPORTS_RG => {
                out.source_supports_rg = !val.is_empty() && val[0] != 0;
            }
            pid_start::SUPPORTS_EXIT_INFO => {
                out.supports_exit_info = !val.is_empty() && val[0] != 0;
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{Link, msg_payload};
    use rgi::tlv::TlvBuf;

    fn build_start_packet() -> Vec<u8> {
        let mut body = TlvBuf::new();
        body.push_u16(pid_start::COMPONENT_ID, 42);
        body.push_utf8(pid_start::SOURCE_NAME, "BMW iDrive");
        body.push_bool(pid_start::SOURCE_SUPPORTS_RG, true);
        body.push_bool(pid_start::SUPPORTS_EXIT_INFO, false);
        let mut car = Link::new();
        car.build_msg(0, msg_id::START_ROUTE_GUIDANCE_UPDATES, body.as_bytes())
    }

    #[test]
    fn parse_0x5200_full() {
        let mut car = Link::new();
        let pkt = {
            let mut body = TlvBuf::new();
            body.push_u16(pid_start::COMPONENT_ID, 42);
            body.push_utf8(pid_start::SOURCE_NAME, "BMW iDrive");
            body.push_bool(pid_start::SOURCE_SUPPORTS_RG, true);
            let _ = &mut car;
            let p = car.build_msg(0, msg_id::START_ROUTE_GUIDANCE_UPDATES, body.as_bytes());
            p
        };
        let mut me = Link::new();
        let rx = me.parse(&pkt).unwrap();
        let msg = parse_ctl(&rx.payload).unwrap();
        match msg {
            CtlMessage::StartRouteGuidance(s) => {
                assert_eq!(s.component_id, 42);
                assert_eq!(s.source_name.as_deref(), Some("BMW iDrive"));
                assert!(s.source_supports_rg);
                assert!(!s.supports_exit_info);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_0x5200_thin() {
        // 瘦体：只有 component_id（车端允许）
        let mut body = TlvBuf::new();
        body.push_u16(pid_start::COMPONENT_ID, 7);
        let mut car = Link::new();
        let pkt = car.build_msg(0, msg_id::START_ROUTE_GUIDANCE_UPDATES, body.as_bytes());
        let mut me = Link::new();
        let rx = me.parse(&pkt).unwrap();
        match parse_ctl(&rx.payload).unwrap() {
            CtlMessage::StartRouteGuidance(s) => {
                assert_eq!(s.component_id, 7);
                assert_eq!(s.source_name, None);
                assert!(!s.source_supports_rg);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn parse_0x5203_stop() {
        let mut car = Link::new();
        let pkt = car.build_msg(0, msg_id::STOP_ROUTE_GUIDANCE_UPDATES, &[]);
        let mut me = Link::new();
        let rx = me.parse(&pkt).unwrap();
        assert_eq!(parse_ctl(&rx.payload), Some(CtlMessage::StopRouteGuidance));
    }

    #[test]
    fn other_messages_pass_through() {
        let pl = msg_payload(0x1D00, &[1, 2]);
        match parse_ctl(&pl).unwrap() {
            CtlMessage::Other { id, body } => {
                assert_eq!(id, 0x1D00);
                assert_eq!(body, vec![1, 2]);
            }
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[allow(dead_code)]
    fn _keep(body: &mut TlvBuf) {
        body.push_bool(0, true);
        let _ = build_start_packet as fn() -> Vec<u8>;
    }
}
