//! 转发桥：AA 侧的四路出口 → 当前车机会话上的转发泵。
//!
//! AA 侧的排空线程（[`crate::sinks`]）与车机会话线程（[`crate::carlink`]）
//! 互不相识，经本桥解耦：每建立一次车机会话，车机连线调用 [`ForwardHub::open`]
//! 建一组新通道，并把发送端登记到这里（替换上一次会话的）。AA 侧每收到一个
//! 事件就投给当前登记的发送端；没有车机会话时什么也不做。
//!
//! ```text
//! AA 会话 ──▶ 排空线程 ──▶ ForwardHub ──▶ 车机会话上的转发泵（画面 / 声音 / 导航信件）
//! AA 会话 ◀── 输入入口 ◀── ForwardHub ◀── 车机按键与触摸（转发泵解码）
//! ```
//!
//! 仪表显示屏的画面走同一套办法：车机有第二块屏（`/info` 里 uuid 不同于主屏的
//! 显示，且启用了 `altScreen`）时，车机会话上另起一个转发泵把它送到 CarPlay 的
//! 第二路屏幕（stream 111）；车机没有这块屏时丢弃。
//!
//! # 与建链顺序无关
//!
//! 手机与车机谁先连上不受控制（启动时两边同时发起，之后各自重连）。手机先
//! 连上时，车机会话接入的是一条已经在进行的画面流——手机的编码配置与关键帧
//! 只在流开始时各发一次。所以桥做两件事：留下主屏画面最近一次的编码配置，
//! 新的车机会话建立时先补发给它（[`ForwardHub::open`]）；车机会话上的转发泵
//! 就绪后仍在等关键帧时，经 [`ForwardHub::request_video_keyframe`] 请手机补发
//! 一个（[`crate::carlink`] 把这个入口交给转发泵）。

use std::sync::mpsc::{Receiver as StdReceiver, Sender as StdSender};
use std::sync::{Arc, Mutex};

use aahost::audio_pipeline::AudioEvent;
use aahost::input::InputEvent;
use aahost::session::SessionControl;
use aahost::video_pipeline::VideoEvent;
use rgi::Letter;
use tokio::sync::mpsc::{Receiver, Sender, channel};

/// 每路转发通道的容量。AA 侧的出口线程不等待车机：通道满了就丢弃这个事件
/// （车机跟不上时宁可画面跳一下、声音断一下，也不让数据在内存里堆积）。
const FORWARD_CAPACITY: usize = 64;

/// 主屏画面所在的 AA 通道（服务发现里的视频服务）。
const MAIN_VIDEO_CHANNEL: u8 = 2;
/// 仪表显示屏画面所在的 AA 通道（`--cluster-display` 声明后手机才会打开）。
const CLUSTER_VIDEO_CHANNEL: u8 = aahost::session::CLUSTER_VIDEO_CHANNEL;

/// 一路事件的登记处：当前车机会话的发送端（没有会话时为空）。
type Slot<T> = Mutex<Option<Sender<T>>>;

/// AA 侧出口与车机会话之间的桥。
#[derive(Debug, Default)]
pub struct ForwardHub {
    /// Current phone's microphone capture state; never shared across AA sessions.
    pub microphone: Mutex<Option<Arc<aahost::microphone::Microphone>>>,
    night_mode: Mutex<bool>,
    video: Slot<VideoEvent>,
    /// 仪表显示屏的画面（与主屏相同的事件类型，来自另一条 AA 通道）。
    cluster: Slot<VideoEvent>,
    audio: Slot<AudioEvent>,
    letters: Slot<Letter>,
    /// 车机按键 / 触摸的入口：与守护进程的输入注入共用同一个 AA 会话入口
    /// （AA 会话建立时登记它的输入通道，结束时撤下）。
    pub input: Arc<Mutex<Option<StdSender<InputEvent>>>>,
    /// 请手机补发关键帧的入口：同样登记 AA 会话的控制通道。转发泵等不到关键帧
    /// 时用；守护进程的输入注入（`keyframe` 指令）也走这里。
    pub control: Arc<Mutex<Option<StdSender<SessionControl>>>>,
    /// 主屏画面最近一次的编码配置（没有车机会话时也留着）。
    video_config: Mutex<Option<VideoEvent>>,
    /// 仪表显示屏画面最近一次的编码配置（同上）。
    cluster_config: Mutex<Option<Vec<u8>>>,
}

/// 一次车机会话的接收端。
pub struct CarFeed {
    pub video: Receiver<VideoEvent>,
    /// 仪表显示屏的画面；车机没有这块屏时没有转发泵读它。
    pub cluster: Receiver<VideoEvent>,
    pub audio: Receiver<AudioEvent>,
    pub letters: Receiver<Letter>,
    /// 交给转发泵的输入出口（车机按键与触摸）。
    pub input_tx: StdSender<InputEvent>,
    /// 与 `input_tx` 配对：收到的车机输入经 [`ForwardHub::send_input`] 送到 AA 会话。
    pub input_rx: StdReceiver<InputEvent>,
}

impl ForwardHub {
    /// 登记车机输入的入口（AA 会话的输入通道；`None` = 没有会话在收）。
    pub fn set_input(&self, sender: Option<StdSender<InputEvent>>) {
        *lock(&self.input) = sender;
    }

    /// 登记 AA 会话的控制入口（`None` = 没有会话在收）。
    pub fn set_control(&self, sender: Option<StdSender<SessionControl>>) {
        *lock(&self.control) = sender;
    }

    /// 为一次车机会话建一组新通道并登记发送端；此前登记的发送端被替换。
    ///
    /// 手机的画面流已经开始过时，先往新通道里补发留存的编码配置——新的转发泵
    /// 要先拿到它才收得了后面的帧。
    pub fn open(&self) -> CarFeed {
        let (video_tx, video) = channel(FORWARD_CAPACITY);
        {
            let stored = lock(&self.video_config);
            if let Some(config) = stored.as_ref() { let _ = video_tx.try_send(config.clone()); }
            *lock(&self.video) = Some(video_tx);
        }
        let (cluster_tx, cluster) = channel(FORWARD_CAPACITY);
        if let Some(sps_pps) = lock(&self.cluster_config).clone() {
            let _ = cluster_tx.try_send(VideoEvent::Config(sps_pps));
        }
        let (audio_tx, audio) = channel(FORWARD_CAPACITY);
        let (letters_tx, letters) = channel(FORWARD_CAPACITY);
        *lock(&self.cluster) = Some(cluster_tx);
        *lock(&self.audio) = Some(audio_tx);
        *lock(&self.letters) = Some(letters_tx);
        let (input_tx, input_rx) = std::sync::mpsc::channel();
        CarFeed { video, cluster, audio, letters, input_tx, input_rx }
    }

    /// 车机会话结束后撤下登记（此后 AA 侧事件不再堆积在无人读取的通道里）。
    pub fn close(&self) {
        *lock(&self.video) = None;
        *lock(&self.cluster) = None;
        *lock(&self.audio) = None;
        *lock(&self.letters) = None;
    }

    /// 清除上一手机会话的编码配置，避免把旧画布用于新会话。
    pub fn clear_video_configs(&self) {
        *lock(&self.video_config) = None;
        *lock(&self.cluster_config) = None;
    }

    /// 从当前车机接受日夜状态，并在变化时通知已连接的手机。
    pub fn set_night_mode(&self, night: bool) {
        let mut current = lock(&self.night_mode);
        if *current != night {
            *current = night;
            if let Some(tx) = lock(&self.control).as_ref() {
                let _ = tx.send(SessionControl::NightMode(night));
            }
        }
    }

    /// 登记 AA 控制通道时，同步同一时刻的初始日夜状态。
    pub fn start_phone_control(&self, tx: StdSender<SessionControl>) -> bool {
        let current = lock(&self.night_mode);
        self.set_control(Some(tx));
        *current
    }

    /// 转发一帧主屏画面或它的编码配置；返回是否有车机会话收下了它。
    ///
    /// 编码配置同时留一份在桥里，留给之后建立的车机会话（没有车机会话时也留）。
    pub fn send_video(&self, event: VideoEvent) -> bool {
        if matches!(event, VideoEvent::Config(_) | VideoEvent::MainConfig { .. }) {
            let mut stored = lock(&self.video_config);
            *stored = Some(event.clone());
            return send(&self.video, event);
        }
        send(&self.video, event)
    }

    /// 转发一帧仪表显示屏画面或它的编码配置；返回是否有车机会话收下了它。
    /// 编码配置同样留一份在桥里，留给之后建立的车机会话。
    pub fn send_cluster(&self, event: VideoEvent) -> bool {
        if let VideoEvent::Config(sps_pps) = &event {
            *lock(&self.cluster_config) = Some(sps_pps.clone());
        }
        send(&self.cluster, event)
    }

    /// 请手机补发一个主屏关键帧；返回是否有 AA 会话收下了请求。
    pub fn request_video_keyframe(&self) -> bool {
        self.request_keyframe(MAIN_VIDEO_CHANNEL)
    }

    /// 请当前的 AA 会话结束并立即重建（向手机声明的仪表屏要变时用，见
    /// [`crate::cluster`]）；返回请求是否送达。
    pub fn request_reconfigure(&self) -> bool {
        lock(&self.control).as_ref().is_some_and(|tx| tx.send(SessionControl::Reconfigure).is_ok())
    }

    /// 请 AA 会话把当前的导航路线重新发一遍完整的（车机在导航进行中接入时用——
    /// 平时的导航信件是增量的）。返回请求是否送达；没有进行中的导航时不会有信件。
    pub fn request_navigation_resend(&self) -> bool {
        lock(&self.control).as_ref().is_some_and(|tx| tx.send(SessionControl::ResendNavigation).is_ok())
    }

    /// 请手机补发一个仪表显示屏的关键帧；返回是否有 AA 会话收下了请求。
    pub fn request_cluster_keyframe(&self) -> bool {
        self.request_keyframe(CLUSTER_VIDEO_CHANNEL)
    }

    fn request_keyframe(&self, channel: u8) -> bool {
        lock(&self.control).as_ref().is_some_and(|tx| {
            tx.send(SessionControl::VideoKeyframe { channel }).is_ok()
        })
    }

    /// 转发一段音频（媒体音乐或导航播报）。
    pub fn send_audio(&self, event: AudioEvent) -> bool {
        send(&self.audio, event)
    }

    /// 转发一封导航信件。
    pub fn send_letter(&self, letter: Letter) -> bool {
        send(&self.letters, letter)
    }

    /// 把车机按键 / 触摸送进 AA 会话的输入入口；返回 AA 会话是否还在收。
    pub fn send_input(&self, event: InputEvent) -> bool {
        lock(&self.input).as_ref().is_some_and(|tx| tx.send(event).is_ok())
    }
}

fn lock<T>(slot: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    // 排空线程不该因为另一线程的恐慌而全部停摆：锁中毒时照常使用里面的值
    slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn send<T>(slot: &Slot<T>, event: T) -> bool {
    lock(slot).as_ref().is_some_and(|tx| tx.try_send(event).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aahost::video_pipeline::VideoEvent;

    fn frame() -> VideoEvent {
        VideoEvent::Frame { pts_us: 1, data: vec![0, 0, 0, 1, 0x65], is_keyframe: true }
    }

    /// 没有车机会话：事件被丢弃；建会话后送达；换会话后旧通道关闭、新通道接管。
    #[test]
    fn routes_events_to_the_current_car_session() {
        let hub = ForwardHub::default();
        assert!(!hub.send_video(frame()), "没有车机会话时不转发");

        let mut first = hub.open();
        assert!(hub.send_video(frame()));
        assert!(matches!(first.video.try_recv(), Ok(VideoEvent::Frame { .. })));

        let mut second = hub.open();
        assert!(hub.send_video(frame()));
        assert!(second.video.try_recv().is_ok(), "新会话收到事件");
        assert!(first.video.try_recv().is_err(), "旧会话不再收到事件");

        hub.close();
        assert!(!hub.send_video(frame()), "车机会话结束后不再转发");
    }

    /// 车机跟不上时通道会满：满了就丢弃，发送端不阻塞。
    #[test]
    fn drops_instead_of_blocking_when_the_car_falls_behind() {
        let hub = ForwardHub::default();
        let _feed = hub.open();
        let mut sent = 0;
        for i in 0..(FORWARD_CAPACITY * 2) {
            if hub.send_video(VideoEvent::Frame { pts_us: i as u64, data: Vec::new(), is_keyframe: false }) {
                sent += 1;
            }
        }
        assert_eq!(sent, FORWARD_CAPACITY, "只有通道容量那么多的帧被收下");
    }

    fn config(suffix: u8) -> VideoEvent {
        VideoEvent::Config(vec![0, 0, 0, 1, 0x67, 0x42, suffix])
    }

    /// 没有车机会话时编码配置也留在桥里；之后建立的车机会话最先收到它，
    /// 当时被丢弃的帧不会补发。
    #[test]
    fn config_seen_without_a_car_session_is_replayed_to_the_next_one() {
        let hub = ForwardHub::default();
        assert!(!hub.send_video(config(1)), "没有车机会话：不转发");
        assert!(!hub.send_video(frame()), "没有车机会话：帧丢弃");

        let mut feed = hub.open();
        assert!(
            matches!(feed.video.try_recv(), Ok(VideoEvent::Config(ref c)) if c == &[0, 0, 0, 1, 0x67, 0x42, 1]),
            "新的车机会话应先收到留存的编码配置"
        );
        assert!(feed.video.try_recv().is_err(), "丢弃的帧不补发");
    }

    /// 手机的画面流还没开始（没有编码配置）时建立车机会话：不补发任何东西。
    #[test]
    fn nothing_is_replayed_before_the_phone_stream_started() {
        let hub = ForwardHub::default();
        let mut feed = hub.open();
        assert!(feed.video.try_recv().is_err());
    }

    /// 编码配置以最近一次为准：有车机会话时照常转发，同时留档给之后的车机会话。
    #[test]
    fn newest_config_is_kept() {
        let hub = ForwardHub::default();
        let mut first = hub.open();
        assert!(hub.send_video(config(1)));
        assert!(hub.send_video(config(2)));
        assert!(
            matches!(first.video.try_recv(), Ok(VideoEvent::Config(ref c)) if c == &[0, 0, 0, 1, 0x67, 0x42, 1]),
            "有车机会话时照常转发"
        );
        hub.close();

        let mut second = hub.open();
        assert!(
            matches!(second.video.try_recv(), Ok(VideoEvent::Config(ref c)) if c == &[0, 0, 0, 1, 0x67, 0x42, 2]),
            "应以最近一次的编码配置补发"
        );
    }

    /// 仪表显示屏的画面与主屏各走各的通道：留存与补发编码配置、关键帧请求的
    /// 通道都分开。
    #[test]
    fn cluster_picture_has_its_own_slot_config_and_keyframe_channel() {
        let hub = ForwardHub::default();
        assert!(!hub.send_cluster(config(1)), "没有车机会话：不转发");
        assert!(!hub.send_video(config(2)), "主屏的配置不串到仪表屏");

        let mut feed = hub.open();
        // 新的车机会话先收到仪表屏留存的编码配置，后面才是主屏的
        assert!(
            matches!(feed.cluster.try_recv(), Ok(VideoEvent::Config(ref c)) if c == &[0, 0, 0, 1, 0x67, 0x42, 1])
        );
        assert!(
            matches!(feed.video.try_recv(), Ok(VideoEvent::Config(ref c)) if c == &[0, 0, 0, 1, 0x67, 0x42, 2])
        );

        let (tx, rx) = std::sync::mpsc::channel();
        hub.set_control(Some(tx));
        assert!(hub.request_cluster_keyframe());
        assert!(hub.request_video_keyframe());
        assert_eq!(rx.try_recv().unwrap(), SessionControl::VideoKeyframe { channel: CLUSTER_VIDEO_CHANNEL });
        assert_eq!(rx.try_recv().unwrap(), SessionControl::VideoKeyframe { channel: MAIN_VIDEO_CHANNEL });
    }

    /// 请手机补发关键帧：经登记的 AA 会话控制入口发出（主屏通道）；
    /// 没有会话时请求送不出去。
    #[test]
    fn keyframe_requests_go_to_the_registered_aa_session() {
        let hub = ForwardHub::default();
        assert!(!hub.request_video_keyframe(), "没有 AA 会话");

        let (tx, rx) = std::sync::mpsc::channel();
        hub.set_control(Some(tx));
        assert!(hub.request_video_keyframe());
        assert_eq!(rx.try_recv().unwrap(), SessionControl::VideoKeyframe { channel: MAIN_VIDEO_CHANNEL });

        hub.set_control(None);
        assert!(!hub.request_video_keyframe(), "会话结束后撤下入口");
    }

    /// 车机输入经登记的入口进入 AA 会话；入口撤下后送不进去。
    #[test]
    fn car_input_reaches_the_registered_aa_input() {
        let hub = ForwardHub::default();
        let (tx, rx) = std::sync::mpsc::channel();
        hub.set_input(Some(tx));
        assert!(hub.send_input(InputEvent::Touch { down: true, x: 1, y: 2 }));
        assert_eq!(rx.try_recv().unwrap(), InputEvent::Touch { down: true, x: 1, y: 2 });

        hub.set_input(None);
        assert!(!hub.send_input(InputEvent::Touch { down: false, x: 1, y: 2 }));
    }
}
