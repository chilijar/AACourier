//! 参照对拍集成测试：courier（我们的实现）↔ refcar（carplayd 参照实现驱动）。
//!
//! 这是 L0 的最高级别验证：链路成帧、识别握手、订阅、信件编码全部由对方用
//! 设备级验证的参照代码检验。通过 = 我们的协议栈与真 iPhone 行为兼容。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use courier::run_fixed_letter;
use refcar::drive_refcar;

#[test]
fn courier_vs_reference_implementation() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();

    let car = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        drive_refcar(&mut stream, Duration::from_secs(10))
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let summary = run_fixed_letter(&mut stream, Duration::from_secs(10)).expect("run");
    let _ = stream.flush();

    let verdict = car.join().expect("refcar thread");

    assert!(summary.link_established, "我方：链路建立 {summary:?}");
    assert!(summary.identified, "我方：识别完成 {summary:?}");
    assert!(summary.rgi_supported, "我方：参照车机声明了 RGI {summary:?}");
    assert!(summary.letter_sent == 3, "我方：信件 3 包 {summary:?}");
    assert!(summary.unsubscribed, "我方：收到停订 {summary:?}");

    assert!(verdict.link_up, "对拍：链路建立");
    assert!(verdict.identified, "对拍：识别完成");
    assert!(
        verdict.all_ok(),
        "对拍失败: {:?}",
        verdict.failures().iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    );
}
