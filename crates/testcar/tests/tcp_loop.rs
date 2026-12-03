//! wire 级闭环集成测试：courier（真实 CourierSession + TCP）↔ testcar（假车机）。
//!
//! 两个线程、两条 TCP 流，跑完整脚本：DETECT/SYN 握手 → 0x5200 订阅 → 固定信件
//! （0x5202/0x5204/0x5201）→ 语义校验 → 0x5203 停订。CI 资产，零外部进程。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use courier::run_fixed_letter;
use testcar::drive_car;

#[test]
fn wire_loop_fixed_letter_over_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();

    let car = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        drive_car(&mut stream, Duration::from_secs(10))
    });

    let mut courier_stream = TcpStream::connect(addr).expect("connect");
    let _ = courier_stream.set_read_timeout(Some(Duration::from_millis(200)));
    let summary = run_fixed_letter(&mut courier_stream, Duration::from_secs(10)).expect("run");

    let verdict = car.join().expect("car thread");

    // courier 侧摘要
    assert!(summary.link_established, "SYN-ACK 握手: {summary:?}");
    assert!(summary.authenticated, "认证（宽放）完成: {summary:?}");
    assert!(summary.identified, "识别完成: {summary:?}");
    assert!(summary.rgi_supported, "车机应声明 RGI 能力: {summary:?}");
    assert!(
        summary.wifi_config.is_some(),
        "无线配对应完成 WiFi 交接: {summary:?}"
    );
    assert_eq!(
        summary.wifi_config.as_ref().unwrap().ssid,
        "BMW-CarPlay-5G"
    );
    assert!(summary.subscribed);
    assert_eq!(summary.letter_sent, 3, "固定信件应为 3 个链路包: {summary:?}");
    assert!(summary.unsubscribed);

    // 车机侧判定
    assert!(verdict.link_up, "车机侧确认链路建立");
    assert!(
        verdict.all_ok(),
        "校验失败: {:?}",
        verdict.failures().iter().map(|c| c.name.clone()).collect::<Vec<_>>()
    );
}

/// 字节滴灌：写出按 7 字节一段（模拟分片 TCP），验证会话的残包缓冲与流式容错。
#[test]
fn wire_loop_survives_byte_drip() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().unwrap();

    let car = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        drive_car(&mut stream, Duration::from_secs(15))
    });

    let mut stream = TcpStream::connect(addr).expect("connect");
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let mut drip = DripStream { inner: &mut stream };
    let summary = run_fixed_letter(&mut drip, Duration::from_secs(15)).expect("run");
    assert_eq!(summary.letter_sent, 3);

    let verdict = car.join().expect("car thread");
    assert!(verdict.all_ok(), "滴灌传输下校验失败: {:?}", verdict.failures());
}

/// 按固定小片写出的流包装。
struct DripStream<'a> {
    inner: &'a mut TcpStream,
}

impl Write for DripStream<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = buf.len().min(7);
        self.inner.write(&buf[..n])
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl Read for DripStream<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}
