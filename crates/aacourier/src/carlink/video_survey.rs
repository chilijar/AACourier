//! 一次性台架/实车诊断：每个 offer 都重新建会话，支持断电续跑及可选的分片格图。
use super::{connect_once, CarLinkConfig};
use crate::identity::publish;
use airplay::client::Session;
use catplay_carplay::carplay_tx::AirPlayTransmitter;
use catplay_carplay::msg::ControllerFeature::{self, *};
use serde_json::json;
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

// 与正常投影共用白名单；不输出显示 UUID、EDID 或 URL 原文。
pub(super) fn geometry(d: &catplay_carplay::msg::Display) -> serde_json::Value {
    let areas = d.view_areas.as_deref();
    json!({
        "size": [d.width_pixels, d.height_pixels], "type": d.stream_type,
        "physicalMm": [d.width_physical, d.height_physical],
        "maxFPS": d.max_fps, "zoom": d.zoom_factor, "bits": d.features.bits(),
        "initialView": d.initial_view_area, "cornerMasks": d.corner_masks,
        "views": areas.map(|a| a.iter().map(|v| [v.origin_x_pixels, v.origin_y_pixels,
            v.width_pixels, v.height_pixels]).collect::<Vec<_>>()),
        "safeAreas": areas.map(|a| a.iter().map(|v| v.safe_area.as_ref().map(|s| [
            s.origin_x_pixels, s.origin_y_pixels, s.width_pixels, s.height_pixels,
        ])).collect::<Vec<_>>()),
    })
}

const CASES: &[(&str, &[ControllerFeature])] = &[
    ("hevc-only", &[Hevc]),
    ("dual", &[AltScreen, Hevc]),
    ("reverse", &[Hevc, AltScreen]),
    ("level-only", &[H264Level51]),
    ("level-hevc", &[H264Level51, Hevc]),
    ("level-dual", &[H264Level51, AltScreen, Hevc]),
    ("views", &[ViewAreas, Hevc]),
    ("views-dual", &[ViewAreas, H264Level51, AltScreen, Hevc]),
    ("management", &[SessionManagement, Hevc]),
    (
        "combined",
        &[
            UiContext,
            ViewAreas,
            CornerMasks,
            FocusTransfer,
            H264Level51,
            AltScreen,
            Hevc,
            SessionManagement,
        ],
    ),
    ("alt-only", &[AltScreen]),
];

pub(super) struct Survey {
    dir: PathBuf,
    log: String,
    next: usize,
    failures: usize,
    persistent: bool,
    trial: Option<&'static [ControllerFeature]>,
}

impl Survey {
    pub(super) fn pending(cfg: &CarLinkConfig) -> Option<Self> {
        let persistent_dir = cfg
            .pairing_file
            .as_ref()
            .map(|p| p.with_extension("survey"));
        let (dir, persistent) = match persistent_dir {
            Some(dir) if dir.join("video-survey.once").is_file() => (dir, true),
            _ => {
                let dir = PathBuf::from(std::env::var_os("AAC_RUNTIME_DIR")?);
                fs::remove_file(dir.join("video-survey.once")).ok()?;
                (dir, false)
            }
        };
        let mut survey = Self {
            dir,
            persistent,
            log: String::new(),
            next: 0,
            failures: 0,
            trial: None,
        };
        if persistent {
            let path = survey.dir.join("video-survey.jsonl");
            if path.exists() {
                survey.log = fs::read_to_string(path).ok()?;
                for line in survey.log.lines() {
                    let row: serde_json::Value = serde_json::from_str(line).ok()?;
                    let (name, features) = CASES.get(survey.next)?;
                    if row["case"] != *name {
                        return None;
                    }
                    survey.failures = 0;
                    if row.get("enabled").is_some() {
                        survey.next += 1;
                        survey.trial = choose_trial(survey.trial, features, &row);
                    } else if row["attempt"] == 2 {
                        survey.next += 1;
                    } else {
                        survey.failures = 1;
                    }
                }
            }
        }
        Some(survey)
    }

    fn save(&mut self, record: &serde_json::Value) -> std::io::Result<()> {
        self.log.push_str(&format!("{record}\n"));
        publish(
            &self.dir.join("video-survey.jsonl"),
            self.log.as_bytes(),
            self.persistent,
        )
    }
}

// 只在本次无人值守实验结束后的首次投影尝试已获准的简单组合，不声明未实现的 UI 功能。
fn choose_trial(
    previous: Option<&'static [ControllerFeature]>,
    features: &'static [ControllerFeature],
    row: &serde_json::Value,
) -> Option<&'static [ControllerFeature]> {
    let enabled = row["enabled"].as_array()?;
    if !enabled.iter().any(|v| v == "hevc")
        || features
            .iter()
            .any(|f| !matches!(f, Hevc | AltScreen | H264Level51))
    {
        return previous;
    }
    if previous
        .is_none_or(|old| enabled.iter().any(|v| v == "altScreen") && !old.contains(&AltScreen))
    {
        Some(features)
    } else {
        previous
    }
}

async fn cards(session: &Session, path: PathBuf) -> Result<airplay::tunnel::MediaReport, String> {
    use aahost::video_pipeline::{on_av_message, VideoEvent};
    use airplay::video::VideoRelayConfig;
    use std::io::Read;
    let mut file = std::io::BufReader::new(fs::File::open(path).map_err(|e| e.to_string())?);
    let (tx, rx) = tokio::sync::mpsc::channel(3);
    let (letters, empty) = tokio::sync::mpsc::channel(1);
    drop(letters);
    let cfg = VideoRelayConfig {
        width: 2732,
        height: 794,
        ..Default::default()
    };
    let send = async move {
        let mut clock = tokio::time::interval(Duration::from_nanos(1_000_000_000 / 30));
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        for i in 0..7 * 121 {
            let mut header = [0; 6];
            file.read_exact(&mut header).map_err(|e| e.to_string())?;
            let mid = u16::from_be_bytes([header[0], header[1]]);
            let len = u32::from_be_bytes(header[2..].try_into().unwrap()) as usize;
            if len > 4 * 1024 * 1024 || mid != u16::from(i % 121 == 0) {
                return Err("invalid card header".to_string());
            }
            let mut body = vec![0; len];
            file.read_exact(&mut body).map_err(|e| e.to_string())?;
            let event = on_av_message(2, mid, &body).ok_or("invalid card event")?;
            if matches!(event, VideoEvent::Frame { .. }) {
                clock.tick().await;
            }
            tx.send(event)
                .await
                .map_err(|_| "stream closed".to_string())?;
        }
        drop(tx);
        Ok(())
    };
    let receive = async {
        airplay::tunnel::run_full(
            session,
            empty,
            Some((rx, cfg)),
            None,
            None,
            Duration::from_secs(40),
            None,
        )
        .await
        .map_err(|e| e.to_string())
    };
    let (_, report) = tokio::try_join!(send, receive)?;
    Ok(report)
}

pub(super) async fn run(
    cfg: &CarLinkConfig,
    mut survey: Survey,
) -> Option<&'static [ControllerFeature]> {
    let mut failures = survey.failures;
    let mut target = None;
    let mut cases = CASES[survey.next..].iter().copied().peekable();
    while let Some(&(name, features)) = cases.peek() {
        eprintln!("[video-survey] {name} {features:?}");
        let mut record = json!({"case": name, "offered": features, "attempt": failures + 1});
        let attempt =
            tokio::time::timeout(Duration::from_secs(18), connect_once(cfg, Some(features), None)).await;
        match attempt {
            Ok(Ok((session, _, _, _control, id))) => {
                if target.is_some() && target != id {
                    eprintln!("[video-survey] 车机变化，停止对照");
                    break;
                }
                target = id;
                failures = 0;
                cases.next();
                let info = session.info_cached();
                record["enabled"] = json!(session.enabled_features());
                record["hevcInfo"] = json!(info.hevc_info.is_some());
                record["airplayBits"] = json!(format!("{:#018x}", info.features.bits()));
                record["extended"] = json!(info.extended_features);
                record["displays"] = json!(info.displays.iter().map(geometry).collect::<Vec<_>>());
                let card_path = survey.dir.join("cards.bin");
                if survey.persistent
                    && name == "alt-only"
                    && card_path.is_file()
                    && info
                        .displays
                        .first()
                        .is_some_and(|d| (d.width_pixels, d.height_pixels) == (2732, 794))
                {
                    record["cards"] = match tokio::time::timeout(
                        Duration::from_secs(45),
                        cards(&session, card_path),
                    )
                    .await
                    {
                        Ok(Ok(report)) => {
                            record["iapAuthenticated"] = json!(report.tunnel.authenticated);
                            json!({"frames": report.video.frames_pushed, "skipped": report.video.frames_skipped})
                        }
                        Ok(Err(e)) => {
                            eprintln!("[video-survey] 格图：{e}");
                            json!("error")
                        }
                        Err(_) => json!("timeout"),
                    };
                } else {
                    let mut authenticated = false;
                    let idle = airplay::tunnel::run_idle(&session, Duration::from_secs(4), |r| {
                        authenticated |= r.authenticated;
                    });
                    let result = tokio::time::timeout(Duration::from_secs(3), idle).await;
                    record["iapAuthenticated"] = json!(authenticated);
                    record["earlyClose"] = json!(result.is_ok());
                }
                survey.trial = choose_trial(survey.trial, features, &record);
            }
            Ok(Err(error)) => {
                eprintln!("[video-survey] {name} 连接失败：{}", super::clip(&error));
                record["error"] = json!("connection");
            }
            Err(_) => record["error"] = json!("timeout"),
        }
        if record.get("error").is_some() {
            failures += 1;
        }
        eprintln!("[video-survey] {record}");
        if survey.save(&record).is_err() {
            eprintln!("[video-survey] 报告写入失败");
            return None;
        }
        if failures >= 2 {
            eprintln!("[video-survey] {name} 重试未成功，继续下一组");
            cases.next();
            failures = 0;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    if survey.persistent && cases.len() == 0 {
        if let Err(e) = fs::rename(
            survey.dir.join("video-survey.once"),
            survey.dir.join("video-survey.done"),
        )
        .and_then(|_| fs::File::open(&survey.dir)?.sync_all())
        {
            eprintln!("[video-survey] 完成标记失败：{e}");
        }
        eprintln!("[video-survey] 结束，首次投影能力 {:?}", survey.trial);
        return survey.trial;
    }
    eprintln!("[video-survey] 结束，恢复常规连接");
    None
}
