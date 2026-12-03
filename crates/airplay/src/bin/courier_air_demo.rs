//! courier-air-demo：以手机角色连 labcar（实验室 AirPlay 车机），完成会话握手
//! 与 W4 控制隧道的一轮信件交互。
//!
//! 用法：`courier-air-demo [addr] [模式]`——addr 用 labcar-demo 打印的地址；
//! 模式 = fixed（默认，单封固定信件）| replay（1b 假导航回放：距离倒数 +
//! 两次转弯 + 到达，13 步 × 400ms 可视节奏）。

use std::time::Duration;

use airplay::client;
use airplay::tunnel;
use rgi::letter::fixed_letter;
use rgi::script::fake_route;

#[tokio::main]
async fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| panic!("用法：courier-air-demo <addr> [fixed|replay]（addr 用 labcar-demo 打印的地址）"));
    let replay = std::env::args().nth(2).as_deref() == Some("replay");
    let peer: std::net::SocketAddr = addr.parse().unwrap_or_else(|e| panic!("addr {addr}: {e}"));
    let homekit = catplay_hap::HomekitStorageFile::memory();

    println!("[air] 连接 {peer} …");
    let session = client::connect(peer, homekit, Duration::from_secs(30))
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let summary = client::summarize(&session);
    println!("[air] 会话建立：{summary:?}");

    // W4：iAP2 控制隧道——识别/认证 → 车机订阅 → 投递 → 停订
    let report = if replay {
        println!("[air] 起 iAP2 控制隧道，回放假导航（1b：距离倒数 + 两次转弯 + 到达）…");
        let script = fake_route(Duration::from_millis(400));
        tunnel::run_script(&session, &script, Duration::from_secs(60)).await
    } else {
        println!("[air] 起 iAP2 控制隧道，投递固定信件 …");
        tunnel::run_tunnel(&session, &fixed_letter(), Duration::from_secs(30)).await
    }
    .unwrap_or_else(|e| panic!("tunnel: {e}"));
    println!("\n[air] ===== 隧道摘要 ===== {report:#?}");

    // 收尾用 drop（catplay 的 Proxy::shutdown 有 abort 后 unwrap 的潜在恐慌，绕开）
    drop(session);

    let ok = summary.car_manufacturer == "AACourier"
        && report.subscribed
        && report.unsubscribed
        && (if replay { report.letters_sent == 17 } else { report.letters_sent == 3 });
    if ok {
        let mode = if replay { "假导航回放（1b）" } else { "固定信件（1a）" };
        println!("[air] AirPlay 会话 + RGI {mode} 隧道全链 OK 🎉");
    } else {
        println!("[air] 隧道未完成");
        std::process::exit(1);
    }
}
