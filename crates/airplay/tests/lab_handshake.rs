//! W3 集成测试：labcar（catplay rx 全真实现）↔ 手机角色客户端（AirPlayTransmitterBootstrap）
//! 在回环 TCP 上完成 AirPlay 会话握手。
//!
//! 三条路径：
//! 1. `plain_handshake_completes`——明文会话管道（catplay rx 默认接受 et=NONE）：
//!    TCP 连接 → 初始 SETUP → `/info` → 事件/keep-alive 通道。W3 核心里程碑。
//! 2. `pair_verify_session`——预配对快路径：`/pair-verify`（Ed25519 挑战）在 wire 上
//!    真实执行，会话以 ChaCha 共享密钥建立（events/timing 通道双侧加密形态一致才可能
//!    完成引导）。
//! 3. `enforce_pairing_drives_upgrade`——强制配对：明文 SETUP 被 403 拒绝后，tx 侧
//!    应走 `/pair-setup`（SRP）升级路径。

use std::time::Duration;

use airplay::client;
use airplay::labcar::{LabCar, LabMode};
use catplay_hap::HomekitStorageFile;
use catplay_util::AsyncShutdown;
use ring::signature::KeyPair as _;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

/// 明文会话管道：完整引导 + 身份端到端往返 + 车机侧阶段报告。
#[tokio::test]
async fn plain_handshake_completes() {
    let mut car = LabCar::spawn(LabMode::Lenient).expect("labcar");
    let addr = car.addr();

    let homekit = HomekitStorageFile::memory();
    let session = client::connect(addr, homekit, HANDSHAKE_TIMEOUT).await.expect("connect");
    let summary = client::summarize(&session);

    // tx 侧：会话建立，/info 应答带 labcar 注入的身份（端到端内容证明）
    assert_eq!(summary.car_manufacturer, "AACourier", "厂商身份应往返: {summary:?}");
    assert_eq!(summary.car_model, "labcar-1", "型号身份应往返: {summary:?}");
    assert!(summary.displays >= 1, "车机应至少声明一个显示: {summary:?}");
    // W3 最小会话：未请求任何控制器特征
    assert!(summary.enabled_features.is_empty(), "未请求特征不应被勾选: {summary:?}");

    // rx 侧：阶段报告（on_info/on_initial_setup 在 connect 返回前必然已发生——
    // 响应字节先于引导结果到达）
    let report = car.report();
    assert!(report.inited, "sink.init 应已调用: {report:?}");
    assert!(report.initial_setup >= 1, "初始 SETUP 应已到达: {report:?}");
    assert!(report.info_served, "/info 应已被处理: {report:?}");
    assert!(report.iap2_opened, "W4 挂钩（open_iap2）应已被探测: {report:?}");

    // 收尾：drop 会话（维护任务随 AbortOnDropHandle 中止）。不用 trait 的
    // shutdown()——catplay 侧 abort 后 await().unwrap() 会因 JoinError::Cancelled
    // 恐慌（vendor 潜在 bug，零改动原则下绕开）。
    drop(session);
    car.shutdown().await;
}

/// 预配对快路径：`/pair-verify` 在 wire 上执行，ChaCha 加密会话建立。
#[tokio::test]
async fn pair_verify_session() {
    let car_hk = HomekitStorageFile::memory();
    let phone_hk = HomekitStorageFile::memory();

    // 交叉注册对方身份（uuid + LTPK 32 字节）——模拟曾经 /pair-setup 过
    let car_id = car_hk.device_id();
    let car_pk: [u8; 32] = car_hk
        .device_ed25519_keypair()
        .public_key()
        .as_ref()
        .try_into()
        .expect("LTPK 应为 32 字节");
    let phone_pk: [u8; 32] = phone_hk
        .device_ed25519_keypair()
        .public_key()
        .as_ref()
        .try_into()
        .expect("LTPK 应为 32 字节");
    phone_hk.add_paired(car_id, car_pk).expect("phone add_paired");
    car_hk.add_paired(phone_hk.device_id(), phone_pk).expect("car add_paired");

    let mut car = LabCar::spawn_with(LabMode::PrePaired, car_hk.clone(), Default::default())
        .expect("labcar");
    let addr = car.addr();

    // 快路径：带 remote_homekit_id → tx 直接 /pair-verify（跳过 SRP）
    let session = client::connect_known(addr, phone_hk.clone(), car_id, HANDSHAKE_TIMEOUT)
        .await
        .expect("connect（/pair-verify + ChaCha）");
    let summary = client::summarize(&session);

    assert_eq!(summary.car_manufacturer, "AACourier", "加密会话身份应往返: {summary:?}");
    assert!(summary.displays >= 1, "加密会话应带显示声明: {summary:?}");

    // 配对关系保持（预注册未被破坏；tx 侧不因 verify 失败而 unpair）
    assert!(phone_hk.find_paired_by_id(&car_id).is_some(), "手机侧应保有车机配对记录");
    assert!(
        car_hk.find_paired_by_id(&phone_hk.device_id()).is_some(),
        "车机侧应保有手机配对记录"
    );

    let report = car.report();
    assert!(report.verified, "必须真实完成 /pair-verify");
    assert!(report.info_served, "加密会话 /info 应已处理: {report:?}");

    drop(session);
    car.shutdown().await;
}

/// 强制配对：明文 SETUP 被 403 拒 → tx 走 `/pair-setup`（SRP）升级 → 第二次 SETUP
/// 撞 catplay rx 的会话锁（initial-setup 失败后不释放，持续到 receiver drop）→ 453。
///
/// **此测试固定该 wire 级现实**（2026-12-03 实测）：
/// - 403 拒绝与 SRP 配对升级路径真实发生（双侧存储落库）——升级机制本身工作；
/// - 卡点是 rx 侧锁语义：真实 category-3 车机在锁之前拒绝
///   （`ALLOW_PAIR_SETUP_DOWNGRADE` 开关位置），无此问题；
/// - 解法候选：等 catplay 上游修锁语义，或 vendor 一行开关（暂守零改动原则）。
///
/// catplay 修好锁（或我们翻转开关）后，本测试应翻绿为“升级成功”形态。
#[tokio::test]
async fn enforce_pairing_upgrade_hits_rx_session_lock() {
    let mut car = LabCar::spawn(LabMode::EnforcePairing).expect("labcar");
    let addr = car.addr();

    let phone_hk = HomekitStorageFile::memory();
    let result = client::connect(addr, phone_hk.clone(), HANDSHAKE_TIMEOUT).await;

    let err = match result {
        Ok(_) => panic!("当前 catplay rx 锁语义下预期失败（见测试文档）；若翻绿，catplay 已修锁，请更新断言为升级成功形态"),
        Err(err) => err,
    };

    let report = car.report();
    assert!(report.setup_rejected >= 1, "明文 SETUP 应被 403 拒过: {report:?}");
    // 升级路径真实执行：SRP /pair-setup 在两侧落库
    assert!(
        !car.homekit().paired_ids().is_empty(),
        "SRP 配对应在车机侧落库: {:?}",
        car.homekit().paired_ids()
    );
    assert!(
        !phone_hk.paired_ids().is_empty(),
        "SRP 配对应在手机侧落库: {:?}",
        phone_hk.paired_ids()
    );
    // 失败形态：第二次 SETUP 被锁拒绝（453 Not Enough Bandwidth）
    let msg = format!("{err}");
    assert!(msg.contains("453"), "预期 453（会话锁未释放）: {msg}");

    car.shutdown().await;
}
