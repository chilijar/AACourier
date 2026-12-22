//! 一次性能力对照：每轮独立握手，回到常规连接后不再执行。
use std::net::SocketAddr;
use std::time::Duration;

use aacourier::carlink::{CarLink, CarLinkConfig, CarStatus, CarTarget, TunnelStage};
use airplay::labcar::{CarIdentity, LabCar, LabMode};
use catplay_hap::HomekitStorageFile;
use catplay_util::AsyncShutdown;
use ring::signature::KeyPair as _;

mod support;

/// 连线配置：固定地址、内存配对记录、短退避（重连类测试不靠长等待）。
fn config(addr: SocketAddr) -> CarLinkConfig {
    CarLinkConfig {
        target: CarTarget::Address(addr),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: None,
        cluster: None,
    }
}

/// 已连接且 iAP2 隧道认证完成。
fn is_authenticated(status: &CarStatus) -> bool {
    matches!(
        status,
        CarStatus::Connected {
            stage: TunnelStage::Authenticated,
            ..
        }
    )
}

fn ltpk(storage: &catplay_hap::HomekitStorageRef) -> [u8; 32] {
    storage
        .device_ed25519_keypair()
        .public_key()
        .as_ref()
        .try_into()
        .expect("LTPK 应为 32 字节")
}

#[tokio::test]
async fn paired_survey_then_normal_connection() {
    let dir = support::temp_dir("survey");
    let pairing_file = dir.join("pairing");
    let phone = HomekitStorageFile::file(&pairing_file.to_string_lossy()).unwrap();
    let hk = HomekitStorageFile::memory();
    phone.add_paired(hk.device_id(), ltpk(&hk)).unwrap();
    phone.flush().unwrap();
    hk.add_paired(phone.device_id(), ltpk(&phone)).unwrap();
    let addr = support::unused_addr();
    std::env::set_var("LABCAR_BIND", addr.to_string());
    std::env::set_var("AAC_RUNTIME_DIR", &dir);
    std::env::set_var("AAC_VIDEO_MODE", "auto");
    std::env::set_var("AAC_MAIN_ONLY", "0");
    let survey = pairing_file.with_extension("survey");
    std::fs::create_dir(&survey).unwrap();
    std::fs::write(survey.join("video-survey.once"), []).unwrap();
    let cards = std::env::var_os("AAC_TEST_SURVEY_CARDS");
    if let Some(path) = &cards {
        std::fs::copy(path, survey.join("cards.bin")).unwrap();
    }
    let mut link = None;
    let mut offers = Vec::new();
    for i in 0..12 {
        let mut car = LabCar::spawn_full_with_alt(
            LabMode::PrePaired,
            hk.clone(),
            CarIdentity {
                hevc: i == 0 || i == 11,
                main_size: Some((2732, 794)),
                ..Default::default()
            },
            airplay::tunnel::CarTunnelMode::Live,
            Default::default(),
        )
        .unwrap();
        if i == 4 {
            link = None;
        }
        let link = link.get_or_insert_with(|| {
            CarLink::spawn(CarLinkConfig {
                pairing_file: Some(pairing_file.clone()),
                ..config(car.addr())
            })
        });
        if i == 11 {
            let status = support::wait_for(link, Duration::from_secs(8), is_authenticated).await;
            assert!(is_authenticated(&status), "{status:?}");
            assert_eq!(link.sessions(), 1);
            assert_eq!(car.report().offered_features, ["Hevc"]);
            link.stop();
        } else {
            tokio::time::timeout(Duration::from_secs(8), async {
                loop {
                    if car.tunnel_report().authenticated {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(40)).await;
                }
            })
            .await
            .unwrap();
            if i == 10 && cards.is_some() {
                tokio::time::timeout(Duration::from_secs(43), async {
                    while std::fs::read_to_string(survey.join("video-survey.jsonl"))
                        .unwrap_or_default()
                        .lines()
                        .count()
                        < 11
                    {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
                .unwrap();
            }
            let report = car.report();
            if i == 10 && cards.is_some() {
                assert_eq!(report.screen.frames, 840);
            }
            offers.push(report.offered_features);
            assert_eq!(
                report.screen_opened,
                usize::from(i == 10 && cards.is_some())
            );
            assert_eq!(report.alt_screen_opened, 0);
        }
        car.shutdown().await;
        if i == 3 {
            tokio::time::timeout(Duration::from_secs(5), async {
                while std::fs::read_to_string(survey.join("video-survey.jsonl"))
                    .unwrap_or_default()
                    .lines()
                    .count()
                    != 4
                {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            })
            .await
            .unwrap();
            link.stop();
        }
    }
    let text = std::fs::read_to_string(survey.join("video-survey.jsonl")).unwrap();
    let rows: Vec<serde_json::Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 11);
    if cards.is_some() {
        assert_eq!(rows[10]["cards"]["frames"], 840);
    }
    assert_eq!(offers[0], ["Hevc"]);
    assert_eq!(offers[1], ["AltScreen", "Hevc"]);
    assert_eq!(offers[2], ["Hevc", "AltScreen"]);
    assert_eq!(offers[10], ["AltScreen"]);
    assert_eq!(rows[0]["enabled"], serde_json::json!(["hevc"]));
    assert_eq!(rows[1]["enabled"], serde_json::json!(["altScreen"]));
    assert_eq!(rows[3]["offered"], serde_json::json!(["h.264Level5.1"]));
    assert_eq!(rows[3]["enabled"], serde_json::json!([]));
    assert!(rows.iter().all(|r| r["error"].is_null()));
    assert!(!survey.join("video-survey.once").exists());
    assert!(survey.join("video-survey.done").exists());
    std::fs::remove_dir_all(dir).unwrap();
}
