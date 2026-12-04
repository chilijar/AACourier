//! 信件（letter）：RGI 发送器的数据单元与发射序列。
//!
//! Phase 1a 为固定信件（硬编码一条"300 米后左转"）；Phase 1b 扩展为脚本化假导航回放；
//! Phase 1c 由本机 aa-host 的 Trip 通道供数（见 docs/aa-to-rgi-mapping.md §6）。
//!
//! 发射顺序遵循线上行为（carplayd docs/17 设备实测：iOS 顺序 = 机动 → 车道 → 路线更新；
//! mib2q 文档：0x5204 必须先于激活它的 0x5201）：
//! `0x5202(burst) → 0x5204(窗口) → 0x5201(激活)`。

use crate::msg::{
    LaneGuidanceInformation, LaneInfo, ManeuverUpdate, RouteGuidanceUpdate,
    msg_id,
};
use crate::types::{LaneStatus, ManeuverState, ManeuverType, RouteGuidanceState};

/// 一封信：一个导航瞬间的全部待发消息。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Letter {
    /// 机动窗口（起点/重算时为多条不同机动的 burst，非单值增量）。
    pub maneuvers: Vec<ManeuverUpdate>,
    /// 车道事件窗口（可为空）。
    pub lanes: Vec<LaneGuidanceInformation>,
    /// 路线级更新（激活上述窗口）。
    pub route: RouteGuidanceUpdate,
}

/// 编码后的待发消息：iAP2 消息 ID + TLV 载荷（不含链路包头，会话层负责壳）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedMessage {
    pub msg_id: u16,
    pub payload: Vec<u8>,
}

impl Letter {
    /// 按线上顺序编码：0x5202 → 0x5204 → 0x5201。
    pub fn encode(&self) -> Vec<EncodedMessage> {
        let mut out = Vec::with_capacity(self.maneuvers.len() + self.lanes.len() + 1);
        for m in &self.maneuvers {
            out.push(EncodedMessage {
                msg_id: msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION,
                payload: m.encode(),
            });
        }
        for l in &self.lanes {
            out.push(EncodedMessage {
                msg_id: msg_id::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION,
                payload: l.encode(),
            });
        }
        out.push(EncodedMessage {
            msg_id: msg_id::ROUTE_GUIDANCE_UPDATE,
            payload: self.route.encode(),
        });
        out
    }
}

/// Phase 1a：固定信件——"300 米后左转"。
///
/// 字段集对齐高德 iOS 的"瘦"形态（判据实证在本目标车可渲染，见 PLAN.md Phase 0）：
/// junctionType=0、无角度、无 ExitInfo、无 DisplayString 类参数。
pub fn fixed_letter() -> Letter {
    Letter {
        maneuvers: vec![ManeuverUpdate {
            component_id: 0,
            index: 0,
            description: Some("300 米后左转进入滨盛路".into()),
            maneuver_type: ManeuverType::LeftTurn,
            after_road_name: Some("滨盛路".into()),
            distance_between_m: Some(300),
            junction_type: Some(0),
            linked_lane_guidance_index: None,
            exit_info: None,
        }],
        lanes: vec![LaneGuidanceInformation {
            component_id: 0,
            lane_guidance_index: 0,
            lanes: vec![
                LaneInfo {
                    status: LaneStatus::Good,
                    angles: vec![0],
                    highlighted_angle: None,
                },
                LaneInfo {
                    status: LaneStatus::Preferred,
                    angles: vec![-90],
                    highlighted_angle: Some(-90),
                },
            ],
            description: None,
        }],
        route: RouteGuidanceUpdate {
            component_id: 0,
            state: Some(RouteGuidanceState::RouteSet),
            maneuver_state: Some(ManeuverState::Initial),
            current_road: Some("滨江大道".into()),
            destination: Some("奥体中心".into()),
            eta_epoch_s: Some(1_800_000_000),
            time_remaining_s: Some(1_080),
            distance_remaining_m: Some(12_000),
            distance_to_next_maneuver_m: Some(300),
            maneuver_current_list: Some(vec![0]),
            maneuver_total_count: Some(1),
            visible_in_app: Some(true),
            lane_guidance_current_index: Some(0),
            lane_guidance_total_count: Some(1),
            present_lane_guidance: Some(true),
            source_name: Some("AACourier".into()),
            source_supports_rg: true,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::{pid_lane, pid_lane_sub, pid_man, pid_rg};
    use crate::tlv::parse_groups;

    #[test]
    fn fixed_letter_wire_order() {
        let msgs = fixed_letter().encode();
        // 顺序：0x5202 → 0x5204 → 0x5201
        assert_eq!(msgs[0].msg_id, 0x5202);
        assert_eq!(msgs[1].msg_id, 0x5204);
        assert_eq!(msgs[2].msg_id, 0x5201);
    }

    #[test]
    fn fixed_letter_route_roundtrip() {
        let msgs = fixed_letter().encode();
        let route = &msgs[2];
        let groups = parse_groups(&route.payload).unwrap();
        // componentId=0
        assert_eq!(groups[0], (pid_rg::COMPONENT_ID, &[0u8, 0][..]));
        // state=1 RouteSet
        assert_eq!(groups[1], (pid_rg::STATE, &[1u8][..]));
        // maneuverState=1 Initial
        assert_eq!(groups[2], (pid_rg::MANEUVER_STATE, &[1u8][..]));
        // currentRoad（线形态：尾 NUL，容错解码）
        let idx = groups
            .iter()
            .position(|(p, _)| *p == pid_rg::CURRENT_ROAD_NAME)
            .unwrap();
        assert_eq!(groups[idx].1, "滨江大道\0".as_bytes());
        // distanceToNextManeuver=300
        let idx = groups
            .iter()
            .position(|(p, _)| *p == pid_rg::DISTANCE_TO_NEXT_MANEUVER)
            .unwrap();
        assert_eq!(groups[idx].1, 300u32.to_be_bytes());
        // sourceName
        let idx = groups
            .iter()
            .position(|(p, _)| *p == pid_rg::SOURCE_NAME)
            .unwrap();
        assert_eq!(groups[idx].1, "AACourier\0".as_bytes());
        // sourceSupportsRG = 1
        let idx = groups
            .iter()
            .position(|(p, _)| *p == pid_rg::SOURCE_SUPPORTS_ROUTE_GUIDANCE)
            .unwrap();
        assert_eq!(groups[idx].1, &[1u8][..]);
    }

    #[test]
    fn fixed_letter_maneuver_roundtrip() {
        let msgs = fixed_letter().encode();
        let groups = parse_groups(&msgs[0].payload).unwrap();
        let ty = groups
            .iter()
            .find(|(p, _)| *p == pid_man::MANEUVER_TYPE)
            .unwrap();
        assert_eq!(ty.1, &[1u8][..]); // LeftTurn
        let desc = groups
            .iter()
            .find(|(p, _)| *p == pid_man::DESCRIPTION)
            .unwrap();
        assert_eq!(desc.1, "300 米后左转进入滨盛路\0".as_bytes());
    }

    #[test]
    fn fixed_letter_lane_structure() {
        let msgs = fixed_letter().encode();
        let groups = parse_groups(&msgs[1].payload).unwrap();
        // 两个 LaneInformation 重复组
        let lanes: Vec<_> = groups
            .iter()
            .filter(|(p, _)| *p == pid_lane::LANE_INFORMATION)
            .collect();
        assert_eq!(lanes.len(), 2);
        // 第二车道（推荐、左转）：status=2，angles=[-90]，高亮=-90
        let sub = parse_groups(lanes[1].1).unwrap();
        assert_eq!(
            sub.iter().find(|(p, _)| *p == pid_lane_sub::STATUS).unwrap().1,
            &[2u8][..]
        );
        let angles = sub.iter().find(|(p, _)| *p == pid_lane_sub::ANGLES).unwrap().1;
        assert_eq!(angles, (-90i16).to_be_bytes());
        let hl = sub
            .iter()
            .find(|(p, _)| *p == pid_lane_sub::HIGHLIGHTED_ANGLE)
            .unwrap();
        assert_eq!(hl.1, (-90i16).to_be_bytes());
    }
}
