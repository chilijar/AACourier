//! labcar-demo：起一个实验室 AirPlay 车机，打印地址，等手机角色连上来完成握手。
//!
//! 用法：`labcar-demo [模式]`——模式 = lenient（默认）| enforce | prepaired |
//! seq（1b 序列隧道：车侧接受信件流，见 Arrived 停订）。与 `courier-air-demo`
//! 配对使用（replay 模式配 seq）。

use std::time::{Duration, Instant};

use airplay::labcar::{LabCar, LabMode};
use catplay_util::AsyncShutdown;

/// stderr 日志器（log 门面 → eprintln——LABLOG=1 启用；默认安静）。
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
    let seq = std::env::args().nth(1).as_deref() == Some("seq");
    let mode = match std::env::args().nth(1).unwrap_or_default().as_str() {
        "enforce" => LabMode::EnforcePairing,
        "prepaired" => LabMode::PrePaired,
        _ => LabMode::Lenient,
    };
    // HomeKit 存储：LABCAR_HOMEKIT=path → 文件（配对记录跨重启保留——
    // 真机/盒子形态必备）；默认 memory（实验室一次性）
    let homekit = match std::env::var("LABCAR_HOMEKIT") {
        Ok(p) => catplay_hap::HomekitStorageFile::file(&p)
            .unwrap_or_else(|e| panic!("labcar: homekit 存储 {p} 打不开: {e}")),
        Err(_) => catplay_hap::HomekitStorageFile::memory(),
    };
    // 独立模拟车机主屏和 HEVC 应答，便于在台架上区分手机端和接收端的问题。
    let identity = airplay::labcar::CarIdentity {
        main_size: std::env::var("LABCAR_MAIN").ok().map(|size| {
            size.split_once(['x', 'X'])
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .filter(|&(w, h)| w > 0 && h > 0)
                .unwrap_or_else(|| panic!("LABCAR_MAIN 应为 <宽>x<高>，收到 {size:?}"))
        }),
        main_view: std::env::var("LABCAR_VIEW").ok().map(|size| {
            size.split_once(['x', 'X'])
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .filter(|&(w, h)| w > 0 && h > 0)
                .unwrap_or_else(|| panic!("LABCAR_VIEW 应为 <宽>x<高>，收到 {size:?}"))
        }),
        hevc: std::env::var("LABCAR_HEVC").as_deref() == Ok("1"),
        ..Default::default()
    };
    // LABCAR_ALT：声明一块第二路屏幕（仪表显示屏）——验证仪表画面转发用。
    // 值为 "1" 时用默认的 800x480，也可以写成 "<宽>x<高>" 指定尺寸
    let alt_display = match std::env::var("LABCAR_ALT").ok().as_deref() {
        None => None,
        Some("1") | Some("") => Some(airplay::labcar::LabAltDisplay::default()),
        Some(size) => {
            let (width, height) = size
                .split_once(['x', 'X'])
                .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                .unwrap_or_else(|| panic!("LABCAR_ALT 应为 1 或 <宽>x<高>，收到 {size:?}"));
            Some(airplay::labcar::LabAltDisplay { width, height, ..Default::default() })
        }
    };
    let mut car = match &alt_display {
        Some(alt) => LabCar::spawn_full_with_alt(
            mode,
            homekit.clone(),
            identity,
            if seq { airplay::tunnel::CarTunnelMode::Sequence } else { airplay::tunnel::CarTunnelMode::Live },
            alt.clone(),
        ),
        None => LabCar::spawn_full(
            mode,
            homekit.clone(),
            identity,
            if seq { airplay::tunnel::CarTunnelMode::Sequence } else { airplay::tunnel::CarTunnelMode::SingleLetter },
        ),
    }
    .unwrap_or_else(|e| panic!("labcar: {e}"));
    println!(
        "[labcar] 模式 {mode:?}（隧道：{}），监听 {}（等 courier-air-demo 连接）{}",
        if seq { "序列" } else { "单封信" },
        car.addr(),
        if alt_display.is_some() { "，已声明仪表显示屏" } else { "" }
    );

    // mDNS 自播（LABCAR_ANNOUNCE=iface[,ip]）：把 labcar 广播成 _airplay._tcp
    // 端点——真机/盒子形态靠发现机制找到接收端（WSL2 NAT 组播出不去，须
    // mirrored 网络或真机环境；失败仅告警不致命）
    if let Ok(spec) = std::env::var("LABCAR_ANNOUNCE") {
        announce(car.addr(), &homekit, &spec);
    }

    let deadline = Instant::now() + Duration::from_secs(60);
    // LABCAR_FOREVER：无 60s 死线（等真机/盒子形态的长会话）
    let forever = std::env::var("LABCAR_FOREVER").is_ok();
    let mut seen_info = false;
    // 完成条件：隧道停订（两种隧道模式都以车机 0x5203 收尾）；仅握手无隧道时
    // 退化为 info_served + 宽限（如 courier-air-demo 未跑隧道的场景）。
    loop {
        let report = car.report();
        let tunnel = car.tunnel_report();
        if !seen_info && report.info_served {
            seen_info = true;
            println!("[labcar] AirPlay 握手完成（等隧道信件交互）");
        }
        if tunnel.unsubscribed {
            break;
        }
        if report.setup_rejected > 0 {
            println!("[labcar] 已拒绝未配对 SETUP ×{}（等配对升级）", report.setup_rejected);
        }
        if !forever && Instant::now() > deadline {
            println!("[labcar] 60s 内未完成，收尾");
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 给事件通道一点时间
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("\n[labcar] ===== 车机侧报告 ===== {:#?}", car.report());
    let tunnel_report = car.tunnel_report();
    if tunnel_report.identified || !tunnel_report.letters.is_empty() {
        println!("\n[labcar] ===== 隧道报告 ===== {tunnel_report:#?}");
    }
    let ok = car.report().info_served && tunnel_report.all_ok();
    car.shutdown().await;
    if ok {
        println!("[labcar] 握手 + 信件校验完成 🎉");
    } else {
        println!("[labcar] 握手未完成或信件校验失败: {:?}", tunnel_report.failures());
        std::process::exit(1);
    }
}

/// mDNS 自播：`spec` = "iface[,ip]"（如 "eth0,192.168.0.5"；ip 缺省用 UDP
/// local_addr 探测）。播成 `_airplay._tcp` 端点（CarPlay 车机特征位），
/// 带 homekit 的 pk/pi（客户端快路径配对用）。失败仅告警。
fn announce(addr: std::net::SocketAddr, homekit: &catplay_hap::HomekitStorageRef, spec: &str) {
    use catplay_bonjour::{Bonjour, BonjourType};

    let (iface, ip_opt) = match spec.split_once(',') {
        Some((i, p)) => (i.trim().to_string(), p.trim().to_string()),
        None => (spec.trim().to_string(), String::new()),
    };
    let ip: std::net::IpAddr = if !ip_opt.is_empty() {
        match ip_opt.parse() {
            Ok(ip) => ip,
            Err(e) => {
                eprintln!("[labcar] LABCAR_ANNOUNCE IP 解析失败（{ip_opt}: {e}）——不播报");
                return;
            }
        }
    } else {
        // UDP connect 探测本机出口 IP（不发包）
        let probe = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|s| s.connect("8.8.8.8:80").map(|_| s))
            .and_then(|s| s.local_addr());
        match probe {
            Ok(a) => a.ip(),
            Err(e) => {
                eprintln!("[labcar] 本机 IP 探测失败（{e}）——不播报");
                return;
            }
        }
    };
    let port = addr.port();

    let bonjour = match Bonjour::with_iface(&iface, BonjourType::Ipv4) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("[labcar] mDNS 后端不可用（iface {iface}: {e}）——不播报（WSL2 NAT 形态常见）");
            return;
        }
    };
    let entry = catplay_carplay::common::AirPlayBonjourEntry {
        srcvers: "540.2".into(),
        pi: Some(homekit.device_id()),
        pk: homekit.public_key_as_hex(),
        protovers: "1.1".into(),
        model: "AACourier-LabCar".into(),
        flags: catplay_carplay::common::AirPlayStatus::empty(),
        features: catplay_carplay::common::AirPlayFeature::SCREEN
            | catplay_carplay::common::AirPlayFeature::AUDIO
            | catplay_carplay::common::AirPlayFeature::AUDIO_PCM
            | catplay_carplay::common::AirPlayFeature::AUDIO_UNENCRYPTED
            | catplay_carplay::common::AirPlayFeature::PAIRING
            | catplay_carplay::common::AirPlayFeature::UNIFIED_BONJOUR
            | catplay_carplay::common::AirPlayFeature::UNIFIED_METADATA
            | catplay_carplay::common::AirPlayFeature::CAR
            | catplay_carplay::common::AirPlayFeature::CARPLAY_CONTROL
            | catplay_carplay::common::AirPlayFeature::HK_PAIRING_AND_ENCRYPT
            | catplay_carplay::common::AirPlayFeature::SYSTEM_PAIRING
            | catplay_carplay::common::AirPlayFeature::SUPPORTS_1588_CLOCK
            | catplay_carplay::common::AirPlayFeature::SUPPORTS_HK_PAIRING_AND_ACCESS_CONTROL,
        deviceid: "AA:CC:0C:AA:CC:01".into(),
        vv: "2".into(),
        pw: "false".into(),
    };
    match bonjour.register::<catplay_carplay::common::AirPlayBonjourEntry>(
        entry,
        "aacourier-labcar.local",
        "AACourier LabCar",
        port,
        &[ip],
    ) {
        Ok(handle) => {
            // 播报生命周期 = Bonjour + handle 双对象（真机实证：任一 Drop
            // 播报即停）。labcar 是常驻 rig——两个都 leak，进程退出即释放
            std::mem::forget(bonjour);
            std::mem::forget(handle);
            println!("[labcar] mDNS 播报中：_airplay._tcp AACourier-LabCar @ {ip}:{port}（iface {iface}）");
        }
        Err(e) => eprintln!("[labcar] mDNS 注册失败: {e}"),
    }
}
