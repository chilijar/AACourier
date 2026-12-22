//! # airplay — W3/W4 集成层：AirPlay 手机角色（发送方）+ RGI 隧道
//!
//! 以 catplay 的 `catplay_carplay`（AirPlay RTSP 会话/流/控制信道/HAP 配对）为基座，
//! 构建**手机角色**（AirPlay 客户端/发送方）：
//!
//! - [`client`]：发起会话（`AirPlayTransmitterProxy::connect`）——TCP 连接 → 初始
//!   SETUP → `/info` → 事件/keep-alive 通道建立；被 403 拒绝时自动升级
//!   `/pair-setup`+`/pair-verify`（HomeKit SRP + Ed25519）后以 ChaCha 重试。
//! - [`labcar`]：实验室车机（rx 侧全真实现，回环 TCP），阶段可观测。
//! - [`tunnel`]：**W4——AirPlay 会话内的 iAP2 控制隧道**（RGI 信件的无线承载）：
//!   识别/认证/订阅/信件投递/停订全链，两侧会话逻辑为我方实现（骑 catplay
//!   link 引擎，帧经 `Command::IApSendMessage` 往返）。[`tunnel::run_idle`]
//!   只做握手、不投递内容（守护进程的 CarPlay 连线）。
//!
//! W1（经典蓝牙 RFCOMM 发现/配对）与 W2（WiFi 入网）在会话之前，见
//! docs/wireless-protocol.md §5 的分块；W3/W4 实测记录见其 §6/§7。
//!
//! **协议事实（读码实证，2026-12-03）**：catplay tx 注释明确 `/auth-setup`（MFiSAP）
//! 从未被接收端强制、对可用会话无用；现代车机（v280+，无线 CarPlay）强制的配对段是
//! `/pair-setup`。因此“FairPlay 首段”在本仓语境 = 配对升级路径（`/pair-setup` +
//! `/pair-verify`），实验室以预配对快路径（`/pair-verify`）验证之。
//!
//! ## catplay API 地图（实际引入处）
//!
//! | catplay API | 作用 | 本仓使用 |
//! |---|---|---|
//! | `carplay_tx::AirPlayTransmitterBootstrap` | 发送方会话引导 | [`client::connect`] |
//! | `carplay_tx::AirPlayTransmitterProxy` | 发送方会话代理（流/事件操作） | [`client::Session`] |
//! | `carplay_rx::sink::AirPlayReceiver` | 接收方会话（车机侧） | [`labcar::LabCar`] |
//! | `AirPlayReceiverSink::open_iap2` | 无线连接内的 iAP2 控制隧道 | [`tunnel::CarCsmSession`]（W4 已接） |
//! | `catplay_iap2_client::AsyncClient` | iAP2 link 引擎（隧道两端） | [`tunnel::run_tunnel`] |
//! | `pairing`（catplay_carplay/src/pairing） | HomeKit 配对（setup/verify） | bootstrap 内部 + 预配对测试 |

pub mod audio;
mod audio_policy;
pub mod client;
pub mod discover;
pub mod input;
pub mod labcar;
pub mod tunnel;
pub mod video;
mod sps_crop;

pub use client::{Session, SessionError, SessionSummary, connect, connect_known, summarize};
pub use labcar::{CarIdentity, CarReport, LabCar, LabCarError, LabMode};
pub use tunnel::{
    CarTunnelMode, CarTunnelReport, Check, TunnelError, TunnelReport, run_idle, run_script, run_tunnel,
};
