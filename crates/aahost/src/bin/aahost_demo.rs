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
    // 环境变量 AATAP="x,y@秒;x,y@秒..."：会话启动 N 秒后向视频坐标 (x,y)
    // 发送触摸点击（ch3 InputReport）——用于点 AA launcher 上的应用图标。
    let taps: Vec<(u32, u32, u64)> = std::env::var("AATAP")
        .map(|s| {
            s.split(';')
                .filter_map(|item| {
                    let item = item.trim();
                    let (xy, at) = item.split_once('@')?;
                    let (x, y) = xy.split_once(',')?;
                    Some((x.trim().parse().ok()?, y.trim().parse().ok()?, at.trim().parse().ok()?))
                })
                .collect()
        })
        .unwrap_or_default();
    let run_secs: u64 = std::env::var("AARUN")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(30);

    let mut session = AaHostSession::connect(&addr, Duration::from_secs(20))
        .unwrap_or_else(|e| panic!("connect {addr}: {e:?}"));

    println!("[aahost] 已连接，版本交换 + TLS + AUTH_COMPLETE 完成");
    // AATAPFILE：会话期间轮询该文件（每行 "x,y" 触发一次 send_tap）——
    // 车机屏实时点击通道（宿主输入注入，坐标 = 视频流 800x480 像素系）
    let tapfile = std::env::var("AATAPFILE").ok();
    let start = std::time::Instant::now();
    let mut pending: Vec<(u32, u32, u64)> = taps;
    let mut report = None;
    while report.is_none() {
        let now = start.elapsed().as_secs();
        pending.retain(|(x, y, at)| {
            if now >= *at {
                let _ = session.send_tap(*x, *y);
                println!("[aahost] TAP ({x},{y}) 已发送");
                false
            } else {
                true
            }
        });
        if let Some(tf) = tapfile.as_ref() {
            if let Ok(content) = std::fs::read_to_string(tf) {
                let lines: Vec<&str> = content.lines().filter(|l| !l.trim().is_empty()).collect();
                if !lines.is_empty() {
                    let _ = std::fs::write(tf, "");
                    for line in lines {
                        if let Some((x, y)) = line.trim().split_once(',') {
                            if let (Ok(x), Ok(y)) = (x.trim().parse(), y.trim().parse()) {
                                let _ = session.send_tap(x, y);
                                println!("[aahost] TAPFILE ({x},{y}) 已发送");
                            }
                        }
                    }
                }
            }
        }
        let max_wait = pending.iter().map(|(_, _, at)| *at).min();
        // 每轮泵 2s，留出点击时机
        let r = session.run(Duration::from_secs(2));
        if start.elapsed().as_secs() >= run_secs {
            report = Some(r);
        }
    }
    let report = report.unwrap();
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
