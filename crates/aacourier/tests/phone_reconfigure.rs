//! 手机先连、宽屏车机晚到：显示重配通知必须属于旧 AA 握手，不能误报主动换机。
#[path = "../../aahost/tests/support/mock_phone.rs"]
mod mock_phone;
mod support;

use aacourier::{CarTarget, Config};
use aahost::link::LinkStrategy;
use airplay::labcar::{CarIdentity, LabCar, LabMode};
use airplay::tunnel::CarTunnelMode;
use catplay_hap::HomekitStorageFile;
use std::{fs, time::Duration};

#[tokio::test]
async fn late_wide_display_reconnects_on_the_original_car_session() {
    let dir = support::temp_dir("late-wide");
    let phone_addr = support::unused_addr();
    let car_addr = support::unused_addr();
    std::env::set_var("AAC_RUNTIME_DIR", &dir);
    std::env::set_var("LABCAR_BIND", car_addr.to_string());
    let cfg = Config {
        link: LinkStrategy::Listen(phone_addr),
        car: Some(CarTarget::Address(car_addr)),
        car_forward: true,
        run_for: Some(Duration::from_secs(8)),
        ..Default::default()
    };
    let daemon = std::thread::spawn(move || aacourier::run(cfg));
    let phone = mock_phone::MockPhone::spawn();
    phone.connect_when_ready(phone_addr, Duration::from_secs(2));
    assert!(phone.wait_for(Duration::from_secs(2), |o| !o.acks.is_empty()));
    let ready = dir.join("aa-ready");
    let old = fs::read(&ready).unwrap();
    let car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        CarIdentity {
            main_size: Some((2732, 794)),
            ..Default::default()
        },
        CarTunnelMode::Live,
    )
    .unwrap();
    let notice = dir.join("aa-reconfigure");
    tokio::time::timeout(Duration::from_secs(5), async {
        while !notice.exists() || dir.join("aa-online").exists() || !dir.join("car-online").exists()
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(fs::read(&notice).unwrap(), old);
    assert!(!dir.join("aa-switch").exists());
    fs::remove_file(notice).unwrap();
    phone.connect_to(phone_addr);
    tokio::time::timeout(Duration::from_secs(2), async {
        while car.report().screen.frames == 0 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    assert_ne!(fs::read(ready).unwrap(), old);
    assert_eq!(phone.obs().main_configs.last(), Some(&(3, 3)));
    while !daemon.is_finished() {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let summary = daemon.join().unwrap();
    assert_eq!((summary.sessions, summary.car_sessions), (2, 1));
    fs::remove_dir_all(dir).unwrap();
}
