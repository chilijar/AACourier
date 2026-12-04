//! # aahost —— AA 宿主（1c 前置件）
//!
//! 在本机扮演 Android Auto 的**车机端**，连 127.0.0.1:5277（AA App 的
//! head unit server），接收 amapilot 的 Trip 数据 → RGI 数据源。
//!
//! ## 线协议（aasdk 源码 × 实抓字节双向验证，2026-12-04）
//!
//! ```text
//! 帧信封: [1B channelId][1B flags][2B BE 帧大小][payload]
//!         FIRST 帧的 size 段为 [2B 帧大小][4B 总大小]（扩展尺寸）
//! flags = FrameType(FIRST=1|LAST=2|BULK=3) | CONTROL=4 | ENCRYPTED=8
//!
//! 连接时序（实测）:
//!  1. HU→phone  ch0 PLAIN|SPECIFIC: [01 00][major BE16][minor BE16]   VERSION_REQUEST(1.7)
//!  2. phone→HU  ch0: [02 00][1][7][status]                            VERSION_RESPONSE
//!  3. 双向      ch0: [03 00][TLS records…]                            ENCAPSULATED_SSL
//!     （TLS 1.2 隧道在帧内——HU=client 持 aasdk 开发证书，phone=server，
//!       ECDHE-RSA-AES128-GCM-SHA256）
//!  4. 之后      各通道: [type BE16][protobuf]                          ENCRYPTED 帧
//!     控制消息走 ch0（SERVICE_DISCOVERY_RESPONSE=6 等，见 ControlMessageType）
//!     导航数据走 NavigationStatusService 通道（GAL type 10）
//! ```
//!
//! ## 参照
//! - aasdk（opencardev fork @ 克隆快照）：信封/TLS/证书/protos
//! - `mrmees/open-android-auto`：协议交叉验证文档（channel-map.md 等）
//! - 实抓：`~/tmp/aa-capture-proxy.py` 夹在 adb forward 与 DHU 之间（本机
//!   模拟器 + AA 17.8 + DHU 2.0 + faketime 链路）
//!
//! 许可证注意：proto 定义与开发证书（headunit.crt/key，GAL dev CA 签发、
//! 2045 到期）来自 aasdk（GPL-3.0），本仓整体 GPL-3.0，相容。

pub mod audio_pipeline;
pub mod input;
pub mod nav_pipeline;
pub mod proto;
pub mod session;
pub mod video_pipeline;
pub mod wire;

pub use session::{AaHostSession, SessionReport};

pub const AASDK_MAJOR: u16 = 1;
pub const AASDK_MINOR: u16 = 7;

/// 开发证书（PEM，aasdk cert/ 原样内嵌）。
pub const HEADUNIT_CRT: &str = include_str!("../certs/headunit.crt");
/// 开发私钥（PEM）。
pub const HEADUNIT_KEY: &str = include_str!("../certs/headunit.key");
