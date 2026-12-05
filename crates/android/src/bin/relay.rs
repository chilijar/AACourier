//! AA head unit server 的 shell 特权中继（Shizuku 拉起，跑在 shell uid）。
//!
//! 背景（docs/wireless-protocol.md §8.14）：AA 18.1+ 的 head unit server
//! 只伺候 shell/root uid 的本地连接——app uid 被静默丢弃。本中继由 App
//! 经 Shizuku API 以 shell 身份执行：监听 `127.0.0.1:5280`，把流量原样
//! 双向搬运到 `127.0.0.1:5277`——AA server 看到的连接方是 shell ✓。
//!
//! App 侧 aahost 的目标地址改为 5280（见 AaBridgeService 的 Shizuku 分支）。
//! 用法：`librelay.so [listen_port=5280] [target_port=5277]`

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::exit;

fn main() {
    let listen_port: u16 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(5280);
    let target_port: u16 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(5277);

    let listener = match TcpListener::bind(("127.0.0.1", listen_port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("[relay] bind 127.0.0.1:{listen_port} 失败: {e}");
            exit(1);
        }
    };
    eprintln!("[relay] shell-uid 中继已就绪 127.0.0.1:{listen_port} → 127.0.0.1:{target_port}");

    // 预连模式：先占 5277 的槽（AA server 只服务第一个连接——后续的
    // 全进 CLOSE-WAIT 黑洞；必须抢在一切之前），然后等 aahost 接入 5280。
    eprintln!("[relay] 预连 127.0.0.1:{target_port}…");
    let server = loop {
        match TcpStream::connect(("127.0.0.1", target_port)) {
            Ok(s) => {
                eprintln!("[relay] 预连成功（槽已占）");
                break s;
            }
            Err(e) => {
                eprintln!("[relay] 预连重试: {e}");
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        }
    };

    // 等 aahost 接入（一个客户端）
    let client = match listener.accept() {
        Ok((s, _)) => {
            eprintln!("[relay] aahost 已接入——全双工转发");
            s
        }
        Err(e) => {
            eprintln!("[relay] accept 失败: {e}");
            return;
        }
    };
    if let Err(e) = relay(client, server) {
        eprintln!("[relay] 会话结束: {e}");
    }
}

/// 双向搬运（半线程各一个方向——AA 协议全双工 TLS）。
fn relay(client: TcpStream, server: TcpStream) -> std::io::Result<()> {
    let mut client = client;
    let mut server = server;
    let client2 = client.try_clone()?;
    let server2 = server.try_clone()?;

    // 回程：server → client（响应回传——原 bug：双向都写成了 client→server，
    // 响应全黑洞）
    let down = std::thread::spawn(move || {
        let mut client = client2;
        let mut server = server2;
        let _ = copy(&mut server, &mut client);
        let _ = client.shutdown(std::net::Shutdown::Write);
    });
    let _ = copy(&mut client, &mut server);
    let _ = server.shutdown(std::net::Shutdown::Write);
    let _ = down.join();
    Ok(())
}

fn copy(from: &mut TcpStream, to: &mut TcpStream) -> std::io::Result<u64> {
    let mut buf = [0u8; 16384];
    let mut total = 0u64;
    loop {
        let n = from.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        to.write_all(&buf[..n])?;
        total += n as u64;
    }
}
