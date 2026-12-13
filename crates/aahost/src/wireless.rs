//! AA 无线投影的 RFCOMM 引导（WPP），与 TCP 上的 AA 会话分开。
//!
//! 线序与消息编号取自 aa-proxy-rs 的 `send_params`（35a266d）；
//! 手机应答的状态字段同时与 aasdk 的 `aap_protobuf/aaw`（9bf6adf）对照。

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};

use prost::Message;

const WIFI_START_REQUEST: u16 = 1;
const WIFI_INFO_REQUEST: u16 = 2;
const WIFI_INFO_RESPONSE: u16 = 3;
const WIFI_CONNECT_STATUS: u16 = 6;
const WIFI_START_RESPONSE: u16 = 7;
const WIFI_PING_REQUEST: u16 = 8;
const WIFI_PING_RESPONSE: u16 = 9;

// aa-proxy-rs 的 RFCOMM WifiInfoResponse 使用这组编号；不要复用 TCP 服务的枚举。
const WPA2_PERSONAL: i32 = 8;
const DYNAMIC_AP: i32 = 1;

/// 手机侧 WPA2-Personal 热点及 AA TCP 监听地址。
pub struct WifiBootstrap<'a> {
    /// 告知手机的热点侧本地 IPv4 和监听端口。
    pub endpoint: SocketAddrV4,
    /// 热点名称（UTF-8，1–32 字节）。
    pub ssid: &'a str,
    /// WPA2 口令（8–63 可打印 ASCII 字符，或 64 位十六进制 PSK）。
    pub key: &'a str,
    /// 热点的实际 BSSID。
    pub bssid: [u8; 6],
}

/// 一次蓝牙引导失败的原因，不包含热点口令或手机返回的自由文本。
#[derive(Debug, thiserror::Error)]
pub enum BootstrapError {
    /// 本地配置无效。
    #[error("无线 AA 配置无效：{0}")]
    InvalidConfig(&'static str),
    /// 传输断开、超时或读写失败。
    #[error("无线 AA 读写失败：{0}")]
    Io(#[from] io::Error),
    /// 手机在当前阶段发来了非预期帧。
    #[error("无线 AA 应收到消息 {expected}，实际收到 {actual}")]
    UnexpectedMessage { expected: u16, actual: u16 },
    /// 手机返回了无效的 protobuf 或没有提供状态字段。
    #[error("无线 AA 消息 {id} 无法读取状态")]
    InvalidStatus { id: u16 },
    /// 手机报告了非零状态码。
    #[error("无线 AA 消息 {id} 报告失败，状态 {status}")]
    Rejected { id: u16, status: i32 },
}

/// 在已配对且获授权的蓝牙字节流上引导手机入网。
///
/// 调用前需先启用热点与投影 TCP 监听，并由调用方为流设置整个交换的读写期限。
/// 返回成功代表手机报告已连上 Wi-Fi；投影会话仍应从 TCP 监听端接收。
pub fn bootstrap(
    stream: &mut (impl Read + Write),
    config: &WifiBootstrap<'_>,
) -> Result<(), BootstrapError> {
    validate(config)?;
    let request = StartRequest {
        ip_address: config.endpoint.ip().to_string(),
        port: config.endpoint.port().into(),
    };
    let [a, b, c, d, e, f] = config.bssid;
    let info = InfoResponse {
        ssid: config.ssid.to_owned(),
        key: config.key.to_owned(),
        bssid: format!("{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}"),
        security_mode: WPA2_PERSONAL,
        access_point_type: DYNAMIC_AP,
    }
    .encode_to_vec();

    write_frame(stream, WIFI_START_REQUEST, &request.encode_to_vec())?;
    await_frame(stream, WIFI_INFO_REQUEST, None)?;
    write_frame(stream, WIFI_INFO_RESPONSE, &info)?;
    let start = await_frame(stream, WIFI_START_RESPONSE, Some(&info))?;
    check_status(
        WIFI_START_RESPONSE,
        StartResponse::decode(start.as_slice()).map(|m| m.status),
    )?;
    let connected = await_frame(stream, WIFI_CONNECT_STATUS, None)?;
    check_status(
        WIFI_CONNECT_STATUS,
        ConnectStatus::decode(connected.as_slice()).map(|m| m.status),
    )
}

fn validate(config: &WifiBootstrap<'_>) -> Result<(), BootstrapError> {
    let ip = config.endpoint.ip();
    if ip.is_unspecified()
        || ip.is_multicast()
        || *ip == Ipv4Addr::BROADCAST
        || config.endpoint.port() == 0
    {
        return Err(BootstrapError::InvalidConfig(
            "需要可告知手机的 IPv4 地址与非零端口",
        ));
    }
    if !(1..=32).contains(&config.ssid.len()) || config.ssid.contains('\0') {
        return Err(BootstrapError::InvalidConfig(
            "SSID 须为 1–32 字节且不含 NUL",
        ));
    }
    let key = config.key.as_bytes();
    let passphrase =
        (8..=63).contains(&key.len()) && key.iter().all(|byte| (b' '..=b'~').contains(byte));
    let raw_psk = key.len() == 64 && key.iter().all(u8::is_ascii_hexdigit);
    if !passphrase && !raw_psk {
        return Err(BootstrapError::InvalidConfig("WPA2 口令格式不正确"));
    }
    if config.bssid == [0; 6] || config.bssid[0] & 1 != 0 {
        return Err(BootstrapError::InvalidConfig("BSSID 须为非零单播地址"));
    }
    Ok(())
}

fn write_frame(stream: &mut impl Write, id: u16, payload: &[u8]) -> io::Result<()> {
    // 本端消息很短；回显的 ping 也已经被入站 u16 长度限制。
    let len = u16::try_from(payload.len()).map_err(io::Error::other)?;
    stream.write_all(&len.to_be_bytes())?;
    stream.write_all(&id.to_be_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

fn await_frame(
    stream: &mut (impl Read + Write),
    expected: u16,
    wifi_info_retry: Option<&[u8]>,
) -> Result<Vec<u8>, BootstrapError> {
    loop {
        let mut header = [0; 4];
        stream.read_exact(&mut header)?;
        let [len_hi, len_lo, id_hi, id_lo] = header;
        let id = u16::from_be_bytes([id_hi, id_lo]);
        let mut payload = vec![0; usize::from(u16::from_be_bytes([len_hi, len_lo]))];
        stream.read_exact(&mut payload)?;
        if id == expected {
            return Ok(payload);
        }
        match (id, wifi_info_retry) {
            (WIFI_PING_REQUEST, _) => write_frame(stream, WIFI_PING_RESPONSE, &payload)?,
            (WIFI_PING_RESPONSE, _) => (),
            (WIFI_INFO_REQUEST, Some(info)) => write_frame(stream, WIFI_INFO_RESPONSE, info)?,
            _ => {
                return Err(BootstrapError::UnexpectedMessage {
                    expected,
                    actual: id,
                })
            }
        }
    }
}

fn check_status(
    id: u16,
    status: Result<Option<i32>, prost::DecodeError>,
) -> Result<(), BootstrapError> {
    match status {
        Ok(Some(0)) => Ok(()),
        Ok(Some(status)) => Err(BootstrapError::Rejected { id, status }),
        _ => Err(BootstrapError::InvalidStatus { id }),
    }
}

#[derive(Message)]
struct StartRequest {
    #[prost(string, required, tag = "1")]
    ip_address: String,
    #[prost(uint32, required, tag = "2")]
    port: u32,
}

#[derive(Message)]
struct InfoResponse {
    #[prost(string, required, tag = "1")]
    ssid: String,
    #[prost(string, required, tag = "2")]
    key: String,
    #[prost(string, required, tag = "3")]
    bssid: String,
    #[prost(int32, required, tag = "4")]
    security_mode: i32,
    #[prost(int32, required, tag = "5")]
    access_point_type: i32,
}

// 用 Option 区分「没有状态」与「明确报告成功 (0)」。
#[derive(Message)]
struct StartResponse {
    #[prost(int32, optional, tag = "3")]
    status: Option<i32>,
}

#[derive(Message)]
struct ConnectStatus {
    #[prost(int32, optional, tag = "1")]
    status: Option<i32>,
}
