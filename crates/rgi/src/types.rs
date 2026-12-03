//! RGI 语义模型：与线上枚举一一对应。
//!
//! 枚举取值为协议事实，来源：
//! - carplayd `crates/iap2-core/src/spec.rs`（Apple 权威规格解码，公有领域）
//! - carplayd `crates/metadata/src/types.rs`（RouteGuidanceState / ManeuverState / ManeuverType）
//! - mib2q `hook/routeguidance/rgd_tlv.h`（0x5202 机动枚举 0..53 + 255，交叉验证）

/// `RouteGuidanceUpdate`(0x5201) param 1 RouteGuidanceState。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteGuidanceState {
    NoRouteSet,
    RouteSet,
    Arrived,
    Loading,
    Locating,
    Rerouting,
    ProceedToRoute,
}

impl RouteGuidanceState {
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::NoRouteSet => 0,
            Self::RouteSet => 1,
            Self::Arrived => 2,
            Self::Loading => 3,
            Self::Locating => 4,
            Self::Rerouting => 5,
            Self::ProceedToRoute => 6,
        }
    }
}

/// `RouteGuidanceUpdate`(0x5201) param 2 ManeuverState（机动临近程度）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManeuverState {
    Continue,
    Initial,
    Prepare,
    Execute,
}

impl ManeuverState {
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::Continue => 0,
            Self::Initial => 1,
            Self::Prepare => 2,
            Self::Execute => 3,
        }
    }
}

/// `RouteGuidanceManeuverInformation`(0x5202) param 3 ManeuverType，0..53，255 = 未设。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManeuverType {
    NoTurn,
    LeftTurn,
    RightTurn,
    StraightAhead,
    UTurn,
    FollowRoad,
    EnterRoundabout,
    ExitRoundabout,
    OffRamp,
    OnRamp,
    ArriveEndOfNavigation,
    /// mib2q 名 START_ROUTE；Apple 规格名 ProceedToRouteStart。
    StartRoute,
    ArriveAtDestination,
    KeepLeft,
    KeepRight,
    EnterFerry,
    ExitFerry,
    ChangeFerry,
    /// mib2q 名 START_ROUTE_WITH_U_TURN；Apple 名 UTurnToRoute。
    StartRouteWithUTurn,
    UTurnAtRoundabout,
    LeftTurnAtEnd,
    RightTurnAtEnd,
    HighwayOffRampLeft,
    HighwayOffRampRight,
    ArriveAtDestinationLeft,
    ArriveAtDestinationRight,
    UTurnWhenPossible,
    ArriveEndOfDirections,
    /// `ROUNDABOUT_EXIT_1` ..= `ROUNDABOUT_EXIT_19`（28..=46）。
    RoundaboutExit(u8),
    SharpLeftTurn,
    SharpRightTurn,
    SlightLeftTurn,
    SlightRightTurn,
    ChangeHighway,
    ChangeHighwayLeft,
    ChangeHighwayRight,
    NotSet,
}

impl ManeuverType {
    /// 线上值：0..=53，环岛出口 1..=19 映射 28..=46；未知一律 255（部分车整条跳过，走 cue 兜底）。
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::NoTurn => 0,
            Self::LeftTurn => 1,
            Self::RightTurn => 2,
            Self::StraightAhead => 3,
            Self::UTurn => 4,
            Self::FollowRoad => 5,
            Self::EnterRoundabout => 6,
            Self::ExitRoundabout => 7,
            Self::OffRamp => 8,
            Self::OnRamp => 9,
            Self::ArriveEndOfNavigation => 10,
            Self::StartRoute => 11,
            Self::ArriveAtDestination => 12,
            Self::KeepLeft => 13,
            Self::KeepRight => 14,
            Self::EnterFerry => 15,
            Self::ExitFerry => 16,
            Self::ChangeFerry => 17,
            Self::StartRouteWithUTurn => 18,
            Self::UTurnAtRoundabout => 19,
            Self::LeftTurnAtEnd => 20,
            Self::RightTurnAtEnd => 21,
            Self::HighwayOffRampLeft => 22,
            Self::HighwayOffRampRight => 23,
            Self::ArriveAtDestinationLeft => 24,
            Self::ArriveAtDestinationRight => 25,
            Self::UTurnWhenPossible => 26,
            Self::ArriveEndOfDirections => 27,
            Self::RoundaboutExit(n) => 27 + n, // 28..=46
            Self::SharpLeftTurn => 47,
            Self::SharpRightTurn => 48,
            Self::SlightLeftTurn => 49,
            Self::SlightRightTurn => 50,
            Self::ChangeHighway => 51,
            Self::ChangeHighwayLeft => 52,
            Self::ChangeHighwayRight => 53,
            Self::NotSet => 255,
        }
    }
}

/// 0x5204 逐车道 status（mib2q LANE_GUIDANCE.md）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneStatus {
    /// 0：不可行。
    NotGood,
    /// 1：可行。
    Good,
    /// 2：推荐/高亮。
    Preferred,
}

impl LaneStatus {
    pub const fn to_u8(self) -> u8 {
        match self {
            Self::NotGood => 0,
            Self::Good => 1,
            Self::Preferred => 2,
        }
    }
}

/// 0x5202 param 8 DrivingSide。取值：TODO 与真机抓包核对（Apple 枚举原值未在公开文档中确认，
/// 固定信件不发送该参数，规避不确定性）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrivingSide {
    Left,
    Right,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maneuver_type_wire_values() {
        assert_eq!(ManeuverType::NoTurn.to_u8(), 0);
        assert_eq!(ManeuverType::LeftTurn.to_u8(), 1);
        assert_eq!(ManeuverType::ArriveEndOfDirections.to_u8(), 27);
        assert_eq!(ManeuverType::RoundaboutExit(1).to_u8(), 28);
        assert_eq!(ManeuverType::RoundaboutExit(19).to_u8(), 46);
        assert_eq!(ManeuverType::SharpLeftTurn.to_u8(), 47);
        assert_eq!(ManeuverType::ChangeHighwayRight.to_u8(), 53);
        assert_eq!(ManeuverType::NotSet.to_u8(), 255);
    }

    #[test]
    fn state_values() {
        assert_eq!(RouteGuidanceState::RouteSet.to_u8(), 1);
        assert_eq!(RouteGuidanceState::Rerouting.to_u8(), 5);
        assert_eq!(ManeuverState::Execute.to_u8(), 3);
    }
}
