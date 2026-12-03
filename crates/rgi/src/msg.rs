//! RGI（Route Guidance Information）消息族：iAP2 消息 ID、参数 ID 与发送端构造器。
//!
//! 参数 ID 为协议事实，来源：carplayd `crates/iap2-core/src/spec.rs`（0x5200/0x5201/0x5202，
//! Apple 权威规格解码，公有领域）；0x5204 参数结构来自 mib2q `rgd_tlv.h` + LANE_GUIDANCE.md
//! （carplayd 未实现 0x5204）。
//!
//! 消息族方向：0x5200/0x5203 由车机发出（我方解析，会话层职责）；本模块构造**手机→车机**的
//! 0x5201/0x5202/0x5204 载荷（TLV 组序列，不含 iAP2 链路包头——那是会话层的壳）。

/// iAP2 消息 ID。
pub mod msg_id {
    /// StartRouteGuidanceUpdates — 车机→手机（解析侧）。
    pub const START_ROUTE_GUIDANCE_UPDATES: u16 = 0x5200;
    /// RouteGuidanceUpdate — 手机→车机。
    pub const ROUTE_GUIDANCE_UPDATE: u16 = 0x5201;
    /// RouteGuidanceManeuverInformation — 手机→车机。
    pub const ROUTE_GUIDANCE_MANEUVER_INFORMATION: u16 = 0x5202;
    /// StopRouteGuidanceUpdates — 车机→手机（解析侧）。
    pub const STOP_ROUTE_GUIDANCE_UPDATES: u16 = 0x5203;
    /// RouteGuidanceLaneGuidanceInformation — 手机→车机。
    pub const ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION: u16 = 0x5204;
}

/// `RouteGuidanceUpdate`(0x5201) 参数 ID（Apple 名）。
pub mod pid_rg {
    pub const COMPONENT_ID: u16 = 0; // RouteGuidanceDisplayComponentID (uint16)
    pub const STATE: u16 = 1; // RouteGuidanceState (enum)
    pub const MANEUVER_STATE: u16 = 2; // ManeuverState (enum)
    pub const CURRENT_ROAD_NAME: u16 = 3; // utf8
    pub const DESTINATION_NAME: u16 = 4; // utf8
    pub const ETA: u16 = 5; // EstimatedTimeOfArrival (uint64, epoch 秒)
    pub const TIME_REMAINING: u16 = 6; // TimeRemainingToDestination (uint64, 秒)
    pub const DISTANCE_REMAINING: u16 = 7; // uint32, 米
    pub const DISTANCE_REMAINING_STR: u16 = 8; // utf8（发送端有意忽略：车机按本地 locale 格式化）
    pub const DISTANCE_REMAINING_UNITS: u16 = 9; // enum（同上忽略）
    pub const DISTANCE_TO_NEXT_MANEUVER: u16 = 10; // uint32, 米
    pub const MANEUVER_CURRENT_LIST: u16 = 13; // uint16[]，slot 索引列表，[0] 为当前机动
    pub const MANEUVER_TOTAL_COUNT: u16 = 14; // uint16
    pub const VISIBLE_IN_APP: u16 = 15; // bool，"导航 UI 在前台"而非"路线活跃"
    pub const LANE_GUIDANCE_CURRENT_INDEX: u16 = 16; // uint16
    pub const LANE_GUIDANCE_TOTAL_COUNT: u16 = 17; // uint16
    pub const PRESENT_LANE_GUIDANCE: u16 = 18; // bool
    pub const SOURCE_NAME: u16 = 19; // utf8，本地化 App 显示名（非 bundle ID）
    pub const SOURCE_SUPPORTS_ROUTE_GUIDANCE: u16 = 20; // bool
}

/// `RouteGuidanceManeuverInformation`(0x5202) 参数 ID（Apple 名）。
pub mod pid_man {
    pub const COMPONENT_ID: u16 = 0; // RouteGuidanceDisplayComponentID (uint16)
    pub const INDEX: u16 = 1; // uint16，全局递增不复用，车端 LRU 槽位缓存
    pub const DESCRIPTION: u16 = 2; // ManeuverDescription (utf8)
    pub const MANEUVER_TYPE: u16 = 3; // enum 0..53/255
    pub const AFTER_ROAD_NAME: u16 = 4; // utf8
    pub const DISTANCE_BETWEEN: u16 = 5; // uint32 米；-1/缺省合法（Google Maps 同款）
    pub const DRIVING_SIDE: u16 = 8; // enum（取值未定，暂不发送）
    pub const JUNCTION_TYPE: u16 = 9; // 0 交叉口 / 1 环岛（高德 iOS 恒 0，车端已兜底）
    pub const LINKED_LANE_GUIDANCE: u16 = 12; // uint16
    pub const EXIT_INFO: u16 = 13; // utf8
}

/// `RouteGuidanceLaneGuidanceInformation`(0x5204) 参数 ID（mib2q `rgd_tlv.h`）。
pub mod pid_lane {
    pub const COMPONENT_ID: u16 = 0; // uint16
    pub const LANE_GUIDANCE_INDEX: u16 = 1; // uint16，车道事件自身索引序列（非机动索引）
    /// 2：LaneInformation **重复组**（card=2）；每车道一组，内含子参数：
    /// 1 = status（0/1/2）、2 = angles（BE16 数组，每车道 ≤16 个，±180 语义）、3 = 高亮角。
    pub const LANE_INFORMATION: u16 = 2;
    pub const LANE_GUIDANCE_DESC: u16 = 3; // utf8，如"使用左侧 2 车道"
}

/// 车道组内的子参数 ID。
pub mod pid_lane_sub {
    pub const STATUS: u16 = 1;
    pub const ANGLES: u16 = 2;
    pub const HIGHLIGHTED_ANGLE: u16 = 3;
}

use crate::tlv::TlvBuf;
use crate::types::{LaneStatus, ManeuverState, ManeuverType, RouteGuidanceState};

/// 0x5201 路线级更新。字段全部可选（增量语义），`source_supports_rg` 例外（恒真才有链路）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteGuidanceUpdate {
    pub component_id: u16,
    pub state: Option<RouteGuidanceState>,
    pub maneuver_state: Option<ManeuverState>,
    pub current_road: Option<String>,
    pub destination: Option<String>,
    pub eta_epoch_s: Option<u64>,
    pub time_remaining_s: Option<u64>,
    pub distance_remaining_m: Option<u32>,
    pub distance_to_next_maneuver_m: Option<u32>,
    /// slot 索引列表，`[0]` 为当前机动。
    pub maneuver_current_list: Option<Vec<u16>>,
    pub maneuver_total_count: Option<u16>,
    pub visible_in_app: Option<bool>,
    pub lane_guidance_current_index: Option<u16>,
    pub lane_guidance_total_count: Option<u16>,
    pub present_lane_guidance: Option<bool>,
    pub source_name: Option<String>,
    pub source_supports_rg: bool,
}

impl RouteGuidanceUpdate {
    pub fn encode(&self) -> Vec<u8> {
        let mut t = TlvBuf::new();
        t.push_u16(pid_rg::COMPONENT_ID, self.component_id);
        if let Some(v) = self.state {
            t.push_u8(pid_rg::STATE, v.to_u8());
        }
        if let Some(v) = self.maneuver_state {
            t.push_u8(pid_rg::MANEUVER_STATE, v.to_u8());
        }
        if let Some(v) = &self.current_road {
            t.push_utf8(pid_rg::CURRENT_ROAD_NAME, v);
        }
        if let Some(v) = &self.destination {
            t.push_utf8(pid_rg::DESTINATION_NAME, v);
        }
        if let Some(v) = self.eta_epoch_s {
            t.push_u64(pid_rg::ETA, v);
        }
        if let Some(v) = self.time_remaining_s {
            t.push_u64(pid_rg::TIME_REMAINING, v);
        }
        if let Some(v) = self.distance_remaining_m {
            t.push_u32(pid_rg::DISTANCE_REMAINING, v);
        }
        if let Some(v) = self.distance_to_next_maneuver_m {
            t.push_u32(pid_rg::DISTANCE_TO_NEXT_MANEUVER, v);
        }
        if let Some(v) = &self.maneuver_current_list {
            t.push_u16_array(pid_rg::MANEUVER_CURRENT_LIST, v);
        }
        if let Some(v) = self.maneuver_total_count {
            t.push_u16(pid_rg::MANEUVER_TOTAL_COUNT, v);
        }
        if let Some(v) = self.visible_in_app {
            t.push_bool(pid_rg::VISIBLE_IN_APP, v);
        }
        if let Some(v) = self.lane_guidance_current_index {
            t.push_u16(pid_rg::LANE_GUIDANCE_CURRENT_INDEX, v);
        }
        if let Some(v) = self.lane_guidance_total_count {
            t.push_u16(pid_rg::LANE_GUIDANCE_TOTAL_COUNT, v);
        }
        if let Some(v) = self.present_lane_guidance {
            t.push_bool(pid_rg::PRESENT_LANE_GUIDANCE, v);
        }
        if let Some(v) = &self.source_name {
            t.push_utf8(pid_rg::SOURCE_NAME, v);
        }
        t.push_bool(pid_rg::SOURCE_SUPPORTS_ROUTE_GUIDANCE, self.source_supports_rg);
        t.into_bytes()
    }
}

/// 0x5202 单机动描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManeuverUpdate {
    pub component_id: u16,
    /// 全局递增索引。
    pub index: u16,
    pub description: Option<String>,
    pub maneuver_type: ManeuverType,
    pub after_road_name: Option<String>,
    /// `None` 或 `u32::MAX` 视为缺省（车端兜底）。
    pub distance_between_m: Option<u32>,
    pub junction_type: Option<u8>,
    pub linked_lane_guidance_index: Option<u16>,
    pub exit_info: Option<String>,
}

impl ManeuverUpdate {
    pub fn encode(&self) -> Vec<u8> {
        let mut t = TlvBuf::new();
        t.push_u16(pid_man::COMPONENT_ID, self.component_id);
        t.push_u16(pid_man::INDEX, self.index);
        if let Some(v) = &self.description {
            t.push_utf8(pid_man::DESCRIPTION, v);
        }
        t.push_u8(pid_man::MANEUVER_TYPE, self.maneuver_type.to_u8());
        if let Some(v) = &self.after_road_name {
            t.push_utf8(pid_man::AFTER_ROAD_NAME, v);
        }
        if let Some(v) = self.distance_between_m {
            t.push_u32(pid_man::DISTANCE_BETWEEN, v);
        }
        if let Some(v) = self.junction_type {
            t.push_u8(pid_man::JUNCTION_TYPE, v);
        }
        if let Some(v) = self.linked_lane_guidance_index {
            t.push_u16(pid_man::LINKED_LANE_GUIDANCE, v);
        }
        if let Some(v) = &self.exit_info {
            t.push_utf8(pid_man::EXIT_INFO, v);
        }
        t.into_bytes()
    }
}

/// 单车道（0x5204 LaneInformation 重复组的一项）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneInfo {
    pub status: LaneStatus,
    /// 方向角向量（度，±180 语义；未知方向省略）。每车道 ≤16。
    pub angles: Vec<i16>,
    pub highlighted_angle: Option<i16>,
}

/// 0x5204 车道事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneGuidanceInformation {
    pub component_id: u16,
    /// 车道事件自身索引（与机动索引无关的独立序列）。
    pub lane_guidance_index: u16,
    /// ≤8 车道（车端原生容量）。
    pub lanes: Vec<LaneInfo>,
    pub description: Option<String>,
}

impl LaneGuidanceInformation {
    pub fn encode(&self) -> Vec<u8> {
        let mut t = TlvBuf::new();
        t.push_u16(pid_lane::COMPONENT_ID, self.component_id);
        t.push_u16(pid_lane::LANE_GUIDANCE_INDEX, self.lane_guidance_index);
        for lane in &self.lanes {
            let mut g = TlvBuf::new();
            g.push_u8(pid_lane_sub::STATUS, lane.status.to_u8());
            if !lane.angles.is_empty() {
                let mut val = Vec::with_capacity(lane.angles.len() * 2);
                for a in &lane.angles {
                    val.extend_from_slice(&a.to_be_bytes());
                }
                g.push_raw(pid_lane_sub::ANGLES, &val);
            }
            if let Some(h) = lane.highlighted_angle {
                g.push_i16(pid_lane_sub::HIGHLIGHTED_ANGLE, h);
            }
            t.push_group(pid_lane::LANE_INFORMATION, &g);
        }
        if let Some(v) = &self.description {
            t.push_utf8(pid_lane::LANE_GUIDANCE_DESC, v);
        }
        t.into_bytes()
    }
}
