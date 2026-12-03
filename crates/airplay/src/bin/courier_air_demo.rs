//! courier-air-demo：以手机角色连 labcar（实验室 AirPlay 车机），完成一次会话握手。
//!
//! 用法：`courier-air-demo [addr]`——addr 用 labcar-demo 打印的地址。

use std::time::Duration;

use airplay::client;

#[tokio::main]
async fn main() {
    let addr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| panic!("用法：courier-air-demo <addr>（labcar-demo 打印的地址）"));
    let peer: std::net::SocketAddr = addr.parse().unwrap_or_else(|e| panic!("addr {addr}: {e}"));
    let homekit = catplay_hap::HomekitStorageFile::memory();

    println!("[air] 连接 {peer} …");
    let session = client::connect(peer, homekit, Duration::from_secs(30))
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let summary = client::summarize(&session);
    println!("[air] 会话建立：{summary:?}");

    // 收尾用 drop（catplay 的 Proxy::shutdown 有 abort 后 unwrap 的潜在恐慌，绕开）
    drop(session);
    let ok = summary.car_manufacturer == "AACourier" && summary.displays >= 1;
    if ok {
        println!("[air] AirPlay 会话握手 OK 🎉（W3 里程碑：TCP → SETUP → /info → 事件通道）");
    } else {
        println!("[air] 会话身份不符：{summary:?}");
        std::process::exit(1);
    }
}
