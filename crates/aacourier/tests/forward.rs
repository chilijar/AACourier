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
        cluster: None,
    });

    // 转发泵跑起来并完成 iAP2 握手后，车机才会订阅导航信件
    let subscribed = wait_until(Duration::from_secs(30), || car.tunnel_report().subscribed).await;
    assert!(subscribed, "车机应在 30s 内完成握手并订阅：{:?}", car.tunnel_report());

    // 实车在 0x5200 后重复请求显示 UI；只回 RTSP 200 不会告诉车机当前主屏归属。
    for _ in 0..2 {
        let previous = car.report().controller_screen_updates;
        car.input_injector().request_ui();
        assert!(wait_until(Duration::from_secs(2), || {
            car.report().controller_screen_updates > previous
        }).await, "每次 requestUI 均应收到主屏属于手机的 modesChanged");
    }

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

    // BMW 会单独停订导航（0x5203）。之后仍须能在同一屏幕流响应 requestUI 和输入。
    let mut end = rgi::Letter::default();
    end.route.state = Some(rgi::types::RouteGuidanceState::NoRouteSet);
    assert!(hub.send_letter(end));
    assert!(wait_until(Duration::from_secs(3), || car.tunnel_report().unsubscribed).await);
    let updates = car.report().controller_screen_updates;
    car.input_injector().request_ui();
    assert!(wait_until(Duration::from_secs(2), || car.report().controller_screen_updates > updates).await);
    assert!(input_rx.try_recv().is_err(), "无目标的 requestUI 不应注入按键");
    for (url, keycode) in [("nowplaying:", 65537), ("maps:", 65538), ("mobilephone:", 65540)] {
        car.input_injector().request_ui_url(url);
        for down in [true, false] {
            let mut event = None;
            assert!(wait_until(Duration::from_secs(2), || {
                event = input_rx.try_recv().ok();
                event.is_some()
            }).await);
            assert_eq!(event, Some(InputEvent::Key { keycode, down }), "{url}");
        }
    }
    use catplay_carplay::msg::SiriAction;
    let input = car.input_injector();
    input.request_siri(SiriAction::Prewarm);
    for (action, down) in [(SiriAction::ButtonDown, true), (SiriAction::ButtonUp, false)] {
        input.request_siri(action);
        let mut event = None;
        assert!(wait_until(Duration::from_secs(2), || {
            event = input_rx.try_recv().ok();
            event.is_some()
        }).await);
        assert_eq!(event, Some(InputEvent::Key { keycode: 84, down }));
    }
    let before = car.tunnel_report().letters.len();
    assert!(hub.send_letter(rgi::fixed_letter()));
    car.input_injector().send_touch(10, 20);
    assert!(wait_until(Duration::from_secs(2), || input_rx.try_recv().is_ok()).await);
    assert_eq!(car.report().screen_opened, report.screen_opened);
    assert_eq!(car.tunnel_report().letters.len(), before);

    link.stop();
    car.shutdown().await;
}

/// 手机先建链、车机后接入：车机会话接上的是一条已经在进行的画面流，手机的编码
/// 配置和起始关键帧都发过了。桥把留存的编码配置补发给新的转发泵（车机先收到
/// 配置）；转发泵等不到关键帧时请手机补发——这里由测试代收请求，并像真手机
/// 那样重发编码配置与关键帧（AA 17.8 实测：Stop → Start → 配置 → 关键帧）。
/// 关键帧到达之前，车机收不到任何画面。
#[tokio::test]
async fn car_joining_a_running_phone_stream_gets_a_picture() {
    use aahost::session::SessionControl;
    use aahost::video_pipeline::VideoEvent;

    let hub = std::sync::Arc::new(ForwardHub::default());
    // AA 会话的两个入口：输入用通道代收；控制入口用来代收"请手机补发关键帧"
    let (input_tx, _input_rx) = mpsc::channel::<InputEvent>();
    hub.set_input(Some(input_tx));
    let (control_tx, control_rx) = mpsc::channel::<SessionControl>();
    hub.set_control(Some(control_tx));

    // 手机先建链：画面流从头开始发（此时没有车机会话，事件只留存、不转发）
    let video_msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    let events: Vec<VideoEvent> =
        video_msgs.iter().filter_map(|(mid, body)| video_event(2, *mid, body)).collect();
    assert!(matches!(events[0], VideoEvent::Config(_)), "素材以编码配置开头");
    let keyframe = events
        .iter()
        .find(|e| matches!(e, VideoEvent::Frame { is_keyframe: true, .. }))
        .cloned()
        .expect("素材含关键帧");
    let delta = events
        .iter()
        .find(|e| matches!(e, VideoEvent::Frame { is_keyframe: false, .. }))
        .cloned()
        .expect("素材含普通帧");
    for ev in &events {
        assert!(!hub.send_video(ev.clone()), "没有车机会话：不转发");
    }

    // 车机后接入
    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let mut link = CarLink::spawn(CarLinkConfig {
        target: CarTarget::Address(car.addr()),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: Some(std::sync::Arc::clone(&hub)),
        cluster: None,
    });

    // 车机会话一开始转发，先请手机会话把导航路线完整地重发一遍（车机可能在导航
    // 进行中才接入）；随后转发泵拿到补发的编码配置，发现自己在等关键帧 → 请手机补发
    let mut requests = Vec::new();
    let asked = wait_until(Duration::from_secs(30), || {
        while let Ok(cmd) = control_rx.try_recv() {
            requests.push(cmd);
        }
        requests.iter().any(|c| matches!(c, SessionControl::VideoKeyframe { channel: 2 }))
    })
    .await;
    assert!(asked, "转发泵应请手机补发关键帧");
    assert!(requests.contains(&SessionControl::ResendNavigation), "{requests:?}");
    assert!(
        requests
            .iter()
            .all(|c| matches!(c, SessionControl::VideoKeyframe { channel: 2 } | SessionControl::ResendNavigation)),
        "{requests:?}"
    );

    // 留存的编码配置已到车机；关键帧到达前车机没有画面
    wait_until(Duration::from_secs(5), || car.report().screen.config_wh.is_some()).await;
    assert_eq!(car.report().screen.config_wh, Some((800, 480)), "车机应先收到留存的编码配置");
    assert!(hub.send_video(delta.clone()), "车机会话已在");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(car.report().screen.frames, 0, "没有关键帧时普通帧不转发");

    // 手机的回应：重新发编码配置与关键帧
    assert!(hub.send_video(events[0].clone()));
    assert!(hub.send_video(keyframe.clone()));
    let drawn = wait_until(Duration::from_secs(10), || car.report().screen.frames > 0).await;
    assert!(drawn, "车机应收到关键帧：{:?}", car.report().screen);
    assert_eq!(car.report().screen.frames, 1, "只转发了一个关键帧");
    assert_eq!(car.report().screen.keyframes, 1);

    link.stop();
    car.shutdown().await;
}

/// 车机声明了仪表显示屏（第二路屏幕）：仪表画面经车机会话送到这块屏，主屏画面
/// 照旧走主屏，两路各收各的。
#[tokio::test]
async fn car_with_a_cluster_display_receives_the_cluster_picture() {
    use airplay::labcar::LabAltDisplay;

    let hub = std::sync::Arc::new(ForwardHub::default());
    let (input_tx, input_rx) = mpsc::channel::<InputEvent>();
    hub.set_input(Some(input_tx));
    let (control_tx, _control_rx) = mpsc::channel::<aahost::session::SessionControl>();
    hub.set_control(Some(control_tx));

    let mut car = LabCar::spawn_full_with_alt(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
        LabAltDisplay::default(),
    )
    .expect("labcar");
    let mut link = CarLink::spawn(CarLinkConfig {
        target: CarTarget::Address(car.addr()),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: Some(std::sync::Arc::clone(&hub)),
        cluster: None,
    });
    let opened = wait_until(Duration::from_secs(30), || {
        let report = car.report();
        report.alt_screen_opened == 1 && report.screen_opened == 1
    })
    .await;
    assert!(opened, "车机应打开主屏与仪表屏两路屏幕流：{:?}", car.report());

    // 车机先接入、手机后连上：两路画面流都从头开始发
    let video_msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    for (mid, body) in &video_msgs {
        if let Some(ev) = video_event(2, *mid, body) {
            assert!(hub.send_video(ev.clone()), "主屏画面应被收下");
            assert!(hub.send_cluster(ev), "仪表画面应被收下");
        }
    }

    let drawn = wait_until(Duration::from_secs(10), || {
        let report = car.report();
        report.screen.frames > 0 && report.alt_screen.frames > 0
    })
    .await;
    assert!(drawn, "两路屏幕流都应收到画面：{:?}", car.report());
    let report = car.report();
    assert_eq!(report.alt_screen_uuid.as_deref(), Some("labcar-cluster"), "stream 111 应指向仪表屏");
    assert_eq!(report.alt_screen.config_wh, Some((800, 480)));
    assert!(report.alt_screen.keyframes >= 1, "以关键帧开头：{:?}", report.alt_screen);
    assert_eq!(report.alt_screen.annexb_errors, 0, "{:?}", report.alt_screen);
    assert_eq!(report.screen.frames, report.alt_screen.frames, "两路收到同样的画面");

    let injector = car.input_injector();
    // Wrong UUID and unknown direction must not produce any input before the two valid taps.
    injector.change_map_zoom_level("not-the-cluster", 0);
    injector.change_map_zoom_level("labcar-cluster", 2);
    for (direction, keycode) in [(0, 168), (1, 169)] {
        injector.change_map_zoom_level("labcar-cluster", direction);
        let mut events = Vec::new();
        assert!(wait_until(Duration::from_secs(2), || {
            events.extend(input_rx.try_iter());
            events.len() >= 2
        }).await);
        assert_eq!(events, [
            InputEvent::ClusterKey { keycode, down: true },
            InputEvent::ClusterKey { keycode, down: false },
        ]);
    }

    link.stop();
    car.shutdown().await;
}

/// 车机没有仪表显示屏：仪表画面丢弃，主屏照常，不报错。
#[tokio::test]
async fn car_without_a_cluster_display_ignores_the_cluster_picture() {
    let hub = std::sync::Arc::new(ForwardHub::default());
    let (input_tx, _input_rx) = mpsc::channel::<InputEvent>();
    hub.set_input(Some(input_tx));

    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let mut link = CarLink::spawn(CarLinkConfig {
        target: CarTarget::Address(car.addr()),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: Some(std::sync::Arc::clone(&hub)),
        cluster: None,
    });
    let opened =
        wait_until(Duration::from_secs(30), || car.report().screen_opened == 1).await;
    assert!(opened, "车机应打开主屏的屏幕流：{:?}", car.report());

    let video_msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    for (mid, body) in &video_msgs {
        if let Some(ev) = video_event(2, *mid, body) {
            let _ = hub.send_video(ev.clone());
            // 仪表画面：通道开了但没有转发泵读它，收不下多少也无妨
            let _ = hub.send_cluster(ev);
        }
    }

    let drawn =
        wait_until(Duration::from_secs(10), || car.report().screen.frames > 0).await;
    assert!(drawn, "主屏应收到画面：{:?}", car.report());
    let report = car.report();
    assert_eq!(report.alt_screen_opened, 0, "车机没有仪表屏，不应建立第二路屏幕流");
    assert_eq!(report.alt_screen.frames, 0);

    link.stop();
    car.shutdown().await;
}

/// 手机先连上（没声明仪表屏），车机后接入并报告有一块 1440x540 的仪表屏：车机连线
/// 先请手机会话重建，重建完成之前不向车机转发；手机会话按车机的仪表屏
/// （1440x540 → 1280x720）重建之后才开始转发，仪表画面按 1280x720 送去。
#[tokio::test]
async fn car_reporting_a_cluster_display_rebuilds_the_phone_session_first() {
    use aahost::session::{ClusterResolution, SessionControl};
    use airplay::labcar::LabAltDisplay;
    use aacourier::cluster::{ClusterPlan, Displays};

    let hub = std::sync::Arc::new(ForwardHub::default());
    let plan = std::sync::Arc::new(ClusterPlan::new(false));
    // 手机会话已经建立，没有声明仪表屏
    assert!(plan.phone_session_started(Displays::default()));
    let (input_tx, _input_rx) = mpsc::channel::<InputEvent>();
    hub.set_input(Some(input_tx));
    let (control_tx, control_rx) = mpsc::channel::<SessionControl>();
    hub.set_control(Some(control_tx));

    let mut car = LabCar::spawn_full_with_alt(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        airplay::labcar::CarIdentity { right_hand_drive: true, night_mode: true, ..Default::default() },
        CarTunnelMode::Live,
        LabAltDisplay { uuid: "labcar-cluster".into(), width: 1440, height: 540 },
    )
    .expect("labcar");
    let mut link = CarLink::spawn(CarLinkConfig {
        target: CarTarget::Address(car.addr()),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: Some(std::sync::Arc::clone(&hub)),
        cluster: Some(std::sync::Arc::clone(&plan)),
    });

    // 车机会话建立后：请手机会话重建
    let asked = wait_until(Duration::from_secs(10), || {
        let mut asked = false;
        while let Ok(cmd) = control_rx.try_recv() {
            asked |= cmd == SessionControl::Reconfigure;
        }
        asked
    })
    .await;
    assert!(asked, "车机有仪表屏而手机会话没声明：应请手机会话重建");

    // 重建完成之前不向车机转发
    std::thread::sleep(Duration::from_millis(400));
    let report = car.report();
    assert_eq!(report.screen_opened, 0, "手机会话重建完成之前不建屏幕流");
    assert_eq!(report.alt_screen_opened, 0);

    // 手机会话按车机的仪表屏重建：1440x540 的仪表屏用 1280x720 这一档
    assert!(plan.wanted().right_hand_drive);
    plan.phone_session_ended();
    assert!(plan.phone_session_started(Displays { cluster: Some(ClusterResolution::W1280H720), ..plan.wanted() }));
    let opened = wait_until(Duration::from_secs(10), || {
        let report = car.report();
        report.screen_opened == 1 && report.alt_screen_opened == 1
    })
    .await;
    assert!(opened, "手机会话重建后应开始转发：{:?}", car.report());

    let (control_tx, control_rx) = mpsc::channel::<SessionControl>();
    assert!(hub.start_phone_control(control_tx), "night initial value from /info");
    car.input_injector().set_night_mode(false);
    let mut received = None;
    assert!(wait_until(Duration::from_secs(2), || {
        received = control_rx.try_recv().ok();
        received.is_some()
    }).await);
    assert_eq!(received, Some(SessionControl::NightMode(false)));
    assert!(plan.is_matched(), "day/night must not change the AA layout");

    let video_msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    for (mid, body) in &video_msgs {
        if let Some(ev) = video_event(2, *mid, body) {
            assert!(hub.send_video(ev.clone()));
            assert!(hub.send_cluster(ev.clone()));
        }
    }
    let drawn = wait_until(Duration::from_secs(10), || {
        let report = car.report();
        report.screen.frames > 0 && report.alt_screen.frames > 0
    })
    .await;
    assert!(drawn, "两路屏幕流都应收到画面：{:?}", car.report());
    assert_eq!(car.report().alt_screen.config_wh, Some((1280, 720)), "仪表画面按挑中的分辨率送去");

    link.stop();
    car.shutdown().await;
}
