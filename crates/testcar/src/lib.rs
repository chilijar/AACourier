//! # testcar — 假车机
//!
//! TCP 上的最小车机角色驱动，用于 AACourier 的 wire 级闭环验证：
//! DETECT/SYN 握手 → 认证（0xAA00~0xAA05，宽放）→ 识别（0x1D00~0x1D02，
//! 车机能力声明含 RGI 组件与容量）→ 0x5200 订阅（真机实证形态）→
//! 接收信件（0x5202/0x5204/0x5201）逐项语义校验 → 0x5203 停订。
//!
//! 这是"看得见的对端"：courier-demo 与它对接跑通，等于把 1a 的全链字节流在两个进程间
//! 真实地走了一遍。将来对拍真实 mock 车（carplayd 基座）时，本 crate 的校验逻辑复用。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use iap2::link::{Link, RxPump, SYN_PARAMS, parse_msg_id};
use iap2::identify;
use rgi::msg::msg_id as rgi_msg;
use rgi::msg::{pid_lane, pid_lane_sub, pid_man, pid_rg};
use rgi::tlv::{parse_groups, TlvBuf};

/// 单项校验结果。
#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// 整体判定。
#[derive(Debug, Clone)]
pub struct Verdict {
    /// SYN-ACK 收到，链路建立。
    pub link_up: bool,
    /// 识别完成（收到手机的 0x1D02）。
    pub identified: bool,
    /// 无线配对完成（WiFi 凭据已交接）。
    pub wifi_handover: bool,
    /// 收到的控制消息 ID 序列（信件部分）。
    pub message_ids: Vec<u16>,
    pub checks: Vec<Check>,
}

impl Verdict {
    pub fn all_ok(&self) -> bool {
        self.link_up && self.identified && self.checks.iter().all(|c| c.ok)
    }

    pub fn failures(&self) -> Vec<&Check> {
        self.checks.iter().filter(|c| !c.ok).collect()
    }
}

fn check(name: &str, ok: bool, detail: impl Into<String>) -> Check {
    Check { name: name.into(), ok, detail: detail.into() }
}

/// 控制会话字节（与真机一致）。
const SESS: u8 = 1;

/// 驱动假车机跑完整流程并返回判定。
///
/// 脚本：DETECT+SYN →（等 SYN-ACK）→ 被动应答认证（0xAA01/0xAA03）→
/// 被动应答识别（0x1D01）→ 收到 0x1D02 后发 0x5200 订阅（真机实证形态）→
/// 收信（逐包 ACK、逐消息校验）→ 收到 0x5201 后发 0x5203 停订 → 排空退出。
pub fn drive_car(stream: &mut TcpStream, timeout: Duration) -> Verdict {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let deadline = Instant::now() + timeout;
    let mut car = Link::new();
    let mut pump = RxPump::new();

    let mut verdict = Verdict {
        link_up: false,
        identified: false,
        wifi_handover: false,
        message_ids: Vec::new(),
        checks: Vec::new(),
    };
    let mut cert_sent = false;
    let mut sig_sent = false;
    let mut ident_sent = false;
    let mut subscribed_sent = false;
    let mut wifi_sent = false;
    let mut letter_done = false;
    let mut stop_sent = false;
    let mut drain_until: Option<Instant> = None;

    // 1) 链路建立：DETECT 前导 + SYN
    let mut opening = iap2::link::DETECT.to_vec();
    opening.extend_from_slice(&car.build_syn(&SYN_PARAMS));
    let _ = stream.write_all(&opening);

    let mut buf = [0u8; 4096];
    loop {
        if Instant::now() > deadline {
            break;
        }
        // 停订后的排空窗口：吞完对方的 ACK 再退出（未读数据直接弃连会触发 RST 打崩对端）
        if let Some(t) = drain_until {
            if Instant::now() > t && pump.buffered() == 0 {
                break;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => pump.push(&buf[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        while let Some(rx) = pump.next_packet(&mut car) {
            if rx.ctl & iap2::link::CTL_SYN != 0 {
                if rx.is_syn_ack() {
                    verdict.link_up = true;
                }
                continue;
            }
            // 数据帧：逐包 ACK（车机义务）
            let _ = stream.write_all(&car.build_ack());
            let Some(mid) = parse_msg_id(&rx.payload) else { continue };
            let body = rx.payload[6..].to_vec();
            match mid {
                // ---------- 认证（被动应答） ----------
                identify::msg_id::REQUEST_AUTH_CERT if !cert_sent => {
                    let mut b = TlvBuf::new();
                    b.push_raw(0, &[0xAA; 8]); // 假证书（手机侧不验证）
                    let _ = stream.write_all(&car.build_msg(SESS, identify::msg_id::AUTH_CERT, b.as_bytes()));
                    cert_sent = true;
                }
                identify::msg_id::REQUEST_AUTH_CHALLENGE_RESPONSE if !sig_sent => {
                    let mut b = TlvBuf::new();
                    b.push_raw(0, &[0x55; 20]); // 假签名（手机侧不验证）
                    let _ = stream.write_all(&car.build_msg(SESS, identify::msg_id::AUTH_RESPONSE, b.as_bytes()));
                    sig_sent = true;
                }
                identify::msg_id::AUTH_SUCCEEDED => { /* 里程碑，无应答 */ }

                // ---------- 识别（被动应答） ----------
                identify::ident_msg_id::START_IDENTIFICATION if !ident_sent => {
                    let _ = stream.write_all(&car.build_msg(
                        SESS,
                        identify::ident_msg_id::IDENTIFICATION_INFORMATION,
                        &ident_body(),
                    ));
                    ident_sent = true;
                }
                identify::ident_msg_id::IDENTIFICATION_ACCEPTED => {
                    verdict.identified = true;
                    // 识别完成 → 发 0x5200 订阅（真机实证形态：
                    // component=42 + presence 勾选 SourceName/SourceSupportsRG）
                    if !subscribed_sent {
                        const SUBSCRIBE_BODY: [u8; 14] = [
                            0x00, 0x06, 0x00, 0x00, 0x00, 0x2a, 0x00, 0x04, 0x00, 0x01, 0x00,
                            0x04, 0x00, 0x02,
                        ];
                        let _ = stream.write_all(&car.build_msg(
                            SESS,
                            rgi_msg::START_ROUTE_GUIDANCE_UPDATES,
                            &SUBSCRIBE_BODY,
                        ));
                        subscribed_sent = true;
                    }
                }

                // ---------- 无线配对（WiFi 凭据交接） ----------
                iap2::wifi::msg_id::REQUEST_WIFI_CONFIG if !wifi_sent => {
                    let mut w = TlvBuf::new();
                    w.push_utf8(iap2::wifi::pid_wifi::SSID, "BMW-CarPlay-5G");
                    w.push_utf8(iap2::wifi::pid_wifi::PASSPHRASE, "test-pass-123");
                    w.push_u8(iap2::wifi::pid_wifi::SECURITY_TYPE, 2);
                    w.push_u8(iap2::wifi::pid_wifi::CHANNEL, 149);
                    let _ = stream.write_all(&car.build_msg(
                        SESS,
                        iap2::wifi::msg_id::WIFI_CONFIG,
                        w.as_bytes(),
                    ));
                    wifi_sent = true;
                    verdict.wifi_handover = true;
                }

                // ---------- 信件 ----------
                rgi_msg::ROUTE_GUIDANCE_MANEUVER_INFORMATION => {
                    verdict.message_ids.push(mid);
                    if !letter_done {
                        verdict.checks.extend(check_maneuver(&body));
                    }
                }
                rgi_msg::ROUTE_GUIDANCE_LANE_GUIDANCE_INFORMATION => {
                    verdict.message_ids.push(mid);
                    if !letter_done {
                        verdict.checks.extend(check_lanes(&body));
                    }
                }
                rgi_msg::ROUTE_GUIDANCE_UPDATE => {
                    verdict.message_ids.push(mid);
                    if !letter_done {
                        verdict.checks.extend(check_route(&body));
                        letter_done = true;
                    }
                    if !stop_sent {
                        let pkt = car.build_msg(SESS, rgi_msg::STOP_ROUTE_GUIDANCE_UPDATES, &[]);
                        let _ = stream.write_all(&pkt);
                        stop_sent = true;
                        drain_until = Some(Instant::now() + Duration::from_millis(800));
                    }
                }
                _ => {
                    verdict.message_ids.push(mid);
                }
            }
        }
    }
    verdict.checks.push(check(
        "消息顺序 0x5202→0x5204→0x5201",
        verdict.message_ids == vec![0x5202, 0x5204, 0x5201],
        format!("{:04X?}", verdict.message_ids),
    ));
    verdict
}

/// 车机 Identify 声明（0x1D01 体）：字符串身份 + 消息收发表 + RGI 组件与容量。
fn ident_body() -> Vec<u8> {
    use identify::{pid_ident, pid_rg_comp};
    let mut t = TlvBuf::new();
    t.push_utf8(pid_ident::NAME, "TestCar");
    t.push_utf8(pid_ident::MODEL_IDENTIFIER, "MGU-42");
    t.push_utf8(pid_ident::MANUFACTURER, "BMW");
    t.push_utf8(pid_ident::SERIAL_NUMBER, "2026.12.03.001");
    t.push_utf8(pid_ident::FIRMWARE_VERSION, "1.0.0");
    t.push_u16_array(pid_ident::MESSAGES_SENT_BY_ACCESSORY, &[0x5000, 0x5200, 0x5203, 0x5703]);
    t.push_u16_array(
        pid_ident::MESSAGES_RECEIVED_FROM_DEVICE,
        &[0x5001, 0x5201, 0x5202, 0x5204, 0x5702],
    );
    let mut g = TlvBuf::new();
    g.push_u16(pid_rg_comp::IDENTIFIER, 42);
    g.push_utf8(pid_rg_comp::NAME, "RouteGuidance");
    g.push_u16(pid_rg_comp::MAX_CURRENT_ROAD_NAME_LENGTH, 48);
    g.push_u16(pid_rg_comp::MAX_DESTINATION_NAME_LENGTH, 48);
    g.push_u16(pid_rg_comp::MAX_AFTER_MANEUVER_ROAD_NAME_LENGTH, 48);
    g.push_u16(pid_rg_comp::MAX_MANEUVER_DESCRIPTION_LENGTH, 64);
    g.push_u16(pid_rg_comp::MAX_GUIDANCE_MANEUVER_STORAGE_CAPACITY, 32);
    g.push_u16(pid_rg_comp::MAX_LANE_GUIDANCE_DESCRIPTION_LENGTH, 32);
    g.push_u16(pid_rg_comp::MAX_LANE_GUIDANCE_STORAGE_CAPACITY, 6);
    t.push_group(pid_ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT, &g);
    t.into_bytes()
}

// ---------- 信件语义校验（对固定信件的期望值；回放/真数据阶段改参数化） ----------

fn check_route(body: &[u8]) -> Vec<Check> {
    let groups = parse_groups(body).unwrap_or_default();
    let get = |pid: u16| groups.iter().find(|(p, _)| *p == pid).map(|(_, v)| v.to_vec());
    let utf8 = |pid: u16| get(pid).as_deref().and_then(rgi::tlv::utf8_lossy);
    let u8v = |pid: u16| get(pid).map(|v| v[0]);
    let u32v = |pid: u16| {
        get(pid).and_then(|v| (v.len() == 4).then(|| u32::from_be_bytes([v[0], v[1], v[2], v[3]])))
    };
    let arr16 = |pid: u16| {
        get(pid).map(|v| {
            v.chunks(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>()
        })
    };
    vec![
        check("state=1 RouteSet", u8v(pid_rg::STATE) == Some(1), format!("{:?}", u8v(pid_rg::STATE))),
        check(
            "currentRoad=滨江大道",
            utf8(pid_rg::CURRENT_ROAD_NAME).as_deref() == Some("滨江大道"),
            format!("{:?}", utf8(pid_rg::CURRENT_ROAD_NAME)),
        ),
        check(
            "destination=奥体中心",
            utf8(pid_rg::DESTINATION_NAME).as_deref() == Some("奥体中心"),
            format!("{:?}", utf8(pid_rg::DESTINATION_NAME)),
        ),
        check(
            "distToNextManeuver=300",
            u32v(pid_rg::DISTANCE_TO_NEXT_MANEUVER) == Some(300),
            format!("{:?}", u32v(pid_rg::DISTANCE_TO_NEXT_MANEUVER)),
        ),
        check(
            "maneuverList=[0]",
            arr16(pid_rg::MANEUVER_CURRENT_LIST) == Some(vec![0]),
            format!("{:?}", arr16(pid_rg::MANEUVER_CURRENT_LIST)),
        ),
        check(
            "sourceName=AACourier",
            utf8(pid_rg::SOURCE_NAME).as_deref() == Some("AACourier"),
            format!("{:?}", utf8(pid_rg::SOURCE_NAME)),
        ),
        check(
            "sourceSupportsRG=1",
            u8v(pid_rg::SOURCE_SUPPORTS_ROUTE_GUIDANCE) == Some(1),
            format!("{:?}", u8v(pid_rg::SOURCE_SUPPORTS_ROUTE_GUIDANCE)),
        ),
    ]
}

fn check_maneuver(body: &[u8]) -> Vec<Check> {
    let groups = parse_groups(body).unwrap_or_default();
    let get = |pid: u16| groups.iter().find(|(p, _)| *p == pid).map(|(_, v)| v.to_vec());
    let utf8 = |pid: u16| get(pid).as_deref().and_then(rgi::tlv::utf8_lossy);
    let u8v = |pid: u16| get(pid).map(|v| v[0]);
    let u16v = |pid: u16| {
        get(pid).and_then(|v| (v.len() == 2).then(|| u16::from_be_bytes([v[0], v[1]])))
    };
    vec![
        check("index=0", u16v(pid_man::INDEX) == Some(0), format!("{:?}", u16v(pid_man::INDEX))),
        check(
            "type=1 LeftTurn",
            u8v(pid_man::MANEUVER_TYPE) == Some(1),
            format!("{:?}", u8v(pid_man::MANEUVER_TYPE)),
        ),
        check(
            "description 含'左转'",
            utf8(pid_man::DESCRIPTION).map(|d| d.contains("左转")).unwrap_or(false),
            format!("{:?}", utf8(pid_man::DESCRIPTION)),
        ),
        check(
            "afterRoad=滨盛路",
            utf8(pid_man::AFTER_ROAD_NAME).as_deref() == Some("滨盛路"),
            format!("{:?}", utf8(pid_man::AFTER_ROAD_NAME)),
        ),
        check(
            "junctionType=0",
            u8v(pid_man::JUNCTION_TYPE) == Some(0),
            format!("{:?}", u8v(pid_man::JUNCTION_TYPE)),
        ),
    ]
}

fn check_lanes(body: &[u8]) -> Vec<Check> {
    let groups = parse_groups(body).unwrap_or_default();
    let lanes: Vec<&(u16, &[u8])> =
        groups.iter().filter(|(p, _)| *p == pid_lane::LANE_INFORMATION).collect();
    let mut out = vec![check("lane 数=2", lanes.len() == 2, format!("{}", lanes.len()))];
    if lanes.len() == 2 {
        let sub = parse_groups(lanes[1].1).unwrap_or_default();
        let get = |pid: u16| sub.iter().find(|(p, _)| *p == pid).map(|(_, v)| v.to_vec());
        let status = get(pid_lane_sub::STATUS);
        let angles = get(pid_lane_sub::ANGLES);
        let hl = get(pid_lane_sub::HIGHLIGHTED_ANGLE);
        out.push(check(
            "车道2 status=2 Preferred",
            status.as_deref() == Some(&[2]),
            format!("{:?}", status),
        ));
        out.push(check(
            "车道2 angles=[-90]",
            angles.as_deref() == Some(&(-90i16).to_be_bytes()),
            format!("{:?}", angles),
        ));
        out.push(check(
            "车道2 高亮角=-90",
            hl.as_deref() == Some(&(-90i16).to_be_bytes()),
            format!("{:?}", hl),
        ));
    }
    out
}
