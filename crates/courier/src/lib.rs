//! # courier — Courier 客户端
//!
//! 当前形态：TCP 实验室模式下的固定信件 demo（连 testcar）。后续生长路径：
//! 传输抽象（TCP → USB → BLE+WiFi 无线隧道）→ Identify 应答 → 真车。

use std::io::{Read, Write};
use std::time::{Duration, Instant};

use iap2::session::{CourierSession, Event};
use rgi::letter::fixed_letter;

/// 运行结果摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSummary {
    pub link_established: bool,
    pub authenticated: bool,
    /// 车机 Identify 声明已收到并解析（含 RGI 能力判定）。
    pub identified: bool,
    /// 车机是否声明 RGI 能力。
    pub rgi_supported: bool,
    /// 无线配对：车机交出的 WiFi 配置（无线能力车机才有）。
    pub wifi_config: Option<iap2::wifi::WifiConfig>,
    pub subscribed: bool,
    pub letter_sent: usize,
    pub unsubscribed: bool,
}

/// 在已连接的流上跑一轮固定信件交互（连 testcar 用）。
///
/// 契约：调用方自行设置读超时（`set_read_timeout`），本函数按 deadline 处理
/// WouldBlock/TimedOut。
pub fn run_fixed_letter<S: Read + Write>(
    stream: &mut S,
    timeout: Duration,
) -> std::io::Result<RunSummary> {
    let deadline = Instant::now() + timeout;
    let mut sess = CourierSession::new();
    let mut summary = RunSummary {
        link_established: false,
        authenticated: false,
        identified: false,
        rgi_supported: false,
        wifi_config: None,
        subscribed: false,
        letter_sent: 0,
        unsubscribed: false,
    };
    let mut letter_sent = false;
    let mut buf = [0u8; 4096];

    loop {
        if Instant::now() > deadline {
            break;
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                for ev in sess.feed(&buf[..n]) {
                    match ev {
                        Event::Out(bytes) => stream.write_all(&bytes)?,
                        Event::LinkEstablished => {
                            summary.link_established = true;
                            println!("[courier] 链路建立（SYN-ACK 已回，认证已发起）");
                        }
                        Event::Authenticated => {
                            summary.authenticated = true;
                            println!("[courier] 认证完成（宽放：未验证车机签名），识别已发起");
                        }
                        Event::Identified(info) => {
                            summary.identified = true;
                            summary.rgi_supported = info.rgi_supported();
                            println!(
                                "[courier] 车机识别完成：{} {:?}（RGI 能力：{}，机动容量 {:?}，车道窗口 {:?}）",
                                info.manufacturer.as_deref().unwrap_or("?"),
                                info.model.as_deref(),
                                if info.rgi_supported() { "✓" } else { "✗" },
                                info.rgi_component
                                    .as_ref()
                                    .and_then(|c| c.max_guidance_maneuver_storage_capacity),
                                info.rgi_component
                                    .as_ref()
                                    .and_then(|c| c.max_lane_guidance_storage_capacity),
                            );
                        }
                        Event::WifiConfigReceived(cfg) => {
                            summary.wifi_config = Some(cfg.clone());
                            println!(
                                "[courier] 无线配对：车机交出 WiFi（{}，安全 {:?}，信道 {:?}）",
                                cfg.ssid, cfg.security, cfg.channel
                            );
                        }
                        Event::Subscribed(s) => {
                            summary.subscribed = true;
                            println!(
                                "[courier] 车机订阅（component={} 勾选 source_name={} source_supports_rg={}）",
                                s.component_id, s.wants_source_name, s.wants_source_supports_rg
                            );
                            if !letter_sent {
                                let packets = sess.pack_letter(&fixed_letter());
                                for p in &packets {
                                    stream.write_all(p)?;
                                }
                                letter_sent = true;
                                summary.letter_sent = packets.len();
                                println!("[courier] 固定信件已发（{} 个链路包）", packets.len());
                            }
                        }
                        Event::Unsubscribed => {
                            summary.unsubscribed = true;
                            println!("[courier] 车机停订");
                        }
                        Event::Cancelled => {
                            println!("[courier] 车机取消识别（0x1D05）");
                        }
                        Event::Received { id, .. } => {
                            println!("[courier] 其他消息 0x{id:04X}");
                        }
                    }
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => return Err(e),
        }
        if summary.unsubscribed && letter_sent {
            break;
        }
    }
    Ok(summary)
}
