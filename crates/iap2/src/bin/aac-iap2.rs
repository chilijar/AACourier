//! 已绑定的车机蓝牙引导。stdin 是 BlueZ 给的 RFCOMM；配置仅交给父进程私有管道。
//! 复用 CourierSession 的宽放认证，识别结果只用于角色隔离，不作为 HomeKit 身份证明。
use iap2::link::DETECT;
use iap2::wifi::{msg_id, WifiConfig};
use iap2::{CourierSession, Event};
use std::io::{self, Read, Write};

#[cfg(test)]
fn identify(mut rx: impl Read, mut tx: impl Write, identify_first: bool) -> io::Result<WifiConfig> {
    let mut session = CourierSession::wireless_bootstrap(identify_first);
    receive_wifi(&mut rx, &mut tx, &mut session, &mut None)
}

fn receive_wifi(
    mut rx: impl Read,
    mut tx: impl Write,
    session: &mut CourierSession,
    subscription: &mut Option<iap2::msg::StartRouteGuidance>,
) -> io::Result<WifiConfig> {
    let mut linked = false;
    let mut authenticated = false;
    let mut wireless = false;
    let mut buf = [0; 4096];
    tx.write_all(&DETECT)?;
    tx.flush()?;
    loop {
        let n = rx.read(&mut buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut wifi = None;
        for event in session.feed(&buf[..n]) {
            match event {
                Event::Out(bytes) => tx.write_all(&bytes)?,
                Event::LinkEstablished => {
                    linked = true;
                    *subscription = None;
                    wifi = None;
                    authenticated = false;
                    wireless = false;
                }
                Event::Authenticated if linked => authenticated = true,
                Event::Identified(info) if linked => {
                    wireless = info.sendmsgs.contains(&msg_id::WIFI_CONFIG)
                        && info.recvmsgs.contains(&msg_id::REQUEST_WIFI_CONFIG);
                }
                Event::WifiConfigReceived(cfg) if authenticated && wireless && !cfg.ssid.is_empty() => {
                    wifi = Some(cfg);
                }
                Event::Subscribed(request) => *subscription = Some(request),
                Event::Unsubscribed => *subscription = None,
                Event::Cancelled | Event::WifiConfigReceived(_) => {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                _ => {}
            }
        }
        tx.flush()?;
        if let Some(cfg) = wifi { return Ok(cfg); }
    }
}

fn start_endpoint(body: &[u8]) -> Option<std::net::SocketAddrV4> {
    use rgi::tlv::{parse_groups, utf8_lossy};
    let fields = parse_groups(body).ok()?;
    let port = fields.iter().find(|(id, _)| *id == 2)?.1;
    let port = u16::try_from(u32::from_be_bytes(port.try_into().ok()?)).ok()?;
    let network = fields.iter().find(|(id, _)| *id == 1)?.1;
    let ip = parse_groups(network).ok()?.into_iter().filter(|(id, _)| *id == 3)
        .filter_map(|(_, value)| utf8_lossy(value)?.parse::<std::net::Ipv4Addr>().ok())
        .find(|ip| !ip.is_unspecified() && !ip.is_loopback() && !ip.is_multicast() && !ip.is_broadcast())?;
    (port != 0).then(|| std::net::SocketAddrV4::new(ip, port))
}

fn main() -> io::Result<()> {
    // 结果走 stdout 私有管道；蓝牙在双向 fd 0 上读写。
    use std::os::fd::AsFd;
    let bt = io::stdin().as_fd().try_clone_to_owned()?;
    let mut tx = std::fs::File::from(bt);
    let mut rx = io::stdin().lock();
    let mode = std::env::args().nth(1);
    let start_session = mode.as_deref() == Some("--start-session");
    let auth_v3 = start_session || mode.as_deref() == Some("--identify-first");
    let auth_first = start_session && std::env::var("AAC_IAP2_AUTH_FIRST").as_deref() == Ok("1");
    let mut session = CourierSession::wireless_bootstrap_with_order(auth_v3 && !auth_first, auth_v3);
    if let Ok(uuid) = std::env::var("AAC_IAP2_DEVICE_UUID") {
        session.set_device_uuid(uuid);
    }
    let mut subscription = None;
    let cfg = receive_wifi(&mut rx, &mut tx, &mut session, &mut subscription)?;
    let mut socket = io::stdout().lock();
    let security = match cfg.security {
        Some(iap2::wifi::WifiSecurity::Wpa2Wpa3Transition) => 2,
        _ => return Err(io::ErrorKind::Unsupported.into()),
    };
    let key = cfg.passphrase.ok_or(io::ErrorKind::InvalidData)?;
    if cfg.ssid.len() > 32 || !(8..=63).contains(&key.len()) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    socket.write_all(&[security, cfg.ssid.len() as u8, key.len() as u8])?;
    socket.write_all(cfg.ssid.as_bytes())?;
    socket.write_all(key.as_bytes())?;
    socket.flush()?;
    if !start_session {
        return Ok(());
    }

    tx.write_all(&session.wireless_carplay_available())?;
    tx.flush()?;
    eprintln!("[iap2] 已通告 0x4300，等待车机端点");
    let mut buf = [0; 4096];
    let mut announced = false;
    // 台架对照：只在主动指定时，在车机订阅的 RFCOMM 上回一封固定信件。
    let probe = std::env::var("AAC_RGI_RFCOMM_PROBE").as_deref() == Ok("1");
    let mut sent_probe = false;
    loop {
        let n = rx.read(&mut buf)?;
        if n == 0 { return Ok(()); }
        for event in session.feed(&buf[..n]) {
            match event {
                Event::Out(bytes) => tx.write_all(&bytes)?,
                Event::Received { id: 0x4301, body } if !announced => {
                    let endpoint = start_endpoint(&body).ok_or(io::ErrorKind::InvalidData)?;
                    socket.write_all(&endpoint.ip().octets())?;
                    socket.write_all(&endpoint.port().to_be_bytes())?;
                    socket.flush()?;
                    announced = true;
                }
                Event::Subscribed(request) => subscription = Some(request),
                Event::Unsubscribed | Event::LinkEstablished => subscription = None,
                Event::Cancelled => return Ok(()),
                _ => {}
            }
        }
        if let Some(letter) = subscription.as_ref().filter(|_| probe && announced && !sent_probe)
            .and_then(|request| probe_letter(&session, request))
        {
            for frame in session.pack_letter(&letter) { tx.write_all(&frame)?; }
            sent_probe = true;
            eprintln!("[rgi] RFCOMM 台架信件已发送");
        }
        tx.flush()?;
    }
}

fn probe_letter(session: &CourierSession, request: &iap2::msg::StartRouteGuidance) -> Option<rgi::Letter> {
    use rgi::msg_id::{ROUTE_GUIDANCE_MANEUVER_INFORMATION, ROUTE_GUIDANCE_UPDATE};
    let info = session.ident_info()?;
    let component = info.rgi_component.as_ref()?;
    if !session.subscribed() || !info.rgi_supported()
        || component.identifier != request.component_id
        || ![ROUTE_GUIDANCE_UPDATE, ROUTE_GUIDANCE_MANEUVER_INFORMATION].iter().all(|id| info.recvmsgs.contains(id))
    {
        return None;
    }
    let mut letter = rgi::fixed_letter();
    // 本次只验证路线与转向，不声明车道。
    letter.lanes.clear();
    letter.route.lane_guidance_current_index = None;
    letter.route.lane_guidance_total_count = None;
    letter.route.present_lane_guidance = Some(false);
    letter.route.component_id = request.component_id;
    for maneuver in &mut letter.maneuvers { maneuver.component_id = request.component_id; }
    if !request.wants_source_name { letter.route.source_name = None; }
    Some(rgi::enforce_letter(letter, &rgi::IdentifyCaps {
        recvmsgs: info.recvmsgs.clone(),
        max_current_road_name: component.max_current_road_name_length.map(usize::from),
        max_destination_name: component.max_destination_name_length.map(usize::from),
        max_after_maneuver_road_name: component.max_after_maneuver_road_name_length.map(usize::from),
        max_maneuver_description: component.max_maneuver_description_length.map(usize::from),
        maneuver_slots: component.max_guidance_maneuver_storage_capacity,
        ..Default::default()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iap2::identify::{ident_msg_id, msg_id as auth};
    use iap2::link::Link;
    use rgi::tlv::TlvBuf;

    #[test]
    fn start_session_reads_nested_ipv4_and_u32_port() {
        let mut network = TlvBuf::new();
        network.push_utf8(3, "fe80::1");
        network.push_utf8(3, "192.168.0.11");
        let mut body = TlvBuf::new();
        body.push_group(1, &network);
        body.push_u32(2, 7100);
        assert_eq!(start_endpoint(body.as_bytes()), Some("192.168.0.11:7100".parse().unwrap()));
        assert!(start_endpoint(&body.as_bytes()[..body.as_bytes().len() - 1]).is_none());
    }

    #[test]
    fn rgi_probe_requires_subscription_on_the_same_component() {
        use iap2::identify::{pid_ident, pid_rg_comp};
        use iap2::msg::pid_start;
        let mut session = CourierSession::with_sess(10);
        let mut car = Link::new();
        let mut component = TlvBuf::new();
        component.push_u16(pid_rg_comp::IDENTIFIER, 42);
        component.push_u16(pid_rg_comp::MAX_GUIDANCE_MANEUVER_STORAGE_CAPACITY, 2);
        let mut ident = TlvBuf::new();
        ident.push_u16_array(pid_ident::MESSAGES_SENT_BY_ACCESSORY, &[0x5200, 0x5203]);
        ident.push_u16_array(pid_ident::MESSAGES_RECEIVED_FROM_DEVICE, &[0x5201, 0x5202]);
        ident.push_group(pid_ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT, &component);
        session.feed(&car.build_msg(10, 0x1d01, ident.as_bytes()));
        let mut body = TlvBuf::new();
        body.push_u16(pid_start::COMPONENT_ID, 42);
        let request = iap2::msg::parse_start_body(body.as_bytes());
        assert!(probe_letter(&session, &request).is_none());
        session.feed(&car.build_msg(10, 0x5200, body.as_bytes()));
        let letter = probe_letter(&session, &request).unwrap();
        let messages = letter.encode();
        assert_eq!(messages.iter().map(|m| m.msg_id).collect::<Vec<_>>(), [0x5202, 0x5201]);
        assert!(messages.iter().all(|m| m.payload.starts_with(&[0, 6, 0, 0, 0, 42])));
        let frames = session.pack_letter(&letter);
        let frame = car.parse(&frames[0]).unwrap();
        assert_eq!(frame.sess, 10);
        assert_eq!(iap2::link::parse_msg_id(&frame.payload), Some(0x5202));
        let mut other = request.clone();
        other.component_id = 99;
        assert!(probe_letter(&session, &other).is_none());
        session.feed(&car.build_msg(10, 0x5203, &[]));
        assert!(probe_letter(&session, &request).is_none());
    }

    #[test]
    fn only_wireless_identification_followed_by_wifi_is_accepted() {
        let mut car = Link::new();
        // DiPlay 实抓 SYN：控制会话 0x0a，另有两个数据会话。
        let mut frames = vec![0xff, 0x5a, 0, 0x1d, 0x80, 0x63, 0, 0, 0xa7, 1, 4, 0xff,
                              0xff, 0x0f, 0xa0, 1, 0xf4, 4, 3, 0x0a, 0, 2, 0x0b, 2, 1,
                              0x0c, 1, 2, 0x29];
        car.my_seq = 0x64;
        frames.extend(car.build_ack());
        frames.extend(car.build_msg(0x0a, auth::AUTH_CERT, &[0, 5, 0, 0, 1]));
        frames.extend(car.build_msg(0x0a, auth::AUTH_RESPONSE, &[0, 5, 0, 0, 2]));
        let mut ident = TlvBuf::new();
        ident.push_u16_array(6, &[0x5703]);
        ident.push_u16_array(7, &[0x5702]);
        let mut wifi = TlvBuf::new();
        wifi.push_utf8(1, "lab");
        let response = car.build_msg(0x0a, 0x5703, wifi.as_bytes());
        assert!(identify(&response[..], io::sink(), false).is_err());
        assert!(identify(
            [frames.as_slice(), &response].concat().as_slice(),
            io::sink(),
            false
        )
        .is_err());
        frames.extend(car.build_msg(
            0x0a,
            ident_msg_id::IDENTIFICATION_INFORMATION,
            ident.as_bytes(),
        ));
        frames.extend(response);
        // A reply and subscription can be delivered by the same RFCOMM read.
        let mut subscribe = TlvBuf::new();
        subscribe.push_u16(iap2::msg::pid_start::COMPONENT_ID, 42);
        frames.extend(car.build_msg(0x0a, 0x5200, subscribe.as_bytes()));
        let mut out = Vec::new();
        let mut session = CourierSession::wireless_bootstrap(false);
        let mut subscription = None;
        assert_eq!(receive_wifi(&frames[..], &mut out, &mut session, &mut subscription).unwrap().ssid, "lab");
        assert_eq!(subscription.unwrap().component_id, 42);
        let mut phone = Link::new();
        let syn_ack = phone.parse(&out[6..]).expect("SYN-ACK");
        assert!(syn_ack.is_syn_ack());
        assert_eq!(&syn_ack.payload[10..], &[0x0a, 0, 2]);
        let first_message = phone.parse(&out[6 + 9 + syn_ack.payload.len() + 1..]).unwrap();
        assert_eq!(first_message.sess, 0x0a);
        assert_eq!(iap2::link::parse_msg_id(&first_message.payload), Some(auth::REQUEST_AUTH_CERT));
        assert!(out.windows(6).any(|w| w == [0x40, 0x40, 0, 6, 0x57, 2]));

        let mut car = Link::new();
        car.my_seq = 0x64;
        let mut inbound = frames[..0x1d + 9].to_vec(); // 实抓 SYN + 裸 ACK
        inbound.extend(car.build_msg(0x0a, ident_msg_id::IDENTIFICATION_INFORMATION, ident.as_bytes()));
        inbound.extend(car.build_msg(0x0a, auth::AUTH_CERT, &[0, 5, 0, 0, 1]));
        let credentials = car.build_msg(0x0a, 0x5703, wifi.as_bytes());
        assert!(identify([inbound.as_slice(), &credentials].concat().as_slice(), io::sink(), true).is_err());
        inbound.extend(car.build_msg(0x0a, auth::AUTH_RESPONSE, &[0, 5, 0, 0, 2]));
        inbound.extend(credentials);
        let mut out = Vec::new();
        assert_eq!(identify(&inbound[..], &mut out, true).unwrap().ssid, "lab");
        let messages: Vec<_> = out.windows(6).filter(|w| w.starts_with(&[0x40, 0x40]))
            .map(|w| u16::from_be_bytes([w[4], w[5]])).collect();
        assert_eq!(messages, [0x1d00, 0x1d02, 0xaa00, 0xaa02, 0xaa05, 0x5702]);
        // CSM 头 6 B + 挑战参数头 4 B + MFi v3 摘要 32 B。
        assert!(out.windows(10).any(|w| w == [0x40, 0x40, 0, 42, 0xaa, 2, 0, 36, 0, 0]));
    }
}
