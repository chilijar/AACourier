//! 已绑定的车机蓝牙引导。stdin 是 BlueZ 给的 RFCOMM；配置仅交给父进程私有管道。
//! 复用 CourierSession 的宽放认证，识别结果只用于角色隔离，不作为 HomeKit 身份证明。
use iap2::link::DETECT;
use iap2::wifi::{msg_id, WifiConfig};
use iap2::{CourierSession, Event};
use std::io::{self, Read, Write};

fn identify(mut rx: impl Read, mut tx: impl Write) -> io::Result<WifiConfig> {
    let mut session = CourierSession::new();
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
        for event in session.feed(&buf[..n]) {
            match event {
                Event::Out(bytes) => tx.write_all(&bytes)?,
                Event::LinkEstablished => {
                    linked = true;
                    authenticated = false;
                    wireless = false;
                }
                Event::Authenticated if linked => authenticated = true,
                Event::Identified(info) if authenticated => {
                    wireless = info.sendmsgs.contains(&msg_id::WIFI_CONFIG)
                        && info.recvmsgs.contains(&msg_id::REQUEST_WIFI_CONFIG);
                }
                Event::WifiConfigReceived(cfg) if wireless && !cfg.ssid.is_empty() => {
                    tx.flush()?;
                    return Ok(cfg);
                }
                Event::Cancelled | Event::WifiConfigReceived(_) => {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                _ => {}
            }
        }
        tx.flush()?;
    }
}

fn main() -> io::Result<()> {
    // 结果走 stdout 私有管道；蓝牙在双向 fd 0 上读写。
    use std::os::fd::AsFd;
    let bt = io::stdin().as_fd().try_clone_to_owned()?;
    let tx = std::fs::File::from(bt);
    let cfg = identify(io::stdin().lock(), tx)?;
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
    socket.write_all(key.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use iap2::identify::{ident_msg_id, msg_id as auth};
    use iap2::link::{Link, SYN_PARAMS};
    use rgi::tlv::TlvBuf;

    #[test]
    fn only_wireless_identification_followed_by_wifi_is_accepted() {
        let mut car = Link::new();
        let mut frames = car.build_syn(&SYN_PARAMS);
        frames.extend(car.build_msg(1, auth::AUTH_CERT, &[0, 5, 0, 0, 1]));
        frames.extend(car.build_msg(1, auth::AUTH_RESPONSE, &[0, 5, 0, 0, 2]));
        let mut ident = TlvBuf::new();
        ident.push_u16_array(6, &[0x5703]);
        ident.push_u16_array(7, &[0x5702]);
        let mut wifi = TlvBuf::new();
        wifi.push_utf8(1, "lab");
        let response = car.build_msg(1, 0x5703, wifi.as_bytes());
        assert!(identify(&response[..], io::sink()).is_err());
        assert!(identify(
            [frames.as_slice(), &response].concat().as_slice(),
            io::sink()
        )
        .is_err());
        frames.extend(car.build_msg(
            1,
            ident_msg_id::IDENTIFICATION_INFORMATION,
            ident.as_bytes(),
        ));
        frames.extend(response);
        let mut out = Vec::new();
        assert_eq!(identify(&frames[..], &mut out).unwrap().ssid, "lab");
        assert!(out.windows(6).any(|w| w == [0x40, 0x40, 0, 6, 0x57, 2]));
    }
}
