//! 手机和车机独立建链；只有车机的显示配置改变时才重建手机会话。

use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};
use crate::video_policy::{Mode, Screen, VideoPolicy};
use uuid::Uuid;

use aahost::session::{ClusterResolution, MainDisplay};

/// 手机在服务发现中声明的屏幕档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Displays {
    pub main: MainDisplay,
    pub cluster: Option<ClusterResolution>,
    /// 车机驾驶员侧，与显示配置一起在 AA 服务发现时声明。
    pub right_hand_drive: bool,
}

impl Default for Displays {
    fn default() -> Self {
        Self { main: ClusterResolution::DEFAULT.into(), cluster: None, right_hand_drive: false }
    }
}

/// 手机会话的现状。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Phone {
    /// 当前没有手机会话。
    #[default]
    Offline,
    /// 有手机会话，按这个分辨率声明了仪表屏（`None` = 没有声明）。
    Online(Displays),
}

/// 仪表屏声明的协调：手机会话与车机会话各在一侧读写。
#[derive(Debug, Default)]
pub struct ClusterPlan {
    state: Mutex<State>,
    display_ready: Condvar,
}

#[derive(Debug, Default)]
struct State {
    /// 最近一台车机会话报告的仪表屏（`None` = 没有仪表屏，或还没有连过车机）。
    car: Option<Displays>,
    /// 手动指定：没有车机信息时也声明。
    forced: bool,
    phone: Phone,
    video: VideoPolicy,
    active_generation: Option<u64>,
    car_online: bool,
}

impl ClusterPlan {
    /// `forced` = 没有车机信息时也声明仪表屏（`--cluster-display`）。
    pub fn new(forced: bool) -> Self {
        let mut state = State { forced, ..State::default() };
        state.video.mode = Mode::configured();
        Self { state: Mutex::new(state), ..Self::default() }
    }

    pub(crate) fn set_directory(&self, path: std::path::PathBuf) {
        lock(self).video.directory = Some(path);
    }

    pub(crate) fn screen(&self, screen: Screen, cluster: Option<ClusterResolution>, right_hand_drive: bool) -> bool {
        let mut state = lock(self);
        let main = state.video.connect(screen);
        state.car = Some(Displays { main, cluster, right_hand_drive });
        state.car_online = false;
        self.display_ready.notify_all();
        matches!(state.phone, Phone::Online(declared) if declared != wanted(&state))
    }

    pub(crate) fn choose(&self, id: Option<Uuid>) -> (MainDisplay, u64) {
        let mut state = lock(self);
        let main = state.video.begin(id).unwrap_or_else(|| wanted(&state).main);
        let generation = state.video.generation();
        state.active_generation = Some(generation);
        if let Some(car) = &mut state.car { car.main = main; }
        if let Phone::Online(declared) = &mut state.phone { declared.main = main; }
        (main, generation)
    }

    pub(crate) fn set_online(&self, online: bool) {
        lock(self).car_online = online;
    }

    pub(crate) fn pushed(&self, generation: u64) {
        let mut state = lock(self);
        if state.active_generation == Some(generation) {
            state.video.pushed(generation, Instant::now());
        }
    }

    pub(crate) fn confirm(&self) {
        let mut state = lock(self);
        if state.car_online && state.active_generation.is_some() {
            state.video.confirm(Instant::now());
        }
    }

    pub(crate) fn car_video_failed(&self, generation:u64) -> bool {
        let mut state = lock(self);
        if state.active_generation != Some(generation) { return false; }
        let Some(next) = state.video.lower(generation, "主屏启动时发送失败") else {return false;};
        if let Some(car) = &mut state.car { car.main = next; }
        true
    }

    pub(crate) fn finish(&self, report:&aahost::session::SessionReport) {
        let mut state = lock(self);
        if let Some(generation) = state.active_generation.take() {
            if VideoPolicy::phone_failure(report) {
                if let Some(next) = state.video.lower(generation, "手机主屏 SETUP 后未出关键帧") {
                    if let Some(car) = &mut state.car { car.main = next; }
                }
            }
        }
        state.phone = Phone::Offline;
    }

    /// 共享网络首连时，在开放 AA 监听前等车机给出实际显示配置。
    pub fn wait_for_displays(&self, timeout: Duration) -> bool {
        let (state, _) = self.display_ready
            .wait_timeout_while(lock(self), timeout, |s| s.car.is_none())
            .unwrap_or_else(|e| e.into_inner());
        state.car.is_some()
    }

    /// 手机会话应当声明的仪表屏。
    pub fn wanted(&self) -> Displays {
        wanted(&lock(self))
    }

    /// 记下最近一台车机会话报告的仪表屏。返回手机的当前会话是否需要重建
    /// （它声明的与应当声明的不一致）。
    pub fn set_car(&self, displays: Displays) -> bool {
        let mut state = lock(self);
        state.car = Some(displays);
        self.display_ready.notify_all();
        matches!(state.phone, Phone::Online(declared) if declared != wanted(&state))
    }

    /// 手机会话已建立，按 `declared` 声明了仪表屏。返回它是否与应当声明的一致——
    /// 不一致说明车机的仪表屏信息在建链期间变了，这个会话不该用，应立即重建。
    pub fn phone_session_started(&self, declared: Displays) -> bool {
        let mut state = lock(self);
        state.phone = Phone::Online(declared);
        declared == wanted(&state)
    }

    /// 手机会话已结束。
    pub fn phone_session_ended(&self) {
        lock(self).phone = Phone::Offline;
    }

    /// 旧手机会话已清除编码配置并退出后，可先维护车机的流，等手机按新配置上线。
    pub fn is_matched(&self) -> bool {
        let state = lock(self);
        match state.phone {
            Phone::Offline => true,
            Phone::Online(declared) => declared == wanted(&state),
        }
    }
}

fn wanted(state: &State) -> Displays {
    let mut displays = state.car.unwrap_or_default();
    if state.forced && displays.cluster.is_none() {
        displays.cluster = Some(ClusterResolution::DEFAULT);
    }
    displays
}

fn lock(plan: &ClusterPlan) -> std::sync::MutexGuard<'_, State> {
    // 两侧的线程不该因为另一侧的恐慌而卡死：锁中毒时照常使用里面的值
    plan.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ClusterResolution::{W1280H720, W1920H1080, W800H480};

    fn cluster(cluster: Option<ClusterResolution>) -> Displays {
        Displays { cluster, ..Displays::default() }
    }

    #[test]
    fn initial_display_wait_distinguishes_unknown_from_confirmed_default() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.wait_for_displays(Duration::ZERO));
        assert!(!plan.set_car(Displays::default()));
        assert!(plan.wait_for_displays(Duration::ZERO));
    }

    #[test]
    fn main_only_change_rebuilds_once() {
        let plan = ClusterPlan::new(false);
        assert!(plan.phone_session_started(Displays::default()));
        let wide = Displays { main: W1920H1080.into(), ..Displays::default() };
        assert!(plan.set_car(wide));
        assert!(!plan.is_matched());
        assert!(plan.phone_session_started(wide));
        assert!(!plan.set_car(wide));
        let wider = Displays { main: MainDisplay::fit(W1920H1080, 2732, 794), ..wide };
        assert!(plan.set_car(wider), "同一编码档位，画幅变化也需要重新声明边距");
    }

    /// 手机先连上（没有仪表屏），车机后连上且有仪表屏：手机的会话需要重建一次；
    /// 新会话按车机的仪表屏声明之后，就可以转发了。
    #[test]
    fn phone_connected_first_is_rebuilt_once_the_car_reports_a_cluster_display() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(cluster(None)), "车机没有仪表屏：手机的会话照用");
        assert!(plan.phone_session_started(cluster(None)));
        assert!(plan.is_matched());

        assert!(plan.set_car(cluster(Some(W800H480))), "车机有仪表屏而手机会话没声明：需要重建");
        assert!(!plan.is_matched(), "重建完成之前不向车机转发");
        plan.phone_session_ended();
        assert!(plan.is_matched(), "旧会话已清理，车机不应因手机迟到而断开");
        assert!(!plan.phone_session_started(cluster(None)), "重建时车机信息又变了，重建的会话还是不符");
        assert!(!plan.is_matched());
        assert!(plan.phone_session_started(cluster(Some(W800H480))));
        assert!(plan.is_matched());

        // 同一台车机再次连接：仪表屏没变，不再重建
        assert!(!plan.set_car(cluster(Some(W800H480))));
        assert!(plan.is_matched());
    }

    /// 车机先连上：手机连上时直接按车机的仪表屏声明，不需要重建。
    #[test]
    fn car_connected_first_needs_no_rebuild() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(cluster(Some(W1280H720))), "还没有手机会话，谈不上重建");
        assert_eq!(plan.wanted().cluster, Some(W1280H720));
        assert!(plan.phone_session_started(cluster(Some(W1280H720))));
        assert!(plan.is_matched());
    }

    /// 手机会话建链期间车机报告了仪表屏：按旧信息声明的这个会话不该用，应立即重建。
    #[test]
    fn session_declared_before_the_car_info_arrived_is_not_usable() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(cluster(Some(W800H480))), "建链期间车机才连上：此时还登记不到手机会话");
        assert!(
            !plan.phone_session_started(cluster(None)),
            "这个会话是在车机信息到达之前按不声明建起来的"
        );
        assert!(!plan.is_matched());
        plan.phone_session_ended();
        assert!(plan.phone_session_started(cluster(Some(W800H480))), "重建后的会话按车机的仪表屏声明");
    }

    /// 车机没有仪表屏：手机的会话声明了仪表屏时同样要重建，回到不声明。
    #[test]
    fn car_without_a_cluster_display_removes_the_declaration() {
        let plan = ClusterPlan::new(false);
        assert!(!plan.set_car(cluster(Some(W800H480))));
        assert!(plan.phone_session_started(cluster(Some(W800H480))));
        assert!(plan.set_car(cluster(None)), "换到一台没有仪表屏的车机：需要重建");
        assert!(!plan.is_matched());
        assert!(plan.phone_session_started(cluster(None)));
        assert!(plan.is_matched());
    }

    /// 手动指定（`--cluster-display`）：没有车机信息时也声明，用默认分辨率；
    /// 车机报告了仪表屏时按车机的来。
    #[test]
    fn forced_declaration_keeps_the_cluster_display_without_a_car() {
        let plan = ClusterPlan::new(true);
        assert_eq!(plan.wanted().cluster, Some(W800H480));
        assert!(plan.phone_session_started(cluster(Some(W800H480))));
        assert!(!plan.set_car(cluster(None)), "车机没有仪表屏，手动指定的声明照旧");
        assert!(plan.is_matched());

        assert!(plan.set_car(cluster(Some(W1280H720))), "车机的仪表屏分辨率不同：重建");
        assert_eq!(plan.wanted().cluster, Some(W1280H720));
    }
}
