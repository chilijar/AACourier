//! 无线配对面：WiFi 凭据交接（0x5702/0x5703）。
//!
//! 无线 CarPlay 的手机侧义务（来源：catplay `core/catplay_csm/src/msg/iap2.rs`，
//! 其 rx 配件实现与真 iPhone 互操作）：
//! 手机在识别完成后向车机发 `0x5702`（空体）请求 WiFi 配置；车机以 `0x5703`
//! 交出 SSID/密码/安全类型/信道，手机随后加入车机网络并把 iAP2 会话
//! 迁移到 WiFi 上的 AirPlay RTSP 承载。
//!
//! 车机是否支持无线：其 Identify 声明的 sendmsgs 含 0x5703（且 recvmsgs 含 0x5702）。

use rgi::tlv::{parse_groups, utf8_lossy};

/// 无线配对面消息 ID。
pub mod msg_id {
    /// WirelessCarPlayUpdate — 手机→车机，报告无线 CarPlay 可用状态。
    pub const WIRELESS_CARPLAY_UPDATE: u16 = 0x4E0D;
    /// RequestAccessoryWiFiConfigurationInformation — 手机→车机，空体。
    pub const REQUEST_WIFI_CONFIG: u16 = 0x5702;
    /// AccessoryWiFiConfigurationInformation — 车机→手机，WiFi 凭据。
    pub const WIFI_CONFIG: u16 = 0x5703;
}

/// 0x5703 参数 ID。
pub mod pid_wifi {
    /// Wi-Fi SSID（utf8）。
    pub const SSID: u16 = 1;
    /// 密码（utf8，SecurityType 非 None 时必有）。
    pub const PASSPHRASE: u16 = 2;
    /// 安全类型（0=None / 1=WEP / 2=WPA2/WPA3 过渡）。
    pub const SECURITY_TYPE: u16 = 3;
    /// 信道（u8；40/80MHz 时为主信道）。
    pub const CHANNEL: u16 = 4;
}

/// 安全类型（catplay AccessoryWiFiConfigurationSecurityType）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WifiSecurity {
    #[default]
    None,
    Wep,
    /// WPA2 Personal / WPA3 Personal 过渡模式（车机 CarPlay 热点的主流形态）。
    Wpa2Wpa3Transition,
}

impl WifiSecurity {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::Wep),
            2 => Some(Self::Wpa2Wpa3Transition),
            _ => None,
        }
    }
}

/// 车机交出的 WiFi 配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiConfig {
    pub ssid: String,
    pub passphrase: Option<String>,
    pub security: Option<WifiSecurity>,
    pub channel: Option<u8>,
}

/// 解析 0x5703 体（TLV 组序列）。坏字段忽略。
pub fn parse_wifi_config(body: &[u8]) -> Option<WifiConfig> {
    let groups = parse_groups(body).ok()?;
    let mut ssid = None;
    let mut passphrase = None;
    let mut security = None;
    let mut channel = None;
    for (pid, val) in groups {
        match pid {
            pid_wifi::SSID => ssid = utf8_lossy(val),
            pid_wifi::PASSPHRASE => passphrase = utf8_lossy(val),
            pid_wifi::SECURITY_TYPE if !val.is_empty() => {
                security = WifiSecurity::from_u8(val[0]);
            }
            pid_wifi::CHANNEL if !val.is_empty() => channel = Some(val[0]),
            _ => {}
        }
    }
    ssid.map(|ssid| WifiConfig { ssid, passphrase, security, channel })
}

use rgi::tlv::TlvBuf;

/// 0x4E0D：参数 0 是一字节状态枚举，1 = Available。
pub fn build_wireless_carplay_update() -> Vec<u8> {
    let mut body = TlvBuf::new();
    body.push_u8(0, 1);
    body.into_bytes()
}

/// 0x5702 请求体：空。
pub fn build_request_wifi_config() -> Vec<u8> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_0x5703_full() {
        let mut t = TlvBuf::new();
        t.push_utf8(pid_wifi::SSID, "BMW-CarPlay-5G");
        t.push_utf8(pid_wifi::PASSPHRASE, "test-pass-123");
        t.push_u8(pid_wifi::SECURITY_TYPE, 2);
        t.push_u8(pid_wifi::CHANNEL, 149);
        let cfg = parse_wifi_config(t.as_bytes()).unwrap();
        assert_eq!(cfg.ssid, "BMW-CarPlay-5G");
        assert_eq!(cfg.passphrase.as_deref(), Some("test-pass-123"));
        assert_eq!(cfg.security, Some(WifiSecurity::Wpa2Wpa3Transition));
        assert_eq!(cfg.channel, Some(149));
    }

    #[test]
    fn parse_0x5703_open_network() {
        let mut t = TlvBuf::new();
        t.push_utf8(pid_wifi::SSID, "CarPlay-Open");
        t.push_u8(pid_wifi::SECURITY_TYPE, 0);
        let cfg = parse_wifi_config(t.as_bytes()).unwrap();
        assert_eq!(cfg.ssid, "CarPlay-Open");
        assert_eq!(cfg.passphrase, None);
        assert_eq!(cfg.security, Some(WifiSecurity::None));
        assert_eq!(cfg.channel, None);
    }

    #[test]
    fn parse_0x5703_missing_ssid_is_none() {
        let mut t = TlvBuf::new();
        t.push_u8(pid_wifi::CHANNEL, 36);
        assert!(parse_wifi_config(t.as_bytes()).is_none());
    }
}
