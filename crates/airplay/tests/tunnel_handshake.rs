//! W4 集成测试：RGI 信件过 AirPlay 控制隧道（iAP2 over IApSendMessage）。
//!
//! 两条路径：
//! - `rgi_letters_over_airplay_tunnel`（Phase 1a）：单封固定信件。全链：W3 的
//!   AirPlay 会话（TCP → SETUP → /info → 事件通道）之上，iAP2 控制会话隧道建立
//!   （车机引擎发起链路，手机应答）→ 识别（0x1D00/0x1D01 含 RGI 组件声明/0x1D02）
//!   → 认证宽放（0xAA00 族）→ 车机订阅（0x5200）→ 手机投递固定信件
//!   （0x5202 → 0x5204 → 0x5201）→ 车机语义校验 → 停订（0x5203）。
//! - `fake_navigation_replay_over_tunnel`（Phase 1b）：假导航回放脚本（距离倒数 +
//!   两次转弯 + 到达，13 步 17 消息）——验证状态机、更新节奏、车机对消息序列的
//!   接受度（逐消息结构校验 + 序列级状态机校验）。
//!
//! 车机侧校验复用 testcar 同款 TLV 语义断言（crates/rgi 的 pid 常量），证明信件
//! 内容在隧道两端语义无损。

use std::time::Duration;

use airplay::client;
use airplay::labcar::{CarIdentity, LabCar, LabMode};
use airplay::tunnel;
use catplay_hap::HomekitStorageFile;
use catplay_tracing::logger::setup_test_logger;
use catplay_util::AsyncShutdown;
use rgi::letter::fixed_letter;
use rgi::script::{fake_route, message_count};

const TIMEOUT: Duration = Duration::from_secs(30);

#[tokio::test]
async fn rgi_letters_over_airplay_tunnel() {
    setup_test_logger(true);
    let mut car = LabCar::spawn(LabMode::Lenient).expect("labcar");
    let addr = car.addr();

    // W3：AirPlay 会话（含车机侧 init_iap2：引擎已建，DETET/SYN 经命令通道排队）
    let session = client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");
    let summary = client::summarize(&session);
    assert_eq!(summary.car_manufacturer, "AACourier", "会话身份应往返: {summary:?}");

    // W4：iAP2 控制隧道 + 一轮固定信件
    let report = tunnel::run_tunnel(&session, &fixed_letter(), TIMEOUT)
        .await
        .expect("tunnel");

    // 手机侧隧道摘要
    assert!(report.identified, "识别应完成: {report:?}");
    assert!(report.car_rgi_supported, "车机应声明 RGI 能力: {report:?}");
    assert_eq!(report.maneuver_capacity, Some(32), "机动容量声明: {report:?}");
    assert_eq!(report.lane_capacity, Some(6), "车道容量声明: {report:?}");
    assert!(report.authenticated, "认证（宽放）应完成: {report:?}");
    assert!(report.subscribed, "0x5200 订阅应到达: {report:?}");
    assert_eq!(report.letters_sent, 3, "固定信件应为 3 条消息: {report:?}");
    assert!(report.unsubscribed, "0x5203 停订应到达: {report:?}");

    // 车机侧：识别/认证/订阅/信件语义校验/停订全过
    let car_tunnel = car.tunnel_report();
    assert!(
        car_tunnel.all_ok(),
        "车机侧隧道校验失败: letters={:?} failures={:?}",
        car_tunnel.letters,
        car_tunnel.failures().iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    );

    // W4 挂钩事实：open_iap2 在初始 SETUP 中被触发（catplay rx wireless=true）
    let car_report = car.report();
    assert!(car_report.iap2_opened, "open_iap2 应已被触发: {car_report:?}");

    drop(session);
    car.shutdown().await;
}

/// Phase 1b：假导航回放（距离倒数 + 两次转弯 + 到达）过 AirPlay 控制隧道。
///
/// 验证三件事（PLAN §Phase 1b）：
/// - 状态机：RouteSet → 机动段（Initial→Prepare→Execute → 列表推进）→ Arrived
/// - 更新节奏：13 步按 10ms 间隔投递（压缩节奏），17 条消息按序到达
/// - 车机对序列的接受度：逐消息结构校验 + 序列级状态机校验全过
#[tokio::test]
async fn fake_navigation_replay_over_tunnel() {
    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        CarIdentity::default(),
        tunnel::CarTunnelMode::Sequence,
    )
    .expect("labcar");
    let addr = car.addr();

    let session = client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");

    // 1b 脚本：压缩间隔（10ms）× 13 步
    let script = fake_route(Duration::from_millis(10));
    let report = tunnel::run_script(&session, &script, TIMEOUT)
        .await
        .expect("script tunnel");

    // letter builder 精修：车机 Identify 的 recvmsgs 与容量被完整提取
    // （enforce_letter 的过滤/截断依据；labcar 声明全收 + 32 槽/6 车道）
    assert!(
        report.recv_msgs.contains(&rgi::msg::msg_id::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION),
        "labcar 声明收 0x5204: {:?}",
        report.recv_msgs
    );
    assert_eq!(report.identify_caps.maneuver_slots, Some(32));
    assert_eq!(report.identify_caps.lane_slots, Some(6));

    // 手机侧：序列完整投递 + 车机停订
    assert!(report.subscribed, "订阅应到达: {report:?}");
    assert_eq!(
        report.letters_sent,
        message_count(&script),
        "脚本消息应全量投递: {report:?}"
    );
    assert!(report.unsubscribed, "到达后车机应停订: {report:?}");

    // 车机侧：序列级校验（状态机/距离阶梯/机动推进/线序/形态）
    let car_tunnel = car.tunnel_report();
    assert!(car_tunnel.arrived, "车机应见到到达信（state=2）: {:?}", car_tunnel.letters);
    assert_eq!(car_tunnel.letters.len(), message_count(&script), "消息数应与脚本一致");
    assert!(
        car_tunnel.all_ok(),
        "车机侧序列校验失败: failures={:?}",
        car_tunnel.failures().iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    );

    drop(session);
    car.shutdown().await;
}
