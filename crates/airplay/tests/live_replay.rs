//! L2 端到端回放：真机 ch6 fixture → NavPipeline 信件 → AirPlay 隧道 →
//! labcar 车侧校验。
//!
//! **零模拟器依赖**（区别于 tunnel_handshake 的假导航脚本：数据源是
//! 2026-12-04 真机抓取的 ch6 NavigationStatus 序列固化为 fixture）——
//! CI 可跑的真数据全链回归（PLAN Phase 2 的 L2 层第一块）。

use std::time::Duration;

use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::{self, CarTunnelMode};
use aahost::nav_pipeline::{load_replay, NavPipeline};
use aahost::session::AaHostSession;
use catplay_hap::HomekitStorageFile;

const TIMEOUT: Duration = Duration::from_secs(10);

/// 真机 ch6 序列（新业路掉头 → GPS 跳变 REROUTING → 机动推进 → 距离倒数）
/// 回放产出信件，过 AirPlay 隧道投给 labcar（Live 校验模式）。
#[tokio::test]
async fn real_ch6_fixture_replay_over_tunnel() {
    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let addr = car.addr();

    // ① 回放：fixture → NavPipeline → 信件序列（真数据 → RGI 映射的唯一实现）
    let fixture = include_bytes!("../../aahost/fixtures/nav-replay.bin");
    let msgs = load_replay(fixture);
    assert!(msgs.len() >= 8, "fixture 完整性: {} 条", msgs.len());
    let mut pipeline = NavPipeline::new();
    let mut letters = Vec::new();
    for (mid, body) in &msgs {
        if let Some(l) = pipeline.on_message(*mid, body) {
            if !l.maneuvers.is_empty() || l.route.state.is_some() {
                letters.push(l);
            }
        }
    }
    assert!(
        letters.len() >= 3,
        "真机序列应产出多封信（状态/机动/位置拍）: {}",
        letters.len()
    );

    // ② 信件序列转脚本步（零间隔——回放不等实时节奏）
    let script: Vec<rgi::script::ScriptStep> = letters
        .into_iter()
        .map(|letter| rgi::script::ScriptStep {
            letter,
            interval: Duration::ZERO,
        })
        .collect();

    // ③ 隧道投递（Live 模式：逐消息结构校验 + 容量断言）
    let session = airplay::client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");
    // 真数据流无 Arrived/NoRouteSet 终态——超时收尾是预期形态
    let _report = match tunnel::run_script(&session, &script, TIMEOUT).await {
        Ok(r) => r,
        Err(airplay::tunnel::TunnelError::Timeout(_)) => tunnel::TunnelReport::default(),
        Err(e) => panic!("tunnel: {e:?}"),
    };
    drop(session);

    // ④ 车侧校验：真数据信件全部结构合法（Live 校验器的逐消息 + 容量断言）
    tokio::time::sleep(Duration::from_millis(300)).await;
    let car_tunnel = car.tunnel_report();
    assert!(car_tunnel.identified, "车机识别: {:?}", car_tunnel);
    assert!(car_tunnel.subscribed, "车机订阅: {:?}", car_tunnel);
    assert!(
        !car_tunnel.letters.is_empty(),
        "车机应收真数据信件: {:?}",
        car_tunnel.letters
    );
    assert!(
        car_tunnel.checks.iter().all(|c| c.ok),
        "真数据信件校验失败: {:?}",
        car_tunnel.failures()
    );
    // 车侧收到的消息应含 0x5202（机动）与 0x5201（路线级）——真数据的双形态
    assert!(car_tunnel.letters.iter().any(|id| *id == 0x5202));
    assert!(car_tunnel.letters.iter().any(|id| *id == 0x5201));

    drop(car);
}

/// 编译期锚：session 的 ch6 处理与 NavPipeline 共用实现（防漂移）。
#[test]
fn session_and_pipeline_share_impl() {
    // NavPipeline 是 session ch6 处理的唯一数据通路（session.rs 构造持有）。
    // 此锚确认类型可达且 fixture 装载函数可从 airplay 测试侧使用。
    let fixture = include_bytes!("../../aahost/fixtures/nav-replay.bin");
    let msgs = load_replay(fixture);
    assert!(!msgs.is_empty());
    let _: NavPipeline = NavPipeline::new();
    let _: fn(&mut AaHostSession, std::sync::mpsc::Sender<rgi::Letter>) =
        AaHostSession::set_letter_sink;
}
