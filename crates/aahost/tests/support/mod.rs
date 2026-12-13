//! 集成测试的替身：假手机（AA 手机侧）与假 adb。

pub mod mock_adb;
pub mod mock_phone;

use std::net::TcpListener;

/// 取一个当前空闲的本地端口（绑定 0 端口后立即释放）。
pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind 0")
        .local_addr()
        .expect("addr")
        .port()
}
