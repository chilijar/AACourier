//! 仪表显示屏的声明跟着车机走。
//!
//! 向手机声明仪表屏（服务发现里多两项服务）只能在建链时做，而车机有没有仪表屏、
//! 尺寸多少，要等车机会话建立之后从它的 `/info` 里才知道。手机和车机谁先连上不受
//! 控制，所以这里记下两件事：最近一台车机的仪表屏（[`ClusterPlan::set_car`]），以及
//! 手机的当前会话是按什么声明的（[`ClusterPlan::phone_session_started`]）。
//!
//! 两者不一致时，车机连线一侧请手机会话重建一次：[`ClusterPlan::set_car`] 返回
//! 需要重建，经 [`crate::forward::ForwardHub::request_reconfigure`] 送达手机会话。需要
//! 重建的时刻只可能是车机会话刚建立的时候——车机屏幕上还没有我们的画面，重建只是
//! 让画面晚出现一两秒。车机会话一侧等新的手机会话建好（[`ClusterPlan::is_matched`]）
//! 再开始转发，车机上就不会先出画面再黑一下。
//!
//! 车机没有仪表屏时不向手机声明，手机也就不推仪表画面。`--cluster-display` 可以
//! 手动指定：没有车机信息时也声明。

use std::sync::Mutex;

use aahost::session::ClusterResolution;

/// 手机会话的现状。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phone {
    /// 当前没有手机会话。
    #[default]
    Offline,
    /// 有手机会话，按这个分辨率声明了仪表屏（`None` = 没有声明）。
    Online(Option<ClusterResolution>),
}

/// 仪表屏声明的协调：手机会话与车机会话各在一侧读写。
#[derive(Debug, Default)]
pub struct ClusterPlan {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    /// 最近一台车机会话报告的仪表屏（`None` = 没有仪表屏，或还没有连过车机）。
    car: Option<ClusterResolution>,
    /// 手动指定：没有车机信息时也声明。
    forced: bool,
    phone: Phone,
    /// 手机会话需要重建，而按新声明建好的会话还没有出现。其间即使没有手机会话
    /// 也不算就绪——车机连线一侧要等新会话建好再转发。
    rebuilding: bool,
}

impl ClusterPlan {
    /// `forced` = 没有车机信息时也声明仪表屏（`--cluster-display`）。
    pub fn new(forced: bool) -> Self {
        Self { state: Mutex::new(State { forced, ..State::default() }) }
    }

    /// 手机会话应当声明的仪表屏。
    pub fn wanted(&self) -> Option<ClusterResolution> {
        wanted(&lock(self))
    }

    /// 记下最近一台车机会话报告的仪表屏。返回手机的当前会话是否需要重建
    /// （它声明的与应当声明的不一致）。
    pub fn set_car(&self, resolution: Option<ClusterResolution>) -> bool {
        let mut state = lock(self);
        state.car = resolution;
        let stale = matches!(state.phone, Phone::Online(declared) if declared != wanted(&state));
        state.rebuilding |= stale;
        stale
    }

    /// 手机会话已建立，按 `declared` 声明了仪表屏。返回它是否与应当声明的一致——
    /// 不一致说明车机的仪表屏信息在建链期间变了，这个会话不该用，应立即重建。
    pub fn phone_session_started(&self, declared: Option<ClusterResolution>) -> bool {
        let mut state = lock(self);
        state.phone = Phone::Online(declared);
        let matched = declared == wanted(&state);
        if matched {
            state.rebuilding = false;
        }
        matched
    }

    /// 手机会话已结束。
    pub fn phone_session_ended(&self) {
        lock(self).phone = Phone::Offline;
    }

    /// 现在可以向车机转发：手机会话声明的仪表屏与车机的一致；或者没有手机会话，
    /// 并且不是在等它重建（手机连上时自然会按车机的仪表屏声明）。
    pub fn is_matched(&self) -> bool {
        let state = lock(self);
        match state.phone {
            Phone::Offline => !state.rebuilding,
            Phone::Online(declared) => declared == wanted(&state),
        }
    }
}

fn wanted(state: &State) -> Option<ClusterResolution> {
    if state.forced {
        Some(state.car.unwrap_or(ClusterResolution::DEFAULT))
    } else {
        state.car
    }
}

fn lock(plan: &ClusterPlan) -> std::sync::MutexGuard<'_, State> {
    // 两侧的线程不该因为另一侧的恐慌而卡死：锁中毒时照常使用里面的值
    plan.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClusterResolution::{W1280H720, W800H480};

    /// 手机先连上（没有仪表屏），车机后连上且有仪表屏：手机的会话需要重建一次；
    /// 新会话按车机的仪表屏声明之后，就可以转发了。
    #[test]
    fn phone_connected_first_is_rebuilt_once_the_car_reports_a_cluster_display() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(None), "车机没有仪表屏：手机的会话照用");
        assert!(plan.phone_session_started(None));
        assert!(plan.is_matched());

        assert!(plan.set_car(Some(W800H480)), "车机有仪表屏而手机会话没声明：需要重建");
        assert!(!plan.is_matched(), "重建完成之前不向车机转发");
        plan.phone_session_ended();
        assert!(!plan.is_matched(), "旧会话结束了、新的还没建好：仍然不转发");
        assert!(!plan.phone_session_started(None), "重建时车机信息又变了，重建的会话还是不符");
        assert!(!plan.is_matched());
        assert!(plan.phone_session_started(Some(W800H480)));
        assert!(plan.is_matched());

        // 同一台车机再次连接：仪表屏没变，不再重建
        assert!(!plan.set_car(Some(W800H480)));
        assert!(plan.is_matched());
    }

    /// 车机先连上：手机连上时直接按车机的仪表屏声明，不需要重建。
    #[test]
    fn car_connected_first_needs_no_rebuild() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(Some(W1280H720)), "还没有手机会话，谈不上重建");
        assert_eq!(plan.wanted(), Some(W1280H720));
        assert!(plan.phone_session_started(Some(W1280H720)));
        assert!(plan.is_matched());
    }

    /// 手机会话建链期间车机报告了仪表屏：按旧信息声明的这个会话不该用，应立即重建。
    #[test]
    fn session_declared_before_the_car_info_arrived_is_not_usable() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(Some(W800H480)), "建链期间车机才连上：此时还登记不到手机会话");
        assert!(
            !plan.phone_session_started(None),
            "这个会话是在车机信息到达之前按不声明建起来的"
        );
        assert!(!plan.is_matched());
        plan.phone_session_ended();
        assert!(plan.phone_session_started(Some(W800H480)), "重建后的会话按车机的仪表屏声明");
    }

    /// 车机没有仪表屏：手机的会话声明了仪表屏时同样要重建，回到不声明。
    #[test]
    fn car_without_a_cluster_display_removes_the_declaration() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(Some(W800H480)));
        assert!(plan.phone_session_started(Some(W800H480)));
        assert!(plan.set_car(None), "换到一台没有仪表屏的车机：需要重建");
        assert!(!plan.is_matched());
        assert!(plan.phone_session_started(None));
        assert!(plan.is_matched());
    }

    /// 手动指定（`--cluster-display`）：没有车机信息时也声明，用默认分辨率；
    /// 车机报告了仪表屏时按车机的来。
    #[test]
    fn forced_declaration_keeps_the_cluster_display_without_a_car() {
        let plan = ClusterPlan::new(true);
        assert_eq!(plan.wanted(), Some(W800H480));
        assert!(plan.phone_session_started(Some(W800H480)));
        assert!(!plan.set_car(None), "车机没有仪表屏，手动指定的声明照旧");
        assert!(plan.is_matched());

        assert!(plan.set_car(Some(W1280H720)), "车机的仪表屏分辨率不同：重建");
        assert_eq!(plan.wanted(), Some(W1280H720));
    }
}
