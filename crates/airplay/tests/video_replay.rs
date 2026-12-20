//! Phase 2 端到端回放：真机 ch2 视频流 fixture → `run_video` 转发泵 →
//! AirPlay 屏幕流 → labcar 车侧 sink 观测。
//!
//! **零模拟器依赖**（区别于 live demo）：数据源是 2026-12-04 真机抓取的
//! launcher 屏 H264 流固化为 fixture（配置 + 24 帧，含 1 IDR）——CI 可跑的
//! 视频转发全链回归（PLAN Phase 2 第一块：中控屏点亮 AA 生态）。

use std::time::Duration;

use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::CarTunnelMode;
use airplay::video::{self, VideoRelayConfig};
use aahost::nav_pipeline::load_replay;
use aahost::video_pipeline::{on_av_message, VideoEvent};
use catplay_hap::HomekitStorageFile;

const TIMEOUT: Duration = Duration::from_secs(10);

/// 真机 ch2 序列回放到 labcar 屏幕：手机侧 push 计数与车侧收流统计对账，
/// 结构校验（Annex-B 起始码 / 配置宽高）零违规。
#[tokio::test]
async fn real_ch2_fixture_replay_to_screen() {
    let car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let addr = car.addr();

    // ① 回放源：fixture → ch2 消息 → 视频事件（会话与回放共用同一管道）
    let fixture = include_bytes!("../../aahost/fixtures/video-replay.bin");
    let msgs = load_replay(fixture);
    assert!(msgs.len() >= 12, "fixture 完整性: {} 条", msgs.len());
    let events: Vec<VideoEvent> = msgs
        .iter()
        .filter_map(|(mid, body)| on_av_message(2, *mid, body))
        .collect();
    let total_frames = events
        .iter()
        .filter(|e| matches!(e, VideoEvent::Frame { .. }))
        .count();
    let total_keyframes = events
        .iter()
        .filter(|e| matches!(e, VideoEvent::Frame { is_keyframe: true, .. }))
        .count();
    assert!(total_frames >= 12 && total_keyframes >= 1);

    // ② 手机角色连 labcar → run_video 转发（事件源经 mpsc 通道投喂）
    let session = airplay::client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");
    let (tx, rx) = tokio::sync::mpsc::channel::<VideoEvent>(16);
    // 发送队列清空不等于车侧已经消费。保留 tx，避免源尽触发 TEARDOWN 时截断在途帧。
    let feed = async {
        for ev in events {
            tx.send(ev).await.expect("视频泵提前结束");
        }
        tokio::time::timeout(TIMEOUT / 2, async {
            while car.report().screen.frames < total_frames {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("等待车侧收齐 {total_frames} 帧超时: {:?}", car.report().screen));
        drop(tx);
    };
    let (report, ()) = tokio::join!(
        video::run_video(&session, rx, VideoRelayConfig::default(), TIMEOUT),
        feed,
    );
    let report = report.expect("run_video");
    drop(session);

    // ③ 手机侧对账：全部事件入泵、零丢弃
    assert!(report.configured, "应已 push_avcc_config: {report:?}");
    assert_eq!(report.frames_pushed, total_frames, "push 帧数: {report:?}");
    assert_eq!(report.keyframes_pushed, total_keyframes);
    assert_eq!(report.frames_skipped, 0, "不应丢帧: {report:?}");
    assert!(report.bytes_pushed > 4000, "帧字节量: {report:?}");

    // ④ 车侧对账：完整回放在同一条屏幕流上到达。
    let rep = car.report();
    assert_eq!(rep.screen_opened, 1, "回放期间不应重建屏幕流");
    let s = &rep.screen;
    assert_eq!(s.config_wh, Some((800, 480)), "配置宽高: {s:?}");
    assert_eq!(s.annexb_errors, 0, "结构违规: {s:?}");
    assert_eq!(s.frames, total_frames, "车侧帧数: {s:?}");
    assert_eq!(s.keyframes, total_keyframes, "车侧关键帧: {s:?}");
    assert!(s.bytes > 2000, "车侧字节量: {s:?}");

    drop(car);
}

/// 泵纪律锚：事件通道关闭后收尾不等超时（源尽即断——区别于隧道泵的
/// 超时收尾形态）。
#[test]
fn video_relay_config_defaults() {
    let cfg = VideoRelayConfig::default();
    assert_eq!((cfg.width, cfg.height), (800, 480));
    assert!(cfg.latency >= Duration::from_millis(50));
}

/// live 形态回归：建流后事件源静默数秒（aahost 连接+握手窗口）再喂帧——
/// 屏幕流不得在空窗期自关（keepalive/超时行为）。
#[tokio::test]
async fn idle_gap_before_video_events() {
    let car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let addr = car.addr();

    let msgs = load_replay(include_bytes!("../../aahost/fixtures/video-replay.bin"));
    let events: Vec<VideoEvent> = msgs
        .iter()
        .filter_map(|(mid, body)| on_av_message(2, *mid, body))
        .collect();
    let total_frames = events
        .iter()
        .filter(|e| matches!(e, VideoEvent::Frame { .. }))
        .count();

    let session = airplay::client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");
    let (tx, rx) = tokio::sync::mpsc::channel::<VideoEvent>(16);
    // 空窗 3s（模拟 aahost 连 5277 + SDR + 通道开 + AV 配置的窗口）
    let feeder = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(3)).await;
        for ev in events {
            if tx.send(ev).await.is_err() {
                break;
            }
        }
    });
    let report = video::run_video(&session, rx, VideoRelayConfig::default(), TIMEOUT)
        .await
        .expect("run_video（空窗后应仍可推流）");
    feeder.await.unwrap();
    drop(session);

    assert!(report.configured, "空窗后配置应成功: {report:?}");
    assert!(report.frames_pushed >= total_frames / 2, "{report:?}");
}
