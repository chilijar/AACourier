//! 用手写的 RFCOMM 帧对拍完整引导顺序，不复用被测编码器生成期望值。

use std::io::{self, Cursor, Read, Write};

use aahost::wireless::{bootstrap, BootstrapError, WifiBootstrap};

const START: &[u8] = b"\x00\x11\x00\x01\x0a\x0c192.168.50.1\x10\x9d\x29";
const INFO: &[u8] =
    b"\x00\x27\x00\x03\x0a\x04Test\x12\x08testpass\x1a\x1102:11:22:33:44:55\x20\x08\x28\x01";
const INFO_REQUEST: &[u8] = b"\x00\x00\x00\x02";
const START_OK: &[u8] = b"\x00\x02\x00\x07\x18\x00";
const CONNECTED: &[u8] = b"\x00\x02\x00\x06\x08\x00";

fn config() -> WifiBootstrap<'static> {
    WifiBootstrap {
        endpoint: "192.168.50.1:5277".parse().unwrap(),
        ssid: "Test",
        key: "testpass",
        bssid: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
    }
}

/// 每次只传一个字节，并在读每个手机帧前核对车机已写出的全部数据。
struct Phone {
    stages: Vec<(&'static [u8], &'static [u8])>,
    stage: usize,
    read: Cursor<&'static [u8]>,
    written: Vec<u8>,
}

impl Phone {
    fn new(stages: &[(&'static [u8], &'static [u8])]) -> Self {
        Self {
            stages: stages.to_vec(),
            stage: 0,
            read: Cursor::new(&[]),
            written: Vec::new(),
        }
    }
}

impl Read for Phone {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read.position() as usize == self.read.get_ref().len() {
            let Some(&(expected, reply)) = self.stages.get(self.stage) else {
                return Ok(0);
            };
            assert_eq!(self.written, expected, "第 {} 段的车机输出", self.stage);
            self.written.clear();
            self.read = Cursor::new(reply);
            self.stage += 1;
        }
        self.read.read(&mut buf[..1])
    }
}

impl Write for Phone {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.written.push(buf[0]);
        Ok(1)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn starts_projection_and_sends_credentials_again_if_requested() {
    let mut phone = Phone::new(&[
        (START, b"\x00\x02\x00\x08\x08\x2a"),
        (b"\x00\x02\x00\x09\x08\x2a", INFO_REQUEST),
        (INFO, INFO_REQUEST),
        (INFO, START_OK),
        (b"", CONNECTED),
    ]);
    bootstrap(&mut phone, &config()).unwrap();
    assert_eq!(phone.stage, 5);
    assert!(phone.written.is_empty());
}

#[test]
fn reports_phone_rejection_with_signed_status() {
    // ConnectStatus(-3): 手机拒绝热点口令。
    let mut phone = Phone::new(&[
        (START, INFO_REQUEST),
        (INFO, START_OK),
        (
            b"",
            b"\x00\x0b\x00\x06\x08\xfd\xff\xff\xff\xff\xff\xff\xff\xff\x01",
        ),
    ]);
    assert!(matches!(
        bootstrap(&mut phone, &config()),
        Err(BootstrapError::Rejected { id: 6, status: -3 })
    ));
}

#[test]
fn missing_status_or_wrong_message_cannot_advance_exchange() {
    let mut phone = Phone::new(&[(START, INFO_REQUEST), (INFO, b"\x00\x00\x00\x07")]);
    assert!(matches!(
        bootstrap(&mut phone, &config()),
        Err(BootstrapError::InvalidStatus { id: 7 })
    ));
    let mut phone = Phone::new(&[(START, START_OK)]);
    assert!(matches!(
        bootstrap(&mut phone, &config()),
        Err(BootstrapError::UnexpectedMessage {
            expected: 2,
            actual: 7
        })
    ));
    assert!(phone.written.is_empty(), "不能发出热点口令");
}

#[test]
fn rejects_bad_config_and_truncated_frames() {
    let mut phone = Phone::new(&[]);
    let mut invalid = config();
    invalid.key = "short";
    assert!(matches!(
        bootstrap(&mut phone, &invalid),
        Err(BootstrapError::InvalidConfig(_))
    ));
    assert!(phone.written.is_empty());

    let mut phone = Phone::new(&[(START, b"\x00\x02\x00\x02\x08")]);
    let Err(BootstrapError::Io(error)) = bootstrap(&mut phone, &config()) else {
        panic!("截断的帧必须报告 I/O 错误");
    };
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
}
