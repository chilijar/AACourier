//! aacourier：AACourier 守护进程入口。
//!
//! 无参数 = 模拟器 / 调试手机形态（自动拉起 AA head unit server、端口转发、
//! 断线重连）；`--car <ip:port|auto>` 另起 CarPlay 连线；完整选项见 `--help`。

use std::io::Write;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cfg = match aacourier::config::parse_args(&args) {
        Ok(cfg) => cfg,
        Err(msg) => {
            let help = msg.starts_with("aacourier ——");
            let mut out = std::io::stderr();
            let _ = writeln!(out, "{msg}");
            std::process::exit(if help { 0 } else { 2 });
        }
    };
    let summary = aacourier::run(cfg);
    println!(
        "[aacourier] 退出：运行 {}s｜会话 {}｜建链尝试 {}｜回收 head unit server {} 次｜最后结束原因 {:?}｜车机会话 {}",
        summary.ran.as_secs(),
        summary.sessions,
        summary.attempts,
        summary.recycles,
        summary.last_end,
        summary.car_sessions
    );
}
