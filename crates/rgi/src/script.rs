//! # script —— 假导航回放脚本（Phase 1b）
//!
//! 脚本化信件序列：**距离倒数 + 两次转弯 + 到达**。验证三件事（PLAN §Phase 1b）：
//! - 状态机：RouteSet → 机动段（Initial→Prepare→Execute → 列表推进）→ Arrived
//! - 更新节奏：按步进间隔投递（真实节奏为"内容变化才推"的距离阶梯，见
//!   docs/rgi-protocol.md §5；实验室用压缩间隔，demo 用可视间隔）
//! - 车机对消息序列的接受度（车侧逐消息 + 序列级校验）
//!
//! 线上形态对齐 docs/aa-to-rgi-mapping.md §4 发送器状态机：
//! 路起 = 0x5202 窗口（含整条路线的机动 burst）+ 0x5204 车道窗口 + 0x5201 全字段；
//! Trip 更新 = 0x5201 增量（距离/机动列表/状态）；机动推进不发 0x5202（已发索引
//! 记账，burst 已覆盖）；到达 = 0x5201(state=2)。

use std::time::Duration;

use crate::letter::Letter;
use crate::msg::{LaneGuidanceInformation, LaneInfo, ManeuverUpdate, RouteGuidanceUpdate};
use crate::types::{LaneStatus, ManeuverState, ManeuverType, RouteGuidanceState};

/// 一步回放：一封信 + 距上一步的发送间隔。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptStep {
    pub letter: Letter,
    pub interval: Duration,
}

/// 假导航路线：滨江大道 → 左转进滨盛路 → 右转进江陵路 → 到达奥体中心。
///
/// 机动 0（左转）距 300 m，机动 1（右转）在其后 400 m；距离阶梯按
/// 300→250→200→150→100→50→10 倒数（>200m 50m 阶梯、以下 10m 收口）。
/// 两条机动各带一个车道窗口（0x5204 先于激活它的 0x5201，线序规则 §4.1）。
///
/// `interval` 为每步的发送间隔（实验室压缩用毫秒级，demo 用数百毫秒可视）。
/// 共 13 步、17 条消息（4 + 6 + 2 + 4 + 1）。
pub fn fake_route(interval: Duration) -> Vec<ScriptStep> {
    let m0 = ManeuverUpdate {
        component_id: 0,
        index: 0,
        description: Some("300 米后左转进入滨盛路".into()),
        maneuver_type: ManeuverType::LeftTurn,
        after_road_name: Some("滨盛路".into()),
        distance_between_m: Some(300),
        junction_type: Some(0),
        linked_lane_guidance_index: Some(0),
        exit_info: None,
    };
    let m1 = ManeuverUpdate {
        component_id: 0,
        index: 1,
        description: Some("随后右转进入江陵路".into()),
        maneuver_type: ManeuverType::RightTurn,
        after_road_name: Some("江陵路".into()),
        distance_between_m: Some(400),
        junction_type: Some(0),
        linked_lane_guidance_index: Some(1),
        exit_info: None,
    };
    let lane_w0 = LaneGuidanceInformation {
        component_id: 0,
        lane_guidance_index: 0,
        lanes: vec![
            LaneInfo { status: LaneStatus::Good, angles: vec![0], highlighted_angle: None },
            LaneInfo { status: LaneStatus::Preferred, angles: vec![-90], highlighted_angle: Some(-90) },
        ],
        description: None,
    };
    let lane_w1 = LaneGuidanceInformation {
        component_id: 0,
        lane_guidance_index: 1,
        lanes: vec![
            LaneInfo { status: LaneStatus::Good, angles: vec![0], highlighted_angle: None },
            LaneInfo { status: LaneStatus::Preferred, angles: vec![90], highlighted_angle: Some(90) },
        ],
        description: None,
    };

    let base = RouteGuidanceUpdate {
        component_id: 0,
        state: Some(RouteGuidanceState::RouteSet),
        current_road: Some("滨江大道".into()),
        destination: Some("奥体中心".into()),
        eta_epoch_s: Some(1_800_000_000),
        visible_in_app: Some(true),
        source_name: Some("AACourier".into()),
        source_supports_rg: true,
        ..Default::default()
    };

    // 距离倒数到下一机动 → 机动段状态推进 → 剩余/时间同步倒数
    let seg = |ms: ManeuverState, dist: u32, cur: Vec<u16>, remaining: u32, time_s: u64| RouteGuidanceUpdate {
        maneuver_state: Some(ms),
        distance_to_next_maneuver_m: Some(dist),
        maneuver_current_list: Some(cur),
        maneuver_total_count: Some(2),
        distance_remaining_m: Some(remaining),
        time_remaining_s: Some(time_s),
        lane_guidance_current_index: Some(0),
        lane_guidance_total_count: Some(1),
        present_lane_guidance: Some(true),
        ..base.clone()
    };

    let step = |letter: Letter| ScriptStep { letter, interval };

    vec![
        // 路起：0x5202 burst（两条机动一次发全，已发索引记账）+ 车道窗口 0 + 0x5201 全字段
        step(Letter {
            maneuvers: vec![m0.clone(), m1.clone()],
            lanes: vec![lane_w0.clone()],
            route: seg(ManeuverState::Initial, 300, vec![0], 12000, 1080),
        }),
        // 机动 0 段：距离阶梯倒数（>200m 50m 阶梯），接近后 Prepare
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Initial, 250, vec![0], 11500, 1035) }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Initial, 200, vec![0], 11000, 990) }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Prepare, 150, vec![0], 10500, 945) }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Prepare, 100, vec![0], 10000, 900) }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Prepare, 50, vec![0], 9950, 895) }),
        // 机动 0 执行
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Execute, 10, vec![0], 9900, 891) }),
        // 机动 1 段起：列表推进 [1]（m1 已在 burst 发过，不重发 0x5202）+ 车道窗口 1
        step(Letter {
            maneuvers: vec![],
            lanes: vec![lane_w1.clone()],
            route: seg(ManeuverState::Initial, 400, vec![1], 9500, 855),
        }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Initial, 300, vec![1], 9100, 819) }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Prepare, 200, vec![1], 8700, 783) }),
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Prepare, 100, vec![1], 8300, 747) }),
        // 机动 1 执行
        step(Letter { maneuvers: vec![], lanes: vec![], route: seg(ManeuverState::Execute, 10, vec![1], 7900, 711) }),
        // 到达：state=2 ARRIVED（docs/rgi-protocol.md §5 生命周期）
        step(Letter {
            maneuvers: vec![],
            lanes: vec![],
            route: RouteGuidanceUpdate {
                state: Some(RouteGuidanceState::Arrived),
                maneuver_state: Some(ManeuverState::Continue),
                distance_to_next_maneuver_m: Some(0),
                distance_remaining_m: Some(0),
                time_remaining_s: Some(0),
                maneuver_current_list: Some(vec![]),
                maneuver_total_count: Some(0),
                lane_guidance_current_index: None,
                lane_guidance_total_count: Some(0),
                present_lane_guidance: Some(false),
                ..base
            },
        }),
    ]
}

/// 脚本的总消息数（0x5202/0x5204/0x5201 全计）。
pub fn message_count(script: &[ScriptStep]) -> usize {
    script
        .iter()
        .map(|s| s.letter.maneuvers.len() + s.letter.lanes.len() + 1)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::letter::fixed_letter;
    use crate::tlv::parse_groups;
    use crate::msg::{pid_man, pid_rg};

    #[test]
    fn script_shape() {
        let script = fake_route(Duration::from_millis(10));
        assert_eq!(script.len(), 13, "13 步：路起 + 6 倒数 + 推进 + 3 倒数 + 执行 + 到达");
        assert_eq!(message_count(&script), 17, "17 条消息：4 + 6 + 2 + 4 + 1");
        // 首步：burst 2 机动 + 1 车道 + 1 路线
        assert_eq!(script[0].letter.maneuvers.len(), 2);
        assert_eq!(script[0].letter.lanes.len(), 1);
        // 末步：纯 0x5201(state=2)
        assert_eq!(script.last().unwrap().letter.route.state, Some(RouteGuidanceState::Arrived));
    }

    #[test]
    fn script_state_ladder_is_monotone_per_segment() {
        let script = fake_route(Duration::from_millis(10));
        // 0 段：Initial ×3 → Prepare ×3 → Execute
        let seg0: Vec<_> = script[..7].iter().map(|s| s.letter.route.maneuver_state.unwrap()).collect();
        assert_eq!(seg0, vec![ManeuverState::Initial; 3].into_iter().chain([ManeuverState::Prepare; 3].into_iter()).chain([ManeuverState::Execute]).collect::<Vec<_>>());
        // 1 段：Initial ×2 → Prepare ×2 → Execute
        let seg1: Vec<_> = script[7..12].iter().map(|s| s.letter.route.maneuver_state.unwrap()).collect();
        assert_eq!(seg1, vec![ManeuverState::Initial, ManeuverState::Initial, ManeuverState::Prepare, ManeuverState::Prepare, ManeuverState::Execute]);
    }

    #[test]
    fn script_distance_ladder_is_non_increasing() {
        let script = fake_route(Duration::from_millis(10));
        let dists: Vec<u32> = script
            .iter()
            .map(|s| s.letter.route.distance_to_next_maneuver_m.unwrap())
            .collect();
        // 段内非递增，推进点（400）是唯一允许的上升
        for w in dists.windows(2) {
            let (prev, next) = (w[0], w[1]);
            assert!(next <= prev || next == 400, "距离应段内倒数：{dists:?}");
        }
    }

    #[test]
    fn script_wire_order_and_lane_link() {
        let script = fake_route(Duration::from_millis(10));
        // 首信线上顺序：0x5202 ×2 → 0x5204 → 0x5201
        let msgs = script[0].letter.encode();
        assert_eq!(
            msgs.iter().map(|m| m.msg_id).collect::<Vec<_>>(),
            vec![0x5202, 0x5202, 0x5204, 0x5201]
        );
        // 机动 0 与车道窗口 0 链接（pid 12）
        let man0 = parse_groups(&msgs[0].payload).unwrap();
        let linked = man0
            .iter()
            .find(|(p, _)| *p == pid_man::LINKED_LANE_GUIDANCE)
            .map(|(_, v)| u16::from_be_bytes([v[0], v[1]]));
        assert_eq!(linked, Some(0));
        // 路线更新的车道索引 0
        let route = parse_groups(&msgs[3].payload).unwrap();
        let lane_idx = route
            .iter()
            .find(|(p, _)| *p == pid_rg::LANE_GUIDANCE_CURRENT_INDEX)
            .map(|(_, v)| u16::from_be_bytes([v[0], v[1]]));
        assert_eq!(lane_idx, Some(0));
    }

    #[test]
    fn fixed_letter_still_single_step() {
        // 1a 固定信件 = 单步脚本（interval 0）
        let step = ScriptStep { letter: fixed_letter(), interval: Duration::ZERO };
        assert_eq!(message_count(&[step.clone()]), 3);
    }
}
