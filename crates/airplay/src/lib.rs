//! # airplay — W3 集成层
//!
//! 以 catplay 的 `catplay_carplay`（AirPlay RTSP 会话/流/控制信道/FairPlay/HAP 配对，
//! vendor/catplay）为基座，构建**手机角色**（AirPlay 客户端/发送方）：
//! mDNS 发现车机 → RTSP 会话 → FairPlay 加密 → 流与事件信道 → iAP2 控制隧道
//! （RGI 信件的无线承载，W4）。
//!
//! 当前状态：基座 vendor 完成，本 crate 为集成层的骨架与 API 地图。
//! W1（经典蓝牙 RFCOMM 发现/配对）与 W2（WiFi 入网）在会话之前，见
//! docs/wireless-protocol.md §5 的分块。

/// catplay_carplay 对外 API 地图（引入进度标记）。
///
/// 依据 catplay_carplay_tx_gadget/src/client.rs（它们的 tx gadget = 对车扮演 iPhone，
/// 即我们同款角色的有线版）的用法梳理：
///
/// | catplay API | 作用 | 我们的使用 |
/// |---|---|---|
/// | `carplay_tx::AirPlayTransmitterBootstrap` | 发送方会话引导（发现后连接） | W3 主入口 |
/// | `carplay_tx::AirPlayTransmitterProxy` | 发送方会话代理（流/事件操作） | 视频/音频/控制 |
/// | `ctrl::CarPlayCtrlServer` | CarPlay 控制信道（手机侧） | RGI 隧道的邻居 |
/// | `common::AirPlayBonjourEntry` | 车机的 Bonjour 服务条目 | mDNS 发现产物 |
/// | `pairing`（catplay_carplay/src/pairing） | HAP/HomeKit 式 AirPlay 配对 | 无线首次配对 |
/// | `rtsp_session::rtsp_transmitter` | RTSP 发送方会话 | 会话核心 |
/// | `rtsp_transport`（frame/cipher codec） | RTSP 成帧与加密编解码 | FairPlay 路径 |
pub mod api_map {
    pub const STATUS: &str = "vendored, integration pending (W3)";
}
