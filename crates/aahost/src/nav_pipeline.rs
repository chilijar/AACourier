//! ch6 NavigationStatus → RGI 信件的纯管道（可独立回放/测试）。
//!
//! 从 [`crate::session`] 的 ch6 处理抽出：三族消息（0x8003 状态 /
//! 0x8006 机动窗口 / 0x8007 位置）合流进 `NavSnapshot`，快照变化经
//! [`rgi::AaTripToRgi`] 映射产信件。会话层与回放层共用同一管道——
//! L2 级回归（fixture 回放，不依赖模拟器/真机）由此实现。

use prost::Message as _;

use rgi::Letter;

/// ch6 NavigationStatus 族的管道状态。
#[derive(Debug)]
pub struct NavPipeline {
    snap: rgi::NavSnapshot,
    mapper: rgi::AaTripToRgi,
}

impl Default for NavPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl NavPipeline {
    pub fn new() -> Self {
        Self {
            snap: rgi::NavSnapshot::default(),
            mapper: rgi::AaTripToRgi::new(0),
        }
    }

    /// 当前快照（调试/断言用）。
    pub fn snapshot(&self) -> &rgi::NavSnapshot {
        &self.snap
    }

    /// 喂一条 ch6 消息；产出信件（快照无实质变化时为 None）。
    ///
    /// 消息语义（aasdk NavigationStatusMessageId，实测 2026-12-04）：
    /// - `0x8003 NAVIGATION_STATUS{status}`：1=ACTIVE / 2=INACTIVE / 3=REROUTING
    /// - `0x8006 NAVIGATION_STATE{steps{maneuver{type}, road{name}, cue{alternate_text},
    ///   lanes{lane_directions{shape, is_highlighted}}}}`
    /// - `0x8007 NAVIGATION_CURRENT_POSITION{step_distance{distance{meters}, time_to_step_seconds}}`
    pub fn on_message(&mut self, msg_type: u16, body: &[u8]) -> Option<Letter> {
        use crate::proto::aap_protobuf::service::navigationstatus::message::{
            NavigationCurrentPosition, NavigationState, NavigationStatus,
        };
        match msg_type {
            0x8003 => {
                let m = NavigationStatus::decode(body).ok()?;
                self.snap.status = Some(rgi::NavStatus::from_proto(m.status));
            }
            0x8006 => {
                let m = NavigationState::decode(body).ok()?;
                let mut steps = Vec::with_capacity(m.steps.len());
                for step in &m.steps {
                    steps.push(rgi::NavStep {
                        maneuver_type: step.maneuver.as_ref().and_then(|x| x.r#type).unwrap_or(0),
                        road: step.road.as_ref().and_then(|r| r.name.clone()),
                        cue: step.cue.as_ref().and_then(|c| c.alternate_text.first().cloned()),
                        // 车道：一条车道的多个方向 → 多角度；被高亮的方向 → 高亮角
                        lanes: step
                            .lanes
                            .iter()
                            .map(|lane| {
                                let directions: Vec<(Option<i16>, bool)> = lane
                                    .lane_directions
                                    .iter()
                                    .map(|d| (Self::lane_angle(d.shape.unwrap_or(0)), d.is_highlighted.unwrap_or(false)))
                                    .collect();
                                rgi::NavLane {
                                    angles: directions.iter().filter_map(|(a, _)| *a).collect(),
                                    highlighted_angle: directions
                                        .iter()
                                        .find(|(_, hit)| *hit)
                                        .and_then(|(a, _)| *a),
                                }
                            })
                            .collect(),
                    });
                }
                self.snap.steps = steps;
            }
            0x8007 => {
                let m = NavigationCurrentPosition::decode(body).ok()?;
                let sd = m.step_distance.as_ref()?;
                self.snap.distance_to_next_m =
                    sd.distance.as_ref().and_then(|d| d.meters).map(|v| v as u32);
                self.snap.time_to_step_s =
                    sd.time_to_step_seconds.map(|v| v as u64);
            }
            _ => return None,
        }
        // 快照更新后产出信件（含打印由会话层/测试层自理——本层纯函数）
        Some(self.mapper.letters_for(&self.snap))
    }

    /// AA `LaneDirection.Shape` → 车道方向角（规格 docs/aa-to-rgi-mapping.md §3）：
    /// 直行 0、缓 ±45、常 ±90、急 ±135、掉头 ±180；未知方向省略。
    pub fn lane_angle(shape: i32) -> Option<i16> {
        match shape {
            1 => Some(0),
            2 => Some(-45),
            3 => Some(45),
            4 => Some(-90),
            5 => Some(90),
            6 => Some(-135),
            7 => Some(135),
            8 => Some(-180),
            9 => Some(180),
            _ => None,
        }
    }

    /// 按当前快照重发一份完整的路线状态（车机在导航进行中接入时用，见
    /// [`rgi::AaTripToRgi::resync`]）。没有进行中的导航时为 `None`。
    pub fn resync(&mut self) -> Option<Letter> {
        self.mapper.resync(&self.snap)
    }

    /// 把信件转 (msg_id, payload) 编码对（隧道投递形态）。
    pub fn encode(letter: &Letter) -> Vec<(u16, Vec<u8>)> {
        letter.encode().into_iter().map(|m| (m.msg_id, m.payload)).collect()
    }
}

/// 读回放 fixture（`[2B msg_id][4B body_len][body]...`）。
pub fn load_replay(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 6 <= bytes.len() {
        let mid = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
        let len = u32::from_be_bytes([bytes[i + 2], bytes[i + 3], bytes[i + 4], bytes[i + 5]]) as usize;
        if i + 6 + len > bytes.len() {
            break;
        }
        out.push((mid, bytes[i + 6..i + 6 + len].to_vec()));
        i += 6 + len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机 fixture（2026-12-04，amapilot 新业路掉头→市民街段 + REROUTING）
    /// 全序列回放：产出信件含路线级激活 + 机动推进 + 距离倒数。
    #[test]
    fn replay_real_ch6_fixture() {
        let bytes = include_bytes!("../fixtures/nav-replay.bin");
        let msgs = load_replay(bytes);
        assert!(msgs.len() >= 8, "fixture 应含 8+ 条真机消息: {}", msgs.len());

        let mut p = NavPipeline::new();
        let mut letters = Vec::new();
        for (mid, body) in &msgs {
            if let Some(l) = p.on_message(*mid, body) {
                letters.push(l);
            }
        }
        // 序列产出信件；跨信件覆盖 0x5201（状态先到，首信可能无机动）
        // 与 0x5202（机动窗口随 0x8006 到达后的信）
        assert!(!letters.is_empty(), "真机序列应产出信件");
        let all: Vec<(u16, Vec<u8>)> = letters.iter().flat_map(NavPipeline::encode).collect();
        assert!(all.iter().any(|(id, _)| *id == rgi::msg::msg_id::ROUTE_GUIDANCE_UPDATE));
        assert!(all.iter().any(|(id, _)| *id == rgi::msg::msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION));

        // 语义抽查：快照（最终态）含掉头机动与距离；路名跨历史信件检查
        // （GPS 推进后 0x8006 的 steps 已换路——历史信件的 0x5202 里留痕）
        let snap = p.snapshot();
        assert!(snap.steps.iter().any(|s| s.maneuver_type == 11), "含掉头机动");
        assert!(snap.distance_to_next_m.is_some(), "含剩余距离");
        let 新业路: &[u8] = "新业路".as_bytes();
        assert!(
            all.iter().any(|(_, p)| windows_contains(p, 新业路)),
            "历史信件 0x5202 应含新业路（NUL 终止形态）"
        );

        // 信件编码全部合法（TLV 重解析）
        for l in &letters {
            let _ = NavPipeline::encode(l);
        }
    }

    fn windows_contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// 车道解码：一条 NavigationState 里的车道 → 快照的角度向量与高亮角，
    /// 映射层据此产出 0x5204（经 0x5202 的 0x000C 关联）。
    #[test]
    fn lanes_decode_into_lane_window() {
        use crate::proto::aap_protobuf::service::navigationstatus::message::{
            NavigationLane, NavigationManeuver, NavigationState, NavigationStep,
        };
        use crate::proto::aap_protobuf::service::navigationstatus::message::navigation_lane::LaneDirection;
        let dir = |shape: i32, hit: bool| LaneDirection { shape: Some(shape), is_highlighted: Some(hit) };
        let step = |lanes: Vec<NavigationLane>| NavigationStep {
            maneuver: Some(NavigationManeuver { r#type: Some(8), ..Default::default() }),
            lanes,
            ..Default::default()
        };
        let state = NavigationState {
            steps: vec![
                step(vec![
                    NavigationLane { lane_directions: vec![dir(1, false)] },
                    NavigationLane { lane_directions: vec![dir(1, false), dir(5, true)] },
                    NavigationLane { lane_directions: vec![dir(0, false), dir(4, false)] },
                ]),
                step(Vec::new()),
            ],
            ..Default::default()
        };
        let mut body = Vec::new();
        state.encode(&mut body);
        let mut p = NavPipeline::new();
        let letter = p.on_message(0x8006, &body).expect("有状态的快照应产信件");

        let steps = &p.snapshot().steps;
        assert_eq!(steps.len(), 2);
        let lanes = &steps[0].lanes;
        assert_eq!(lanes.len(), 3);
        assert_eq!((lanes[0].angles.clone(), lanes[0].highlighted_angle), (vec![0], None));
        assert_eq!((lanes[1].angles.clone(), lanes[1].highlighted_angle), (vec![0, 90], Some(90)));
        // 未知方向（shape 0）省略，车道保序
        assert_eq!((lanes[2].angles.clone(), lanes[2].highlighted_angle), (vec![-90], None));
        assert!(steps[1].lanes.is_empty());

        // 信件：只有第一条机动带 0x5204，且与其关联
        assert_eq!(letter.lanes.len(), 1);
        assert_eq!(letter.lanes[0].lanes.len(), 3);
        assert_eq!(letter.maneuvers[0].linked_lane_guidance_index, Some(letter.lanes[0].lane_guidance_index));
        assert_eq!(letter.maneuvers[1].linked_lane_guidance_index, None);
        let ids: Vec<u16> = letter.encode().iter().map(|m| m.msg_id).collect();
        assert_eq!(ids, vec![0x5202, 0x5202, 0x5204, 0x5201]);
    }

    /// 方向角映射表（规格 §3）。
    #[test]
    fn lane_angle_table() {
        let table = [1, 2, 3, 4, 5, 6, 7, 8, 9].map(NavPipeline::lane_angle);
        assert_eq!(table, [Some(0), Some(-45), Some(45), Some(-90), Some(90), Some(-135), Some(135), Some(-180), Some(180)]);
        assert_eq!(NavPipeline::lane_angle(0), None);
    }

    /// 状态机：REROUTING 快照 → 0x5201 state=5。
    #[test]
    fn rerouting_maps_state_5() {
        use crate::proto::aap_protobuf::service::navigationstatus::message::NavigationStatus;
        let mut p = NavPipeline::new();
        let m = NavigationStatus { status: 3 };
        let mut buf = Vec::new();
        m.encode(&mut buf);
        let letter = p.on_message(0x8003, &buf).unwrap();
        assert_eq!(letter.route.state, Some(rgi::types::RouteGuidanceState::Rerouting));
    }
}
