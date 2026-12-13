//! 车机消失又出现：连线应自动重连（与 `carlink.rs` 分文件——本测试用
//! `LABCAR_BIND` 给实验室车机固定端口，该环境变量是进程级的）。

use std::time::Duration;

use aacourier::carlink::{CarLink, CarLinkConfig, CarStatus, CarTarget, TunnelStage};
use airplay::labcar::{LabCar, LabMode};
use catplay_util::AsyncShutdown;

mod support;

fn is_connected(status: &CarStatus) -> bool {
    matches!(status, CarStatus::Connected { stage: TunnelStage::Authenticated, .. })
}

/// 连上并握手 → 车机关闭 → 转入等待重连并持续尝试 → 车机在同一地址回来 →
/// 自动重连并重新握手。
#[tokio::test]
async fn reconnects_when_car_comes_back() {
    let addr = support::unused_addr();
    std::env::set_var("LABCAR_BIND", addr.to_string());
    let addr: std::net::SocketAddr = format!("127.0.0.1:{}", addr.port()).parse().unwrap();

    let mut car = LabCar::spawn(LabMode::Lenient).expect("labcar");
    assert_eq!(car.addr(), addr, "实验室车机应绑在预定端口");
    let cfg = CarLinkConfig {
        target: CarTarget::Address(addr),
        pairing_file: None,
        connect_timeout: Duration::from_secs(30),
        discover_timeout: Duration::from_secs(5),
        retry_min: Duration::from_millis(300),
        retry_max: Duration::from_secs(2),
        forward: None,
        cluster: None,
    };
    let mut link = CarLink::spawn(cfg);
    let first = support::wait_for(&link, Duration::from_secs(30), is_connected).await;
    assert!(is_connected(&first), "首次应连上：{first:?}");
    assert_eq!(link.sessions(), 1);

    // 车机消失：会话关闭 → 等待重连；第一次重试撞上空端口，再次进入等待
    car.shutdown().await;
    let status = support::wait_for(&link, Duration::from_secs(30), |status| {
        matches!(status, CarStatus::Retrying { attempt, .. } if *attempt >= 3)
    })
    .await;
    let CarStatus::Retrying { attempt, reason, .. } = &status else {
        panic!("车机关闭后应转入等待重连：{status:?}");
    };
    assert_eq!(*attempt, 3, "关闭后应已失败重试一次");
    assert!(!reason.is_empty(), "应记录关闭原因");
    assert_eq!(link.sessions(), 1, "重试失败不计数");

    // 车机在同一地址回来：自动重连上
    let mut car = LabCar::spawn(LabMode::Lenient).expect("labcar again");
    assert_eq!(car.addr(), addr, "回来的车机应在同一地址");
    let again = support::wait_for(&link, Duration::from_secs(30), is_connected).await;
    assert!(is_connected(&again), "车机回来后应自动重连并重新握手：{again:?}");
    assert_eq!(link.sessions(), 2, "重连建立一次新会话");
    assert!(car.report().info_served, "新车机应已服务 /info");
    assert!(car.tunnel_report().authenticated, "新车机上的 iAP2 隧道应重新完成认证");

    link.stop();
    car.shutdown().await;
    std::env::remove_var("LABCAR_BIND");
}

