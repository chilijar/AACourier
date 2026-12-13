//! AA Trip（ch6 NavigationStatus 族语义）→ RGI 信件映射。
//!
//! 规格来源：`docs/aa-to-rgi-mapping.md`（逐字段映射 + 发送器状态机）。
//! 输入是**中性快照** `NavSnapshot`——由 aahost 侧从 ch6 的
//! `NavigationStatus`/`NavigationState`/`NavigationCurrentPosition`
//! 解码结果直接转写（保持 rgi crate 不依赖 aahost/prost 类型）。
//!
//! 实测数据形态（2026-12-04，amapilot → AA 17.8 → aahost）：
//! - `NavigationStatus{status: 1=ACTIVE / 3=REROUTING}` → 0x5201 state
//! - `NavigationState{steps[{maneuver{type}, road{name}, cue{alternate_text}}]}` → 0x5202 窗口
//! - `CurrentPosition{step_distance{distance{meters}, time_to_step_seconds}}` → 0x5201 距离族

use crate::letter::Letter;
use crate::msg::{LaneGuidanceInformation, LaneInfo, ManeuverUpdate, RouteGuidanceUpdate};
use crate::types::{LaneStatus, ManeuverType, RouteGuidanceState};

/// 一条 0x5204 车道窗口最多携带的车道数（车端原生容量，超发即丢）。
pub const LANE_WINDOW_MAX: usize = 8;

/// ch6 导航状态（`NavigationStatus.status`，proto 枚举值原样）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavStatus {
    Unavailable,
    Active,
    Inactive,
    Rerouting,
}

impl NavStatus {
    /// proto `NavigationStatusEnum` 值 → 语义。
    pub fn from_proto(v: i32) -> Self {
        match v {
            1 => Self::Active,
            2 => Self::Inactive,
            3 => Self::Rerouting,
            _ => Self::Unavailable,
        }
    }
}

/// 一个机动步（`NavigationState.steps[i]` 的中性转写）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavStep {
    /// `NavigationManeuver.NavigationType`（proto 值原样，见 `maneuver_type_aa_to_rgi`）。
    pub maneuver_type: i32,
    /// `Step.road.name`——机动后的道路名（RGI 0x5202 AfterManeuverRoadName）。
    pub road: Option<String>,
    /// `Step.cue.alternate_text[0]`——提示词兜底（RGI 0x5202 Description）。
    pub cue: Option<String>,
    /// `Step.lanes`——路口车道（自左向右）；空 = 该机动不带车道信息。
    pub lanes: Vec<NavLane>,
}

/// 一条车道（AA `NavigationLane` 的中性转写）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavLane {
    /// 车道方向角（度）：0 直行、负左正右、±45 缓、±90 常、±135 急、±180 掉头。
    pub angles: Vec<i16>,
    /// 建议方向的角度（AA `LaneDirection.is_highlighted`）；`None` = 非建议车道。
    pub highlighted_angle: Option<i16>,
}

/// 导航快照（一次 ch6 更新的全量语义）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NavSnapshot {
    pub status: Option<NavStatus>,
    /// 当前道路名（0x5201 CurrentRoadName 的来源；ch6 的 `CurrentPosition.current_road`）。
    pub current_road: Option<String>,
    /// 当前机动起的窗口（`NavigationState.steps`，`[0]` 为当前机动）。
    pub steps: Vec<NavStep>,
    /// 距下一机动剩余距离米（`step_distance.distance.meters`）。
    pub distance_to_next_m: Option<u32>,
    /// 距下一机动剩余时间秒（`step_distance.time_to_step_seconds`）。
    pub time_to_step_s: Option<u64>,
}

/// AA `NavigationManeuver.NavigationType` → RGI 机动类型（0x5202 Type）。
///
/// 规格 §2.1（同名直映为主；实测样本：8=TURN_NORMAL_RIGHT→2、11=U_TURN_LEFT→4）。
/// 未知/无对应 → NOT_SET(255)：部分车整条跳过走 cue 兜底（沿用既有策略）。
pub fn maneuver_type_aa_to_rgi(aa: i32) -> ManeuverType {
    use ManeuverType::*;
    match aa {
        1 => StartRoute,        // DEPART
        2 => FollowRoad,        // NAME_CHANGE
        3 => KeepLeft,          // KEEP_LEFT
        4 => KeepRight,         // KEEP_RIGHT
        5 => SlightLeftTurn,    // TURN_SLIGHT_LEFT
        6 => SlightRightTurn,   // TURN_SLIGHT_RIGHT
        7 => LeftTurn,          // TURN_NORMAL_LEFT
        8 => RightTurn,         // TURN_NORMAL_RIGHT
        9 => SharpLeftTurn,     // TURN_SHARP_LEFT
        10 => SharpRightTurn,   // TURN_SHARP_RIGHT
        11 | 12 => UTurn,       // U_TURN_LEFT / RIGHT
        // ON_RAMP/OFF_RAMP/FORK/MERGE/ROUNDABOUT/FERRY/高速变更/到达族：同名直映
        // （ramp 8/9、fork 13/14、roundabout 6/7、到达 12/24/25…），完整表按
        // androidx.car.app 枚举生成；实测未覆盖的先归 NOT_SET 走 cue 兜底
        _ => NotSet,            // UNKNOWN/INVALID 及未收录
    }
}

/// AA Trip → RGI 映射器（含发送侧状态机与全局机动索引记账）。
///
/// 状态机（规格 §4 简化）：IDLE → GUIDING（首见 ACTIVE）→（REROUTING）*
/// → ENDED。机动索引全局递增不复用（车端 LRU 32 槽），路线 reset 才清。
#[derive(Debug)]
pub struct AaTripToRgi {
    component_id: u16,
    /// 全局递增的下一机动索引（发过即不再回收）。
    next_index: u16,
    /// 已进入 GUIDING（首条 0x5201 state=RouteSet 是否已发）。
    guiding: bool,
    /// 上次快照的机动签名（识别机动列表推进）。
    last_steps_sig: Vec<StepSig>,
    /// 车道窗口的下一索引（独立于机动索引，全局递增）。
    next_lane_index: u16,
    /// 当前机动（`steps[0]`）的车道窗口索引（它带车道时）。
    current_lane_index: Option<u16>,
}

/// 机动签名：类型、提示词与车道（任一变化即视为列表推进）。
type StepSig = (i32, String, Vec<(Vec<i16>, Option<i16>)>);

fn step_sig(step: &NavStep) -> StepSig {
    (
        step.maneuver_type,
        step.cue.clone().unwrap_or_default(),
        step.lanes.iter().map(|l| (l.angles.clone(), l.highlighted_angle)).collect(),
    )
}

impl AaTripToRgi {
    pub fn new(component_id: u16) -> Self {
        Self {
            component_id,
            next_index: 0,
            guiding: false,
            last_steps_sig: Vec::new(),
            next_lane_index: 0,
            current_lane_index: None,
        }
    }

    /// 快照 → 一封 RGI 信件（0x5202 机动窗口 + 0x5201 路线级）。
    ///
    /// 顺序契约（车端线序，`Letter::encode` 保证）：先 0x5202（内容）、
    /// 后 0x5201（激活）；首条 GUIDING 含 SourceName/SourceSupportsRG。
    pub fn letters_for(&mut self, snap: &NavSnapshot) -> Letter {
        let mut letter = Letter::default();
        let mut update = RouteGuidanceUpdate {
            component_id: self.component_id,
            source_supports_rg: true,
            ..Default::default()
        };

        // 状态
        match snap.status {
            Some(NavStatus::Active) => {
                if !self.guiding {
                    self.guiding = true;
                    update.state = Some(RouteGuidanceState::RouteSet);
                    update.source_name = Some("Amapilot".into());
                }
            }
            Some(NavStatus::Rerouting) => {
                update.state = Some(RouteGuidanceState::Rerouting);
            }
            Some(NavStatus::Inactive) | Some(NavStatus::Unavailable) => {
                if self.guiding {
                    self.guiding = false;
                    update.state = Some(RouteGuidanceState::NoRouteSet);
                }
            }
            None => {}
        }

        // 增量字段（内容变化才发的节流由调用方按拍驱动，这里全量填）
        if let Some(road) = &snap.current_road {
            update.current_road = Some(road.clone());
        }
        if let Some(d) = snap.distance_to_next_m {
            update.distance_to_next_maneuver_m = Some(d);
        }
        if let Some(t) = snap.time_to_step_s {
            update.time_remaining_s = Some(t);
        }

        // 机动窗口：签名推进才发新的 0x5202（全局索引递增，[0] 为当前机动）
        let sig: Vec<StepSig> = snap.steps.iter().map(step_sig).collect();
        let advanced = sig != self.last_steps_sig && !sig.is_empty();
        if advanced {
            self.last_steps_sig = sig;
            self.current_lane_index = None;
            let total = snap.steps.len() as u16;
            let mut slots = Vec::with_capacity(snap.steps.len());
            let base = self.next_index;
            for (i, step) in snap.steps.iter().enumerate() {
                let idx = base.wrapping_add(i as u16);
                slots.push(idx);
                // 车道窗口：带车道的机动各发一条 0x5204（索引独立递增），
                // 经 0x5202 的 0x000C 与该机动关联
                let lane_index = self.push_lane_window(&mut letter, step);
                if i == 0 {
                    self.current_lane_index = lane_index;
                }
                letter.maneuvers.push(ManeuverUpdate {
                    component_id: self.component_id,
                    index: idx,
                    description: step.cue.clone(),
                    maneuver_type: maneuver_type_aa_to_rgi(step.maneuver_type),
                    after_road_name: step.road.clone(),
                    // Google Maps 同款：机动间距离缺省（车端兜底）
                    distance_between_m: None,
                    // 高德 iOS 同款：junctionType=0（瘦字段集）
                    junction_type: Some(0),
                    linked_lane_guidance_index: lane_index,
                    exit_info: None,
                });
            }
            self.next_index = self.next_index.wrapping_add(total.max(1));
            update.maneuver_current_list = Some(slots);
            update.maneuver_total_count = Some(total);
        }

        // 路线级车道指针：当前机动带车道 → 指向它的车道窗口；从带车道推进到
        // 不带车道 → 明示"当前无车道"（车端收起上一路口的车道图）
        if let Some(index) = self.current_lane_index {
            update.lane_guidance_current_index = Some(index);
            update.lane_guidance_total_count = Some(self.next_lane_index);
            update.present_lane_guidance = Some(true);
        } else {
            update.present_lane_guidance = Some(false);
        }

        letter.route = update;
        letter
    }

    /// 车机中途接入时用：按当前快照重发一份完整的路线状态。
    ///
    /// 平时的信件是增量的——`0x5202` 只在机动列表变化时发，`0x5201` 里的 RouteSet
    /// 只在导航开始时发一次。车机在导航进行中才接入的话，之后收到的只有距离更新，
    /// 没有当前路线和机动列表。这里让映射器像导航刚开始时那样再出一封：RouteSet、
    /// 全部机动（换用新的索引）与车道、当前距离和时间。没有进行中的导航时返回 `None`。
    pub fn resync(&mut self, snap: &NavSnapshot) -> Option<Letter> {
        if !self.guiding {
            return None;
        }
        self.guiding = false;
        self.last_steps_sig.clear();
        self.current_lane_index = None;
        let letter = self.letters_for(snap);
        // 导航仍在进行：之后的状态变化照常按增量发
        self.guiding = true;
        Some(letter)
    }

    /// 为带车道的机动追加一条 0x5204，返回其窗口索引（无车道则不发、返回 None）。
    fn push_lane_window(&mut self, letter: &mut Letter, step: &NavStep) -> Option<u16> {
        if step.lanes.is_empty() {
            return None;
        }
        let index = self.next_lane_index;
        self.next_lane_index = self.next_lane_index.wrapping_add(1);
        letter.lanes.push(LaneGuidanceInformation {
            component_id: self.component_id,
            lane_guidance_index: index,
            lanes: step
                .lanes
                .iter()
                .take(LANE_WINDOW_MAX)
                .map(|lane| LaneInfo {
                    // AA 不下发不可行车道：建议车道 = 推荐，其余 = 可行
                    status: if lane.highlighted_angle.is_some() {
                        LaneStatus::Preferred
                    } else {
                        LaneStatus::Good
                    },
                    angles: lane.angles.clone(),
                    highlighted_angle: lane.highlighted_angle,
                })
                .collect(),
            description: None,
        });
        Some(index)
    }
}

#[cfg(test)]
mod tests {
// 样本全部来自 2026-12-04 真机实测（amapilot → AA 17.8 → aahost ch6 抓取，
// /tmp/opencode/aahost-final4.log）：

    use super::*;
    use crate::msg::msg_id;
    use crate::types::RouteGuidanceState;

    /// 实测第一条：NAVIGATION_STATUS(0x8003, `0801`) → ACTIVE。
    #[test]
    fn aa_status_active_maps_to_route_set() {
        assert_eq!(NavStatus::from_proto(1), NavStatus::Active);
        // 首见 ACTIVE → 0x5201 state = RouteSet(1)，带 SourceName
        let mut m = AaTripToRgi::new(0x001E);
        let letter = m.letters_for(&NavSnapshot {
            status: Some(NavStatus::Active),
            ..Default::default()
        });
        assert_eq!(letter.route.state, Some(RouteGuidanceState::RouteSet));
        assert_eq!(letter.route.source_name.as_deref(), Some("Amapilot"));
        assert!(letter.route.source_supports_rg);
    }

    /// 车机在导航进行中接入：重发的一封与导航开始时同样完整——RouteSet、全部机动
    /// （换用新的索引）、当前距离；之后恢复增量。没有进行中的导航时不发。
    #[test]
    fn resync_re_emits_the_full_route_for_a_car_joining_mid_trip() {
        let snap = NavSnapshot {
            status: Some(NavStatus::Active),
            steps: vec![NavStep { maneuver_type: 8, road: Some("新业路".into()), cue: Some("右转".into()), lanes: vec![] },
                        NavStep { maneuver_type: 7, road: Some("富城路".into()), cue: Some("左转".into()), lanes: vec![] }],
            distance_to_next_m: Some(379),
            time_to_step_s: Some(60),
            ..Default::default()
        };
        let mut m = AaTripToRgi::new(0x001E);
        let start = m.letters_for(&snap);
        assert_eq!(start.route.state, Some(RouteGuidanceState::RouteSet));
        assert_eq!(start.maneuvers.iter().map(|x| x.index).collect::<Vec<_>>(), vec![0, 1]);

        // 导航进行中：只有距离更新
        let mut far = snap.clone();
        far.distance_to_next_m = Some(279);
        let delta = m.letters_for(&far);
        assert_eq!(delta.route.state, None);
        assert!(delta.maneuvers.is_empty());

        // 车机此时接入：重发完整的一封
        let again = m.resync(&far).expect("导航进行中应重发");
        assert_eq!(again.route.state, Some(RouteGuidanceState::RouteSet));
        assert_eq!(again.route.source_name.as_deref(), Some("Amapilot"));
        assert_eq!(again.route.distance_to_next_maneuver_m, Some(279));
        let kinds: Vec<_> = again.maneuvers.iter().map(|x| x.maneuver_type).collect();
        assert_eq!(kinds, vec![ManeuverType::RightTurn, ManeuverType::LeftTurn]);
        assert_eq!(again.maneuvers.iter().map(|x| x.index).collect::<Vec<_>>(), vec![2, 3], "机动索引不复用");
        assert_eq!(again.route.maneuver_current_list.as_deref(), Some(&[2u16, 3][..]));

        // 之后照常增量：距离更新不再带机动
        let mut nearer = far.clone();
        nearer.distance_to_next_m = Some(179);
        let after = m.letters_for(&nearer);
        assert!(after.maneuvers.is_empty());

        // 没有进行中的导航：不发
        assert!(AaTripToRgi::new(0).resync(&snap).is_none());
    }

    /// 实测：REROUTING（GPS 跳变触发，`0803`）→ 0x5201 state = Rerouting(5)。
    #[test]
    fn aa_rerouting_maps_to_state_5() {
        assert_eq!(NavStatus::from_proto(3), NavStatus::Rerouting);
        let mut m = AaTripToRgi::new(0x001E);
        let letter = m.letters_for(&NavSnapshot {
            status: Some(NavStatus::Rerouting),
            ..Default::default()
        });
        assert_eq!(letter.route.state, Some(RouteGuidanceState::Rerouting));
    }

    /// 实测机动类型表：type 8 = TURN_NORMAL_RIGHT → RGI RightTurn(2)；
    /// type 11 = U_TURN_LEFT → UTurn(4)。
    #[test]
    fn maneuver_type_table_samples() {
        assert_eq!(maneuver_type_aa_to_rgi(8), ManeuverType::RightTurn);
        assert_eq!(maneuver_type_aa_to_rgi(11), ManeuverType::UTurn);
        assert_eq!(maneuver_type_aa_to_rgi(12), ManeuverType::UTurn);
        assert_eq!(maneuver_type_aa_to_rgi(1), ManeuverType::StartRoute);
        assert_eq!(maneuver_type_aa_to_rgi(2), ManeuverType::FollowRoad);
        assert_eq!(maneuver_type_aa_to_rgi(7), ManeuverType::LeftTurn);
        assert_eq!(maneuver_type_aa_to_rgi(9), ManeuverType::SharpLeftTurn);
        assert_eq!(maneuver_type_aa_to_rgi(5), ManeuverType::SlightLeftTurn);
        // 未知 → NotSet（255，部分车走 cue 兜底）
        assert_eq!(maneuver_type_aa_to_rgi(0), ManeuverType::NotSet);
        assert_eq!(maneuver_type_aa_to_rgi(99), ManeuverType::NotSet);
    }

    /// 实测快照（掉头样本）：`step[0] 机动=type:11 道路="新业路" 提示="掉头"`、
    /// `剩余 1300m ETA 339s` → 0x5202（cue 描述 + 路名 + UTurn）+ 0x5201（距离/时间）。
    #[test]
    fn snapshot_uturn_sample_produces_full_letter() {
        let mut m = AaTripToRgi::new(0x001E);
        let snap = NavSnapshot {
            status: Some(NavStatus::Active),
            current_road: Some("新业路".into()),
            steps: vec![NavStep {
                maneuver_type: 11,
                road: Some("新业路".into()),
                cue: Some("掉头".into()),
                lanes: Vec::new(),
            }],
            distance_to_next_m: Some(1300),
            time_to_step_s: Some(339),
        };
        let letter = m.letters_for(&snap);

        // 机动窗口
        assert_eq!(letter.maneuvers.len(), 1);
        let mv = &letter.maneuvers[0];
        assert_eq!(mv.maneuver_type, ManeuverType::UTurn);
        assert_eq!(mv.description.as_deref(), Some("掉头"));
        assert_eq!(mv.after_road_name.as_deref(), Some("新业路"));
        assert_eq!(mv.junction_type, Some(0)); // 高德 iOS 同款瘦字段
        assert_eq!(mv.index, 0); // 首个全局索引

        // 路线级
        assert_eq!(letter.route.state, Some(RouteGuidanceState::RouteSet));
        assert_eq!(letter.route.current_road.as_deref(), Some("新业路"));
        assert_eq!(letter.route.distance_to_next_maneuver_m, Some(1300));
        assert_eq!(letter.route.time_remaining_s, Some(339));
        assert_eq!(
            letter.route.maneuver_current_list,
            Some(vec![0]),
            "当前机动 slot 列表 = [首个全局索引]"
        );
        assert_eq!(letter.route.maneuver_total_count, Some(1));

        // 编码线序：0x5202 → 0x5201（车道空则无 0x5204）
        let encoded = letter.encode();
        assert_eq!(encoded.len(), 2);
        assert_eq!(encoded[0].msg_id, msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION);
        assert_eq!(encoded[1].msg_id, msg_id::ROUTE_GUIDANCE_UPDATE);

        // 0x5202 的 TLV：描述"掉头"（NUL 终止）+ 类型 4 + 路名
        let p = &encoded[0].payload;
        assert!(contains_utf8_tlv(p, 0x0002, "掉头"));
        assert!(contains_u8_tlv(p, 0x0003, 4)); // UTurn
        assert!(contains_utf8_tlv(p, 0x0004, "新业路"));

        // 0x5201 的 TLV：state=1 + 距离 1300 + 路名
        let r = &encoded[1].payload;
        assert!(contains_u8_tlv(r, 0x0001, 1)); // RouteSet
        assert!(contains_u32_tlv(r, 0x000A, 1300)); // DistToNextManeuver
    }

    /// 机动推进：签名变化才发新 0x5202，且全局索引递增不复用（车端 LRU 语义）。
    #[test]
    fn maneuver_advancement_increments_global_index() {
        let mut m = AaTripToRgi::new(0x001E);
        let s1 = NavSnapshot {
            status: Some(NavStatus::Active),
            steps: vec![NavStep {
                maneuver_type: 8,
                road: Some("A".into()),
                cue: Some("右转".into()),
                lanes: Vec::new(),
            }],
            ..Default::default()
        };
        let l1 = m.letters_for(&s1);
        assert_eq!(l1.maneuvers[0].index, 0);

        // 同签名重发（位置拍）：不发机动
        let l1b = m.letters_for(&s1);
        assert!(l1b.maneuvers.is_empty());

        // 机动推进（右转 → 掉头）：新索引（不回收旧 slot）
        let s2 = NavSnapshot {
            status: Some(NavStatus::Active),
            steps: vec![NavStep {
                maneuver_type: 11,
                road: Some("新业路".into()),
                cue: Some("掉头".into()),
                lanes: Vec::new(),
            }],
            ..Default::default()
        };
        let l2 = m.letters_for(&s2);
        assert_eq!(l2.maneuvers.len(), 1);
        assert!(l2.maneuvers[0].index > 0, "全局索引递增");
        assert_eq!(l2.maneuvers[0].maneuver_type, ManeuverType::UTurn);
    }

    /// Inactive（导航结束）→ 0x5201 state = NoRouteSet(0)。
    #[test]
    fn inactive_ends_guidance() {
        let mut m = AaTripToRgi::new(0x001E);
        m.letters_for(&NavSnapshot {
            status: Some(NavStatus::Active),
            ..Default::default()
        });
        let letter = m.letters_for(&NavSnapshot {
            status: Some(NavStatus::Inactive),
            ..Default::default()
        });
        assert_eq!(letter.route.state, Some(RouteGuidanceState::NoRouteSet));
    }

    fn lane(angles: &[i16], highlighted: Option<i16>) -> NavLane {
        NavLane { angles: angles.to_vec(), highlighted_angle: highlighted }
    }

    /// 车道（规格 §3）：带车道的机动发 0x5204——先于激活它的 0x5201，经 0x5202 的
    /// 0x000C 关联；建议车道 = 推荐状态 + 高亮角；路线级指针指向当前机动。
    #[test]
    fn lanes_produce_lane_window_linked_to_maneuver() {
        let mut m = AaTripToRgi::new(0x001E);
        let snap = NavSnapshot {
            status: Some(NavStatus::Active),
            steps: vec![
                NavStep {
                    maneuver_type: 8,
                    road: Some("A".into()),
                    cue: Some("右转".into()),
                    lanes: vec![lane(&[0], None), lane(&[0, 90], Some(90)), lane(&[90], None)],
                },
                NavStep {
                    maneuver_type: 8,
                    road: Some("B".into()),
                    cue: Some("右转".into()),
                    lanes: Vec::new(),
                },
            ],
            ..Default::default()
        };
        let letter = m.letters_for(&snap);

        // 线序：0x5202 ×2 → 0x5204 → 0x5201
        let encoded = letter.encode();
        let ids: Vec<u16> = encoded.iter().map(|e| e.msg_id).collect();
        assert_eq!(ids[0], msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION);
        assert_eq!(ids[1], msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION);
        assert_eq!(ids[2], msg_id::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION);
        assert_eq!(ids[3], msg_id::ROUTE_GUIDANCE_UPDATE);

        assert_eq!(letter.lanes.len(), 1, "只有带车道的机动发 0x5204");
        let window = &letter.lanes[0];
        assert_eq!(window.lane_guidance_index, 0);
        assert_eq!(window.lanes.len(), 3);
        assert_eq!(window.lanes[1].status, LaneStatus::Preferred);
        assert_eq!(window.lanes[1].angles, vec![0, 90]);
        assert_eq!(window.lanes[1].highlighted_angle, Some(90));
        assert_eq!(window.lanes[0].status, LaneStatus::Good);
        assert_eq!(window.lanes[0].highlighted_angle, None);
        // 关联与路线级指针
        assert_eq!(letter.maneuvers[0].linked_lane_guidance_index, Some(0));
        assert_eq!(letter.maneuvers[1].linked_lane_guidance_index, None);
        assert_eq!(letter.route.lane_guidance_current_index, Some(0));
        assert_eq!(letter.route.lane_guidance_total_count, Some(1));
        assert_eq!(letter.route.present_lane_guidance, Some(true));

        // 0x5204 的 TLV：三条 LaneInformation 重复组，中间一条 status=2
        let p = &encoded[2].payload;
        let groups = crate::tlv::parse_groups(p).unwrap();
        let lanes: Vec<_> = groups.iter().filter(|(pid, _)| *pid == crate::msg::pid_lane::LANE_INFORMATION).collect();
        assert_eq!(lanes.len(), 3);
        let mid = crate::tlv::parse_groups(lanes[1].1).unwrap();
        assert!(
            mid.iter().any(|(pid, v)| *pid == crate::msg::pid_lane_sub::STATUS && v == &[2]),
            "中间车道 status 应为 2（推荐）: {mid:?}"
        );
    }

    /// 车道变化（高亮移动）也算列表推进：发新车道窗口，索引递增不复用；
    /// 最多 8 车道；推进到不带车道的机动后明示"当前无车道"。
    #[test]
    fn lane_changes_advance_window_and_capped_at_eight() {
        let mut m = AaTripToRgi::new(0x001E);
        let with = |lanes: Vec<NavLane>| NavSnapshot {
            status: Some(NavStatus::Active),
            steps: vec![NavStep { maneuver_type: 8, road: None, cue: None, lanes }],
            ..Default::default()
        };
        let first = m.letters_for(&with(vec![lane(&[0], None), lane(&[90], Some(90))]));
        assert_eq!(first.lanes.len(), 1);

        // 高亮移到另一条车道 → 新窗口（索引 1）
        let second = m.letters_for(&with(vec![lane(&[0], Some(0)), lane(&[90], None)]));
        assert_eq!(second.lanes.len(), 1);
        assert_eq!(second.lanes[0].lane_guidance_index, 1);
        assert_eq!(second.lanes[0].lanes[0].status, LaneStatus::Preferred);
        assert_eq!(second.route.lane_guidance_current_index, Some(1));

        // 9 条车道 → 截到 8
        let many = m.letters_for(&with((0..9).map(|_| lane(&[0], None)).collect()));
        assert_eq!(many.lanes[0].lanes.len(), LANE_WINDOW_MAX);

        // 推进到不带车道的机动：不发 0x5204，明示当前无车道
        let none = m.letters_for(&with(Vec::new()));
        assert!(none.lanes.is_empty());
        assert_eq!(none.route.present_lane_guidance, Some(false));
        assert_eq!(none.route.lane_guidance_current_index, None);
    }

    // ── TLV 探针（测试用轻量匹配；TLV 组 = [2B 自含长度][2B pid][value]）──

    fn contains_u8_tlv(payload: &[u8], pid: u16, v: u8) -> bool {
        let p = pid.to_be_bytes();
        let pat = [0x00, 0x05, p[0], p[1], v];
        payload.windows(5).any(|w| w == pat)
    }

    fn contains_u32_tlv(payload: &[u8], pid: u16, v: u32) -> bool {
        let p = pid.to_be_bytes();
        let vb = v.to_be_bytes();
        let mut pat = vec![0x00, 0x08, p[0], p[1]];
        pat.extend_from_slice(&vb);
        payload.windows(pat.len()).any(|w| w == pat.as_slice())
    }

    fn contains_utf8_tlv(payload: &[u8], pid: u16, s: &str) -> bool {
        let p = pid.to_be_bytes();
        let body = s.as_bytes();
        // NUL 终止（W4 修正：iAP2 字符串补 NUL）；长度自含 4B 组头
        let len = (4 + body.len() + 1) as u16;
        let mut pat = len.to_be_bytes().to_vec();
        pat.extend_from_slice(&p);
        pat.extend_from_slice(body);
        pat.push(0);
        payload.windows(pat.len()).any(|w| w == pat.as_slice())
    }
}
