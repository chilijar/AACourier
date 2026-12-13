//! 转发全链（实验室）：AA 侧的四路事件经转发桥 → 车机会话上的转发泵 →
//! 实验室车机（catplay rx 全真实现）。守护进程启用 `--car-forward` 后走的就是
//! 这条路；车机侧代码没有改动。
//!
//! - 主屏画面：真机回放素材 → 车机屏幕流收到帧，配置 800x480；
//! - 导航信件：一封固定信件 → 车机侧 iAP2 隧道收到并记录；
//! - 音频：真机回放素材（导航播报 + 媒体音乐）→ 车机侧两路音频流收到样本；
//! - 反向输入：车机的触摸报文 → 解码成输入事件，经桥到达 AA 会话的输入入口。

use std::sync::mpsc;
use std::time::Duration;

use aacourier::carlink::{CarLink, CarLinkConfig, CarTarget};
use aacourier::forward::ForwardHub;
use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::CarTunnelMode;
use aahost::audio_pipeline::on_av_message as audio_event;
use aahost::input::InputEvent;
use aahost::nav_pipeline::load_replay;
use aahost::video_pipeline::on_av_message as video_event;
use catplay_hap::HomekitStorageFile;
use catplay_util::AsyncShutdown;

/// 轮询直到条件满足或超时（车机侧任务跑在测试的运行时上，须让出）。
async fn wait_until(timeout: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    while !ready() {
        if start.elapsed() >= timeout {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    true
}

#[tokio::test]
async fn aa_events_reach_the_lab_car() {
    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let hub = std::sync::Arc::new(ForwardHub::default());
    // AA 会话的输入入口：这里用一个通道代收
    let (input_tx, input_rx) = mpsc::channel::<InputEvent>();
    hub.set_input(Some(input_tx));

    let mut link = CarLink::spawn(CarLinkConfig {
        target: CarTarget::Address(car.addr()),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: Some(std::sync::Arc::clone(&hub)),
    });

    // 转发泵跑起来并完成 iAP2 握手后，车机才会订阅导航信件
    let subscribed = wait_until(Duration::from_secs(30), || car.tunnel_report().subscribed).await;
    assert!(subscribed, "车机应在 30s 内完成握手并订阅：{:?}", car.tunnel_report());

    // ① 主屏画面（真机回放素材）
    let video_msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    let frames = video_msgs
        .iter()
        .filter_map(|(mid, body)| video_event(2, *mid, body))
        .filter(|ev| hub.send_video(ev.clone()) || matches!(ev, aahost::video_pipeline::VideoEvent::Frame { .. }))
        .count();
    assert!(frames >= 8, "视频素材应含多帧: {frames}");

    // ② 音频（真机回放素材：前 6 条导航播报，其余媒体音乐）
    let audio_msgs = load_replay(include_bytes!("../../aahost/fixtures/audio-replay.bin"));
    for (index, (mid, body)) in audio_msgs.iter().enumerate() {
        if let Some(ev) = audio_event(if index < 6 { 4 } else { 5 }, *mid, body) {
            let _ = hub.send_audio(ev);
        }
    }

    // ③ 导航信件
    assert!(hub.send_letter(rgi::letter::fixed_letter()), "车机会话在，信件应被收下");

    // ④ 车机输入：触摸报文 → AA 侧输入入口
    car.input_injector().send_touch(100, 200);
    // 不能在测试线程上阻塞等待：车机的任务跑在同一个运行时上，会一起卡住
    let mut touches = Vec::new();
    let arrived = wait_until(Duration::from_secs(10), || {
        while let Ok(event) = input_rx.try_recv() {
            touches.push(event);
        }
        touches.len() >= 2
    })
    .await;
    assert!(arrived, "车机触摸（按下与抬起）应到达 AA 侧输入入口: {touches:?}");
    assert_eq!(
        touches,
        vec![
            InputEvent::Touch { down: true, x: 100, y: 200 },
            InputEvent::Touch { down: false, x: 100, y: 200 }
        ],
        "按下与抬起两报文"
    );

    // 车机侧对账（在途帧给一点时间）
    wait_until(Duration::from_secs(5), || {
        let report = car.report();
        report.screen.frames > 0 && report.audio.samples > 0
    })
    .await;
    let report = car.report();
    assert!(report.screen_opened >= 1, "车机应已打开屏幕流: {report:?}");
    assert!(report.screen.frames > 0, "车机屏幕流应收到帧: {:?}", report.screen);
    assert_eq!(report.screen.config_wh, Some((800, 480)), "配置宽高: {:?}", report.screen);
    assert!(report.audio.samples > 0, "车机音频流应收到样本: {:?}", report.audio);
    let tunnel = car.tunnel_report();
    assert!(!tunnel.letters.is_empty(), "车机应收到导航信件: {tunnel:?}");

    link.stop();
    car.shutdown().await;
}
