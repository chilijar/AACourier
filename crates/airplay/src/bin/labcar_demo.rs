//! labcar-demo：起一个实验室 AirPlay 车机，打印地址，等手机角色连上来完成握手。
//!
//! 用法：`labcar-demo [模式]`（模式 = lenient | enforce | prepaired，默认 lenient）。
//! 与 `courier-air-demo` 配对使用：后者连本进程打印的地址。

use std::time::{Duration, Instant};

use airplay::labcar::{LabCar, LabMode};
use catplay_util::AsyncShutdown;

#[tokio::main]
async fn main() {
    let mode = match std::env::args().nth(1).unwrap_or_default().as_str() {
        "enforce" => LabMode::EnforcePairing,
        "prepaired" => LabMode::PrePaired,
        _ => LabMode::Lenient,
    };
    let mut car = LabCar::spawn(mode).unwrap_or_else(|e| panic!("labcar: {e}"));
    println!("[labcar] 模式 {mode:?}，监听 {}（等 courier-air-demo 连接）", car.addr());

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let report = car.report();
        if report.info_served {
            break;
        }
        if report.setup_rejected > 0 {
            println!("[labcar] 已拒绝未配对 SETUP ×{}（等配对升级）", report.setup_rejected);
        }
        if Instant::now() > deadline {
            println!("[labcar] 60s 内未见握手完成，收尾");
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // 给事件通道一点时间
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("\n[labcar] ===== 车机侧报告 ===== {:#?}", car.report());
    let ok = car.report().info_served;
    car.shutdown().await;
    if ok {
        println!("[labcar] 握手完成 🎉");
    } else {
        println!("[labcar] 握手未完成");
        std::process::exit(1);
    }
}
