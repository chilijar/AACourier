//! # carrig_btd —— 车机角色 iAP2 桥接守护（方案B·盒形态的进门人）
//!
//! 盒子（CarPlay 发射端/iPhone 角色）在"蓝牙模式"等找到车机。本守护是
//! **承载无关**的车机会话：TCP 监听（默认 `0.0.0.0:7777`），任何桥（Windows
//! BT RFCOMM 桥 / S22 桥）把盒子的字节流接进来即得完整车侧行为：
//!
//! ```text
//! 桥(TCP) → AsyncClient(server) + CsmSessionCallbacks
//!           ├─ identify（0x5702）→ 车机身份声明（含 WiFi 能力位）
//!           ├─ MFi 挑战 → catplay MOCK_MFI（mfi=None 自动假证书）
//!           └─ 0x5703 WiFi 凭据下发 → 盒子入网（SSID/PSK 环境变量）
//! 盒子入网 → mDNS 找 labcar（10.212.167.x:7000）→ AirPlay 会话
//! ```
//!
//! 会话逻辑 = `ClientSessionHelper`（catplay 官方助手），身份构造参照
//! `catplay_carplay_rx_gadget` 的 `CarPlaySessionIdentity::id()`（抄字段，
//! 避免 rx_gadget 的 dbus 依赖链）。
//!
//! 环境：`CARRIG_BIND`（0.0.0.0:7777）、`CARRIG_SSID/PSK`（盒子入网凭据）、
//! `CARRIG_NAME`（车机名）、`CARRIG_PEER_MAC/LOCAL_MAC`（CSM 远端身份）。

use std::time::Duration;

use catplay_csm::msg::{
    AccessoryWiFiConfigurationInformation, CallStateUpdate, DeviceInformationUpdate, DeviceUUIDUpdate,
    EngineTypes, IdentificationInformation, InitiateCall, ListUpdate, LocationInformation,
    NowPlayingUpdate, PowerProvidingCapability, RequestAccessoryWiFiConfigurationInformation,
    SetNowPlayingInformation, StartCallStateUpdates, StartListUpdates, StartLocationInformation,
    StartNowPlayingUpdates, StopCallStateUpdates, StopListUpdates, StopLocationInformation,
    StopNowPlayingUpdates, VehicleInformationComponent,
};
use catplay_iap2_client::tokio::{AsyncClient, AsyncClientStream, ClientSessionHelper};
use catplay_iap2_client::{CsmRemote, CsmSessionCallbacks};
use catplay_csm::decoder::CsmPacketId;
use catplay_util::{EventReconciler, EventSleeper};
use macaddr::MacAddr6;
use tokio::net::TcpStream;

/// stderr 日志器（LABLOG=1 启用 catplay 内部日志）。
struct StderrLogger;
impl log::Log for StderrLogger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, record: &log::Record) {
        eprintln!("[catplay:{}] {}", record.level(), record.args());
    }
    fn flush(&self) {}
}

#[tokio::main]
async fn main() {
    if std::env::var("LABLOG").is_ok() {
        let _ = log::set_boxed_logger(Box::new(StderrLogger));
        log::set_max_level(log::LevelFilter::Debug);
    }

    let bind: std::net::SocketAddr = std::env::var("CARRIG_BIND")
        .unwrap_or_else(|_| "0.0.0.0:7777".into())
        .parse()
        .expect("CARRIG_BIND 解析失败（形如 0.0.0.0:7777）");
    let ssid = std::env::var("CARRIG_SSID").unwrap_or_else(|_| "Jiaqin's S25".into());
    let psk = std::env::var("CARRIG_PSK").expect("CARRIG_PSK 必须给（盒子入网用的 WiFi 密码）");
    let name = std::env::var("CARRIG_NAME").unwrap_or_else(|_| "AACourier Rig".into());
    let peer_mac: MacAddr6 = std::env::var("CARRIG_PEER_MAC")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| MacAddr6::new(0xdc, 0x0d, 0x30, 0x21, 0xe0, 0x2f));
    let local_mac: MacAddr6 = std::env::var("CARRIG_LOCAL_MAC")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| MacAddr6::new(0xaa, 0xcc, 0x0c, 0xaa, 0xcc, 0x01));

    // MFi：默认 None → catplay MOCK_MFI 自动发假证书（盒子若严格校验会
    // AuthenticationFailed——实证再说）；CARRIG_MFI_P7B/P8K 可换真凭据
    let mfi = mfi_from_env();

    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .unwrap_or_else(|e| panic!("carrig_btd: bind {bind} 失败: {e}"));
    println!("[carrig] 车机角色就绪：监听 {bind}（盒子将收到 WiFi: {ssid}）");
    println!("[carrig] 等桥接入（Windows BT 桥 / S22 桥 → TCP {bind}）");

    loop {
        let (socket, peer) = match listener.accept().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!("[carrig] accept 失败: {e}");
                continue;
            }
        };
        println!("[carrig] 桥接入：{peer}——对它跑车机 iAP2 会话");
        let mfi = mfi.clone();
        let name = name.clone();
        let ssid = ssid.clone();
        let psk = psk.clone();
        tokio::spawn(async move {
            match serve_session(socket, peer_mac, local_mac, mfi, name, ssid, psk).await {
                Ok(()) => println!("[carrig] 会话正常结束（{peer}）"),
                Err(e) => eprintln!("[carrig] 会话失败（{peer}）: {e:?}"),
            }
        });
    }
}

/// 单个桥连接 = 一次车机 iAP2 会话。
#[allow(clippy::too_many_arguments)]
async fn serve_session(
    socket: TcpStream,
    peer_mac: MacAddr6,
    local_mac: MacAddr6,
    mfi: Option<catplay_mfi::MfiDeficeRef>,
    name: String,
    ssid: String,
    psk: String,
) -> Result<(), catplay_iap2_client::CsmSessionError> {
    let id = build_identity(&name);
    // 0x5703 应答体（盒子请求即发）
    let wifi = AccessoryWiFiConfigurationInformation {
        wifi_ssid: ssid.clone().into(),
        passphrase: Some(psk.clone().into()),
        ..Default::default()
    };
    let ssid_log = ssid.clone();

    let session = CsmSessionCallbacks::new(
        async |_handle| Ok(()),
        move |packet, handle| {
            let mfi = mfi.clone();
            let id = id.clone();
            let wifi = wifi.clone();
            let ssid_log = ssid_log.clone();
            async move {
                // —— 全包观察（盒子行为的第一手情报）——
                println!("[carrig] ◀ 盒子包: {packet:?}");
                // 1) MFi 挑战（MOCK_MFI 路径自动应答）
                if ClientSessionHelper::handle_auth(mfi, &packet, handle.clone()).await? {
                    println!("[carrig] MFi 段已处理");
                    return Ok(());
                }
                // 2) identify（0x5702）
                let mut accepted = false;
                if ClientSessionHelper::handle_id(&packet, handle.clone(), &mut accepted, &id).await? {
                    if accepted {
                        println!("[carrig] 🎉 盒子接受了车机身份（IdentificationAccepted）");
                    }
                    return Ok(());
                }
                // 3) WiFi 凭据（0x5703）
                let mut redirected = false;
                if ClientSessionHelper::handle_wifi(&packet, handle.clone(), &mut redirected, &wifi).await? {
                    if redirected {
                        println!("[carrig] 🎯 WiFi 凭据已下发——盒子应当去连 {ssid_log}");
                    }
                    return Ok(());
                }
                Ok(())
            }
        },
    );

    let (client, drain) = AsyncClient::new(
        // catplay c2a 实证：accessory（车机）= 链路客户端（发 SYN 方）——
        // server(host) 是手机侧。真机调试：先 false（我们发 SYN 唤醒盒子）
        false,
        CsmRemote::bluetooth(peer_mac, local_mac),
        Box::new(session),
    );
    let mut piped = AsyncClientStream::new(client, drain, socket);

    loop {
        piped.reconcile().await?;
        tokio::select! {
            _ = piped.sleep() => {}
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
        }
    }
}

/// 车机身份声明（0x5702 应答体）——字段参照 catplay_carplay_rx_gadget 的
/// `CarPlaySessionIdentity::id()`：无线形态（非 USB）+ WiFi 能力位 + GPS。
fn build_identity(name: &str) -> IdentificationInformation {
    let mut id = IdentificationInformation {
        name: name.into(),
        model_identifier: "AACOURIER-RIG-1".into(),
        manufacturer: "AACourier".into(),
        serial_number: "AC000001".into(),
        firmware_version: "1.0".into(),
        hardware_version: "1.0".into(),
        ..IdentificationInformation::default()
    };

    fn flatten(groups: &[(bool, &[u16])]) -> Vec<u16> {
        let len = groups.iter().filter_map(|(want, ids)| want.then_some(ids.len())).sum();
        let mut out = Vec::with_capacity(len);
        for (want, ids) in groups {
            if *want {
                out.extend_from_slice(ids);
            }
        }
        out
    }

    // 我们要发的消息（无线形态：不含 USB 专属的 power updates）
    let wants_tx = [
        (
            true,
            &[
                StartNowPlayingUpdates::PACKET_ID,
                StopNowPlayingUpdates::PACKET_ID,
                SetNowPlayingInformation::PACKET_ID,
                StartCallStateUpdates::PACKET_ID,
                StopCallStateUpdates::PACKET_ID,
                InitiateCall::PACKET_ID,
                StartListUpdates::PACKET_ID,
                StopListUpdates::PACKET_ID,
            ][..],
        ),
        (true, &[LocationInformation::PACKET_ID][..]),
        // WiFi 能力位：声明我们会发 0x5703（盒子因此才会来要）
        (true, &[AccessoryWiFiConfigurationInformation::PACKET_ID][..]),
    ];
    // 我们收的消息（含 0x5703 请求——盒子来要凭据的入口）
    let wants_rx = [
        (
            true,
            &[
                NowPlayingUpdate::PACKET_ID,
                DeviceInformationUpdate::PACKET_ID,
                DeviceUUIDUpdate::PACKET_ID,
                CallStateUpdate::PACKET_ID,
                ListUpdate::PACKET_ID,
            ][..],
        ),
        (true, &[StartLocationInformation::PACKET_ID, StopLocationInformation::PACKET_ID][..]),
        (true, &[RequestAccessoryWiFiConfigurationInformation::PACKET_ID][..]),
    ];

    id.messages_sent_by_accessory = IdentificationInformation::pack_ids(&flatten(&wants_tx));
    id.messages_received_from_device = IdentificationInformation::pack_ids(&flatten(&wants_rx));
    id.power_providing_capability = PowerProvidingCapability::Advanced;
    id.maximum_current_drawn_from_device = 0u16;
    id.supported_language = vec!["en".into()];
    id.current_language = "en".into();
    id.vehicle_information_component = Some(VehicleInformationComponent {
        identifier: 1,
        name: "VEH_INFO_USE".into(),
        display_name: name.into(),
        engine_type: vec![EngineTypes::Gasoline],
        ..VehicleInformationComponent::default()
    });
    id
}

/// CARRIG_MFI_P7B + CARRIG_MFI_P8K → 软 MFi 设备（自签凭据，可选）。
fn mfi_from_env() -> Option<catplay_mfi::MfiDeficeRef> {
    let p7b = std::env::var("CARRIG_MFI_P7B").ok()?;
    let p8k = std::env::var("CARRIG_MFI_P8K").ok()?;
    let cert = std::fs::read(&p7b).expect("CARRIG_MFI_P7B 读失败");
    let key = std::fs::read(&p8k).expect("CARRIG_MFI_P8K 读失败");
    let dev = catplay_mfi::MfiDeviceLocal::new(&cert, &key).expect("MFi 凭据解析失败");
    println!("[carrig] 软 MFi 已加载（{p7b}）");
    Some(std::sync::Arc::new(dev))
}
