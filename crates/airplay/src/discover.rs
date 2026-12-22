//! # discover —— mDNS 车机发现（真车 v1.5 的半自动连接）
//!
//! 扫描 `_airplay._tcp`（catplay_bonjour 的 `Bonjour::watch`），返回同网段
//! 的 AirPlay 端点（真车 CarPlay 车机/Apple TV/HomePod 均在此类型下）。
//! 调用方按 `model`/`features` 选车机端点交给 `client::connect`。
//!
//! 环境前提：组播可用的网络接口（`iface`，如 `wlan0`；**WSL2 NAT 模式
//! 组播受限——实验室本机通常不可用**，真机/车机网络/桌面直连 Wi-Fi 形态
//! 生效）。`Bonjour::with_iface` 的 probe 会先验证组播稳定性。

use std::{collections::HashMap, net::SocketAddr, time::Duration};

use catplay_bonjour::{Bonjour, BonjourType};
use catplay_carplay::common::{AirPlayBonjourEntry, AirPlayFeature};
use catplay_carplay::ctrl::{CarPlayCtrlInvite, CarPlayCtrlSession};
use catplay_util::{mpsc, EventSleeper};

/// 一个发现的 AirPlay 端点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarEndpoint {
    /// 实例名（mDNS instance，通常含设备名）。
    pub instance: String,
    /// Bonjour TXT `pi`，仅用于定位，身份仍须通过 HomeKit 验证。
    pub pairing_id: Option<uuid::Uuid>,
    /// model TXT 字段（车机型号串）。
    pub model: String,
    /// 端点地址（首个解析地址 + 声明端口）。
    pub addr: SocketAddr,
    /// 车机声明的 AirPlay features 位集。
    pub features: AirPlayFeature,
}

/// 发现错误。
#[derive(Debug, thiserror::Error)]
pub enum DiscoverError {
    #[error("mDNS 后端不可用（iface {iface}：组播探测失败——WSL2 NAT 形态常见，真机/直连网络可用）: {source}")]
    Multicast {
        iface: String,
        source: catplay_bonjour::BonjourError,
    },
    #[error("{timeout:?} 内未发现任何 AirPlay 端点（iface {iface}）")]
    NotFound {
        iface: String,
        timeout: Duration,
    },
}

/// 扫描 `_airplay._tcp` 一个周期，返回全部 AirPlay 端点。
///
/// **阻塞当前线程约 `timeout`**（watch 快照 + 等待窗口）；须在
/// tokio 运行时内调用（catplay bonjour 的 watch 内部起任务）。
/// 调用方按 model/features 挑车机（如 `model` 含 "BMW"）后交
/// [`crate::client::connect`]。
pub async fn scan_airplay(iface: &str, timeout: Duration) -> Result<Vec<CarEndpoint>, DiscoverError> {
    let bonjour = Bonjour::with_iface(iface, BonjourType::Ipv6AndIpv4).map_err(|source| {
        DiscoverError::Multicast {
            iface: iface.into(),
            source,
        }
    })?;
    let cache = bonjour.watch::<AirPlayBonjourEntry>();

    // 等一个发现窗口（mDNS 响应周期通常 1~几秒）
    tokio::time::sleep(timeout).await;

    let snapshot: HashMap<String, catplay_bonjour::BonjourCached<AirPlayBonjourEntry>> =
        cache.borrow().clone();
    let mut out = Vec::with_capacity(snapshot.len());
    for (fullname, cached) in snapshot {
        let meta = &cached.entry.meta;
        let data = &cached.entry.data;
        let addr = meta
            .addrs
            .first()
            .copied()
            .or_else(|| meta.ips.first().map(|ip| SocketAddr::new(*ip, meta.port)));
        if let Some(addr) = addr {
            out.push(CarEndpoint {
                instance: fullname.trim_end_matches('.').strip_suffix("._airplay._tcp.local").unwrap_or(&fullname).to_string(),
                pairing_id: data.pi,
                model: data.model.clone(),
                addr,
                features: data.features,
            });
        }
    }
    if out.is_empty() {
        return Err(DiscoverError::NotFound {
            iface: iface.into(),
            timeout,
        });
    }
    // 稳定排序（多端点时选择可复现）
    out.sort_by(|a, b| (&a.instance, a.addr).cmp(&(&b.instance, b.addr)));
    Ok(out)
}

impl CarEndpoint {
    /// 未配对端点必须同时声明屏幕和车载能力。普通 AirPlay 显示设备不参与首配。
    pub fn advertises_carplay(&self) -> bool {
        self.features.contains(AirPlayFeature::SCREEN)
            && self.features.intersects(AirPlayFeature::CAR | AirPlayFeature::CARPLAY_CONTROL)
    }
}

/// 便捷形态：扫描并取第一个声明 CarPlay 能力的端点。
pub async fn find_carplay_car(iface: &str, timeout: Duration) -> Result<CarEndpoint, DiscoverError> {
    let all = scan_airplay(iface, timeout).await?;
    all.into_iter()
        .find(CarEndpoint::advertises_carplay)
        .ok_or(DiscoverError::NotFound {
            iface: iface.into(),
            timeout,
        })
}

/// 仅在车侧接口的本机地址发布手机控制服务；随车机会话一起撤销。
pub struct ControlService {
    peer: std::net::IpAddr,
    invites: Invitations,
    _entry: catplay_bonjour::BonjourEntryHandle,
    _server: catplay_tokio::TcpServer<catplay_carplay::ctrl::CarPlayCtrlSession>,
}

impl ControlService {
    /// 等已选车机的控制邀请。邀请只决定连接时机，不替代 HomeKit 验证。
    pub async fn invited(
        iface: &str,
        local: std::net::IpAddr,
        bluetooth_id: &str,
        peer: std::net::IpAddr,
    ) -> std::io::Result<Self> {
        use catplay_carplay::ctrl::CarPlayCtrlBonjourEntry;
        let listener = std::net::TcpListener::bind((local, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let (tx, rx) = mpsc::unbounded();
        let server = catplay_tokio::TcpServer::new_with_listeners(vec![listener], move |addr| {
            if addr.ip() == peer {
                CarPlayCtrlSession::with_invite_sender(tx.clone())
            } else {
                CarPlayCtrlSession::new().0
            }
        })?;
        let bonjour = Bonjour::with_iface(iface, BonjourType::Ipv4)?;
        let entry = bonjour.register::<CarPlayCtrlBonjourEntry>(
            CarPlayCtrlBonjourEntry {
                id: bluetooth_id.to_owned(),
                srcvers: catplay_carplay::common::AIRPLAY_TX_SDK_VERSION.into(),
            },
            "aacourier.local.", "AACourier", port, &[local],
        )?;
        eprintln!("[aacourier] 已发布 CarPlay Control，等待车机邀请");
        let invites = Invitations::accept(rx).await?;
        eprintln!("[aacourier] 已收到车机 CarPlay Control 邀请");
        Ok(Self { peer, invites, _entry: entry, _server: server })
    }

    /// 同一控制监听器只接收已选 IP 的邀请，重复邀请还须匹配首次通告的接收器标识。
    pub async fn next_invite(&mut self) {
        self.invites.next_matching().await;
    }

    /// 接收首次邀请时所选的车机地址。
    pub fn peer(&self) -> std::net::IpAddr {
        self.peer
    }
}

struct Invitations {
    first: CarPlayCtrlInvite,
    rx: mpsc::UnboundedReceiver<CarPlayCtrlInvite>,
}

impl Invitations {
    async fn accept(mut rx: mpsc::UnboundedReceiver<CarPlayCtrlInvite>) -> std::io::Result<Self> {
        rx.sleep().await;
        let first = rx.take().ok_or_else(|| std::io::Error::other("CarPlay Control 已关闭"))?;
        Ok(Self { first, rx })
    }

    async fn next_matching(&mut self) {
        loop {
            self.rx.sleep().await;
            if self.rx.take().as_ref() == Some(&self.first) { return; }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};

    #[tokio::test]
    async fn repeated_control_request_must_match_first_receiver() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (tx, rx) = mpsc::unbounded();
        let _server = catplay_tokio::TcpServer::new_with_listeners(vec![listener], move |_| {
            CarPlayCtrlSession::with_invite_sender(tx.clone())
        }).unwrap();
        let send = |id| tokio::task::spawn_blocking(move || {
            let mut socket = std::net::TcpStream::connect(addr).unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            write!(socket, "GET /ctrl-int/1/connect HTTP/1.1\r\nHost: {addr}\r\nAirPlay-Receiver-Device-ID: {id}\r\n\r\n").unwrap();
            let mut response = [0; 19];
            socket.read_exact(&mut response).unwrap();
            assert_eq!(&response, b"HTTP/1.1 200 OK\r\n\r\n");
        });
        send(963347909223u64).await.unwrap();
        let mut invitations = tokio::time::timeout(Duration::from_secs(2), Invitations::accept(rx)).await.unwrap().unwrap();
        send(963347909224).await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(50), invitations.next_matching()).await.is_err());
        send(963347909223).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), invitations.next_matching()).await.unwrap();
    }
}
