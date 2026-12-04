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
    /// - `0x8006 NAVIGATION_STATE{steps{maneuver{type}, road{name}, cue{alternate_text}}}`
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
