//! # refcar — 参考车机
//!
//! 以 **carplayd 参照实现**（vendor/，公有领域、真 iPhone 设备级验证）驱动的 TCP 车机角色：
//! 链路成帧用他们的 `link::Link`，识别流程用他们的 `state::on_message` 状态机，
//! Identify 声明用他们的 `message::build_ident_info`，订阅体用他们的
//! `subscribe::build_start_route_guidance_updates`（真机实证字节），
//! **信件解析用他们的 `tlv::parse_route_guidance / parse_route_guidance_maneuver`**。
//!
//! 对拍意义：他们的解析器与真 iPhone 共享同一协议理解。refcar 接受并正确解析
//! courier 的信件 ⇒ 我们的实现与设备级验证的参照兼容。认证以假证书/假签名宽放
//! （他们的 MFi oracle 是真 CCPA 硬件，本对拍不需要）。

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use carplay_iap2_core::link::{Link, DETECT, SYN_PARAMS, parse_msg_id};
use carplay_iap2_core::message::{TransportComponent, build_ident_info, group_one};
use carplay_iap2_core::spec;
use carplay_iap2_core::state::{self, Action, State};
use carplay_metadata::subscribe::build_start_route_guidance_updates;
use carplay_metadata::tlv::{parse_route_guidance, parse_route_guidance_maneuver};
use carplay_metadata::{ManeuverType, RouteGuidanceState};

/// 控制会话字节（真机用法）。
const SESS: u8 = 1;

/// 单项校验。
#[derive(Debug, Clone)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

/// 判定结果。
#[derive(Debug, Clone)]
pub struct Verdict {
    pub link_up: bool,
    pub identified: bool,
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

/// 驱动参考车机：DETECT/SYN → 参照状态机走认证/识别 → 订阅（参照字节）→
/// 用**参照解析器**校验信件 → 停订 → 排空退出。
pub fn drive_refcar(stream: &mut TcpStream, timeout: Duration) -> Verdict {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
    let deadline = Instant::now() + timeout;
    let mut car = Link::new();
    let mut rxBuf: Vec<u8> = Vec::new();

    let mut verdict = Verdict { link_up: false, identified: false, message_ids: Vec::new(), checks: Vec::new() };
    let mut st = State::Init;
    let mut subscribed_sent = false;
    let mut letter_done = false;
    let mut stop_sent = false;
    let mut drain_until: Option<Instant> = None;

    // 1) 链路建立：DETECT 前导 + SYN（参照实现的字节，含真机抓包向量）
    let mut opening = DETECT.to_vec();
    opening.extend_from_slice(&car.build_syn(&SYN_PARAMS));
    let _ = stream.write_all(&opening);

    let mut buf = [0u8; 4096];
    loop {
        if Instant::now() > deadline {
            break;
        }
        if let Some(t) = drain_until {
            if Instant::now() > t {
                break;
            }
        }
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => rxBuf.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
        // 逐包走（参照 link 的 packet_len）
        while let Some(len) = carplay_iap2_core::link::packet_len(&rxBuf) {
            let pkt: Vec<u8> = rxBuf.drain(..len).collect();
            let Some(rx) = car.parse(&pkt) else { continue };
            if rx.ctl & carplay_iap2_core::link::CTL_SYN != 0 {
                if rx.is_syn_ack() {
                    verdict.link_up = true;
                }
                continue;
            }
            // 数据帧：逐包 ACK（参照义务）
            let _ = stream.write_all(&car.build_ack());
            let Some(mid) = parse_msg_id(&rx.payload) else { continue };
            let (next, action) = state::on_message(st, mid, &rx.payload);
            st = next;
            execute_action(&mut car, stream, &action);
            match mid {
                spec::MSG_IDENTIFICATION_ACCEPTED => {
                    verdict.identified = true;
                    if !subscribed_sent {
                        let body = build_start_route_guidance_updates();
                        let _ = stream.write_all(
                            &car.build_msg(SESS, spec::MSG_START_ROUTE_GUIDANCE_UPDATES, &body),
                        );
                        subscribed_sent = true;
                    }
                }
                spec::MSG_ROUTE_GUIDANCE_UPDATE
                | spec::MSG_ROUTE_GUIDANCE_MANEUVER_INFORMATION => {
                    verdict.message_ids.push(mid);
                    if !letter_done {
                        // ⚠ 参照 parse 保留载荷尾校验字节：body 取 [6..len-1]
                        let body = &rx.payload[6..rx.payload.len() - 1];
                        if mid == spec::MSG_ROUTE_GUIDANCE_UPDATE {
                            verdict.checks.extend(check_route_ref(body));
                            letter_done = true;
                        } else {
                            verdict.checks.extend(check_maneuver_ref(body));
                        }
                    }
                    if letter_done && !stop_sent {
                        let _ = stream.write_all(
                            &car.build_msg(SESS, spec::MSG_STOP_ROUTE_GUIDANCE_UPDATES, &[]),
                        );
                        stop_sent = true;
                        drain_until = Some(Instant::now() + Duration::from_millis(800));
                    }
                }
                _ => {}
            }
        }
    }
    verdict.checks.push(check(
        "消息顺序 0x5202→0x5201（参照流）",
        verdict.message_ids == vec![spec::MSG_ROUTE_GUIDANCE_MANEUVER_INFORMATION, spec::MSG_ROUTE_GUIDANCE_UPDATE],
        format!("{:04X?}", verdict.message_ids),
    ));
    verdict
}

/// 执行参照状态机的 Action（假 MFi：证书/签名用占位字节，宽放对拍不需要真 CCPA）。
fn execute_action(car: &mut Link, stream: &mut TcpStream, action: &Action) {
    match action {
        Action::SendCert => {
            let body = group_one(0, &[0x42; 8]); // 假证书
            let _ = stream.write_all(&car.build_msg(SESS, spec::MSG_AUTHENTICATION_CERTIFICATE, &body));
        }
        Action::SignChallenge(_) => {
            let body = group_one(0, &[0x37; 20]); // 假签名
            let _ = stream.write_all(&car.build_msg(SESS, spec::MSG_AUTHENTICATION_RESPONSE, &body));
        }
        Action::SendIdentify => {
            let body = build_ident_info("RefCar", TransportComponent::Usb { cp_iface: 1 }, false);
            let _ = stream.write_all(
                &car.build_msg(SESS, spec::MSG_IDENTIFICATION_INFORMATION, &body),
            );
        }
        Action::RetryIdentify(excluded) => {
            let body = carplay_iap2_core::message::build_ident_info_excluding(
                "RefCar",
                TransportComponent::Usb { cp_iface: 1 },
                false,
                excluded,
            );
            let _ = stream.write_all(
                &car.build_msg(SESS, spec::MSG_IDENTIFICATION_INFORMATION, &body),
            );
        }
        Action::Note(_) | Action::Ignore => {}
        Action::Abort => {}
        // NowPlaying/RouteGuidance/Maneuver 动作属于订阅后数据面，握手阶段不触发
        Action::NowPlaying(_) | Action::RouteGuidance(_) | Action::Maneuver(_) => {}
    }
}

/// 用**参照解析器**校验 0x5201。
fn check_route_ref(body: &[u8]) -> Vec<Check> {
    let rg = parse_route_guidance(body);
    vec![
        check(
            "参照解析 route_state=RouteSet",
            rg.route_state == Some(RouteGuidanceState::RouteSet),
            format!("{:?}", rg.route_state),
        ),
        check(
            "参照解析 current_road=滨江大道",
            rg.current_road.as_deref() == Some("滨江大道"),
            format!("{:?}", rg.current_road),
        ),
        check(
            "参照解析 destination=奥体中心",
            rg.destination.as_deref() == Some("奥体中心"),
            format!("{:?}", rg.destination),
        ),
        check(
            "参照解析 distance_remaining_m=12000",
            rg.distance_remaining_m == Some(12_000),
            format!("{:?}", rg.distance_remaining_m),
        ),
        check(
            "参照解析 nav_app=AACourier",
            rg.nav_app.as_deref() == Some("AACourier"),
            format!("{:?}", rg.nav_app),
        ),
    ]
}

/// 用**参照解析器**校验 0x5202。
fn check_maneuver_ref(body: &[u8]) -> Vec<Check> {
    let m = parse_route_guidance_maneuver(body);
    vec![
        check(
            "参照解析 maneuver_type=LeftTurn",
            m.maneuver_type == Some(ManeuverType::LeftTurn),
            format!("{:?}", m.maneuver_type),
        ),
        check(
            "参照解析 index=0",
            m.index == Some(0),
            format!("{:?}", m.index),
        ),
        check(
            "参照解析 instruction 含'左转'",
            m.instruction.as_deref().map(|s| s.contains("左转")).unwrap_or(false),
            format!("{:?}", m.instruction),
        ),
        check(
            "参照解析 road=滨盛路",
            m.road.as_deref() == Some("滨盛路"),
            format!("{:?}", m.road),
        ),
        check(
            "参照解析 distance_m=300",
            m.distance_m == Some(300),
            format!("{:?}", m.distance_m),
        ),
    ]
}
