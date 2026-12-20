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

#[tokio::test]
async fn phone_rejects_two_hevc_tiers_then_runs_avc_on_the_same_car_session() {
    let dir = support::temp_dir("auto-fallback");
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
        run_for: Some(Duration::from_secs(7)),
        ..Default::default()
    };
    let thread = std::thread::spawn(move || aacourier::daemon::run(cfg));
    let online = |name: &str| {
        std::fs::read_to_string(dir.join(name)).ok() == Some(std::process::id().to_string())
    };
    tokio::time::timeout(Duration::from_secs(6), async {
        while !(online("aa-online") && online("car-online") && car.report().screen.frames > 0) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("两次拒绝后应改用 AVC，并在原车机会话恢复画面");
    assert_eq!(phone.obs().main_configs, [(5, 7), (4, 7), (3, 3)]);
    assert_eq!(car.report().screen_opened, 1);
    assert!(!car.report().screen.hevc);
    phone.close();
    tokio::time::timeout(Duration::from_secs(2), async {
        while online("aa-online") {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert!(online("car-online"));
    while !thread.is_finished() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    thread.join().unwrap();
    assert!(!online("aa-online") && !online("car-online"));
    car.shutdown().await;
    std::fs::remove_dir_all(dir).unwrap();
}
