//! # client —— AirPlay 手机角色（发送方 / tx 侧）
//!
//! 以 catplay 的 `AirPlayTransmitterBootstrap` 发起会话。一次成功的 [`connect`] 覆盖
//! 完整引导（catplay `AirPlayTransmitterImpl::connect` 的内部流程图）：
//!
//! ```text
//! TCP 连接 → 初始 SETUP（先尝试明文 et=NONE）
//!          ↳ 失败（403，车机强制配对）→ /pair-setup（HomeKit SRP + Ed25519，
//!            CarPlay 魔法 PIN）→ /pair-verify → ChaCha 共享密钥 → 重试 SETUP
//! → /info → 事件/keep-alive/timing 通道建立 → 引导完成
//! ```
//!
//! 对端可以是 [`crate::labcar`]（回环实验室）或真实车机（W1/W2 无线形态就绪之后）。
//!
//! **协议事实（读码实证，修正早期认知）**：`/auth-setup`（MFiSAP）从未被接收端强制、
//! 对拿到可用会话无用（catplay tx 注释原文）；现代车机强制的是 `/pair-setup`。
//! 因此本仓语境的“FairPlay 首段”= 配对段（`/pair-setup`+`/pair-verify`）。

use std::{net::SocketAddr, time::Duration};

use catplay_carplay::carplay_tx::{
    AirPlayTransmitter, AirPlayTransmitterBootstrap, AirPlayTransmitterBootstrapError,
    AirPlayTransmitterProxy, AirPlayTransmitterProxyRef,
};
use catplay_carplay::msg::ControllerFeature;
use catplay_hap::HomekitStorageRef;
use uuid::Uuid;

/// 会话句柄（Arc，可克隆共享；维护任务随最后一个引用结束）。
///
/// W4/Phase 2 在其上挂控制隧道与流：`pop_command`/`send_command_noresp`/
/// `setup_screen`/`setup_audio`（见 `AirPlayTransmitter` trait）。
pub type Session = AirPlayTransmitterProxyRef;

/// 会话握手摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// 对端（车机）在 `/info` 应答中自报的厂商——端到端内容验证用。
    pub car_manufacturer: String,
    /// 对端自报的型号。
    pub car_model: String,
    /// 车机应答的显示声明数（>0 才能建视频流）。
    pub displays: usize,
    /// 车机在初始 SETUP 应答中勾选的控制器特征（我方请求 ∩ 车机应答）。
    pub enabled_features: Vec<String>,
}

/// 会话建立错误。
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error("connect 超时（{0:?}）")]
    Timeout(Duration),
    #[error(transparent)]
    Bootstrap(#[from] AirPlayTransmitterBootstrapError),
}

/// 以手机角色发起 AirPlay 会话（对端身份未知，走完整引导）。
///
/// 须在 tokio 运行时内调用。`timeout` 覆盖整个引导（含可能的 SRP 配对升级，实验室
/// 环境给 30s 足够）。
pub async fn connect(
    peer_ip: SocketAddr,
    homekit: HomekitStorageRef,
    timeout: Duration,
) -> Result<Session, SessionError> {
    connect_inner(peer_ip, homekit, None, timeout).await
}

/// 以手机角色发起会话，携带对端 HomeKit UUID（曾经配对过的车机）。
///
/// 命中 tx 快路径：直接 `/pair-verify`（跳过 SRP `/pair-setup`）→ 共享密钥 →
/// ChaCha 加密会话。前提是本机存储里已有该车机的配对记录（`add_paired`）。
pub async fn connect_known(
    peer_ip: SocketAddr,
    homekit: HomekitStorageRef,
    remote_homekit_id: Uuid,
    timeout: Duration,
) -> Result<Session, SessionError> {
    connect_inner(peer_ip, homekit, Some(remote_homekit_id), timeout).await
}

async fn connect_inner(
    peer_ip: SocketAddr,
    homekit: HomekitStorageRef,
    remote_homekit_id: Option<Uuid>,
    timeout: Duration,
) -> Result<Session, SessionError> {
    let mut controller_features = Vec::new();
    if std::env::var("AAC_VIEW_AREAS").as_deref() == Ok("1") {
        controller_features.push(ControllerFeature::ViewAreas);
    }
    if std::env::var("AAC_MAIN_ONLY").as_deref() != Ok("1") {
        controller_features.push(ControllerFeature::AltScreen);
    }
    let avc_only = match std::env::var("AAC_VIDEO_MODE").as_deref() {
        Ok("auto" | "retry" | "1440p") => false,
        Ok(_) => true,
        Err(_) => std::env::var("AAC_MAIN_NATIVE").as_deref() == Ok("0"),
    };
    if !avc_only {
        controller_features.push(ControllerFeature::Hevc);
    }
    connect_with_features(peer_ip, homekit, remote_homekit_id, timeout, controller_features).await
}

/// 为一次初始 SETUP 显式指定能力列表，供独立会话对照实验使用。
pub async fn connect_with_features(
    peer_ip: SocketAddr,
    homekit: HomekitStorageRef,
    remote_homekit_id: Option<Uuid>,
    timeout: Duration,
    controller_features: Vec<ControllerFeature>,
) -> Result<Session, SessionError> {
    let bootstrap = AirPlayTransmitterBootstrap {
        homekit,
        peer_ip,
        // 请求 altScreen（仪表显示屏）：车机支持并在应答里启用它之后，会话上才能
        // 建立第二路屏幕流（stream 111）。车机不支持时这项不会被启用，会话不受
        // 影响。默认同时申请 HEVC，只有车机确认后才向手机声明。
        controller_features,
        remote_homekit_id,
    };
    match tokio::time::timeout(timeout, AirPlayTransmitterProxy::connect(bootstrap)).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(SessionError::Timeout(timeout)),
    }
}

/// 读取会话摘要（对端身份/显示/特征），不产生网络流量。
pub fn summarize(session: &Session) -> SessionSummary {
    let info = session.info_cached();
    SessionSummary {
        car_manufacturer: info.manufacturer.clone(),
        car_model: info.model.clone(),
        displays: info.displays.len(),
        enabled_features: session
            .enabled_features()
            .iter()
            .map(|f| format!("{f:?}"))
            .collect(),
    }
}
