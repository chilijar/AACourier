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
//! 仪表显示屏的画面暂不经本桥转发：CarPlay 侧的第二路屏幕（altScreen）需要
//! 车机支持，尚未接入。

use std::sync::mpsc::{Receiver as StdReceiver, Sender as StdSender};
use std::sync::{Arc, Mutex};

use aahost::audio_pipeline::AudioEvent;
use aahost::input::InputEvent;
use aahost::video_pipeline::VideoEvent;
use rgi::Letter;
use tokio::sync::mpsc::{Receiver, Sender, channel};

/// 每路转发通道的容量。AA 侧的出口线程不等待车机：通道满了就丢弃这个事件
/// （车机跟不上时宁可画面跳一下、声音断一下，也不让数据在内存里堆积）。
const FORWARD_CAPACITY: usize = 64;

/// 一路事件的登记处：当前车机会话的发送端（没有会话时为空）。
type Slot<T> = Mutex<Option<Sender<T>>>;

/// AA 侧出口与车机会话之间的桥。
#[derive(Debug, Default)]
pub struct ForwardHub {
    video: Slot<VideoEvent>,
    audio: Slot<AudioEvent>,
    letters: Slot<Letter>,
    /// 车机按键 / 触摸的入口：与守护进程的输入注入共用同一个 AA 会话入口
    /// （AA 会话建立时登记它的输入通道，结束时撤下）。
    pub input: Arc<Mutex<Option<StdSender<InputEvent>>>>,
}

/// 一次车机会话的接收端。
pub struct CarFeed {
    pub video: Receiver<VideoEvent>,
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

    /// 为一次车机会话建一组新通道并登记发送端；此前登记的发送端被替换。
    pub fn open(&self) -> CarFeed {
        let (video_tx, video) = channel(FORWARD_CAPACITY);
        let (audio_tx, audio) = channel(FORWARD_CAPACITY);
        let (letters_tx, letters) = channel(FORWARD_CAPACITY);
        *lock(&self.video) = Some(video_tx);
        *lock(&self.audio) = Some(audio_tx);
        *lock(&self.letters) = Some(letters_tx);
        let (input_tx, input_rx) = std::sync::mpsc::channel();
        CarFeed { video, audio, letters, input_tx, input_rx }
    }

    /// 车机会话结束后撤下登记（此后 AA 侧事件不再堆积在无人读取的通道里）。
    pub fn close(&self) {
        *lock(&self.video) = None;
        *lock(&self.audio) = None;
        *lock(&self.letters) = None;
    }

    /// 转发一帧主屏画面；返回是否有车机会话收下了它。
    pub fn send_video(&self, event: VideoEvent) -> bool {
        send(&self.video, event)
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
