//! refcar 可执行件：监听 TCP，用 carplayd 参照实现跑一轮对拍，打印判定。
//!
//! 用法：`refcar [addr]`（默认 127.0.0.1:45655）。配对使用：`courier-demo <addr>`。

use std::net::TcpListener;
use std::time::Duration;

fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:45655".into());
    let listener = TcpListener::bind(&addr).unwrap_or_else(|e| panic!("listen {addr}: {e}"));
    println!("[refcar] listening on {addr} (carplayd 参照实现驱动), waiting for courier ...");
    let (mut stream, peer) = listener.accept().unwrap_or_else(|e| panic!("accept: {e}"));
    println!("[refcar] courier connected: {peer}");

    let verdict = refcar::drive_refcar(&mut stream, Duration::from_secs(10));

    println!("\n[refcar] ===== 对拍判定 =====");
    println!("[refcar] 链路建立（SYN-ACK）: {}", if verdict.link_up { "✓" } else { "✗" });
    println!("[refcar] 识别完成（0x1D02）: {}", if verdict.identified { "✓" } else { "✗" });
    println!("[refcar] 消息序列: {:04X?}", verdict.message_ids);
    for c in &verdict.checks {
        println!("[refcar]   {} {} — {}", if c.ok { "✓" } else { "✗" }, c.name, c.detail);
    }
    if verdict.all_ok() {
        println!("\n[refcar] 对拍通过：参照实现（真机验证级）接受我们的信件 🎉");
        std::process::exit(0);
    } else {
        println!("\n[refcar] 失败 {} 项", verdict.failures().len());
        std::process::exit(1);
    }
}
