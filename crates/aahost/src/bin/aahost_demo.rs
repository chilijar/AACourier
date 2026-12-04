//! aahost-demo：连本机 AA head unit server（5277/5278），跑握手 + 通道层，
//! 打印收到的每一条消息（明文日志——我们是 TLS 端点）。
//!
//! 用法：`aahost-demo [addr]`（默认 127.0.0.1:5278 = adb forward 直连模拟器；
//! 传 5277 则经抓包代理）。环境就绪链见 PLAN/amapilot AGENTS.md
//! （模拟器 + AA head unit server 开启 + adb forward）。

use std::time::Duration;

use aahost::session::AaHostSession;

fn main() {
    let addr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:5278".into());
    let mut session = AaHostSession::connect(&addr, Duration::from_secs(20))
        .unwrap_or_else(|e| panic!("connect {addr}: {e:?}"));

    println!("[aahost] 已连接，版本交换 + TLS + AUTH_COMPLETE 完成");
    let report = session.run(Duration::from_secs(30));
    // 打印最近的消息日志（最多 30 条）
    println!("\n[aahost] ===== 消息流（最近 30 条） =====");
    for e in report.log.iter().rev().take(30).rev() {
        let dir = if e.dir == aahost::session::Direction::Tx { "→" } else { "←" };
        println!(
            "  {dir} ch{} 0x{:04X} {}B {}",
            e.channel,
            e.msg_type,
            e.size,
            if e.encrypted { "ENC" } else { "PLAIN" }
        );
    }
    println!("\n[aahost] ===== 会话摘要 ===== {report:#?}");
    let ok = report.version_negotiated && report.tls_established;
    if ok {
        println!("[aahost] AA 宿主握手 OK 🎉（版本交换 + TLS 隧道建立 + AUTH_COMPLETE）");
    } else {
        println!("[aahost] 未完成");
        std::process::exit(1);
    }
}
