//! 独立进程的 AA 假手机 + AirPlay 实验室车机。验证 SETUP 后拒绝、重连和就绪生命周期。
#[path = "../../aahost/tests/support/mock_phone.rs"]
mod mock_phone;
mod support;

use aacourier::{CarTarget, Config};
use aahost::link::LinkStrategy;
use airplay::labcar::{CarIdentity, LabCar, LabMode};
use airplay::tunnel::CarTunnelMode;
use catplay_hap::HomekitStorageFile;
use catplay_util::AsyncShutdown;
use std::time::Duration;

/// 车机声明 HEVC 而手机拒绝时**不再降档**：每次重建会话都重新声明同一档位，
/// 车机会话保持在线，但一直没有主屏画面。
#[tokio::test]
async fn phone_rejects_hevc_and_every_retry_keeps_the_native_tier() {
    let dir = support::temp_dir("no-downgrade");
    std::env::set_var("AAC_RUNTIME_DIR", &dir);
    std::env::set_var("AAC_CAR_LOCAL_IP", "127.0.0.1");
    std::env::set_var("AAC_VIDEO_MODE", "auto");
    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        CarIdentity {
            main_size: Some((2732, 794)),
            hevc: true,
            ..Default::default()
        },
        CarTunnelMode::Live,
    )
    .unwrap();
    let phone = mock_phone::MockPhone::spawn();
    phone.reject_hevc();
    let cfg = Config {
        car: Some(CarTarget::Address(car.addr())),
        car_forward: true,
        link: LinkStrategy::Connect(phone.addr),
        run_for: Some(Duration::from_secs(8)),
        ..Default::default()
    };
    let thread = std::thread::spawn(move || aacourier::daemon::run(cfg));
    let online = |name: &str| {
        std::fs::read_to_string(dir.join(name)).ok() == Some(std::process::id().to_string())
    };
    tokio::time::timeout(Duration::from_secs(6), async {
        while phone.obs().main_configs.len() < 3 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("至少三次建链都应重新声明 4K HEVC");
    assert!(
        phone.obs().main_configs.iter().all(|&(resolution, codec)| (resolution, codec) == (5, 7)),
        "每次建链的主屏声明都应是 3840x2160 HEVC，实际 {:?}",
        phone.obs().main_configs
    );
    assert!(!online("aa-online"), "手机从未出关键帧，不应出现 aa-online");
    assert_eq!(car.report().screen.frames, 0);
    phone.close();
    while !thread.is_finished() {
        std::thread::sleep(Duration::from_millis(50));
    }
    thread.join().unwrap();
    assert!(!online("aa-online") && !online("car-online"));
    car.shutdown().await;
    std::fs::remove_dir_all(dir).unwrap();
}
