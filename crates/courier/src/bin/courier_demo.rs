//! courier-demo：连 testcar（假车机），跑一轮固定信件交互。
//!
//! 用法：`courier-demo [addr]`（默认 127.0.0.1:45654）。

use std::net::TcpStream;
use std::time::Duration;

fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:45654".into());
    let mut stream = TcpStream::connect(&addr).unwrap_or_else(|e| panic!("connect {addr}: {e}"));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    println!("[courier] connected to {addr}");
    let summary = courier::run_fixed_letter(&mut stream, Duration::from_secs(10))
        .unwrap_or_else(|e| panic!("run: {e}"));
    println!("\n[courier] ===== 摘要 ===== {summary:?}");
    let ok = summary.link_established && summary.subscribed && summary.letter_sent == 3
        && summary.unsubscribed;
    if ok {
        println!("[courier] 全链路 OK 🎉");
    } else {
        println!("[courier] 未完成");
        std::process::exit(1);
    }
}
