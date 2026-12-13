//! 合并泵端到端回放（Phase 2 真车形态）：真机 ch6 信件流 + ch2 视频流
//! **同一 AirPlay 会话**经 [`airplay::tunnel::run_full`] 投递——iAP2 隧道
//! （信件 → HUD）与屏幕流（视频 → 中控屏）共享一条命令通道，`pop_command`
//! 由隧道泵独占。
//!
//! 数据源均为 2026-12-04 真机 fixture（零模拟器依赖，CI 可跑）。

use std::time::Duration;

use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::{self, CarTunnelMode};
use airplay::video::VideoRelayConfig;
use aahost::nav_pipeline::load_replay;
use aahost::video_pipeline::{on_av_message, VideoEvent};
use catplay_hap::HomekitStorageFile;

const TIMEOUT: Duration = Duration::from_secs(8);

/// 信件 + 视频同一会话：双流互不干扰，车侧双通道（iAP2 Live 校验 + 屏幕流
/// 观测）全部命中——真车交付形态的最小实验室复刻。
#[tokio::test]
async fn letters_and_video_one_session() {
    let car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let addr = car.addr();

    // ① 双源：nav fixture → 信件；video fixture → 视频事件
    let nav_msgs = load_replay(include_bytes!("../../aahost/fixtures/nav-replay.bin"));
    let mut nav = aahost::nav_pipeline::NavPipeline::new();
    let mut letters = Vec::new();
    for (mid, body) in &nav_msgs {
        if let Some(l) = nav.on_message(*mid, body) {
            if !l.maneuvers.is_empty() || l.route.state.is_some() {
                letters.push(l);
            }
        }
    }
    assert!(letters.len() >= 3, "信件数: {}", letters.len());

    let video_msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    let video_events: Vec<VideoEvent> = video_msgs
        .iter()
        .filter_map(|(mid, body)| on_av_message(2, *mid, body))
        .collect();
    let total_frames = video_events
        .iter()
        .filter(|e| matches!(e, VideoEvent::Frame { .. }))
        .count();
    assert!(total_frames >= 12, "视频帧数: {total_frames}");

    // ② 双流喂入 run_full（源尽即收尾——泵的 ④ 路径）
    let session = airplay::client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");
    let (ltx, lrx) = tokio::sync::mpsc::channel::<rgi::Letter>(16);
    let (vtx, vrx) = tokio::sync::mpsc::channel::<VideoEvent>(16);
    let feeder = tokio::spawn(async move {
        for l in letters {
            if ltx.send(l).await.is_err() {
                break;
            }
        }
        for ev in video_events {
            if vtx.send(ev).await.is_err() {
                break;
            }
        }
    });
    let media_report = tunnel::run_full(
        &session,
        lrx,
        Some((vrx, VideoRelayConfig::default())),
        None,
        None,
        TIMEOUT,
        None,
    )
    .await
    .expect("run_full");
    let (tunnel_report, video_report) = (&media_report.tunnel, &media_report.video);
    feeder.await.unwrap();
    drop(session);

    // ③ 手机侧对账：信件全投、视频全 push（双流共存零损耗）
    assert!(video_report.configured, "视频配置: {video_report:?}");
    assert_eq!(video_report.frames_pushed, total_frames, "{video_report:?}");
    assert_eq!(video_report.frames_skipped, 0, "{video_report:?}");
    assert!(tunnel_report.letters_sent > 0, "信件应投出: {tunnel_report:?}");

    // ④ 车侧对账：iAP2 隧道（识别/订阅/信件校验）与屏幕流同时命中
    tokio::time::sleep(Duration::from_millis(500)).await;
    let car_tunnel = car.tunnel_report();
    assert!(car_tunnel.identified, "车机识别: {car_tunnel:?}");
    assert!(car_tunnel.subscribed, "车机订阅: {car_tunnel:?}");
    assert!(!car_tunnel.letters.is_empty(), "信件: {car_tunnel:?}");
    assert!(
        car_tunnel.checks.iter().all(|c| c.ok),
        "信件校验: {:?}",
        car_tunnel.failures()
    );
    assert!(car_tunnel.letters.iter().any(|id| *id == 0x5202));
    assert!(car_tunnel.letters.iter().any(|id| *id == 0x5201));

    let rep = car.report();
    assert!(rep.screen_opened >= 1, "屏幕流: {rep:?}");
    let s = &rep.screen;
    assert_eq!(s.config_wh, Some((800, 480)), "屏幕配置: {s:?}");
    assert_eq!(s.annexb_errors, 0, "屏幕结构: {s:?}");
    assert!(s.frames >= total_frames / 2, "屏幕帧: {s:?}");
    assert!(s.keyframes >= 1, "屏幕关键帧: {s:?}");

    drop(car);
}
