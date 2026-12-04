//! 信件的 Identify 能力约束层（letter builder 精修）。
//!
//! 协议契约（rgi-protocol.md §1.1）：车机在 iAP2 Identify
//! （IdentificationInformation，0x1D01）声明：
//! - `recvmsgs`：它**接收**的消息族（如 0x5201/0x5202/0x5204）——
//!   未声明的消息类型发送会被车端丢弃（1c 实验室先期只声明了
//!   0x5201/0x5202 的形态下发 0x5204 是协议违规）；
//! - RouteGuidanceDisplayComponent 的 9 个容量参数——**字符串按声明
//!   长度截断；机动列表/车道事件只能发声明容量内的窗口**。
//!
//! 本模块把这些约束实现为纯函数：[`enforce_letter`] 输入一封信与
//! [`IdentifyCaps`]，输出**约束合法化后**的信（默认 caps = 全收/不限，
//! 向后兼容实验室形态）。

use crate::letter::Letter;
use crate::msg::{msg_id, ManeuverUpdate, RouteGuidanceUpdate};

/// 车机 Identify 声明的发送侧硬约束。
///
/// `Default` = 全收/不限（实验室/无声明形态的宽松语义；真实声明出现后
/// 字段逐项收紧）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifyCaps {
    /// 车机声明接收的消息 ID（`recvmsgs`）。空 = 未声明（不过滤）。
    pub recvmsgs: Vec<u16>,
    /// maxCurrentRoadNameLength（0x5201 0x0003 截断，字符数）。
    pub max_current_road_name: Option<usize>,
    /// maxDestinationNameLength（0x5201 0x0004）。
    pub max_destination_name: Option<usize>,
    /// maxAfterManeuverRoadNameLength（0x5202 0x0004）。
    pub max_after_maneuver_road_name: Option<usize>,
    /// maxManeuverDescriptionLength（0x5202 0x0002）。
    pub max_maneuver_description: Option<usize>,
    /// maxGuidanceManeuverStorageCapacity（机动窗口）。
    pub maneuver_slots: Option<u16>,
    /// maxLaneGuidanceDescriptionLength（0x5204 车道组描述）。
    pub max_lane_description: Option<usize>,
    /// maxLaneGuidanceStorageCapacity（车道事件窗口）。
    pub lane_slots: Option<u16>,
}

impl Default for IdentifyCaps {
    fn default() -> Self {
        Self {
            recvmsgs: Vec::new(),
            max_current_road_name: None,
            max_destination_name: None,
            max_after_maneuver_road_name: None,
            max_maneuver_description: None,
            maneuver_slots: None,
            max_lane_description: None,
            lane_slots: None,
        }
    }
}

impl IdentifyCaps {
    /// recvmsgs 非空时：消息 ID 是否被声明接收。
    pub fn accepts(&self, msg_id: u16) -> bool {
        self.recvmsgs.is_empty() || self.recvmsgs.contains(&msg_id)
    }
}

/// UTF-8 **字节级**安全截断（不撕裂多字节字符；None = 不截）。
///
/// 长度语义按字节（协议 TLV 的 max*Length 是字节长度——与车端断言同一
/// 基准）：取不超 `max` 字节的最大完整字符序列。
fn truncate_bytes(s: &str, max: Option<usize>) -> Option<String> {
    max.map(|m| {
        if s.len() <= m {
            s.to_string()
        } else {
            let mut end = m;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            s[..end].to_string()
        }
    })
}

/// 按 Identify 能力约束合法化一封信（消息过滤 → 字符串截断 → 窗口裁剪）。
///
/// - **消息过滤**：`recvmsgs` 非空时，未声明的消息类型整类剔除——
///   0x5204 未声明 → `lanes` 清空；0x5202 未声明 → `maneuvers` 清空；
///   0x5201 未声明 → 信件已无意义，返回原信（调用方按订阅状态把关，
///   订阅本身即 0x5200/0x5201 族的活声明）。
/// - **字符串截断**：路名/目的地/机动描述按**字节级** UTF-8 安全边界截断
///   （协议 TLV 的 max*Length 为字节语义——与车端断言同基准）。
/// - **窗口裁剪**：机动 ≤ `maneuver_slots`、车道 ≤ `lane_slots`
///   （车端 LRU 槽位容量，超发即丢——从窗口头保留最近的机动）。
pub fn enforce_letter(letter: Letter, caps: &IdentifyCaps) -> Letter {
    let mut out = letter;

    // ① 消息类型过滤（recvmsgs 声明后生效）
    if !caps.recvmsgs.is_empty() {
        if !caps.accepts(msg_id::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION) {
            out.lanes.clear();
        }
        if !caps.accepts(msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION) {
            out.maneuvers.clear();
        }
    }

    // ② 字符串截断（0x5201 路线级）
    let trunc_current = caps
        .max_current_road_name
        .and_then(|m| out.route.current_road.as_deref().map(|s| (s, m)))
        .map(|(s, m)| truncate_bytes(s, Some(m)).unwrap());
    if let Some(t) = trunc_current {
        out.route.current_road = Some(t);
    }
    if let Some(t) = truncate_bytes(
        out.route.destination.as_deref().unwrap_or_default(),
        caps.max_destination_name,
    ) {
        if out.route.destination.is_some() {
            out.route.destination = Some(t);
        }
    }
    if let Some(t) = truncate_bytes(
        out.route.source_name.as_deref().unwrap_or_default(),
        caps.max_destination_name,
    ) {
        if out.route.source_name.is_some() {
            out.route.source_name = Some(t);
        }
    }

    // ③ 机动窗口裁剪（保窗口头 = 当前机动起）
    if let Some(slots) = caps.maneuver_slots {
        if out.maneuvers.len() > slots as usize {
            out.maneuvers.truncate(slots as usize);
        }
    }
    // ④ 机动字符串截断（描述/机动后路名）
    let max_desc = caps.max_maneuver_description;
    let max_road = caps.max_after_maneuver_road_name;
    for m in &mut out.maneuvers {
        if let Some(t) = truncate_bytes(m.description.as_deref().unwrap_or_default(), max_desc) {
            if m.description.is_some() {
                m.description = Some(t);
            }
        }
        if let Some(t) = truncate_bytes(m.after_road_name.as_deref().unwrap_or_default(), max_road)
        {
            if m.after_road_name.is_some() {
                m.after_road_name = Some(t);
            }
        }
    }

    // ⑤ 车道窗口裁剪
    if let Some(slots) = caps.lane_slots {
        if out.lanes.len() > slots as usize {
            out.lanes.truncate(slots as usize);
        }
    }

    // ⑥ 机动指针容量约束：`maneuver_current_list` 是"当前机动起"的车端槽位
    //    窗口指针——长度独立于本封信的 0x5202 burst（车端跨信累积槽位），
    //    仅受 maneuver_slots 容量约束（超发即丢）；total_count 同理
    if let Some(slots) = caps.maneuver_slots {
        if let Some(list) = &mut out.route.maneuver_current_list {
            if list.len() > slots as usize {
                list.truncate(slots as usize);
            }
        }
        if let Some(count) = &mut out.route.maneuver_total_count {
            if *count > slots {
                *count = slots;
            }
        }
    }

    // 引用锚（字段在 ② 中已用；消除未用导入警告）
    let _: Option<&RouteGuidanceUpdate> = None;
    let _: Option<&ManeuverUpdate> = None;

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msg::{LaneGuidanceInformation, ManeuverUpdate};
    use crate::types::ManeuverType;

    fn sample_letter() -> Letter {
        Letter {
            maneuvers: vec![
                ManeuverUpdate {
                    component_id: 0,
                    index: 0,
                    description: Some("右转进入非机动车道".into()),
                    maneuver_type: ManeuverType::RightTurn,
                    after_road_name: Some("新业路".into()),
                    distance_between_m: None,
                    junction_type: Some(0),
                    linked_lane_guidance_index: None,
                    exit_info: None,
                },
                ManeuverUpdate {
                    component_id: 0,
                    index: 1,
                    description: Some("掉头".into()),
                    maneuver_type: ManeuverType::UTurn,
                    after_road_name: Some("飞虹路".into()),
                    distance_between_m: None,
                    junction_type: Some(0),
                    linked_lane_guidance_index: None,
                    exit_info: None,
                },
            ],
            lanes: vec![LaneGuidanceInformation {
                component_id: 0,
                lane_guidance_index: 0,
                lanes: Default::default(),
                description: Some("使用左侧 2 车道".into()),
            }],
            route: RouteGuidanceUpdate {
                component_id: 0,
                state: Some(crate::types::RouteGuidanceState::RouteSet),
                current_road: Some("新业路很长很长的名字".into()),
                destination: Some("杭州奥体AT中心游泳馆".into()),
                ..Default::default()
            },
        }
    }

    /// 默认 caps（未声明）：原样通过（实验室形态向后兼容）。
    #[test]
    fn default_caps_pass_through() {
        let letter = sample_letter();
        let out = enforce_letter(letter.clone(), &IdentifyCaps::default());
        assert_eq!(out, letter);
    }

    /// recvmsgs 不含 0x5204：车道整类剔除（PLAN 精修目标的主用例）。
    #[test]
    fn lanes_dropped_when_not_declared() {
        let caps = IdentifyCaps {
            recvmsgs: vec![msg_id::ROUTE_GUIDANCE_UPDATE, msg_id::ROUTE_GUIDANCE_MANEUVER_INFORMATION],
            ..Default::default()
        };
        let out = enforce_letter(sample_letter(), &caps);
        assert!(out.lanes.is_empty(), "未声明 0x5204 → 车道不发");
        assert_eq!(out.maneuvers.len(), 2, "0x5202 已声明 → 机动保留");
        assert_eq!(out.route.state, Some(crate::types::RouteGuidanceState::RouteSet));
    }

    /// recvmsgs 不含 0x5202：机动整类剔除（极端形态——订阅面仅路线级）。
    #[test]
    fn maneuvers_dropped_when_not_declared() {
        let caps = IdentifyCaps {
            recvmsgs: vec![msg_id::ROUTE_GUIDANCE_UPDATE],
            ..Default::default()
        };
        let out = enforce_letter(sample_letter(), &caps);
        assert!(out.maneuvers.is_empty());
    }

    /// 字符串按**字节**截断（UTF-8 安全边界：中文 3B/字——"新业路很长很长的
    /// 名字" 30B → max 12B = 4 字"新业路很"）。
    #[test]
    fn strings_truncated_per_byte() {
        let caps = IdentifyCaps {
            max_current_road_name: Some(12),   // 12B = 4 个中文字符
            max_destination_name: Some(15),    // 15B = 5 个中文字符
            max_maneuver_description: Some(9), // 9B = 3 个中文字符
            ..Default::default()
        };
        let out = enforce_letter(sample_letter(), &caps);
        assert_eq!(out.route.current_road.as_deref(), Some("新业路很"));
        assert_eq!(out.route.destination.as_deref(), Some("杭州奥体AT")); // 13B+1B=14B ≤ 15B
        // "右转进入非机动车道"（27B）→ 9B = 3 字
        assert_eq!(out.maneuvers[0].description.as_deref(), Some("右转进"));
        // "掉头"（6B < 9B）不截
        assert_eq!(out.maneuvers[1].description.as_deref(), Some("掉头"));
        // 截断后重编码仍是合法 UTF-8（TLV NUL 终止前）
        for m in &out.maneuvers {
            let _ = m.encode();
        }
        let _ = out.route.encode();
    }

    /// 机动窗口裁剪：容量 1 → 只保留当前机动；0x5201 的指针列表按容量约束
    /// （list 是窗口指针，长度独立于本封信 burst——不与之强绑）。
    #[test]
    fn maneuver_window_clipped() {
        let caps = IdentifyCaps {
            maneuver_slots: Some(1),
            ..Default::default()
        };
        let mut letter = sample_letter();
        letter.route.maneuver_current_list = Some(vec![0, 1]);
        letter.route.maneuver_total_count = Some(2);
        let out = enforce_letter(letter, &caps);
        assert_eq!(out.maneuvers.len(), 1, "burst 裁到容量");
        // 指针列表超容量（1）→ 截断；不与 burst 数量强绑（语义独立）
        assert_eq!(out.route.maneuver_current_list, Some(vec![0]));
        assert_eq!(out.route.maneuver_total_count, Some(1));
    }

    /// 车道窗口裁剪：容量 2 → 5 车道裁 2。
    #[test]
    fn lane_window_clipped() {
        let caps = IdentifyCaps {
            lane_slots: Some(2),
            ..Default::default()
        };
        let mut letter = sample_letter();
        letter.lanes = (0..5)
            .map(|i| LaneGuidanceInformation {
                component_id: 0,
                lane_guidance_index: i,
                lanes: Default::default(),
                description: None,
            })
            .collect();
        let out = enforce_letter(letter, &caps);
        assert_eq!(out.lanes.len(), 2);
    }
}
