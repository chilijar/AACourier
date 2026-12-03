//! 假车机可执行件：监听 TCP，跑一轮完整校验，打印判定。
//!
//! 用法：`testcar [addr]`（默认 127.0.0.1:45654）。配对使用：`courier-demo` 连过来。

use std::net::TcpListener;
use std::time::Duration;

fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:45654".into());
    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| panic!("listen {addr}: {e}"));
    println!("[testcar] listening on {addr}, waiting for courier ...");
    let (mut stream, peer) = listener
        .accept()
        .unwrap_or_else(|e| panic!("accept: {e}"));
    println!("[testcar] courier connected: {peer}");

    let verdict = testcar::drive_car(&mut stream, Duration::from_secs(10));

    println!("\n[testcar] ===== 判定 =====");
    println!("[testcar] 链路建立（SYN-ACK）: {}", if verdict.link_up { "✓" } else { "✗" });
    println!("[testcar] 消息序列: {:04X?}", verdict.message_ids);
    for c in &verdict.checks {
        println!("[testcar]   {} {} — {}", if c.ok { "✓" } else { "✗" }, c.name, c.detail);
    }
    if verdict.all_ok() {
        println!("\n[testcar] 全部通过：信封全链路 OK 🎉");
        std::process::exit(0);
    } else {
        println!("\n[testcar] 失败 {} 项", verdict.failures().len());
        std::process::exit(1);
    }
}
