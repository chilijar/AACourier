//! 集成测试的公共小件（多个测试二进制共用，单个二进制里可能用不到全部）。
#![allow(dead_code)]

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use aacourier::carlink::{CarLink, CarStatus};

/// 异步轮询连线状态：满足条件或超时时返回当时的状态。
///
/// 车机侧任务跑在测试自己的 tokio 运行时上，所以这里必须 `await` 让出，
/// 不能用阻塞式轮询。
pub async fn wait_for(link: &CarLink, timeout: Duration, ready: impl Fn(&CarStatus) -> bool) -> CarStatus {
    let start = Instant::now();
    loop {
        let status = link.status();
        if ready(&status) || start.elapsed() >= timeout {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// 一个当前空闲的本地地址（绑一下 0 号端口再放开）。
pub fn unused_addr() -> SocketAddr {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind")
        .local_addr()
        .expect("local addr")
}

/// 本次测试专用的临时目录（调用方负责清理）。
pub fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aacourier-carlink-{}-{}", tag, std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}
