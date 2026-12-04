//! courier-live-demo：**1c 真数据全链**——单进程三角色合体。
//!
//! - labcar（车侧）：AirPlay 车机 + iAP2 隧道，`CarTunnelMode::Live`（真数据流
//!   逐消息结构校验，见 NoRouteSet 停订，超时由本 demo 收尾）；
//! - aahost（AA 宿主）：同步线程连本机 5277/5278，收 amapilot 经 AA 推来的
//!   ch6 NavigationStatus（Trip）→ Trip→RGI 映射 → 信件经 mpsc 投给隧道；
//! - courier（手机角色）：AirPlay 会话 + iAP2 控制隧道 `run_live` 泵。
//!
//! 用法：`courier-live-demo [aa-addr] [run-secs]`（默认 127.0.0.1:5278、120s）。
//! 环境就绪链：模拟器 + AA head unit server（首连授权已过）+ adb forward 5278 +
//! amapilot 导航在跑（外部驱动：手机分享 intent 设目的地 + AATAPFILE 点选路行，
//! 见 docs/wireless-protocol.md §8.5 的全自动脚本链）。

use std::time::Duration;

use airplay::client;
use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::{self, CarTunnelMode};
use aahost::session::AaHostSession;

#[tokio::main]
async fn main() {
    let aa_addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:5278".into());
    let run_secs: u64 = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);

    // ① labcar：车侧（Live 校验模式——真数据流）
    let mut car = LabCar::spawn_full(
        LabMode::Lenient,
        catplay_hap::HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .unwrap_or_else(|e| panic!("labcar: {e}"));
    println!("[live] labcar 起车（Live 模式），监听 {}", car.addr());

    // ② aahost 线程：AA 宿主连 5278 → ch6 → 映射 → 信件进 std mpsc
    let (std_tx, std_rx) = std::sync::mpsc::channel::<rgi::Letter>();
    // tokio 桥：std mpsc → tokio mpsc（run_live 的信件入口）
    let (tokio_tx, tokio_rx) = tokio::sync::mpsc::channel::<rgi::Letter>(64);
    std::thread::spawn(move || {
        while let Ok(letter) = std_rx.recv() {
            if tokio_tx.blocking_send(letter).is_err() {
                break; // 隧道收尾
            }
        }
    });
    let aa_addr2 = aa_addr.clone();
    std::thread::spawn(move || {
        let mut session =
            match AaHostSession::connect(&aa_addr2, Duration::from_secs(20)) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[live] aahost 连接失败 {aa_addr2}: {e:?}");
                    return;
                }
            };
        eprintln!("[live] aahost 已连接（版本交换 + TLS + AUTH_COMPLETE）");
        session.set_letter_sink(std_tx);
        let report = session.run(Duration::from_secs(run_secs + 10));
        eprintln!(
            "[live] aahost 会话结束：ch6 信件 {} 条，NAV 快照拍 {} 次",
            report.nav_letters, report.nav_positions
        );
    });

    // ③ courier：手机角色连 labcar → run_live 隧道
    println!("[live] courier 连接 labcar …");
    let session = client::connect(car.addr(), catplay_hap::HomekitStorageFile::memory(), Duration::from_secs(30))
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let summary = client::summarize(&session);
    println!("[live] AirPlay 会话建立：{summary:?}");

    println!("[live] 起 iAP2 控制隧道（live 真数据流，{}s 收尾）…", run_secs);
    // 超时（TunnelError::Timeout）是正常收尾形态（真导航不会自然停订）；
    // 车侧 NoRouteSet 停订（导航结束）则是优雅收尾——两者都取车侧报告判定。
    let _tunnel = tunnel::run_live(&session, tokio_rx, Duration::from_secs(run_secs)).await;
    drop(session);

    // ④ 车侧报告：真数据信件的结构校验结果
    tokio::time::sleep(Duration::from_millis(300)).await;
    let tunnel_report = car.tunnel_report();
    println!("\n[live] ===== 车侧隧道报告 ===== {tunnel_report:#?}");
    let ok = tunnel_report.identified
        && tunnel_report.subscribed
        && !tunnel_report.letters.is_empty()
        && tunnel_report.checks.iter().all(|c| c.ok);
    // LabCar::shutdown 是私有方法（demo 侧用 drop 收尾，同 courier-air-demo
    // 对 catplay Proxy::shutdown 恐慌 bug 的绕开姿势）
    drop(car);
    if ok {
        println!(
            "[live] 真数据全链 OK 🎉（收信 {} 封：{:?}）",
            tunnel_report.letters.len(),
            tunnel_report.letters
        );
    } else {
        println!(
            "[live] 未完成（identified={} subscribed={} letters={} 失败校验={:?}）",
            tunnel_report.identified,
            tunnel_report.subscribed,
            tunnel_report.letters.len(),
            tunnel_report.failures()
        );
        std::process::exit(1);
    }
}
