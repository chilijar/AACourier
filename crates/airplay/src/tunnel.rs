//! # tunnel — W4：AirPlay 会话内的 iAP2 控制隧道
//!
//! RGI 信件的无线承载。机制（catplay 实现反向适配）：
//!
//! ```text
//! 手机侧（client，本 crate 驱动）                    车机侧（labcar / 真车）
//!   AirPlayTransmitterProxy.pop_command()              AirPlayReceiver（已内建）
//!     ↕ Command::IApSendMessage（RTSP /command）         ↕ 同一命令通道
//!   AsyncClient(server=true, airplay)  ←—— iAP2 链路 ——→  AsyncClient(server=false)
//!     │ link 引擎 + 会话回调                              │ link 引擎 + 会话回调
//!     ▼                                                  ▼
//!   PhoneCsmSession（识别/认证应答 + 发信件）      CarCsmSession（识别声明含 RGI
//!     0x5200(收) → 0x5202/0x5204/0x5201(发)        组件 + 0x5200 订阅 + 信件语义校验）
//! ```
//!
//! - **链路角色**：真实无线 CarPlay 中车机（配件侧引擎，`server=false`）发起
//!   iAP2 链路，手机为服务端（`server=true`）——与 catplay USB 手机侧一致。
//! - **识别方向**：手机发 0x1D00 → 车机回 0x1D01（含 RGI 组件与消息族声明）→
//!   手机回 0x1D02；随后认证（0xAA00 族，实验室宽放：车机 mock 证书/签名）。
//! - **RGI 消息透传**：catplay CSM 注册表没有 0x5200~0x5204，其
//!   [`CsmUnknownPacket`]（id + 原始 TLV 载荷，"proxy mode"）原样透传——信件编码
//!   复用本仓 `rgi` crate（与真机字节对齐），车侧校验复用同一 TLV 语义。
//! - **帧格式同源**：CSM 载荷头 `[40 40][total][msg_id][body]` 与本仓 iap2 链路层
//!   的控制会话载荷格式一致（读码实证），两栈在消息体层完全互通。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use catplay_carplay::{
    carplay_tx::{AirPlayTransmitter, AirPlayTransmitterProxyRef, AirPlayTransmitterSessionError},
    modes::{EntityEnum, Resource, ResourceConstraint, ResourceController, ResourceID, ResourceTransferPriority},
    msg::{Command, CommandIApSendMessage, SiriAction},
    rtsp_frame::HttpStatus,
};
use catplay_csm::{
    decoder::CsmUnknownPacket,
    msg::{
        AuthenticationCertificate, AuthenticationResponse, AuthenticationSucceeded, DeviceUUIDUpdate,
        IdentificationAccepted, IdentificationInformation, RequestAuthenticationCertificate,
        RequestAuthenticationChallengeResponse, StartIdentification, StartRouteGuidanceUpdates,
        StopRouteGuidanceUpdates,
    },
};
use catplay_iap2_client::{
    CsmClient as _, CsmClientHandleRef, CsmRemote, CsmSession, CsmSessionError, CsmSessionResult,
    tokio::AsyncClient,
};
use catplay_util::{EventReconciler as _, EventSleeper as _};
use iap2::msg::{parse_start_body, pid_start};
use rgi::letter::Letter;
use rgi::msg::{pid_lane, pid_lane_sub, pid_man, pid_rg};
use rgi::tlv::{TlvBuf, parse_groups};

/// RGI 消息族（0x5200~0x5204）。
///
/// **形态事实（实测）**：catplay CSM 注册表**内建了整个 RGI 族的类型定义**
/// （`StartRouteGuidanceUpdates`/`RouteGuidanceUpdate`/
/// `RouteGuidanceManeuverInformation`/`StopRouteGuidanceUpdates`/
/// `LaneGuidanceInformation`）——进站方向解码为 typed 包；出站方向
/// `CsmUnknownPacket`（原始 TLV 载荷）同样可编码上线（"proxy mode"）。因此两侧
/// 会话统一走 [`rgi_packet`] 归一化：typed 或 unknown → `(msg_id, TLV 载荷)`，
/// 语义层（我们的 rgi/iap2 crate）只看 TLV。
pub mod rgi_ids {
    pub use rgi::msg::msg_id::{
        ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION, ROUTE_GUIDANCE_MANEUVER_INFORMATION,
        ROUTE_GUIDANCE_UPDATE, START_ROUTE_GUIDANCE_UPDATES, STOP_ROUTE_GUIDANCE_UPDATES,
    };
}

/// 归一化 RGI 族消息（typed / unknown 两形态）→ `(msg_id, TLV 载荷)`。
///
/// 非 RGI 族消息返回 None。typed 形态经 `serialize()` 还原 TLV 载荷
/// （pid 语义无损，字段序按 catplay 结构序——我们的校验按 pid 检索，序不敏感）。
fn rgi_packet(packet: &catplay_csm::decoder::CsmPacketBox) -> Option<(u16, Vec<u8>)> {
    if let Some(unknown) = packet.cast::<CsmUnknownPacket>() {
        let id = unknown.id();
        if (0x5200..=0x5204).contains(&id) {
            return Some((id, unknown.payload().clone()));
        }
        return None;
    }
    if packet.cast::<StartRouteGuidanceUpdates>().is_some() {
        return Some((rgi_ids::START_ROUTE_GUIDANCE_UPDATES, packet.serialize()));
    }
    if packet
        .cast::<catplay_csm::msg::RouteGuidanceUpdate>()
        .is_some()
    {
        return Some((rgi_ids::ROUTE_GUIDANCE_UPDATE, packet.serialize()));
    }
    if packet
        .cast::<catplay_csm::msg::RouteGuidanceManeuverInformation>()
        .is_some()
    {
        return Some((rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION, packet.serialize()));
    }
    if packet.cast::<StopRouteGuidanceUpdates>().is_some() {
        return Some((rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES, packet.serialize()));
    }
    if packet
        .cast::<catplay_csm::msg::LaneGuidanceInformation>()
        .is_some()
    {
        return Some((rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION, packet.serialize()));
    }
    None
}

/// 单项信件校验结果（车机侧）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub ok: bool,
}

/// 隧道会话摘要（手机侧视角）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TunnelReport {
    /// 车机 0x1D01 已解析（识别完成）。
    pub identified: bool,
    /// 车机自报的 RGI 能力（RouteGuidanceDisplayComponent + 消息族声明）。
    pub car_rgi_supported: bool,
    /// 车机声明**接收**的消息 ID（`recvmsgs`）——发送侧过滤依据。
    pub recv_msgs: Vec<u16>,
    /// 车机 Identify 的完整发送侧硬约束（消息族/字符串长度/窗口容量）。
    pub identify_caps: rgi::IdentifyCaps,
    /// 机动存储容量声明（车机 Identify）。
    pub maneuver_capacity: Option<u16>,
    /// 车道存储容量声明。
    pub lane_capacity: Option<u16>,
    /// 认证完成（收到 0xAA05 前的最后一步已发出）。
    pub authenticated: bool,
    /// 车机 0x5200 订阅已到达。
    pub subscribed: bool,
    /// 订阅声明的组件 ID。
    pub subscribe_component: Option<u16>,
    /// 订阅勾选了 SourceName 字段。
    pub subscribe_wants_source_name: bool,
    /// 订阅勾选了 SourceSupportsRouteGuidance 字段。
    pub subscribe_wants_source_supports_rg: bool,
    /// 已发出的信件消息数。
    pub letters_sent: usize,
    /// 车机 0x5203 停订已到达。
    pub unsubscribed: bool,
    /// 当前订阅状态；subscribed/unsubscribed 是本次链路的历史里程碑。
    pub subscription_active: bool,
}

/// 隧道运行错误。
#[derive(Debug, thiserror::Error)]
pub enum TunnelError {
    #[error("隧道超时（{0:?}）")]
    Timeout(Duration),
    #[error("AirPlay 命令通道关闭")]
    Closed,
    #[error("CarPlay 会话关闭: {0}")]
    SessionClosed(AirPlayTransmitterSessionError),
    #[error("iAP2 会话错误: {0:?}")]
    Csm(#[from] CsmSessionError),
    #[error("发送 IApSendMessage 失败: {0}")]
    Send(#[from] catplay_carplay::rtsp_frame::RtspError),
    #[error("CarPlay 屏幕状态协商失败: {0}")]
    Modes(catplay_carplay::rtsp_frame::RtspError),
    #[error("CarPlay RECORD 失败: {0}")]
    Record(catplay_carplay::rtsp_frame::RtspError),
    #[error("视频流转发失败: {0}")]
    Video(#[from] crate::video::VideoError),
    #[error("音频流转发失败: {0}")]
    Audio(#[from] crate::audio::AudioError),
}

/// [`run_full`] 的多流观测报告（隧道/视频/音频——手机侧）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaReport {
    /// iAP2 信件隧道（识别/订阅/信件投递）。
    pub tunnel: TunnelReport,
    /// 屏幕视频流（配置/帧/关键帧）。
    pub video: crate::video::VideoReport,
    /// 音频流（媒体/导航 PCM 事件与样本）。
    pub audio: crate::audio::AudioReport,
}

const CMD_SEND_TIMEOUT: Duration = Duration::from_secs(5);
/// 源尽后的终末冲刷窗口（ACK 往返 + 链路流控窗口推进 + 余帧发完）。
const DRAIN_TAIL_GRACE: Duration = Duration::from_millis(300);
/// 两次"请手机补发关键帧"之间的最小间隔。手机收到请求后约 0.1–0.2s 内重启画面流
/// （模拟器实测），2s 足够等到它的关键帧。
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(2);
/// 泵一直等不到关键帧时最多请求几次；超过后不再打断手机的画面流。
const KEYFRAME_REQUEST_TRIES: u32 = 3;

fn authentication_challenge(certificate: &[u8]) -> CsmSessionResult<RequestAuthenticationChallengeResponse> {
    use catplay_mfi::{detect_mfi_version, MfiVersion};
    use ring::rand::{SecureRandom, SystemRandom};

    let len = match detect_mfi_version(certificate) {
        MfiVersion::V2 => 20,
        MfiVersion::V3 => 32,
    };
    let mut challenge = vec![0; len];
    SystemRandom::new().fill(&mut challenge).map_err(|_| "无法生成 iAP2 认证挑战")?;
    Ok(RequestAuthenticationChallengeResponse {
        authentication_challenge: challenge.into(),
    })
}

/// 手机侧 iAP2 会话逻辑（骑在 catplay link 引擎上）。
///
/// 信件投递由泵（[`run_script`]）驱动——会话只记录订阅事实；识别/认证应答
/// 仍是会话回调（由对端消息触发）。
struct PhoneCsmSession {
    report: Arc<Mutex<TunnelReport>>,
}

impl PhoneCsmSession {
    fn new(report: Arc<Mutex<TunnelReport>>) -> Self {
        Self { report }
    }
}

#[async_trait]
impl CsmSession for PhoneCsmSession {
    async fn start(&mut self, handle: CsmClientHandleRef) -> CsmSessionResult<()> {
        // 链路可写：发起识别（0x1D00）。顺序对齐 catplay CarPlayClientSession
        // （真机实证形态：识别先行，认证随 0x1D02 之后）。
        handle.send(&StartIdentification::default())?;
        Ok(())
    }

    async fn respond(&mut self, packet: catplay_csm::decoder::CsmPacketBox, handle: CsmClientHandleRef) -> CsmSessionResult<()> {
        // 0x1D01：车机识别声明 → 记录 RGI 能力（recvmsgs + 容量全量）→
        // 0x1D02 + 发起认证
        if let Some(info) = packet.cast::<IdentificationInformation>() {
            let sent = IdentificationInformation::unpack_ids(&info.messages_sent_by_accessory);
            let rgi = sent.contains(&rgi_ids::START_ROUTE_GUIDANCE_UPDATES)
                && sent.contains(&rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES);
            let mut report = self.report.lock().unwrap();
            report.identified = true;
            report.car_rgi_supported = rgi;
            report.recv_msgs =
                IdentificationInformation::unpack_ids(&info.messages_received_from_device);
            if std::env::var_os("AAC_IAP_LINK_TRACE").is_some() {
                eprintln!("[iap-link] 车机声明 tx={sent:04x?} rx={:04x?}", report.recv_msgs);
            }
            report.maneuver_capacity =
                info.route_guidance_display_component.first().and_then(|c| c.max_guidance_maneuver_storage_capacity);
            report.lane_capacity =
                info.route_guidance_display_component.first().and_then(|c| c.max_lane_guidance_storage_capacity);
            if let Some(c) = info.route_guidance_display_component.first() {
                report.identify_caps = rgi::IdentifyCaps {
                    recvmsgs: report.recv_msgs.clone(),
                    max_current_road_name: c.max_current_road_name_length.map(|v| v as usize),
                    max_destination_name: c.max_destination_name_length.map(|v| v as usize),
                    max_after_maneuver_road_name: c.max_after_maneuver_road_name_length.map(|v| v as usize),
                    max_maneuver_description: c.max_maneuver_description_length.map(|v| v as usize),
                    maneuver_slots: c.max_guidance_maneuver_storage_capacity,
                    max_lane_description: c.max_lane_guidance_description_length.map(|v| v as usize),
                    lane_slots: c.max_lane_guidance_storage_capacity,
                };
            }
            drop(report);

            handle.send(&IdentificationAccepted::default())?;
            handle.send(&RequestAuthenticationCertificate::default())?;
            return Ok(());
        }

        // 0xAA01 → 0xAA02：按车机证书代际选择挑战长度，每次使用新的随机值。
        if let Some(cert) = packet.cast::<AuthenticationCertificate>() {
            handle.send(&authentication_challenge(&cert.authentication_certificate.data)?)?;
            return Ok(());
        }

        // 0xAA03：车机签名应答
        if packet.cast::<AuthenticationResponse>().is_some() {
            handle.send(&AuthenticationSucceeded::default())?;
            let wants_uuid = {
                let mut report = self.report.lock().unwrap();
                report.authenticated = true;
                report.recv_msgs.contains(&iap2::identify::msg_id::DEVICE_UUID_UPDATE)
            };
            if wants_uuid {
                if let Ok(uuid) = std::env::var("AAC_IAP2_DEVICE_UUID") {
                    handle.send(&DeviceUUIDUpdate { uuid })?;
                }
            }
            return Ok(());
        }

        // RGI 族（typed/unknown 归一化）
        if let Some((id, payload)) = rgi_packet(&packet) {
            match id {
                rgi_ids::START_ROUTE_GUIDANCE_UPDATES => {
                    let srg = parse_start_body(&payload);
                    let mut report = self.report.lock().unwrap();
                    report.subscribed = true;
                    report.subscription_active = true;
                    report.subscribe_component = Some(srg.component_id);
                    report.subscribe_wants_source_name = srg.wants_source_name;
                    report.subscribe_wants_source_supports_rg = srg.wants_source_supports_rg;
                    // 信件投递由泵（run_script）按脚本节奏驱动
                }
                rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES => {
                    let mut report = self.report.lock().unwrap();
                    report.unsubscribed = true;
                    report.subscription_active = false;
                }
                _ => {}
            }
        }

        Ok(())
    }
}

/// 车机侧 iAP2 会话逻辑（labcar 的 `open_iap2` 返回）。
///
/// 对手机扮演"有 RGI 能力的车机"：识别声明含 RouteGuidanceDisplayComponent
/// （容量声明）与 0x5200/0x5203 发送族；认证宽放（mock 证书/签名，同 catplay
/// `ClientSessionHelper::handle_auth` 的 MOCK_MFI 分支）；认证成功后主动订阅
/// （0x5200）。停订时机按 [`CarTunnelMode`]：
/// - `SingleLetter`（Phase 1a）：收齐一封固定信件（0x5202→0x5204→0x5201）即
///   逐项固定值校验并停订；
/// - `Sequence`（Phase 1b）：持续接收信件流，逐消息结构校验；见 0x5201
///   state=Arrived 即跑序列级状态机校验（状态阶梯/距离倒数/机动推进/线序）并停订；
/// - `Live`（Phase 1c）：真数据流——逐消息结构校验（同 Sequence 的单条逻辑，
///   不做序列级断言：真导航的距离可因重算跳升、无 Arrived 终态），仅在
///   0x5201 state=NoRouteSet(0)（导航结束）时停订；超时收尾由外部控制。
pub struct CarCsmSession {
    /// 车侧隧道报告（与 labcar 的 CarReport 分离：纯隧道事实）。
    pub report: Arc<Mutex<CarTunnelReport>>,
    mode: CarTunnelMode,
}

/// 车侧隧道的信件接受模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CarTunnelMode {
    /// Phase 1a：单封固定信件（固定值校验）。
    #[default]
    SingleLetter,
    /// Phase 1b：假导航序列（结构校验 + 序列状态机校验，见 Arrived 停订）。
    Sequence,
    /// Phase 1c：真数据流（结构校验，见 NoRouteSet 停订，超时由外部收尾）。
    Live,
}

/// 车机侧隧道观测报告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CarTunnelReport {
    /// 已应答手机 0x1D00（发出含 RGI 组件的识别声明）。
    pub identified: bool,
    /// 收到手机 0x1D02。
    pub identification_accepted: bool,
    /// 认证完成（收到 0xAA05…即 AuthenticationSucceeded）。
    pub authenticated: bool,
    /// 已发 0x5200 订阅。
    pub subscribed: bool,
    /// 收到的信件消息 ID 序列（按到达顺序）。
    pub letters: Vec<u16>,
    /// 收到的信件消息载荷（id + TLV 体，序列级校验与调试用）。
    pub letter_payloads: Vec<(u16, Vec<u8>)>,
    /// 信件语义校验明细（逐消息 + 序列级）。
    pub checks: Vec<Check>,
    /// 已发 0x5203 停订。
    pub unsubscribed: bool,
    /// 序列形态完成（1a：单封信收齐；1b：见 Arrived 且序列校验已跑）。
    pub sequence_complete: bool,
    /// 1b：已见到 0x5201 state=Arrived。
    pub arrived: bool,
}

impl CarTunnelReport {
    /// 全部校验通过且信件交互闭环（停订完成）。
    pub fn all_ok(&self) -> bool {
        self.identified
            && self.identification_accepted
            && self.authenticated
            && self.subscribed
            && self.unsubscribed
            && self.sequence_complete
            && self.checks.iter().all(|c| c.ok)
    }

    pub fn failures(&self) -> Vec<&Check> {
        self.checks.iter().filter(|c| !c.ok).collect()
    }
}

impl CarCsmSession {
    /// 本机 Identify 声明的发送侧硬约束（identify_declare 的镜像——
    /// 容量一致性断言的基准：收到的信件违反自声明即协议错）。
    /// 形态：(当前路名/目的地/后接路名 max 字节, 机动描述 max 字节,
    /// 车道描述 max 字节, 车道窗口)——与 identify_declare 声明值一致。
    const DECLARED_CAPACITY: (Option<usize>, Option<usize>, Option<usize>, Option<u16>) =
        (Some(24), Some(32), Some(16), Some(6));

    pub fn new() -> Self {
        Self::with_mode(CarTunnelMode::default())
    }

    /// 指定信件接受模式构造。
    pub fn with_mode(mode: CarTunnelMode) -> Self {
        Self::with_report_and_mode(Arc::new(Mutex::new(CarTunnelReport::default())), mode)
    }

    /// 用外部共享报告构造（默认单封信模式）。
    pub fn with_report(report: Arc<Mutex<CarTunnelReport>>) -> Self {
        Self::with_report_and_mode(report, CarTunnelMode::default())
    }

    /// 用外部共享报告 + 模式构造（labcar 的 open_iap2 用，测试从 LabCar 句柄读）。
    pub fn with_report_and_mode(report: Arc<Mutex<CarTunnelReport>>, mode: CarTunnelMode) -> Self {
        Self { report, mode }
    }

    /// 报告句柄（测试断言用）。
    pub fn report(&self) -> CarTunnelReport {
        self.report.lock().unwrap().clone()
    }

    /// 构造含 RGI 能力的识别声明（对齐 testcar 真机形态：组件 + 消息族 + 容量）。
    fn identification() -> IdentificationInformation {
        IdentificationInformation {
            name: "AACourier labcar".into(),
            model_identifier: "labcar-1".into(),
            manufacturer: "AACourier".into(),
            serial_number: "0000000001".into(),
            firmware_version: "0.1".into(),
            hardware_version: "0.1".into(),
            power_providing_capability: catplay_csm::msg::PowerProvidingCapability::Advanced,
            maximum_current_drawn_from_device: 0,
            current_language: "zh".into(),
            supported_language: vec!["zh".into(), "en".into()],
            // 车机发送族：订阅控制（0x5200/0x5203，车机→手机）
            messages_sent_by_accessory: IdentificationInformation::pack_ids(&[
                rgi_ids::START_ROUTE_GUIDANCE_UPDATES,
                rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES,
            ]),
            // 车机接收族：信件（0x5202/0x5204/0x5201，手机→车机）
            messages_received_from_device: IdentificationInformation::pack_ids(&[
                rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION,
                rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION,
                rgi_ids::ROUTE_GUIDANCE_UPDATE,
            ]),
            // RGI 组件声明（param 30）：机动 32 条 / 车道 6 条（对齐 testcar 容量）
            route_guidance_display_component: vec![catplay_csm::msg::RouteGuidanceDisplayComponent {
                identifier: 0,
                name: "HUD".into(),
                max_current_road_name_length: Some(24),
                max_destination_name_length: Some(24),
                max_after_maneuver_road_name_length: Some(24),
                max_maneuver_description_length: Some(32),
                max_guidance_maneuver_storage_capacity: Some(32),
                max_lane_guidance_description_length: Some(16),
                max_lane_guidance_storage_capacity: Some(6),
            }],
            ..IdentificationInformation::default()
        }
    }

    /// 0x5200 订阅请求体：component 0 + 勾选 sourceName/sourceSupportsRG。
    fn subscribe_body() -> Vec<u8> {
        let mut t = TlvBuf::new();
        t.push_raw(pid_start::COMPONENT_ID, &0u16.to_be_bytes());
        // presence-only 勾选（空值 = 请求携带该字段）
        t.push_raw(pid_start::SOURCE_NAME, &[]);
        t.push_raw(pid_start::SOURCE_SUPPORTS_RG, &[]);
        t.into_bytes()
    }

    /// RGI 消息装箱（CsmUnknownPacket → CsmPacketBox，供 handle.send）。
    fn boxed_unknown(id: u16, payload: Vec<u8>) -> catplay_csm::decoder::CsmPacketBox {
        CsmUnknownPacket(id, payload).into()
    }

    fn record(&self, f: impl FnOnce(&mut CarTunnelReport)) {
        f(&mut self.report.lock().unwrap());
    }
}

impl Default for CarCsmSession {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl CsmSession for CarCsmSession {
    async fn start(&mut self, _handle: CsmClientHandleRef) -> CsmSessionResult<()> {
        Ok(()) // 等手机发起（0x1D00）
    }

    async fn respond(&mut self, packet: catplay_csm::decoder::CsmPacketBox, handle: CsmClientHandleRef) -> CsmSessionResult<()> {
        // 0x1D00：识别请求 → 含 RGI 组件的声明
        if packet.cast::<StartIdentification>().is_some() {
            handle.send(&Self::identification())?;
            self.record(|r| r.identified = true);
            return Ok(());
        }

        // 0x1D02：识别接受
        if packet.cast::<IdentificationAccepted>().is_some() {
            self.record(|r| r.identification_accepted = true);
            return Ok(());
        }

        // 0xAA00：请求证书 → mock 证书（[42;1024]，catplay MOCK_MFI 同款）
        if packet.cast::<RequestAuthenticationCertificate>().is_some() {
            handle.send(&AuthenticationCertificate {
                authentication_certificate: [42u8; 1024].into(),
            })?;
            return Ok(());
        }

        // 0xAA02：挑战 → mock 签名（[42;512]）
        if packet.cast::<RequestAuthenticationChallengeResponse>().is_some() {
            handle.send(&AuthenticationResponse {
                authentication_response: [42u8; 512].into(),
            })?;
            return Ok(());
        }

        // 0xAA05：认证成功 → 主动订阅 RGI（真实车机行为）
        if packet.cast::<AuthenticationSucceeded>().is_some() {
            self.record(|r| r.authenticated = true);
            handle.send(&Self::boxed_unknown(
                rgi_ids::START_ROUTE_GUIDANCE_UPDATES,
                Self::subscribe_body(),
            ))?;
            self.record(|r| r.subscribed = true);
            return Ok(());
        }

        // RGI 族：信件（typed/unknown 归一化）→ 逐项语义校验
        if let Some((id, payload)) = rgi_packet(&packet) {
            if matches!(
                id,
                rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION
                    | rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION
                    | rgi_ids::ROUTE_GUIDANCE_UPDATE
            ) {
                // 逐消息校验：1a 固定值 / 1b·1c 结构性 + 容量自洽
                let checks = match self.mode {
                    CarTunnelMode::SingleLetter => check_letter_message(id, &payload),
                    CarTunnelMode::Sequence | CarTunnelMode::Live => {
                        let mut c = check_letter_structure(id, &payload);
                        // 容量一致性断言（全模式）：收到的信件 ≤ 本机 Identify
                        // 声明的容量——车端自己的声明被违反是硬协议错
                        // （mock-car-design §3.4：字符串 ≤ 声明上限（字节）、
                        //   窗口 ≤ 声明槽数、车道 ≤ min(8, 声明)）
                        c.extend(check_capacity(id, &payload, &Self::DECLARED_CAPACITY));
                        c
                    }
                };
                let stored = (id, payload.clone());
                self.record(move |r| {
                    r.letters.push(stored.0);
                    r.letter_payloads.push(stored);
                    r.checks.extend(checks);
                });

                match self.mode {
                    CarTunnelMode::SingleLetter => {
                        // 1a：一封固定信件收齐（0x5202 → 0x5204 → 0x5201）→ 停订
                        let letters_now = self.report.lock().unwrap().letters.clone();
                        if letters_now
                            == vec![
                                rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION,
                                rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION,
                                rgi_ids::ROUTE_GUIDANCE_UPDATE,
                            ]
                        {
                            self.record(|r| r.sequence_complete = true);
                            handle.send(&Self::boxed_unknown(
                                rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES,
                                Vec::new(),
                            ))?;
                            self.record(|r| r.unsubscribed = true);
                        }
                    }
                    CarTunnelMode::Sequence => {
                        // 1b：见 0x5201 state=Arrived → 序列级状态机校验 → 停订
                        if id == rgi_ids::ROUTE_GUIDANCE_UPDATE
                            && route_state(&payload) == Some(2 /* Arrived */)
                        {
                            let payloads = self.report.lock().unwrap().letter_payloads.clone();
                            let seq_checks = check_sequence(&payloads);
                            self.record(|r| {
                                r.arrived = true;
                                r.sequence_complete = true;
                                r.checks.extend(seq_checks);
                            });
                            handle.send(&Self::boxed_unknown(
                                rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES,
                                Vec::new(),
                            ))?;
                            self.record(|r| r.unsubscribed = true);
                        }
                    }
                    CarTunnelMode::Live => {
                        // 1c：真数据流。见 0x5201 state=NoRouteSet(0)（导航结束）
                        // 才停订——真实车机语义；流的其他时刻持续收信。
                        if id == rgi_ids::ROUTE_GUIDANCE_UPDATE
                            && route_state(&payload) == Some(0 /* NoRouteSet */)
                        {
                            self.record(|r| r.sequence_complete = true);
                            handle.send(&Self::boxed_unknown(
                                rgi_ids::STOP_ROUTE_GUIDANCE_UPDATES,
                                Vec::new(),
                            ))?;
                            self.record(|r| r.unsubscribed = true);
                        }
                    }
                }
            }
        }

        Ok(())
    }
}

/// 在已建立的 AirPlay 会话上跑 iAP2 控制隧道直至一轮信件交互完成
/// （Phase 1a：单封固定信件，收到停订即止）。
///
/// 语义上等价于单步零间隔的 [`run_script`]。
pub async fn run_tunnel(
    transmitter: &AirPlayTransmitterProxyRef,
    letter: &Letter,
    timeout: Duration,
) -> Result<TunnelReport, TunnelError> {
    let script = [rgi::script::ScriptStep { letter: letter.clone(), interval: Duration::ZERO }];
    run_script(transmitter, &script, timeout).await
}

/// 在已建立的 AirPlay 会话上跑 iAP2 控制隧道，按脚本节奏投递信件序列
/// （Phase 1b：假导航回放——距离倒数 + 转弯 + 到达），收到车机停订（0x5203）即止。
///
/// 信件投递由本泵驱动：订阅激活（0x5200）后立即发首步，此后按各步 `interval`
/// 到点续发；发送走 `handle.send` → link 引擎 → drain → `IApSendMessage`（与
/// 会话回调发起的发送同一通路，受链路流控窗口约束）。
pub async fn run_script(
    transmitter: &AirPlayTransmitterProxyRef,
    script: &[rgi::script::ScriptStep],
    timeout: Duration,
) -> Result<TunnelReport, TunnelError> {
    let report = Arc::new(Mutex::new(TunnelReport::default()));
    let phone_session = PhoneCsmSession::new(report.clone());

    // 手机 = iAP2 链路服务端（server=true，对齐 catplay 无线/USB 手机角色）：
    // 车机引擎（server=false）发起 DETECT/SYN，我方应答。
    let (mut iap2, mut drain) =
        AsyncClient::new(true, CsmRemote::airplay(), Box::new(phone_session));
    let handle = iap2.handle();

    let deadline = Instant::now() + timeout;
    let mut sent_steps = 0usize; // 已发步数（0 = 等订阅起播）
    let mut step_deadline: Option<Instant> = None;

    let send_step = |step: &rgi::script::ScriptStep| -> Result<(), CsmSessionError> {
        // letter builder 精修：按车机 Identify 的 recvmsgs/容量约束合法化
        // （未声明的消息类型剔除——如 0x5204 未声明不发；字符串截断；窗口裁剪）
        let caps = report.lock().unwrap().identify_caps.clone();
        let letter = rgi::enforce_letter(step.letter.clone(), &caps);
        for m in letter.encode() {
            let pkt: catplay_csm::decoder::CsmPacketBox = CsmUnknownPacket(m.msg_id, m.payload).into();
            handle.send(&pkt)?;
        }
        report.lock().unwrap().letters_sent += letter.maneuvers.len() + letter.lanes.len() + 1;
        Ok(())
    };

    loop {
        if report.lock().unwrap().unsubscribed {
            break;
        }
        if Instant::now() > deadline {
            return Err(TunnelError::Timeout(timeout));
        }

        // ① 脚本步进：订阅触发起播（首步立即发）；此后到点续发
        if sent_steps == 0 && report.lock().unwrap().subscribed {
            send_step(&script[0])?;
            sent_steps = 1;
            // interval=0 表示紧接着发下一步（每轮循环一步）；>0 按节奏
            step_deadline = (script.len() > 1).then(|| Instant::now() + script[0].interval);
        } else if sent_steps < script.len()
            && step_deadline.is_some_and(|at| Instant::now() >= at)
        {
            send_step(&script[sent_steps])?;
            sent_steps += 1;
            let interval = script[sent_steps - 1].interval;
            step_deadline = (sent_steps < script.len())
                .then(|| Instant::now() + interval);
        }
        if sent_steps >= script.len() {
            step_deadline = None; // 脚本播完，不再定时唤醒
        }

        // ② 多路：AirPlay 命令进站（车机 iAP2 帧）、iAP2 引擎事件、drain 出站唤醒
        //    （catplay mpsc 是缓存槽语义：take() 只吐 sleep() 预取的帧，必须喂睡眠）、
        //    脚本步进定时 + 绝对 deadline 兜底（脚本播完/无步进定时也定期醒——
        //    超时判定在循环顶，不靠其他事件唤醒，否则死等）
        let pending = tokio::select! {
            cmd = transmitter.pop_command() => match cmd {
                Some(p) => Some(p),
                None => return Err(TunnelError::Closed),
            },
            _ = iap2.sleep() => None,
            _ = drain.sleep() => None,
            _ = sleep_until_opt(step_deadline.map_or(Some(deadline), |at| Some(at.min(deadline)))) => None,
        };
        if let Some(mut pending) = pending {
            if let Command::IApSendMessage(c) = pending.command() {
                iap2.read_frame_buf(c.data.as_ref());
            }
            // 对称于车机侧处理（catplay receiver 同款：恒 Ok）
            pending.respond_ok();
        }

        // ③ 引泵：链路事件 → 会话回调（识别/认证/信件）；出站帧入 drain
        iap2.reconcile().await?;

        // ④ 出站：drain → IApSendMessage 发回车机
        while let Some(frame) = drain.take() {
            let bytes: Vec<u8> = frame.frame.as_slice().to_vec();
            transmitter.send_command_noresp(
                &Command::IApSendMessage(CommandIApSendMessage {
                    data: bytes.into(),
                }),
                CMD_SEND_TIMEOUT,
            )?;
        }
    }

    // 收尾：先放掉引擎（会话回调持有报告的共享引用），再读终态。
    drop(iap2);
    drop(drain);
    let final_report = report.lock().unwrap().clone();
    Ok(final_report)
}

/// 只记录链路头、协商时序和控制消息号，不打印控制消息体。
fn trace_link_header(direction: &str, bytes: &[u8]) {
    if bytes.len() < 9 || !bytes.starts_with(&[0xff, 0x5a]) {
        eprintln!("[iap-link] {direction} detect={} len={}", bytes == iap2::link::DETECT, bytes.len());
        return;
    }
    let msg = if bytes.get(9..11) == Some(&[0x40, 0x40]) && bytes.len() >= 15 {
        u16::from_be_bytes([bytes[13], bytes[14]])
    } else { 0 };
    eprintln!("[iap-link] {direction} len={} ctl={:02x} seq={} ack={} sid={} msg={msg:04x}",
              bytes.len(), bytes[4], bytes[5], bytes[6], bytes[7]);
    if bytes[4] & 0x80 != 0 && bytes.len() >= 20 {
        eprintln!("[iap-link] {direction} retry_ms={} ack_ms={} retries={} max_ack={}",
                  u16::from_be_bytes([bytes[13], bytes[14]]),
                  u16::from_be_bytes([bytes[15], bytes[16]]), bytes[17], bytes[18]);
    }
}

/// 选择循环各分支的触发次数（排查空转用）。设置环境变量 `AAC_TUNNEL_TRACE=1` 时，
/// 每 2 秒打印一次这 2 秒内各分支触发了多少次；不设置时不打印。
struct LoopTrace {
    counts: [u64; 7],
    at: Option<Instant>,
    name: &'static str,
}

impl LoopTrace {
    const BRANCHES: [&'static str; 7] =
        ["车机命令", "链路引擎", "出站队列", "定时", "信件", "视频", "音频"];

    fn start(name: &'static str) -> Self {
        Self { counts: [0; 7], at: std::env::var_os("AAC_TUNNEL_TRACE").is_some().then(Instant::now), name }
    }

    fn tick(&mut self, branch: usize) {
        self.counts[branch] += 1;
        if self.at.is_some_and(|at| at.elapsed() >= Duration::from_secs(2)) {
            let parts: Vec<String> = Self::BRANCHES
                .iter()
                .zip(self.counts)
                .filter(|(_, count)| *count > 0)
                .map(|(name, count)| format!("{name} {count}"))
                .collect();
            eprintln!("[airplay] {}泵最近 2 秒的唤醒：{}", self.name, parts.join("，"));
            self.counts = [0; 7];
            self.at = Some(Instant::now());
        }
    }
}

/// 到点即醒（无 deadline 则永久挂起）。
async fn sleep_until_opt(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
        None => std::future::pending::<()>().await,
    }
}

/// 在已建立的 AirPlay 会话上跑 iAP2 控制隧道，**只握手、不投递任何内容**
/// （守护进程的 CarPlay 连线）。
///
/// 车机在 AirPlay 会话建立后立刻发起 iAP2 链路握手（DETECT / SYN）并等待
/// 识别与认证；不应答它就一直重发（实验室车机实测：每秒数十帧）。本泵与
/// [`run_full`] 用同一套引擎和手机侧会话逻辑，但没有信件 / 视频 / 音频 /
/// 输入源；车机的订阅（0x5200）与停订（0x5203）也都不结束隧道——只有会话
/// 关闭、出错或到达 `timeout` 才返回。中途丢弃本 future 即停止（无需收尾）。
///
/// `on_progress` 在识别、认证、订阅各自首次达成时被调用一次，参数是当时的
/// 报告快照。
pub async fn run_idle<F: FnMut(&TunnelReport)>(
    transmitter: &AirPlayTransmitterProxyRef,
    timeout: Duration,
    mut on_progress: F,
) -> Result<TunnelReport, TunnelError> {
    let report = Arc::new(Mutex::new(TunnelReport::default()));
    let phone_session = PhoneCsmSession::new(report.clone());
    // 手机 = iAP2 链路服务端（server=true，对齐 catplay 无线/USB 手机角色）：
    // 车机引擎（server=false）发起 DETECT/SYN，我方应答。
    let (mut iap2, mut drain) =
        AsyncClient::new(true, CsmRemote::airplay(), Box::new(phone_session));

    let deadline = Instant::now() + timeout;
    let (mut seen_identified, mut seen_authenticated, mut seen_subscribed) = (false, false, false);
    // 车机消失时命令队列不一定报"关闭"（实测：对端走掉后 `pop_command`
    // 一直挂起），会话关闭事件才是可靠的结束信号。
    let closed = transmitter.closed();
    tokio::pin!(closed);
    let mut trace = LoopTrace::start("连线");
    loop {
        if Instant::now() > deadline {
            return Err(TunnelError::Timeout(timeout));
        }
        let pending = tokio::select! {
            reason = &mut closed => return Err(TunnelError::SessionClosed(reason)),
            cmd = transmitter.pop_command() => { trace.tick(0); match cmd {
                Some(p) => Some(p),
                None => return Err(TunnelError::Closed),
            } },
            _ = iap2.sleep() => { trace.tick(1); None },
            _ = drain.sleep() => { trace.tick(2); None },
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => { trace.tick(3); None },
        };
        if let Some(mut pending) = pending {
            if let Command::IApSendMessage(c) = pending.command() {
                iap2.read_frame_buf(c.data.as_ref());
            }
            // 对称于车机侧处理（catplay receiver 同款：恒 Ok）
            pending.respond_ok();
        }

        // 引泵：链路事件 → 会话回调（识别/认证）；出站帧入 drain
        iap2.reconcile().await?;

        // 出站：drain → IApSendMessage 发回车机
        while let Some(frame) = drain.take() {
            transmitter.send_command_noresp(
                &Command::IApSendMessage(CommandIApSendMessage {
                    data: frame.frame.as_slice().to_vec().into(),
                }),
                CMD_SEND_TIMEOUT,
            )?;
        }

        let snapshot = report.lock().unwrap().clone();
        for (flag, seen) in [
            (snapshot.identified, &mut seen_identified),
            (snapshot.authenticated, &mut seen_authenticated),
            (snapshot.subscribed, &mut seen_subscribed),
        ] {
            if flag && !*seen {
                *seen = true;
                on_progress(&snapshot);
            }
        }
    }
}

/// [`run_full`] 的信件单流形态（无视频）——行为与历史版本一致。
pub async fn run_live(
    transmitter: &AirPlayTransmitterProxyRef,
    letters: tokio::sync::mpsc::Receiver<rgi::Letter>,
    timeout: Duration,
) -> Result<TunnelReport, TunnelError> {
    let report = run_full(transmitter, letters, None, None, None, timeout, None).await?;
    Ok(report.tunnel)
}

/// 请手机补发关键帧的入口。参数是车机在 `forceKeyFrame` 里指明的显示 uuid
/// （`None` = 我方的转发泵自己在等关键帧，或车机没有指明）；返回请求是否送达。
pub type KeyframeRequest<'a> = &'a (dyn Fn(Option<&str>) -> bool + Send + Sync);

/// "请手机补发关键帧"的节奏控制：主屏与仪表屏两个转发泵各用一个。
///
/// 转发泵拿到了编码配置、却还没有关键帧可送时（手机先于车机建链时必然如此——
/// 手机的编码配置与关键帧只在画面流开始时发一次，模拟器实测 200s 的会话里主屏
/// 只有 1 个关键帧），请手机补发；过了 [`KEYFRAME_REQUEST_INTERVAL`] 仍没有关键帧
/// 再请求，至多 [`KEYFRAME_REQUEST_TRIES`] 次——手机不响应时退回"等它自然发的下
/// 一个关键帧"，不无休止地打断手机的画面流。车机自己请求关键帧
/// （`forceKeyFrame`）时同样转给手机，只受间隔限制。
#[derive(Default)]
struct KeyframePoll {
    /// 冷却结束的时刻（`None` = 不在冷却中）。
    next: Option<Instant>,
    /// 这一次等待里已经请求的次数。
    tries: u32,
}

impl KeyframePoll {
    fn new() -> Self {
        Self::default()
    }

    /// 冷却是否已过（可以再请求）。
    fn ready(&self) -> bool {
        self.next.is_none_or(|at| Instant::now() >= at)
    }

    /// 转发泵在等关键帧时调用：冷却已过、次数未用完就请手机补发。
    /// 返回下一次该醒来检查的时刻。次数用完后不再返回时刻——那之后的冷却时间
    /// 终会过去，带着它去睡会立刻醒来，循环就空转了。
    fn starved(
        &mut self,
        waiting: bool,
        pump: Option<&mut crate::video::VideoPump>,
        request: Option<KeyframeRequest<'_>>,
    ) -> Option<Instant> {
        if waiting && self.tries < KEYFRAME_REQUEST_TRIES && self.ready() {
            self.ask(None, pump, request);
            self.tries += 1;
        }
        (waiting && self.tries < KEYFRAME_REQUEST_TRIES).then_some(self.next).flatten()
    }

    /// 请手机补发并开始冷却。入口不存在或请求未送达时同样冷却——不在同一次等待里
    /// 反复尝试。
    fn ask(
        &mut self,
        display: Option<&str>,
        mut pump: Option<&mut crate::video::VideoPump>,
        request: Option<KeyframeRequest<'_>>,
    ) {
        let Some(request) = request else { return };
        request(display);
        self.next = Some(Instant::now() + KEYFRAME_REQUEST_INTERVAL);
        if let Some(pump) = pump.as_deref_mut() {
            pump.note_keyframe_request();
        }
    }
}

/// 第二路屏幕（车机的仪表显示屏）的转发泵，与 [`run_full`] 并行跑在同一个车机会话上。
///
/// 不碰命令循环（归 [`run_full`] 独占）——车机为这块屏请求关键帧
/// （`forceKeyFrame` 带 uuid）时由 [`run_full`] 转给手机。本泵只管三件事：建立
/// stream 111、把收到的编码配置和帧送过去、自己等不到关键帧时请手机补发
/// （`keyframe_request` 的显示参数恒为 `None`）。视频源关闭且发送队列排空后收尾。
pub async fn run_alt_screen(
    transmitter: &AirPlayTransmitterProxyRef,
    mut events: tokio::sync::mpsc::Receiver<aahost::video_pipeline::VideoEvent>,
    cfg: crate::video::VideoRelayConfig,
    uuid: Option<String>,
    keyframe_request: Option<KeyframeRequest<'_>>,
    timeout: Duration,
) -> Result<crate::video::VideoReport, crate::video::VideoError> {
    use crate::video::VideoPump;

    let mut pump = VideoPump::start_alt(transmitter, cfg, uuid).await?;
    let deadline = Instant::now() + timeout;
    let mut source_open = true;
    let mut keyframe_poll = KeyframePoll::new();

    loop {
        if Instant::now() > deadline {
            return Err(crate::video::VideoError::Timeout(timeout));
        }
        if !source_open {
            // 视频源已关：等在途的帧发完
            if pump.queue_len() == 0 {
                break;
            }
            tokio::time::sleep(DRAIN_POLL).await;
            continue;
        }
        let keyframe_next =
            keyframe_poll.starved(pump.waiting_for_keyframe(), Some(&mut pump), keyframe_request);
        let wake = [Some(deadline), keyframe_next].into_iter().flatten().min();
        let ev = tokio::select! {
            ev = events.recv() => match ev {
                Some(ev) => Some(ev),
                None => {
                    source_open = false;
                    None
                }
            },
            _ = sleep_until_opt(wake) => None,
        };
        if let Some(ev) = ev {
            pump.on_event(ev).await?;
        }
    }

    Ok(pump.into_report())
}

/// 视频源关闭后，查询发送队列是否排空的间隔。
const DRAIN_POLL: Duration = Duration::from_millis(20);

/// 长驻媒体泵的回调。导航恢复订阅时向手机要完整路线，避免发送停订期间的增量。
pub struct ForwardControl<'a> {
    /// UUID of the selected AltScreen for display-specific input commands.
    pub alt_display: Option<&'a str>,
    /// Update the phone sensor when the car switches day/night mode.
    pub night_mode: &'a (dyn Fn(bool) + Send + Sync),
    /// Microphone lease for the current AA connection.
    pub microphone: &'a (dyn Fn() -> Option<Arc<aahost::microphone::Microphone>> + Send + Sync),
    /// 车机或转发泵请求关键帧。
    pub keyframe: KeyframeRequest<'a>,
    /// 停订后重新订阅，或重建 iAP2 之后首次订阅。
    pub resync: &'a (dyn Fn() + Send + Sync),
    /// iAP2 握手就绪或重置。
    pub online: &'a (dyn Fn(bool) + Send + Sync),
}

/// 在已建立的 AirPlay 会话上跑 iAP2 控制隧道 + 屏幕视频流（**合并泵——
/// 真车形态**，Phase 2）。
///
/// 信件在首次订阅前由通道缓存。仅信件模式在 0x5203 停订时收尾；多媒体会话
/// 只暂停导航投递，视频、音频、输入和 iAP2 继续到会话关闭、源尽或超时。
pub async fn run_full(
    transmitter: &AirPlayTransmitterProxyRef,
    mut letters: tokio::sync::mpsc::Receiver<rgi::Letter>,
    video: Option<(
        tokio::sync::mpsc::Receiver<aahost::video_pipeline::VideoEvent>,
        crate::video::VideoRelayConfig,
    )>,
    // 反向输入出口：车机语义事件经 AA set_input_rx 发到主屏或仪表输入通道。
    input: Option<std::sync::mpsc::Sender<aahost::input::InputEvent>>,
    // 音频事件源（Phase 2：ch4 媒体/ch5 导航 PCM → 双音频流）
    audio: Option<tokio::sync::mpsc::Receiver<aahost::audio_pipeline::AudioEvent>>,
    timeout: Duration,
    // 请手机补发关键帧的入口；`None` = 没有这个入口（回放、独立形态）。车机晚于
    // 手机接入时转发泵靠它拿到第一个关键帧，见函数内"关键帧补发"
    control: Option<ForwardControl<'_>>,
) -> Result<MediaReport, TunnelError> {
    let keyframe_request = control.as_ref().map(|c| c.keyframe);
    let letters_only = video.is_none() && audio.is_none() && input.is_none();
    let mut needs_snapshot = false;
    let mut online = false;
    let report = Arc::new(Mutex::new(TunnelReport::default()));
    let phone_session = PhoneCsmSession::new(report.clone());

    // 手机 = iAP2 链路服务端（server=true，对齐 catplay 无线/USB 手机角色）：
    // 车机引擎（server=false）发起 DETECT/SYN，我方应答。
    let (mut iap2, mut drain) =
        AsyncClient::new(true, CsmRemote::airplay(), Box::new(phone_session));
    let mut handle = iap2.handle();

    let deadline = Instant::now() + timeout;
    let mut letters_open = true; // 通道未关闭（aahost 线程在投喂）
    // 源尽后的终末冲刷截止（None = 源未尽；见 ④）。
    let mut drain_deadline: Option<Instant> = None;

    // Phase 2：可选视频流（aahost ch2 事件源）→ VideoPump（不碰命令循环）
    // 车机按实际 SPS 画幅显示；ch3 触摸范围和 AA 排版区域必须同步。
    let car_info = transmitter.info_cached();
    let car_size = car_info.displays.first().map(|d| (d.width_pixels, d.height_pixels))
        .filter(|&(w, h)| w > 0 && h > 0);
    let mut aa_size = video.as_ref().map(|(_, cfg)| cfg.visible());
    let (mut video_rx, mut pump) = match video {
        Some((rx, cfg)) => {
            if let Some((width, height)) = car_size {
                let (w, h) = cfg.visible();
                eprintln!("[aacourier] 主屏：AA 有效画幅 {w}x{h} → 车机 {width}x{height}");
            }
            let pump = crate::video::VideoPump::start(transmitter, cfg).await?;
            (rx, Some(pump))
        }
        // 无视频源：占位通道（立即关）——select 分支永不产事件
        None => {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            drop(tx);
            (rx, None)
        }
    };
    let mut video_open = true;
    // Phase 2 音频：可选双流泵（媒体 + 导航——不碰命令循环）
    let (mut audio_rx, mut audio_pump) = match audio {
        Some(rx) => {
            let pump = crate::audio::AudioPump::start(transmitter).await?;
            (rx, Some(pump))
        }
        None => {
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            drop(tx);
            (rx, None)
        }
    };
    if pump.is_some() || audio_pump.is_some() {
        transmitter.record().await.map_err(TunnelError::Record)?;
    }
    let trace_input = std::env::var_os("AAC_INPUT_TRACE").is_some();
    let mut audio_open = true;
    let mut mic_poll = tokio::time::interval(Duration::from_millis(40));
    mic_poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // Phase 2 反向输入：HID 报文解码器（有状态——键盘释放报文记上一用法码）
    let mut hid_decoder = crate::input::HidDecoder::new();
    let mut car_input = crate::input::CarInput::default();
    let mut input_events = Vec::new();
    let mut modes = ResourceController::from_change_modes(&car_info.modes);
    let mut lease = crate::audio_policy::MediaLease::default();
    let mut allow_borrow = true;
    let trace_audio = audio_pump.is_some() && std::env::var_os("AAC_AUDIO_TRACE").is_some();
    if trace_audio {
        eprintln!("[audio] /info formats={:?} latencies={:?}", car_info.audio_formats, car_info.audio_latencies);
        eprintln!("[audio] initial main={:?} speech={:?} phone={:?} turn={:?}",
                  modes.main_audio.entity(), modes.speech, modes.phone_call, modes.turn_by_turn);
    }
    if trace_input {
        for (i, device) in car_info.hid_devices.iter().enumerate() {
            let desc: &[u8] = device.hid_descriptor.as_ref();
            eprintln!("[carplay] HID #{i} descriptor={:02x?}", &desc[..desc.len().min(384)]);
        }
        if let Some(d) = car_info.displays.first() {
            eprintln!("[carplay] main input={:?} physical={}x{} views={:?}", d.primary_input_device, d.width_physical, d.height_physical, d.view_areas);
        }
    }
    let input_layouts: std::collections::HashMap<_, _> = car_info.hid_devices.iter().filter_map(|device| {
        crate::input::ReportLayout::from_descriptor(device.hid_descriptor.as_ref())
            .map(|layout| (device.uuid.as_str(), layout))
    }).collect();
    let mut link_started = false;
    let trace_link = std::env::var_os("AAC_IAP_LINK_TRACE").is_some();
    let mut trace = LoopTrace::start("转发");

    // 关键帧补发：见 KeyframePoll。车机自己请求关键帧（forceKeyFrame）时同样转给
    // 手机——车机指明了显示 uuid 时原样带给入口，由入口决定请手机在哪一路补发。
    let mut keyframe_poll = KeyframePoll::new();

    let send_letter = |letter: &rgi::Letter, handle: &CsmClientHandleRef| -> Result<(), CsmSessionError> {
        // letter builder 精修：按车机 Identify 的 recvmsgs/容量约束合法化
        let caps = report.lock().unwrap().identify_caps.clone();
        let letter = rgi::enforce_letter(letter.clone(), &caps);
        for m in letter.encode() {
            let pkt: catplay_csm::decoder::CsmPacketBox =
                CsmUnknownPacket(m.msg_id, m.payload).into();
            handle.send(&pkt)?;
        }
        report.lock().unwrap().letters_sent += letter.maneuvers.len() + letter.lanes.len() + 1;
        Ok(())
    };

    let closed = transmitter.closed();
    tokio::pin!(closed);
    loop {
        if lease.expire(&mut modes.main_audio, Instant::now()) {
            match transmitter.assert_modes(modes.serialize_to_state()).await {
                Ok(()) => if trace_audio { eprintln!("[audio] 媒体间歇，归还主音频"); },
                Err(catplay_carplay::rtsp_frame::RtspError::Code(status)) => {
                    allow_borrow = false;
                    eprintln!("[audio] 归还通告被拒绝 {status:?}，本会话停止借用");
                }
                Err(e) => return Err(TunnelError::Modes(e)),
            }
        }
        let (subscribed, stopped, ready) = {
            let state = report.lock().unwrap();
            (state.subscription_active, state.unsubscribed, state.authenticated)
        };
        if ready != online {
            online = ready;
            if let Some(control) = &control { (control.online)(ready); }
        }
        if stopped && letters_only {
            break;
        }
        if Instant::now() > deadline {
            return Err(TunnelError::Timeout(timeout));
        }
        if !subscribed && stopped {
            needs_snapshot = true;
        }
        if subscribed && needs_snapshot {
            // 限于这一刻已排队的增量，不能被持续发送方饿死。
            for _ in 0..letters.len() {
                if letters.try_recv().is_err() { break; }
            }
            if let Some(control) = &control { (control.resync)(); }
            needs_snapshot = false;
        }

        // ⓪ 关键帧补发：泵在等关键帧、冷却已过、次数未用完 → 请手机补发
        let waiting = video_open && pump.as_ref().is_some_and(|p| p.waiting_for_keyframe());
        let keyframe_next = keyframe_poll.starved(waiting, pump.as_mut(), keyframe_request);
        // 三种时刻里最早的一个唤醒：超时兜底、源尽后的冲刷窗口、关键帧冷却
        // 有限回放最后一帧异步出队不会唤醒 select；仅源尽且仍在排空时短轮询。
        let drain_poll = (!letters_open && !video_open && !audio_open && drain_deadline.is_none())
            .then(|| Instant::now() + DRAIN_POLL);
        let wake = [Some(deadline), drain_deadline, keyframe_next, drain_poll, lease.deadline].into_iter().flatten().min();

        // ① 多路：AirPlay 命令进站（车机 iAP2 帧）、iAP2 引擎事件、drain 出站
        //    唤醒（catplay mpsc 缓存槽语义：take() 只吐 sleep() 预取的帧）、
        //    订阅生效后的信件到达、视频事件（合并形态）、绝对 deadline 兜底
        //    （无命令/无信件时也醒——超时判定在循环顶，不靠其他事件唤醒，否则死等）
        let pending = tokio::select! {
            reason = &mut closed => return Err(TunnelError::SessionClosed(reason)),
            cmd = transmitter.pop_command() => { trace.tick(0); match cmd {
                Some(p) => Some(p),
                None => return Err(TunnelError::Closed),
            } },
            _ = mic_poll.tick(), if control.is_some() && audio_pump.is_some() => {
                let source = control.as_ref().and_then(|c| (c.microphone)());
                audio_pump.as_mut().unwrap().update_capture(transmitter, source,
                    modes.phone_call == EntityEnum::Controller).await?;
                None
            }
            _ = iap2.sleep() => { trace.tick(1); None },
            _ = drain.sleep() => { trace.tick(2); None },
            _ = sleep_until_opt(wake) => { trace.tick(3); None },
            r = letters.recv(), if (subscribed || needs_snapshot) && letters_open => match r {
                Some(letter) => {
                    trace.tick(4);
                    if subscribed { send_letter(&letter, &handle)?; }
                    None // 信件已处理，回到循环头继续 select
                }
                None => {
                    // aahost 线程结束（通道关闭）：停止等信件，其余事件照常
                    letters_open = false;
                    None
                }
            },
            ev = video_rx.recv(), if video_open => match ev {
                Some(ev) => {
                    trace.tick(5);
                    // 视频事件 → 屏幕流（VideoPump 不碰命令循环——归本泵独占）
                    if let Some(p) = pump.as_mut() {
                        if let Err(err) = p.on_event(ev).await {
                            return Err(err.into());
                        }
                        aa_size = Some(p.visible());
                    }
                    None
                }
                None => {
                    // 视频源尽（aahost 结束/回放喂完）：停止等视频
                    video_open = false;
                    None
                }
            },
            ev = audio_rx.recv(), if audio_open => match ev {
                Some(ev) => {
                    trace.tick(6);
                    // 音频事件 → 双音频流（AudioPump 写 PCM 环）
                    if let Some(p) = audio_pump.as_mut() {
                        let media = matches!(ev, aahost::audio_pipeline::AudioEvent::Media { .. });
                        if media && allow_borrow && ev.data().chunks_exact(4).any(|frame| frame != [0; 4]) {
                            let mut next = modes;
                            if lease.packet(&mut next.main_audio, Instant::now()) {
                                match transmitter.assert_modes(next.serialize_to_state()).await {
                                    Ok(()) => {
                                        modes = next;
                                        if trace_audio { eprintln!("[audio] 媒体开始，已通告借用主音频"); }
                                    }
                                    Err(catplay_carplay::rtsp_frame::RtspError::Code(status)) => {
                                        allow_borrow = false;
                                        lease = Default::default();
                                        eprintln!("[audio] 借用通告被拒绝 {status:?}，沿用车机音源");
                                    }
                                    Err(e) => return Err(TunnelError::Modes(e)),
                                }
                            }
                        }
                        p.on_event(ev);
                        if trace_audio {
                            let r = p.report();
                            let events = if media { r.media_events } else { r.guidance_events };
                            if events == 1 || events.is_multiple_of(250) {
                                let channel = if media { 5 } else { 4 };
                                eprintln!("[audio] ch{channel} main={:?} {r:?}", modes.main_audio.entity());
                            }
                        }
                    }
                    None
                }
                None => {
                    audio_open = false;
                    None
                }
            },
        };
        if let Some(mut pending) = pending {
            if (trace_link || trace_input || trace_audio) && !matches!(pending.command(), Command::IApSendMessage(_) | Command::HidSendReport(_)) {
                eprintln!("[iap-link] AirPlay rx {:?}", pending.command());
            }
            let mut publish_modes = false;
            let mut refresh_screen = false;
            match pending.command() {
                Command::IApSendMessage(c) => {
                    let bytes: &[u8] = c.data.as_ref();
                    if trace_link { trace_link_header("rx", bytes); }
                    // 车机可以在同一 AirPlay 会话上重新发起 iAP2。旧引擎进入可写态
                    // 后不会再回答 DETECT，重建时清除旧订阅，不动媒体和 AA 会话。
                    if bytes == iap2::link::DETECT && link_started {
                        eprintln!("[aacourier] 车机重新发起 iAP2 链路握手");
                        let mut state = report.lock().unwrap();
                        needs_snapshot |= state.subscribed;
                        *state = TunnelReport { letters_sent: state.letters_sent, ..Default::default() };
                        drop(state);
                        (iap2, drain) = AsyncClient::new(
                            true, CsmRemote::airplay(), Box::new(PhoneCsmSession::new(report.clone())),
                        );
                        handle = iap2.handle();
                        link_started = false;
                    }
                    if bytes.starts_with(&[0xff, 0x5a]) { link_started = true; }
                    iap2.read_frame_buf(bytes);
                }
                Command::RequestUI(request) if pump.is_some() => {
                    if trace_audio { eprintln!("[audio] 车机请求投影界面 requestUI"); }
                    // BMW 会在 0x5200 后请求切到投影。即便已持有主屏，也要重申归属。
                    let priority = ResourceTransferPriority::UserInitiated;
                    if modes.screen.entity() != EntityEnum::Controller && modes.screen.can_take(priority) {
                        modes.screen.take_by_controller(&Resource::take(
                            ResourceID::MainScreen, priority,
                            ResourceConstraint::Anytime, ResourceConstraint::Anytime,
                        ));
                    }
                    refresh_screen = modes.screen.entity() == EntityEnum::Controller;
                    publish_modes = true;
                    // ChairPlay 的应用快捷键以 URL 区分，由 AA 选择当前媒体或导航应用。
                    let keycode = match request.url.as_deref() {
                        Some("nowplaying:") => aahost::input::named_keycode("media"),
                        Some("maps:") => aahost::input::named_keycode("nav"),
                        Some("mobilephone:") => aahost::input::named_keycode("phone"),
                        _ => None,
                    };
                    if let (Some(tx), Some(keycode)) = (input.as_ref(), keycode) {
                        for down in [true, false] {
                            let _ = tx.send(aahost::input::InputEvent::Key { keycode, down });
                        }
                    }
                }
                Command::ChangeModes(request) if pump.is_some() || audio_pump.is_some() => {
                    if trace_audio { eprintln!("[audio] changeModes resources={:?}", request.resources); }
                    let response = modes.process_request_to_response(request);
                    pending.respond_plist(HttpStatus::Ok, response).map_err(TunnelError::Modes)?;
                    publish_modes = true;
                }
                // Phase 2 反向输入：车机触摸/dpad 的 HID 报文 → 语义事件出口
                Command::SetNightMode(request) => {
                    if let Some(control) = &control { (control.night_mode)(request.night_mode); }
                }
                Command::RequestSiri(request) => {
                    // 与方向盘 HID 语音键一样，转给 AA 语音搜索。
                    let down = match request.siri_action {
                        SiriAction::Prewarm => None,
                        SiriAction::ButtonDown => Some(true),
                        SiriAction::ButtonUp => Some(false),
                    };
                    if let (Some(tx), Some(down), Some(keycode)) =
                        (input.as_ref(), down, aahost::input::named_keycode("voice"))
                    {
                        let _ = tx.send(aahost::input::InputEvent::Key { keycode, down });
                    }
                }
                Command::ChangeMapZoomLevel(request) => {
                    use aahost::input::{InputEvent, ZOOM_IN_KEYCODE, ZOOM_OUT_KEYCODE};
                    // DiPlay 的仪表命令约定：0 放大，1 缩小。
                    let keycode = match request.zoom_direction {
                        0 => Some(ZOOM_IN_KEYCODE),
                        1 => Some(ZOOM_OUT_KEYCODE),
                        _ => None,
                    };
                    let selected = control.as_ref().and_then(|c| c.alt_display);
                    let matched = selected == Some(request.uuid.as_str());
                    let mut sent = 0;
                    if matched {
                        if let (Some(tx), Some(keycode)) = (input.as_ref(), keycode) {
                            for down in [true, false] {
                                if tx.send(InputEvent::ClusterKey { keycode, down }).is_ok() { sent += 1; }
                            }
                        }
                    }
                    eprintln!("[carplay] map zoom uuid={} direction={} selected={selected:?} keycode={keycode:?} queued={sent}",
                        request.uuid, request.zoom_direction);
                }
                Command::HidSendReport(hid) => {
                    if let Some(tx) = input.as_ref() {
                        if let Some(&layout) = input_layouts.get(hid.uuid.as_str()) {
                            car_input.decode(layout, hid.hid_report.as_ref(), &mut input_events);
                        } else {
                            input_events.extend(hid_decoder.decode(hid.hid_report.as_ref()));
                        }
                        if trace_input {
                            let device = car_info.hid_devices.iter().position(|d| d.uuid == hid.uuid);
                            eprintln!("[carplay] HID #{device:?} 收到 {} 字节，解码 {} 条输入 raw={:02x?}", hid.hid_report.as_ref().len(), input_events.len(), hid.hid_report.as_ref());
                        }
                        for event in input_events.drain(..) {
                            let event = match car_size.zip(aa_size) {
                                Some((from, to)) => crate::input::scale_touch(event, from, to),
                                None => event,
                            };
                            let _ = tx.send(event);
                        }
                    }
                }
                // 车机要关键帧（forceKeyFrame）→ 转请手机补发；与上面的补发共用冷却
                Command::ForceKeyFrame(c) if keyframe_poll.ready() => {
                    if trace_audio { eprintln!("[audio] 车机请求关键帧 forceKeyFrame"); }
                    keyframe_poll.ask(c.uuid.as_deref(), pump.as_mut(), keyframe_request);
                }
                _ => {}
            }
            if !pending.is_complete() {
                pending.respond_ok();
            }
            if publish_modes {
                let state = modes.serialize_to_state();
                let modes_accepted = match transmitter.assert_modes(state).await {
                    Ok(()) => true,
                    Err(catplay_carplay::rtsp_frame::RtspError::Code(status)) => {
                        eprintln!("[iap-link] modesChanged 被拒绝 {status:?} state={state:?}，保留车机会话");
                        false
                    }
                    Err(e) => return Err(TunnelError::Modes(e)),
                };
                // 车机刚切到投影时，先前的 IDR 可能在原生界面期间被丢弃。
                if refresh_screen && keyframe_poll.ready() {
                    keyframe_poll.ask(None, pump.as_mut(), keyframe_request);
                }
                if modes_accepted && (trace_link || trace_audio) {
                    eprintln!("[iap-link] modesChanged 通告成功 screen={:?} audio={:?}", state.screen, state.main_audio);
                }
            }
        }

        // ② 引泵：链路事件 → 会话回调（识别/认证/信件）；出站帧入 drain
        iap2.reconcile().await?;

        // ③ 出站：drain → IApSendMessage 发回车机
        while let Some(frame) = drain.take() {
            let bytes = frame.frame.as_slice().to_vec();
            if trace_link { trace_link_header("tx", &bytes); }
            transmitter.send_command_noresp(
                &Command::IApSendMessage(CommandIApSendMessage {
                    data: bytes.into(),
                }),
                CMD_SEND_TIMEOUT,
            )?;
        }

        // ④ 源尽收尾：信件与视频源都关且视频发送队列排空 → 进入终末冲刷窗口
        //    （区别于停订/超时路径）。burst 期间事件流挤压 select——车机 ACK
        //    滞留命令队列、drain 预取不足、链路流控窗口不推进；冲刷窗口内
        //    事件分支全禁用，命令/预取/引泵全速跑，余帧全数发车机后静默收尾。
        // 无导航源的纯视频回放可能永远收不到订阅，recv 分支也就不会发现关闭。
        if !video_open && !audio_open && letters.is_closed() && letters.is_empty() {
            letters_open = false;
        }
        if drain_deadline.is_none()
            && !letters_open
            && !video_open
            && !audio_open
            && pump.as_ref().map_or(true, |p| p.queue_len() == 0)
        {
            drain_deadline = Some(Instant::now() + DRAIN_TAIL_GRACE);
        }
        if drain_deadline.is_some_and(|at| Instant::now() >= at) {
            break;
        }
    }

    // 收尾：先放掉引擎（会话回调持有报告的共享引用），再读终态。
    drop(iap2);
    drop(drain);
    let final_report = report.lock().unwrap().clone();
    let video_report = pump.map(|p| p.into_report()).unwrap_or_default();
    let audio_report = audio_pump.map(|p| p.into_report()).unwrap_or_default();
    Ok(MediaReport {
        tunnel: final_report,
        video: video_report,
        audio: audio_report,
    })
}

// ─── 车侧信件语义校验（与 testcar 同款语义点，TLV 级断言） ─────────────────

fn check(name: &str, ok: bool) -> Check {
    Check { name: name.into(), ok }
}

/// 从 0x5201 载荷取 state（pid 1）。解析失败/缺省返回 None。
fn route_state(payload: &[u8]) -> Option<u8> {
    let groups = parse_groups(payload).ok()?;
    find(&groups, pid_rg::STATE).map(|v| v.first().copied().unwrap_or(0))
}

/// 1b 逐消息**结构性**校验（不含固定值——序列的信件值随步变化，值级断言在
/// [`check_sequence`] 的状态机层面做）：
/// - 0x5202：TLV 可解析、componentId=0、index 存在且机动类型 ≤ 53
/// - 0x5204：TLV 可解析、componentId=0、LaneGuidanceIndex 存在、车道组 ≤ 8
/// - 0x5201：TLV 可解析、componentId=0、state（若在）≤ 5、maneuverState（若在）≤ 3
fn check_letter_structure(msg_id: u16, payload: &[u8]) -> Vec<Check> {
    let Ok(groups) = parse_groups(payload) else {
        return vec![check("TLV 解析", false)];
    };
    let name = match msg_id {
        rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION => "0x5202",
        rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION => "0x5204",
        rgi_ids::ROUTE_GUIDANCE_UPDATE => "0x5201",
        _ => return vec![],
    };
    let mut out = vec![check(
        &format!("{name} componentId=0"),
        find(&groups, match msg_id {
            rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION => pid_man::COMPONENT_ID,
            rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION => pid_lane::COMPONENT_ID,
            _ => pid_rg::COMPONENT_ID,
        }) == Some(&[0u8, 0][..]),
    )];
    match msg_id {
        rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION => {
            out.push(check("0x5202 index 存在", find(&groups, pid_man::INDEX).is_some()));
            let ty_ok = find(&groups, pid_man::MANEUVER_TYPE).is_some_and(|v| {
                v.first().is_some_and(|t| *t <= 53)
            });
            out.push(check("0x5202 机动类型合法（≤53）", ty_ok));
        }
        rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION => {
            out.push(check(
                "0x5204 车道事件索引存在",
                find(&groups, pid_lane::LANE_GUIDANCE_INDEX).is_some(),
            ));
            let lanes = groups.iter().filter(|(p, _)| *p == pid_lane::LANE_INFORMATION).count();
            out.push(check("0x5204 车道组 ≤8", lanes <= 8 && lanes > 0));
        }
        _ => {
            let state_ok = find(&groups, pid_rg::STATE).is_none_or(|v| v.first().is_some_and(|s| *s <= 5));
            out.push(check("0x5201 state 合法（≤5）", state_ok));
            let ms_ok = find(&groups, pid_rg::MANEUVER_STATE).is_none_or(|v| v.first().is_some_and(|s| *s <= 3));
            out.push(check("0x5201 maneuverState 合法（≤3）", ms_ok));
        }
    }
    out
}

/// 1b 序列级状态机校验（docs/rgi-protocol.md §5 / aa-to-rgi-mapping.md §4）：
/// - 首信 RouteSet(1)、末信 Arrived(2)
/// - 距离倒数：每个机动段内 distanceToNextManeuver 非递增（推进点允许跳升）
/// - 机动列表：[0] 起步 → [1] 推进恰一次 → 到达时空
/// - 机动状态：段内单调（Initial(1) ≤ Prepare(2) ≤ Execute(3)）
/// - 线序：0x5202/0x5204 的后继 ∈ {0x5202, 0x5204, 0x5201}（0x5204 先于激活
///   它的 0x5201，§4.1 规则 1 的流级等价形式）
/// - 形态：2 条机动 burst 各一次、2 个车道窗口各一次
/// 容量一致性断言（mock 车的"自声明不可违反"校验，mock-car-design §3.4）：
/// - 0x5202：描述/后接路名 ≤ 声明 max 字节（UTF-8 原始字节长度）
/// - 0x5201：当前路名/目的地 ≤ 声明 max 字节
/// - 0x5204：车道组数 ≤ min(8, 声明窗口)
///
/// 窗口槽数（机动列表 ≤ 32/车道事件窗口）在序列级看（单条 0x5202 只带
/// 一个机动，窗口是跨信累积的——本函数不查）。
fn check_capacity(
    msg_id: u16,
    payload: &[u8],
    caps: &(Option<usize>, Option<usize>, Option<usize>, Option<u16>),
) -> Vec<Check> {
    let (max_road, max_desc, max_lane_desc, lane_slots) = caps;
    let Ok(groups) = parse_groups(payload) else {
        return vec![];
    };
    let utf8len = |groups: &[(u16, &[u8])], pid: u16| -> Option<usize> {
        find(groups, pid).map(|v| v.len())
    };
    let le = |actual: Option<usize>, max: Option<usize>, name: &str| -> Option<Check> {
        max.map(|m| check(name, actual.unwrap_or(0) <= m))
    };
    let mut out = Vec::new();
    match msg_id {
        rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION => {
            if let Some(c) = le(utf8len(&groups, pid_man::DESCRIPTION), *max_desc, "0x5202 描述 ≤ 声明字节") {
                out.push(c);
            }
            if let Some(c) = le(utf8len(&groups, pid_man::AFTER_ROAD_NAME), caps.0, "0x5202 后接路名 ≤ 声明字节") {
                out.push(c);
            }
        }
        rgi_ids::ROUTE_GUIDANCE_UPDATE => {
            if let Some(c) = le(utf8len(&groups, pid_rg::CURRENT_ROAD_NAME), *max_road, "0x5201 当前路名 ≤ 声明字节") {
                out.push(c);
            }
            if let Some(c) = le(utf8len(&groups, pid_rg::DESTINATION_NAME), *max_road, "0x5201 目的地 ≤ 声明字节") {
                out.push(c);
            }
        }
        rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION => {
            let lanes = groups.iter().filter(|(p, _)| *p == pid_lane::LANE_INFORMATION).count();
            out.push(check(
                "0x5204 车道组 ≤ min(8, 声明窗口)",
                lanes <= 8 && lane_slots.map(|s| lanes <= s as usize).unwrap_or(true),
            ));
            if let Some(c) = le(utf8len(&groups, pid_lane::LANE_GUIDANCE_DESC), *max_lane_desc, "0x5204 车道描述 ≤ 声明字节") {
                out.push(c);
            }
        }
        _ => {}
    }
    out
}

fn check_sequence(messages: &[(u16, Vec<u8>)]) -> Vec<Check> {
    let mut out = Vec::new();

    // 0x5201 路线更新流（state / maneuverState / dist / current list）
    let updates: Vec<(u8, Option<u8>, Option<u32>, Option<Vec<u16>>)> = messages
        .iter()
        .filter(|(id, _)| *id == rgi_ids::ROUTE_GUIDANCE_UPDATE)
        .filter_map(|(_, p)| {
            let groups = parse_groups(p).ok()?;
            let state = find(&groups, pid_rg::STATE).and_then(|v| v.first().copied())?;
            let ms = find(&groups, pid_rg::MANEUVER_STATE).and_then(|v| v.first().copied());
            let dist = find(&groups, pid_rg::DISTANCE_TO_NEXT_MANEUVER)
                .and_then(|v| (v.len() == 4).then(|| u32::from_be_bytes([v[0], v[1], v[2], v[3]])));
            let cur = find(&groups, pid_rg::MANEUVER_CURRENT_LIST).map(|v| {
                v.chunks(2)
                    .filter(|c| c.len() == 2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]))
                    .collect::<Vec<_>>()
            });
            Some((state, ms, dist, cur))
        })
        .collect();

    out.push(check(
        "首信 RouteSet(1)",
        updates.first().is_some_and(|u| u.0 == 1),
    ));
    out.push(check(
        "末信 Arrived(2)",
        updates.last().is_some_and(|u| u.0 == 2),
    ));

    // 距离倒数：段内非递增（current list 变化 = 段界，段界允许跳升）
    let mut dist_ok = true;
    for w in updates.windows(2) {
        let (prev, next) = (&w[0], &w[1]);
        let same_segment = prev.3 == next.3;
        if same_segment
            && prev.2.is_some()
            && next.2.is_some()
            && next.2.unwrap() > prev.2.unwrap()
        {
            dist_ok = false;
        }
    }
    out.push(check("距离倒数段内非递增", dist_ok));

    // 机动列表推进 [0] → [1] 恰一次 → 到达空
    let lists: Vec<Option<Vec<u16>>> = updates.iter().map(|u| u.3.clone()).collect();
    let first = lists.iter().position(|l| l.is_some());
    let advanced = lists.iter().any(|l| l.as_deref() == Some(&[1u16][..]));
    let arrival_empty = lists.last().is_some_and(|l| l.as_deref() == Some(&[][..]));
    out.push(check("机动列表 [0] 起步", first.is_some_and(|i| lists[i].as_deref() == Some(&[0u16][..]))));
    out.push(check("机动列表推进 [1] 恰一次", advanced));
    out.push(check("到达时空机动列表", arrival_empty));

    // 机动状态段内单调
    let mut ms_ok = true;
    for w in updates.windows(2) {
        let (prev, next) = (&w[0], &w[1]);
        if prev.3 == next.3
            && prev.1.is_some()
            && next.1.is_some()
            && next.1.unwrap() < prev.1.unwrap()
        {
            ms_ok = false;
        }
    }
    out.push(check("机动状态段内单调", ms_ok));

    // 线序：0x5202/0x5204 的后继必须仍是窗口消息或激活信 0x5201
    let mut order_ok = true;
    for w in messages.windows(2) {
        let (prev, next) = (w[0].0, w[1].0);
        let window_msg = rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION
            | rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION;
        if prev == window_msg
            && next != window_msg
            && next != rgi_ids::ROUTE_GUIDANCE_UPDATE
        {
            order_ok = false;
        }
    }
    out.push(check("线序：窗口先于激活信（0x5204→0x5201）", order_ok));

    // 形态计数：burst 2 机动、2 车道窗口
    let m_count = messages.iter().filter(|(id, _)| *id == rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION).count();
    let l_count = messages.iter().filter(|(id, _)| *id == rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION).count();
    out.push(check("机动 burst 2 条各一次", m_count == 2));
    out.push(check("车道窗口 2 个各一次", l_count == 2));

    out
}

fn find<'a>(groups: &'a [(u16, &'a [u8])], pid: u16) -> Option<&'a [u8]> {
    groups.iter().find(|(p, _)| *p == pid).map(|(_, v)| *v)
}

fn utf8(groups: &[(u16, &[u8])], pid: u16) -> Option<String> {
    find(groups, pid).and_then(rgi::tlv::utf8_lossy)
}

/// 校验一封信的一条消息（按 msg_id 分派）。
fn check_letter_message(msg_id: u16, payload: &[u8]) -> Vec<Check> {
    let Ok(groups) = parse_groups(payload) else {
        return vec![check("TLV 解析", false)];
    };
    match msg_id {
        rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION => check_maneuver(&groups),
        rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION => check_lanes(&groups),
        rgi_ids::ROUTE_GUIDANCE_UPDATE => check_route(&groups),
        _ => vec![],
    }
}

fn check_maneuver(groups: &[(u16, &[u8])]) -> Vec<Check> {
    let mut out = vec![check(
        "机动 componentId=0",
        find(groups, pid_man::COMPONENT_ID) == Some(&[0u8, 0][..]),
    )];
    out.push(check(
        "机动类型 = 左转(1)",
        find(groups, pid_man::MANEUVER_TYPE) == Some(&[1u8][..]),
    ));
    out.push(check(
        "机动描述含『左转』",
        utf8(groups, pid_man::DESCRIPTION).is_some_and(|s| s.contains("左转")),
    ));
    out.push(check(
        "机动后路名 = 滨盛路",
        utf8(groups, pid_man::AFTER_ROAD_NAME).as_deref() == Some("滨盛路"),
    ));
    out.push(check(
        "机动距离 = 300 m",
        find(groups, pid_man::DISTANCE_BETWEEN) == Some(&300u32.to_be_bytes()[..]),
    ));
    out.push(check(
        "junctionType = 0（高德 iOS 瘦形态）",
        find(groups, pid_man::JUNCTION_TYPE) == Some(&[0u8][..]),
    ));
    out
}

fn check_lanes(groups: &[(u16, &[u8])]) -> Vec<Check> {
    let lanes: Vec<_> = groups.iter().filter(|(p, _)| *p == pid_lane::LANE_INFORMATION).collect();
    let mut out = vec![check("车道组数 = 2", lanes.len() == 2)];
    if lanes.len() == 2 {
        // 第二车道（推荐、左转）：status=2、angles=[-90]、高亮=-90
        let Ok(sub) = parse_groups(lanes[1].1) else {
            out.push(check("车道 TLV 解析", false));
            return out;
        };
        out.push(check(
            "车道 2 status = Preferred(2)",
            find(&sub, pid_lane_sub::STATUS) == Some(&[2u8][..]),
        ));
        out.push(check(
            "车道 2 angles = [-90°]",
            find(&sub, pid_lane_sub::ANGLES) == Some(&(-90i16).to_be_bytes()[..]),
        ));
        out.push(check(
            "车道 2 高亮角 = -90°",
            find(&sub, pid_lane_sub::HIGHLIGHTED_ANGLE) == Some(&(-90i16).to_be_bytes()[..]),
        ));
    }
    out
}

fn check_route(groups: &[(u16, &[u8])]) -> Vec<Check> {
    let mut out = vec![check(
        "路线 componentId=0",
        find(groups, pid_rg::COMPONENT_ID) == Some(&[0u8, 0][..]),
    )];
    out.push(check(
        "路线状态 = RouteSet(1)",
        find(groups, pid_rg::STATE) == Some(&[1u8][..]),
    ));
    out.push(check(
        "机动状态 = Initial(1)",
        find(groups, pid_rg::MANEUVER_STATE) == Some(&[1u8][..]),
    ));
    out.push(check(
        "当前路名 = 滨江大道",
        utf8(groups, pid_rg::CURRENT_ROAD_NAME).as_deref() == Some("滨江大道"),
    ));
    out.push(check(
        "目的地 = 奥体中心",
        utf8(groups, pid_rg::DESTINATION_NAME).as_deref() == Some("奥体中心"),
    ));
    out.push(check(
        "距下一机动 = 300 m",
        find(groups, pid_rg::DISTANCE_TO_NEXT_MANEUVER) == Some(&300u32.to_be_bytes()[..]),
    ));
    out.push(check(
        "机动列表 = [0]",
        find(groups, pid_rg::MANEUVER_CURRENT_LIST) == Some(&[0u8, 0][..]),
    ));
    out.push(check(
        "机动总数 = 1",
        find(groups, pid_rg::MANEUVER_TOTAL_COUNT) == Some(&[0u8, 1][..]),
    ));
    out.push(check(
        "车道引导索引 = 0",
        find(groups, pid_rg::LANE_GUIDANCE_CURRENT_INDEX) == Some(&[0u8, 0][..]),
    ));
    out.push(check(
        "车道引导总数 = 1",
        find(groups, pid_rg::LANE_GUIDANCE_TOTAL_COUNT) == Some(&[0u8, 1][..]),
    ));
    out.push(check(
        "存在车道引导 = 1",
        find(groups, pid_rg::PRESENT_LANE_GUIDANCE) == Some(&[1u8][..]),
    ));
    out.push(check(
        "来源名 = AACourier",
        utf8(groups, pid_rg::SOURCE_NAME).as_deref() == Some("AACourier"),
    ));
    out.push(check(
        "来源支持 RGI = 1",
        find(groups, pid_rg::SOURCE_SUPPORTS_ROUTE_GUIDANCE) == Some(&[1u8][..]),
    ));
    out
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    fn caps() -> (Option<usize>, Option<usize>, Option<usize>, Option<u16>) {
        (Some(24), Some(32), Some(16), Some(6))
    }

    /// 1b 实测文案（31B ≤ 32B）通过容量断言。
    #[test]
    fn capacity_accepts_fake_route_description() {
        let mut t = rgi::tlv::TlvBuf::new();
        t.push_u16(pid_man::COMPONENT_ID, 0);
        t.push_u16(pid_man::INDEX, 0);
        t.push_utf8(pid_man::DESCRIPTION, "300 米后左转进入滨盛路"); // 31B
        t.push_u8(pid_man::MANEUVER_TYPE, 1);
        let payload = t.into_bytes();
        let checks = check_capacity(rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION, &payload, &caps());
        assert!(checks.iter().all(|c| c.ok), "31B ≤ 32B 应通过: {checks:?}");
    }

    /// 超声明字节的描述（33B > 32B）被容量断言拒绝——车端"自声明不可违反"。
    #[test]
    fn capacity_rejects_overlong_description() {
        let mut t = rgi::tlv::TlvBuf::new();
        t.push_u16(pid_man::COMPONENT_ID, 0);
        t.push_u16(pid_man::INDEX, 0);
        // 11 个中文字 + NUL = 34B > 32B
        t.push_utf8(pid_man::DESCRIPTION, "一二三四五六七八九十十一");
        t.push_u8(pid_man::MANEUVER_TYPE, 1);
        let payload = t.into_bytes();
        let checks = check_capacity(rgi_ids::ROUTE_GUIDANCE_MANEUVER_INFORMATION, &payload, &caps());
        assert!(
            checks.iter().any(|c| !c.ok && c.name.contains("描述")),
            "超长描述应被拒: {checks:?}"
        );
    }

    /// 0x5201 当前路名超声明（10 个中文字 30B > 24B）被拒。
    #[test]
    fn capacity_rejects_overlong_road_name() {
        let mut t = rgi::tlv::TlvBuf::new();
        t.push_u16(pid_rg::COMPONENT_ID, 0);
        t.push_u8(pid_rg::STATE, 1);
        t.push_utf8(pid_rg::CURRENT_ROAD_NAME, "新业路很长很长的名字哦"); // 10 字 = 30B
        let payload = t.into_bytes();
        let checks = check_capacity(rgi_ids::ROUTE_GUIDANCE_UPDATE, &payload, &caps());
        assert!(
            checks.iter().any(|c| !c.ok && c.name.contains("当前路名")),
            "超长路名应被拒: {checks:?}"
        );
    }

    /// 车道组数超声明窗口（7 > 6）被拒；≤ min(8, 6) 通过。
    #[test]
    fn capacity_enforces_lane_window() {
        let mut t = rgi::tlv::TlvBuf::new();
        t.push_u16(pid_lane::COMPONENT_ID, 0);
        t.push_u16(pid_lane::LANE_GUIDANCE_INDEX, 0);
        for _ in 0..7 {
            // 7 个空车道组（声明窗口 6）
            t.push_raw(pid_lane::LANE_INFORMATION, &[0x01, 0x01, 0x00]);
        }
        let payload = t.into_bytes();
        let checks = check_capacity(rgi_ids::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION, &payload, &caps());
        assert!(
            checks.iter().any(|c| !c.ok && c.name.contains("车道组")),
            "7 车道 > 6 声明应被拒: {checks:?}"
        );
    }
}

#[cfg(test)]
mod keyframe_poll_tests {
    use super::*;

    /// 请求次数用完之后不再给出唤醒时刻：那个时刻终会过去，带着它去睡会让循环空转
    /// （2026-12-13 实测：车机先于手机连上时，转发泵每 2 秒被唤醒 32 万次）。
    #[test]
    fn exhausted_poll_stops_scheduling_wake_ups() {
        let asked = std::sync::atomic::AtomicU32::new(0);
        let request = |_: Option<&str>| {
            asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            true
        };
        let request: KeyframeRequest<'_> = &request;
        let asked = || asked.load(std::sync::atomic::Ordering::Relaxed);

        let mut poll = KeyframePoll::new();
        assert!(poll.starved(true, None, Some(request)).is_some(), "请求之后要等冷却再检查");
        assert!(poll.starved(true, None, Some(request)).is_some(), "冷却中：仍要为下一次检查安排唤醒");
        assert_eq!(asked(), 1, "冷却中不重复请求");

        poll.next = Some(Instant::now() - Duration::from_secs(1));
        assert!(poll.starved(true, None, Some(request)).is_some());
        poll.next = Some(Instant::now() - Duration::from_secs(1));
        assert!(poll.starved(true, None, Some(request)).is_none(), "第 3 次请求是最后一次，之后不再安排唤醒");
        assert_eq!(asked(), 3);
        assert!(poll.starved(true, None, Some(request)).is_none());
        assert_eq!(asked(), 3, "不再请求");

        // 不在等关键帧时也不安排唤醒
        assert!(poll.starved(false, None, Some(request)).is_none());
    }
}

#[cfg(test)]
mod challenge_tests {
    use super::authentication_challenge;

    #[test]
    fn certificate_generation_selects_challenge_size() {
        // BMW 0xAA01：628 字节帧减去链路 10、CSM 6 和 TLV 4，证书 608 字节。
        for (size, expected) in [(608, 32), (1024, 20)] {
            let certificate = vec![0; size];
            let first = authentication_challenge(&certificate).unwrap();
            let second = authentication_challenge(&certificate).unwrap();
            assert_eq!(first.authentication_challenge.data.len(), expected);
            assert_ne!(first.authentication_challenge.data, second.authentication_challenge.data);
        }
    }
}
