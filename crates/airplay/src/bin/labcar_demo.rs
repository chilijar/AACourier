//! labcar-demo：起一个实验室 AirPlay 车机，打印地址，等手机角色连上来完成握手。
//!
//! 用法：`labcar-demo [模式]`——模式 = lenient（默认）| enforce | prepaired |
//! seq（1b 序列隧道：车侧接受信件流，见 Arrived 停订）。与 `courier-air-demo`
//! 配对使用（replay 模式配 seq）。

use std::time::{Duration, Instant};

use airplay::labcar::{LabCar, LabMode};
use catplay_util::AsyncShutdown;

/// stderr 日志器（log 门面 → eprintln——LABLOG=1 启用；默认安静）。
struct StderrLogger;
impl log::Log for StderrLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        eprintln!("[catplay:{}] {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

#[tokio::main]
async fn main() {
    if std::env::var("LABLOG").is_ok() {
        let _ = log::set_boxed_logger(Box::new(StderrLogger));
        log::set_max_level(log::LevelFilter::Debug);
    }
    let seq = std::env::args().nth(1).as_deref() == Some("seq");
    let mode = match std::env::args().nth(1).unwrap_or_default().as_str() {
        "enforce" => LabMode::EnforcePairing,
        "prepaired" => LabMode::PrePaired,
        _ => LabMode::Lenient,
    };
    let mut car = LabCar::spawn_full(
        mode,
        catplay_hap::HomekitStorageFile::memory(),
        Default::default(),
        if seq { airplay::tunnel::CarTunnelMode::Sequence } else { airplay::tunnel::CarTunnelMode::SingleLetter },
    )
    .unwrap_or_else(|e| panic!("labcar: {e}"));
    println!(
        "[labcar] 模式 {mode:?}（隧道：{}），监听 {}（等 courier-air-demo 连接）",
        if seq { "序列" } else { "单封信" },
        car.addr()
    );

    let deadline = Instant::now() + Duration::from_secs(60);
    let mut seen_info = false;
    // 完成条件：隧道停订（两种隧道模式都以车机 0x5203 收尾）；仅握手无隧道时
    // 退化为 info_served + 宽限（如 courier-air-demo 未跑隧道的场景）。
    loop {
        let report = car.report();
        let tunnel = car.tunnel_report();
        if !seen_info && report.info_served {
            seen_info = true;
            println!("[labcar] AirPlay 握手完成（等隧道信件交互）");
        }
        if tunnel.unsubscribed {
            break;
        }
        if report.setup_rejected > 0 {
            println!("[labcar] 已拒绝未配对 SETUP ×{}（等配对升级）", report.setup_rejected);
        }
        if Instant::now() > deadline {
            println!("[labcar] 60s 内未完成，收尾");
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 给事件通道一点时间
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("\n[labcar] ===== 车机侧报告 ===== {:#?}", car.report());
    let tunnel_report = car.tunnel_report();
    if tunnel_report.identified || !tunnel_report.letters.is_empty() {
        println!("\n[labcar] ===== 隧道报告 ===== {tunnel_report:#?}");
    }
    let ok = car.report().info_served && tunnel_report.all_ok();
    car.shutdown().await;
    if ok {
        println!("[labcar] 握手 + 信件校验完成 🎉");
    } else {
        println!("[labcar] 握手未完成或信件校验失败: {:?}", tunnel_report.failures());
        std::process::exit(1);
    }
}
