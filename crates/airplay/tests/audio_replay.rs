//! Phase 2 音频转发端到端：合成 PCM fixture（ch4 导航播报 / ch5 媒体音乐
//! DATA 记录——通道语义见 aahost::audio_pipeline）
//! → `run_full` 音频泵 → AirPlay 双音频流（MainAudio/AltAudio）→ labcar
//! 车侧 player 观测。
//!
//! fixture 是合成的（正弦波——当时无真机音频可用），但**通路与格式是真
//! 的**：`[8B 时戳][PCM i16 LE]` 剥头、PCM 直投环、RTP/UDP 到车侧。真机
//! 音频到达后可直接替换 fixture（同容器格式）。

use std::time::Duration;

use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::{self, CarTunnelMode};
use aahost::audio_pipeline::{load_replay, on_av_message, AudioEvent};
use catplay_hap::HomekitStorageFile;

const TIMEOUT: Duration = Duration::from_secs(8);

/// 双流音频转发：手机侧样本对账 + 车侧流开/样本到达。
#[tokio::test]
async fn pcm_fixture_relay_to_audio_streams() {
    let car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let addr = car.addr();

    // ① fixture → 音频事件（容器不带通道标记——前 6 条按 ch4 导航播报、
    // 后 4 条按 ch5 媒体音乐分拣，与 fixture 构建时的写入序一致）
    let msgs = load_replay(include_bytes!("../../aahost/fixtures/audio-replay.bin"));
    assert!(msgs.len() >= 10, "fixture 完整性: {}", msgs.len());
    let events: Vec<AudioEvent> = msgs
        .iter()
        .enumerate()
        .filter_map(|(i, (mid, body))| {
            let channel = if i < 6 { 4 } else { 5 };
            on_av_message(channel, *mid, body)
        })
        .collect();
    let media_events: Vec<AudioEvent> = events.iter().filter(|e| matches!(e, AudioEvent::Media { .. })).cloned().collect();
    let guidance_events: Vec<AudioEvent> = events.iter().filter(|e| matches!(e, AudioEvent::Guidance { .. })).cloned().collect();
    let total_media_samples: usize = media_events
        .iter()
        .map(|e| e.data().len() / 2)
        .sum();
    let total_guidance_samples: usize = guidance_events
        .iter()
        .map(|e| e.data().len() / 2)
        .sum();
    assert!(total_media_samples > 0 && total_guidance_samples > 0, "事件分拣失败");

    // ② run_full 音频形态（信件源保持开放到断言后）
    let session = airplay::client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");
    let (ltx, lrx) = tokio::sync::mpsc::channel::<rgi::Letter>(1);
    let (atx, arx) = tokio::sync::mpsc::channel::<AudioEvent>(16);
    let feeder = tokio::spawn(async move {
        for ev in media_events.into_iter().chain(guidance_events) {
            if atx.send(ev).await.is_err() {
                break;
            }
        }
    });
    let pump = tokio::spawn(async move {
        tunnel::run_full(&session, lrx, None, None, Some(arx), TIMEOUT, None).await
    });

    // ③ 等 RTP 实时排空（PCM 以采样率消费——给足时长）
    tokio::time::sleep(Duration::from_millis(1200)).await;
    drop(ltx); // 信件源尽 → 终末冲刷 → 收尾
    let media_report = pump.await.expect("pump join").expect("run_full");
    feeder.await.unwrap();

    // ④ 手机侧对账：事件全入环、样本零溢出（环容量充足）
    assert_eq!(media_report.audio.guidance_events, 6, "{:?}", media_report.audio);
    assert_eq!(media_report.audio.media_events, 4, "{:?}", media_report.audio);
    assert_eq!(media_report.audio.media_samples, total_media_samples);
    // labcar 声明 AltAudio/Default 只支持双声道 PCM，单声道必须复制两份。
    assert_eq!(media_report.audio.guidance_samples, total_guidance_samples * 2);
    assert_eq!(media_report.audio.unready_samples, 0);
    assert_eq!(media_report.audio.overflow_samples, 0, "{:?}", media_report.audio);

    // ⑤ 车侧对账：双流 open + 锚定 + 样本到达（RTP/UDP 通路）
    let rep = car.report();
    let a = &rep.audio;
    // 两路信号幅度刻意不同，同时检查静音、错路和 i16 字节序。
    assert_eq!((a.main_peak, a.alt_peak), (9000, 12000), "{a:?}");
    assert_eq!(a.controller_updates, [true, false], "{a:?}");
    assert!(a.opens >= 2, "双流应开: {a:?}");
    assert!(a.anchors >= 1, "时间线锚定: {a:?}");
    assert!(a.samples > 1000, "车侧样本到达: {a:?}");
    assert!(a.bytes == a.samples * 2, "{a:?}");
    assert!(
        a.last_stream.as_deref().is_some_and(|s| s.contains("AltAudio") || s.contains("MainAudio")),
        "{a:?}"
    );

    drop(car);
}

/// BMW 实抓能力选择 AAC-LC/Opus 后，实验室车机必须实际解码出两路 PCM。
#[tokio::test]
#[ignore = "requires AAC RTP compatibility patch, run build-diplay-aarch64.sh --test-audio"]
async fn bmw_advertised_codecs_reach_receiver() {
    use airplay::labcar::CarIdentity;
    use catplay_carplay::msg::{AudioFormat, AudioFormatStruct, AudioType, StreamType};
    let formats = vec![
        AudioFormatStruct {
            stream_type: StreamType::MainHighAudio,
            audio_type: Some(AudioType::Media),
            audio_input_formats: None,
            audio_output_formats: Some(AudioFormat::AAC_LC_48000_STEREO),
        },
        AudioFormatStruct {
            stream_type: StreamType::AltAudio,
            audio_type: Some(AudioType::Default),
            audio_input_formats: None,
            audio_output_formats: Some(AudioFormat::OPUS_48000_MONO),
        },
    ];
    let car = LabCar::spawn_full(LabMode::Lenient, HomekitStorageFile::memory(),
        CarIdentity { audio_formats: Some(formats), ..Default::default() }, CarTunnelMode::Live).unwrap();
    let session = airplay::client::connect(car.addr(), HomekitStorageFile::memory(), TIMEOUT).await.unwrap();
    let (ltx, lrx) = tokio::sync::mpsc::channel(1);
    let (atx, arx) = tokio::sync::mpsc::channel(16);
    let pump = tokio::spawn(async move {
        tunnel::run_full(&session, lrx, None, None, Some(arx), TIMEOUT, None).await
    });
    let msgs = load_replay(include_bytes!("../../aahost/fixtures/audio-replay.bin"));
    // 使用既有合成音频 fixture 重复填充，让 AAC 编码延迟后的有效样本到达解码端。
    for _ in 0..4 {
        for (i, (mid, body)) in msgs.iter().enumerate() {
            if let Some(event) = on_av_message(if i < 6 { 4 } else { 5 }, *mid, body) {
                if atx.send(event).await.is_err() { panic!("pump exited: {:?}", pump.await); }
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(1000)).await;
    let audio = car.report().audio;
    assert!(audio.main_peak > 1000 && audio.alt_peak > 1000, "{audio:?}");
    assert_eq!(audio.opens, 2, "{audio:?}");
    assert_eq!(audio.formats, vec![
        (StreamType::MainHighAudio, AudioFormat::AAC_LC_48000_STEREO),
        (StreamType::AltAudio, AudioFormat::OPUS_48000_MONO),
    ]);
    drop(atx);
    drop(ltx);
    let report = pump.await.unwrap().unwrap();
    assert_eq!(report.audio.unready_samples, 0);
    assert_eq!(report.audio.overflow_samples, 0);
}
