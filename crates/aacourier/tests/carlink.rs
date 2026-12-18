//! CarPlay 连线 × 实验室车机：守护进程的 [`CarLink`] 对上 catplay rx 侧的
//! 全真实现（回环 TCP）。
//!
//! - `connects_to_lab_car_and_reports_identity`：明文会话管道——连线线程独立
//!   于测试运行时，连上后身份端到端往返；随后 iAP2 隧道完成识别与认证，车机
//!   订阅导航信件，而本段不投递任何信件；
//! - `paired_car_is_reached_with_pair_verify`：配对记录落盘 + 地址备忘 → 重连
//!   走 `/pair-verify` 快路径。实验室车机在会话锁之前拒绝明文，检查实际加密切换。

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
    matches!(status, CarStatus::Connected { stage: TunnelStage::Authenticated, .. })
}

/// 明文会话 + iAP2 隧道握手：连上实验室车机，`/info` 身份往返；车机的识别、
/// 认证在隧道里完成并订阅导航信件——本段不投递，车机收不到任何信件。
#[tokio::test]
async fn connects_to_lab_car_and_reports_identity() {
    let mut car = LabCar::spawn(LabMode::Lenient).expect("labcar");
    let addr = car.addr();
    let mut link = CarLink::spawn(config(addr));

    let status = support::wait_for(&link, Duration::from_secs(30), is_authenticated).await;
    let CarStatus::Connected { summary, endpoint, subscribed, .. } = &status else {
        panic!("30s 内未完成握手：{status:?}");
    };
    assert_eq!(summary.car_manufacturer, "AACourier", "厂商身份应往返: {summary:?}");
    assert_eq!(summary.car_model, "labcar-1", "型号身份应往返: {summary:?}");
    assert!(summary.displays >= 1, "车机应至少声明一个显示: {summary:?}");
    assert_eq!(endpoint, &addr.to_string());
    assert_eq!(link.sessions(), 1);
    let text = link.handle().snapshot();
    assert!(text.contains("AACourier labcar-1") && text.contains("iAP2 已认证"), "{text}");

    let report = car.report();
    assert!(report.inited && report.info_served, "车机侧应已服务 /info: {report:?}");
    assert!(report.initial_setup >= 1, "初始 SETUP 应已到达: {report:?}");
    // 车机侧：链路握手 → 识别 → 认证 → 订阅全部发生，且一封信都没收到
    let tunnel = car.tunnel_report();
    assert!(tunnel.identified && tunnel.identification_accepted && tunnel.authenticated, "车机侧握手应完成: {tunnel:?}");
    assert!(tunnel.subscribed, "车机应已订阅导航信件: {tunnel:?}");
    assert_eq!(*subscribed, true);
    assert!(tunnel.letters.is_empty(), "连线段不投递信件: {:?}", tunnel.letters);

    // 停止后状态不再变化，计数保留
    link.stop();
    assert_eq!(link.sessions(), 1);
    assert_eq!(link.status(), status);
    car.shutdown().await;
}

/// 已配对的车机：配对记录文件里有车机身份、备忘里有"这个地址 = 这台车" →
/// 连线带身份走 `/pair-verify`，不重新配对。
#[tokio::test]
async fn paired_car_is_reached_with_pair_verify() {
    let dir = support::temp_dir("pairing");
    let pairing_file = dir.join("pairing");

    // 本机身份落在配对记录文件里；车机身份交叉登记（模拟此前配对成功）
    let phone = HomekitStorageFile::file(&pairing_file.to_string_lossy()).expect("配对记录文件");
    let car_homekit = HomekitStorageFile::memory();
    let car_id = car_homekit.device_id();
    phone.add_paired(car_id, ltpk(&car_homekit)).expect("登记车机");
    phone.flush().expect("写回配对记录");
    car_homekit.add_paired(phone.device_id(), ltpk(&phone)).expect("车机登记本机");

    let mut car = LabCar::spawn_full_with_alt(
        LabMode::PrePaired, car_homekit.clone(), CarIdentity::default(),
        airplay::tunnel::CarTunnelMode::Live, Default::default(),
    )
        .expect("labcar");
    let addr = car.addr();
    // 地址 → 车机身份的备忘（连线模块在首次配对成功时写入；这里手工预置）
    std::fs::write(dir.join("pairing.cars"), format!("{addr}\t{car_id}\n")).expect("写备忘");

    let mut link = CarLink::spawn(CarLinkConfig { pairing_file: Some(pairing_file.clone()), ..config(addr) });
    let status = support::wait_for(&link, Duration::from_secs(30), is_authenticated).await;
    let CarStatus::Connected { summary, .. } = &status else {
        panic!("强制配对的车机应经 /pair-verify 连上并完成握手（否则 = 没走快路径）：{status:?}");
    };
    assert_eq!(summary.car_manufacturer, "AACourier", "加密会话身份应往返: {summary:?}");
    assert!(car.report().verified);
    let profile: serde_json::Value = serde_json::from_slice(
        &std::fs::read(dir.join(format!("pairing.car-{car_id}.json"))).unwrap(),
    ).unwrap();
    assert_eq!(profile["homekit_id"], car_id.to_string());
    assert_eq!(profile["role"], "carplay_headunit");
    assert_eq!(profile["model"], "labcar-1");
    assert_eq!(profile["displays"][1]["width"], 800);
    assert_eq!(profile["displays"][1]["height"], 480);
    assert!(car.report().info_served, "加密会话 /info 应已处理");
    assert!(car.tunnel_report().authenticated, "加密会话上的 iAP2 隧道也应完成认证");
    // 配对关系未被重做：本机侧仍只有这一台车
    let reloaded = HomekitStorageFile::file(&pairing_file.to_string_lossy()).expect("重读配对记录");
    assert_eq!(reloaded.paired_ids(), vec![car_id], "不应新增配对");
    // 仍未写下重复的备忘
    let note = std::fs::read_to_string(dir.join("pairing.cars")).expect("读备忘");
    assert_eq!(note, format!("{addr}\t{car_id}\n"));

    link.stop();
    car.shutdown().await;
    std::fs::remove_dir_all(&dir).ok();
}

/// 存储里的 Ed25519 公钥（HomeKit 的 LTPK，32 字节）。
fn ltpk(storage: &catplay_hap::HomekitStorageRef) -> [u8; 32] {
    storage
        .device_ed25519_keypair()
        .public_key()
        .as_ref()
        .try_into()
        .expect("LTPK 应为 32 字节")
}

/// 车机不在时的行为：连不上不算故障——进入等待重连并继续尝试，计数为 0。
#[tokio::test]
async fn absent_car_keeps_retrying() {
    // 一个没人监听的地址（先绑后放，拿到空闲端口）
    let addr = support::unused_addr();
    let mut link = CarLink::spawn(config(addr));

    // 至少完成两次失败尝试：首次尝试后进入等待，第二次尝试又失败
    let status = support::wait_for(&link, Duration::from_secs(30), |status| {
        matches!(status, CarStatus::Retrying { attempt, .. } if *attempt >= 3)
    })
    .await;
    let CarStatus::Retrying { attempt, reason, .. } = &status else {
        panic!("应处于等待重连：{status:?}");
    };
    assert_eq!(*attempt, 3, "两次尝试都应失败");
    assert!(!reason.is_empty(), "应记录连不上的原因");
    assert_eq!(link.sessions(), 0, "没有建立过会话");
    let text = link.handle().snapshot();
    assert!(text.starts_with("车机 未连接（"), "{text}");

    link.stop();
}

/// 同地址换成明文接收器或另一台要求验证的车机，不能降级、改绑或开始投递。
#[tokio::test]
async fn known_car_refuses_plaintext_and_wrong_key() {
    for mode in [LabMode::Lenient, LabMode::PrePaired] {
        let dir = support::temp_dir("wrong-car");
        let file = dir.join("pairing");
        let phone = HomekitStorageFile::file(&file.to_string_lossy()).unwrap();
        let car_hk = HomekitStorageFile::memory();
        let id = car_hk.device_id();
        phone.add_paired(id, ltpk(&HomekitStorageFile::memory())).unwrap();
        car_hk.add_paired(phone.device_id(), ltpk(&phone)).unwrap();
        let before = std::fs::read(&file).unwrap();
        let mut car = LabCar::spawn_with(mode, car_hk, Default::default()).unwrap();
        let mut link = CarLink::spawn(CarLinkConfig { pairing_file: Some(file.clone()), ..config(car.addr()) });
        let state = support::wait_for(&link, Duration::from_secs(10), |s| matches!(s, CarStatus::Retrying { .. })).await;
        link.stop();
        assert!(matches!(state, CarStatus::Retrying { .. }), "{state:?}");
        assert_eq!(link.sessions(), 0);
        assert!(!car.tunnel_report().authenticated);
        assert_eq!(std::fs::read(file).unwrap(), before);
        assert!(!dir.join("pairing.cars").exists());
        car.shutdown().await;
        std::fs::remove_dir_all(dir).unwrap();
    }
}
