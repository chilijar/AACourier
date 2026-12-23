//! 无感建链集成测试：假手机（AA 手机侧）× 假 adb × 真实 `LinkSupervisor` +
//! `AaHostSession`。零模拟器依赖——覆盖模拟器上只能人工验证的几条路径：
//! 自动拉起、握手失败回收、断开后重连、停滞看门狗、监听形态、大消息分片重组、
//! 四流接收与反向输入。

mod support;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use aahost::audio_pipeline::AudioEvent;
use aahost::input::InputEvent;
use aahost::link::{LinkStrategy, LinkSupervisor};
use aahost::session::SessionEnd;
use aahost::video_pipeline::VideoEvent;
use aahost::AaHostSession;
use prost::Message as _;

use support::mock_adb::MockAdb;
use support::mock_phone::MockPhone;
use support::free_port;

/// 握手 / 等待连入的时限。
const IO: Duration = Duration::from_secs(10);
/// 一轮会话的观察窗口（够手机发完 fixture 流并应答几次 ping）。
const RUN: Duration = Duration::from_secs(4);

/// adb 受管形态的 supervisor（本地端口 = 空闲端口）。
fn adb_supervisor(adb: MockAdb) -> (LinkSupervisor<MockAdb>, u16) {
    let local = free_port();
    let strategy = LinkStrategy::Adb { serial: None, local_port: local, bringup: true };
    (LinkSupervisor::with_adb(strategy, adb), local)
}

/// 会话的三路出口（视频 / 音频 / 信件）。
struct Taps {
    video: std::sync::mpsc::Receiver<VideoEvent>,
    audio: std::sync::mpsc::Receiver<AudioEvent>,
    letters: std::sync::mpsc::Receiver<rgi::Letter>,
}

fn tap(session: &mut AaHostSession) -> Taps {
    let (vt, vr) = std::sync::mpsc::channel();
    let (at, ar) = std::sync::mpsc::channel();
    let (lt, lr) = std::sync::mpsc::channel();
    session.set_video_sink(vt);
    session.set_audio_sink(at);
    session.set_letter_sink(lt);
    session.set_verbose(false);
    // 常驻运行形态：车机主动保活 + 看门狗
    session.set_ping_interval(Some(Duration::from_secs(1)));
    Taps { video: vr, audio: ar, letters: lr }
}

impl Taps {
    fn drain(&self) -> (Vec<VideoEvent>, Vec<AudioEvent>, Vec<rgi::Letter>) {
        (
            self.video.try_iter().collect(),
            self.audio.try_iter().collect(),
            self.letters.try_iter().collect(),
        )
    }
}

fn force_stops(calls: &[String]) -> usize {
    calls.iter().filter(|c| c.starts_with("am force-stop")).count()
}

/// 等假手机走完九通道 + Config（媒体流已开始）。
fn wait_streaming(phone: &MockPhone) {
    assert!(
        phone.wait_for(IO, |o| o.channels_opened.len() == 9 && o.configs == 1),
        "手机未进入媒体流阶段：{:?}",
        phone.obs()
    );
}

/// 完整流程：server 不在听 → 自动拉起 → 端口转发 → 握手 → 九通道 →
/// 视频 / 音频 / 导航三路数据到达，手机侧收到 ACK 与 ping 应答；SDR 是
/// 我方构造（默认形态）。
#[test]
fn adb_bringup_forwards_then_full_handshake_and_streams() {
    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let calls = adb.calls.clone();
    let listening = adb.listening.clone();
    let (mut sup, local) = adb_supervisor(adb);
    assert!(!listening.load(Ordering::Relaxed), "初始：head unit server 未运行");

    let mut session = sup.acquire(IO).expect("首连");
    assert!(listening.load(Ordering::Relaxed), "建链前应把 server 拉起来");
    assert_eq!((sup.stats.bringups, sup.stats.recycles), (1, 0));
    let calls = calls.lock().unwrap().clone();
    assert!(
        calls.iter().any(|c| c.starts_with(
            "am start-foreground-service -n com.google.android.projection.gearhead/.companion.DeveloperHeadUnitNetworkService"
        )),
        "应以服务 intent 直启：{calls:?}"
    );
    assert!(calls.contains(&format!("forward tcp:{local} tcp:5277")), "{calls:?}");
    assert_eq!(force_stops(&calls), 0, "首连不需要回收");

    let taps = tap(&mut session);
    let report = session.run(RUN);
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let mut opened = report.channels_opened.clone();
    opened.sort_unstable();
    assert_eq!(opened, (1..=9).collect::<Vec<u8>>());

    // 四流到达
    let (video, audio, letters) = taps.drain();
    assert!(matches!(video.first(), Some(VideoEvent::Config(_))), "首事件应为编码配置");
    let frames: Vec<&VideoEvent> = video
        .iter()
        .filter(|e| matches!(e, VideoEvent::Frame { .. }))
        .collect();
    assert!(frames.len() >= 12, "视频帧数 {}", frames.len());
    let media = audio.iter().filter(|e| matches!(e, AudioEvent::Media { .. })).count();
    let guidance = audio.iter().filter(|e| matches!(e, AudioEvent::Guidance { .. })).count();
    // 通道语义：ch4 = 导航播报（fixture 前 6 条）、ch5 = 媒体音乐（后 4 条）
    assert!(guidance >= 6 && media >= 4, "音频事件 导航播报 {guidance} / 媒体 {media}");
    assert!(!letters.is_empty(), "导航 fixture 应产出 RGI 信件");

    // 手机侧观测：九通道开、数据被确认、ping 被应答
    let obs = phone.obs();
    assert_eq!(obs.channels_opened.len(), 9);
    assert_eq!(obs.configs, 1);
    assert_eq!(obs.sensor_responses, 1);
    assert_eq!(obs.key_binding_responses, vec![(3, vec![0x08, 0x00])]);
    // 存活探测由车机发起：主动 ping 被手机应答
    assert!(report.ping_responses >= 2, "保活应答 {} 次", report.ping_responses);
    assert_eq!(report.pings, 0, "手机不主动 ping 车机");
    // S25 AA 18.1：每条 DATA 应只返还一个音频额度；旧实现在第 2 帧就多确认，
    // 到 4096 时手机开始拆链。按独立 fixture 的通道顺序检查确认数及 START 会话号。
    let audio_acks: Vec<_> = obs.acks.iter().copied().filter(|(ch, _, _)| matches!(ch, 4 | 5)).collect();
    assert_eq!(audio_acks, [vec![(4, 2, 1); 6], vec![(5, 3, 1); 4]].concat());
    assert!(obs.pings_answered >= 3, "ping 应答 {} 次", obs.pings_answered);
    let sdr = aahost::proto::ServiceDiscoveryResponse::decode(obs.sdr_response.as_deref().unwrap())
        .expect("SDR 可解码");
    assert_eq!(sdr.make.as_deref(), Some("AACourier"), "默认 SDR = 我方构造");
    assert_eq!(sdr.channels.len(), 9);
}

/// 首连授权：手机上挂着 AA 的欢迎授权页 → 自动点 Continue → 回收对端重开
/// 投影（授权前启动的投影生命周期不干净）→ 返回重开后的会话。
#[test]
fn first_connection_consent_is_accepted_then_projection_restarts() {
    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let calls = adb.calls.clone();
    let consent = Arc::clone(&adb.consent);
    consent.store(true, Ordering::Relaxed);
    let (mut sup, _) = adb_supervisor(adb);

    let mut session = sup.acquire(IO).expect("授权后应建链成功");
    assert!(!consent.load(Ordering::Relaxed), "授权页应已被点掉");
    let calls = calls.lock().unwrap().clone();
    assert!(calls.contains(&"input tap 865 2190".to_string()), "{calls:?}");
    assert_eq!(force_stops(&calls), 1, "授权后重开投影（回收一次）");
    assert_eq!(sup.stats.sessions, 1, "授权前建立的连接不作为会话交出（被丢弃重开）");

    // 重开后的会话正常工作
    let taps = tap(&mut session);
    let report = session.run(Duration::from_secs(2));
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(!taps.drain().0.is_empty());
}

/// 没有授权页时不做任何多余动作。
#[test]
fn no_consent_dialog_means_no_extra_device_actions() {
    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let calls = adb.calls.clone();
    let (mut sup, _) = adb_supervisor(adb);
    let _session = sup.acquire(IO).expect("acquire");
    let calls = calls.lock().unwrap().clone();
    assert!(!calls.iter().any(|c| c.starts_with("input tap")), "{calls:?}");
    assert!(!calls.iter().any(|c| c.starts_with("uiautomator")), "{calls:?}");
    assert_eq!(sup.stats.sessions, 1);
}

/// 对端楔死（接受连接但不应答）→ 握手失败 → 回收一次（force-stop + 重启）
/// → 重试成功；回收恰好一次。
#[test]
fn handshake_failure_recycles_server_once_then_recovers() {
    let phone = Arc::new(MockPhone::spawn());
    phone.set_wedged(true);
    let mut adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let calls = adb.calls.clone();
    {
        let phone = Arc::clone(&phone);
        adb.on_force_stop = Some(Box::new(move || phone.set_wedged(false)));
    }
    let (mut sup, _) = adb_supervisor(adb);

    let mut session = sup.acquire(IO).expect("回收后应建链成功");
    assert_eq!(sup.stats.recycles, 1, "握手失败后回收一次");
    let calls = calls.lock().unwrap().clone();
    assert_eq!(force_stops(&calls), 1, "{calls:?}");
    assert_eq!(phone.obs().connections, 2, "楔死连接 + 重试连接");

    let taps = tap(&mut session);
    let report = session.run(Duration::from_secs(2));
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(!taps.drain().0.is_empty(), "重试后的会话正常收流");
}

/// 手机端断开（TCP 层）→ 会话以 PeerClosed 结束 → 直接重连成功，不回收
/// server（模拟器实测：TCP 断开后无须 force-stop）。
#[test]
fn peer_close_reconnects_without_recycling() {
    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let calls = adb.calls.clone();
    let (mut sup, _) = adb_supervisor(adb);

    let mut session = sup.acquire(IO).expect("首连");
    {
        let phone = Arc::clone(&phone);
        std::thread::spawn(move || {
            assert!(phone.wait_for(IO, |o| o.authed >= 1));
            phone.close();
        });
    }
    session.set_verbose(false);
    let report = session.run(IO);
    assert_eq!(report.end, SessionEnd::PeerClosed, "{:?}", report.errors);
    let wait = sup.release(report.end);
    assert!(!wait.is_zero(), "非计划内结束应退避");

    let _session = sup.acquire(IO).expect("直接重连");
    assert_eq!(sup.stats.recycles, 0, "TCP 层断开不回收");
    assert_eq!(force_stops(&calls.lock().unwrap().clone()), 0);
    assert_eq!(phone.obs().connections, 2);
}

/// 完成实际 TLS、通道与媒体交换后，手机发出退出请求，宿主须在断开前答复。
#[test]
fn only_explicit_phone_goodbye_requests_a_switch() {
    for (body, expected) in [
        (vec![8, 1], SessionEnd::UserDisconnect),
        (vec![8, 2], SessionEnd::UserDisconnect),
        (vec![8, 3], SessionEnd::PeerClosed),
        (vec![8, 99], SessionEnd::PeerClosed),
        (vec![], SessionEnd::PeerClosed),
    ] {
        let phone = MockPhone::spawn();
        let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
        let mut session = sup.acquire(IO).unwrap();
        session.set_verbose(false);
        let run = std::thread::spawn(move || session.run(IO));
        assert!(phone.wait_for(IO, |o| !o.acks.is_empty()));
        phone.send(0, false, 15, body);
        let report = run.join().unwrap();
        assert_eq!(report.end, expected, "{:?}", report.errors);
        assert!(phone.wait_for(IO, |o| !o.goodbye_responses.is_empty()));
        assert_eq!(phone.obs().goodbye_responses, [Vec::<u8>::new()]);
    }
}

/// 对端沉默但 TCP 未断 → 停滞看门狗结束会话（Stalled）→ 归为协议级失败，
/// 下次建链前回收 server。
#[test]
fn stall_watchdog_ends_session_and_schedules_recycle() {
    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let (mut sup, _) = adb_supervisor(adb);

    let mut session = sup.acquire(IO).expect("首连");
    tap(&mut session);
    session.set_stall_timeout(Some(Duration::from_secs(2)));
    {
        let phone = Arc::clone(&phone);
        std::thread::spawn(move || {
            assert!(phone.wait_for(IO, |o| o.authed >= 1));
            phone.set_paused(true);
        });
    }
    let report = session.run(IO);
    assert_eq!(report.end, SessionEnd::Stalled, "{:?}", report.errors);
    drop(session); // 旧会话释放后手机侧才会回到接受连接的状态
    sup.release(report.end);

    let _session = sup.acquire(IO).expect("回收后重新建链");
    assert_eq!(sup.stats.recycles, 1, "协议级失败 → 建链前回收");
}

/// 盒子形态的连接方向：本端监听，手机连入；协议角色不变。四流 + 反向输入
/// 全部到达。
#[test]
fn listen_form_accepts_phone_and_receives_every_stream() {
    let port = free_port();
    let mut sup = LinkSupervisor::new(
        LinkStrategy::Listen(format!("127.0.0.1:{port}").parse().unwrap()),
    );
    sup.prepare().expect("bind");
    let addr = sup.listen_addr().expect("监听地址");
    let phone = Arc::new(MockPhone::spawn());
    phone.connect_to(addr);

    let mut session = sup.acquire(IO).expect("手机连入 + 握手");
    let taps = tap(&mut session);
    // 反向输入：九通道开成后由"车机屏"注入一个按键
    let (input_tx, input_rx) = std::sync::mpsc::channel();
    session.set_input_rx(input_rx);
    {
        let phone = Arc::clone(&phone);
        std::thread::spawn(move || {
            wait_streaming(&phone);
            input_tx
                .send(InputEvent::Key { keycode: 19, down: true })
                .expect("input channel");
        });
    }
    let report = session.run(RUN);
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let (video, audio, letters) = taps.drain();
    assert!(video.iter().filter(|e| matches!(e, VideoEvent::Frame { .. })).count() >= 12);
    assert!(!audio.is_empty() && !letters.is_empty());
    let obs = phone.obs();
    assert_eq!(obs.input_reports, 1, "反向输入应到达手机：{obs:?}");
    assert!(obs.pings_answered >= 3);
}

/// 无线引导和 AA 监听必须并行：手机可以先连上 TCP、完成 AA 握手，再报告 Wi-Fi 状态。
#[cfg(unix)]
#[test]
fn wireless_bootstrap_allows_tcp_handshake_before_wifi_status() {
    use std::io::{Read, Write};
    use std::net::SocketAddr;
    use std::os::unix::net::UnixStream;

    use aahost::wireless::{bootstrap, WifiBootstrap};

    let mut sup = LinkSupervisor::new(LinkStrategy::Listen("127.0.0.1:0".parse().unwrap()));
    sup.prepare().expect("bind");
    let Some(SocketAddr::V4(endpoint)) = sup.listen_addr() else {
        panic!("expected IPv4 listener");
    };
    let (mut host_rfcomm, mut phone_rfcomm) = UnixStream::pair().unwrap();
    for stream in [&host_rfcomm, &phone_rfcomm] {
        stream.set_read_timeout(Some(IO)).unwrap();
        stream.set_write_timeout(Some(IO)).unwrap();
    }
    let host = std::thread::spawn(move || {
        bootstrap(
            &mut host_rfcomm,
            &WifiBootstrap {
                endpoint,
                ssid: "Test",
                key: "testpass",
                bssid: [0x02, 0x11, 0x22, 0x33, 0x44, 0x55],
            },
        )
        .expect("wireless bootstrap");
    });
    let phone = std::thread::spawn(move || {
        let mut header = [0; 4];
        phone_rfcomm.read_exact(&mut header).unwrap();
        assert_eq!(&header[2..], &[0, 1]); // WifiStartRequest
        let mut start = vec![0; usize::from(u16::from_be_bytes([header[0], header[1]]))];
        phone_rfcomm.read_exact(&mut start).unwrap();
        let port = start.strip_prefix(b"\x0a\x09127.0.0.1\x10").unwrap();
        let mut port_bytes = port;
        let port = u16::try_from(prost::encoding::decode_varint(&mut port_bytes).unwrap()).unwrap();
        assert!(port_bytes.is_empty());
        assert_eq!(port, endpoint.port());
        phone_rfcomm.write_all(b"\x00\x00\x00\x02").unwrap(); // WifiInfoRequest
        let expected_info =
            b"\x00\x27\x00\x03\x0a\x04Test\x12\x08testpass\x1a\x1102:11:22:33:44:55\x20\x08\x28\x01";
        let mut info = [0; 4 + 0x27];
        phone_rfcomm.read_exact(&mut info).unwrap();
        assert_eq!(&info, expected_info);
        phone_rfcomm.write_all(b"\x00\x02\x00\x07\x18\x00").unwrap(); // WifiStartResponse

        let phone = MockPhone::spawn();
        phone.connect_to(([127, 0, 0, 1], port).into());
        assert!(phone.wait_for(IO, |o| o.authed == 1), "TCP AA 握手应先完成");
        phone_rfcomm.write_all(b"\x00\x02\x00\x06\x08\x00").unwrap(); // WifiConnectStatus
    });

    let _session = sup.acquire(IO).expect("手机应按引导参数连到 AA 监听");
    phone.join().unwrap();
    host.join().unwrap();
    assert_eq!(sup.stats.sessions, 1);
}

/// 大消息分片：手机把一条 100KB 的消息拆成 13 片（FIRST / MIDDLE×11 / LAST，
/// 每片独立 TLS 记录）→ 宿主重组为一条完整消息，并只确认一次。
#[test]
fn large_message_fragments_are_reassembled() {
    let phone = Arc::new(MockPhone::spawn());
    let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
    let mut session = sup.acquire(IO).expect("直连 + 握手");
    let taps = tap(&mut session);
    let payload = 100_000usize;
    {
        let phone = Arc::clone(&phone);
        std::thread::spawn(move || {
            wait_streaming(&phone);
            phone.send(2, false, 0x0000, vec![0xab; payload]);
        });
    }
    let report = session.run(RUN);
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let (video, _, _) = taps.drain();
    let whole = video.iter().find_map(|e| match e {
        VideoEvent::Frame { data, .. } if data.len() == payload - 8 => Some(data.clone()),
        _ => None,
    });
    let data = whole.expect("应重组出一条完整的 100KB 消息（DATA 体 = 8B 时戳 + 载荷）");
    assert!(data.iter().all(|&b| b == 0xab), "重组内容应逐字节一致");
    let obs = phone.obs();
    // 24 条 fixture DATA + 1 条分成 13 片的 DATA；CODEC_CONFIG 不占额度。
    let acks: Vec<_> = obs.acks.into_iter().filter(|a| a.0 == 2).collect();
    assert_eq!(acks, vec![(2, 1, 1); 25]);
}

/// 两路视频分片交错，期间仍可接收完整控制帧和丢弃无首片的尾片。
#[test]
fn interleaved_video_fragments_keep_each_channels_message_and_ack() {
    use aahost::wire::flags::{FIRST, LAST};

    let phone = Arc::new(MockPhone::spawn());
    let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
    let mut session = sup.acquire(IO).expect("直连 + 握手");
    let taps = tap(&mut session);
    let (cluster_tx, cluster_rx) = std::sync::mpsc::channel();
    session.set_cluster_spec(Some(aahost::session::ClusterResolution::DEFAULT));
    session.set_cluster_video_sink(cluster_tx);
    let sender = Arc::clone(&phone);
    let feeder = std::thread::spawn(move || {
        assert!(sender.wait_for(IO, |o| o.channels_opened.len() == 11 && o.configs == 1));
        sender.send(10, false, 0x8001, vec![0x08, 7, 0x10, 0]);
        for (channel, pts, value) in [(2, 101u64, 0x42), (10, 202u64, 0x43)] {
            let mut first = vec![0, 0]; // AV DATA
            first.extend_from_slice(&pts.to_be_bytes());
            first.extend_from_slice(&[value; 8000]);
            sender.fragment(channel, FIRST, Some(16_010), first);
        }
        sender.fragment(4, LAST, None, vec![0x44; 16]);
        sender.send(0, false, 0x000c, vec![0x08, 0x01]); // 独立完整控制消息
        sender.fragment(2, LAST, None, vec![0x52; 8000]);
        sender.fragment(10, LAST, None, vec![0x53; 8000]);
    });
    session.run(RUN);
    feeder.join().unwrap();
    for (events, pts, first, last) in [(taps.video, 101, 0x42, 0x52), (cluster_rx, 202, 0x43, 0x53)] {
        let data = events.try_iter().find_map(|event| match event {
            VideoEvent::Frame { pts_us, data, .. } if pts_us == pts => Some(data),
            _ => None,
        }).expect("应收到完整的视频 DATA");
        assert_eq!(data, [[first; 8000], [last; 8000]].concat());
    }
    let obs = phone.obs();
    assert_eq!(obs.acks.iter().filter(|a| a.0 == 2).count(), 25);
    assert_eq!(obs.acks.iter().filter(|a| a.0 == 10).copied().collect::<Vec<_>>(), vec![(10, 7, 1)]);
}

/// Zoom is advertised on ch11 and sent as press/release without touching main-screen input.
#[test]
fn cluster_zoom_sends_key_reports_only_to_the_cluster() {
    use aahost::proto::aap_protobuf::service::inputsource::message::InputReport;
    use aahost::session::ClusterResolution;

    let phone = MockPhone::spawn();
    let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
    let mut session = sup.acquire(IO).expect("直连 + 握手");
    let _taps = tap(&mut session);
    session.set_cluster_spec(Some(ClusterResolution::DEFAULT));
    // Before service discovery and channel open, the report must be dropped.
    session.send_input_event(&InputEvent::ClusterKey { keycode: 168, down: true }).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    session.set_input_rx(rx);
    let run = std::thread::spawn(move || session.run(IO));
    assert!(phone.wait_for(IO, |o| o.channels_opened.contains(&11)));
    let expected = [(168, true), (168, false), (169, true), (169, false)];
    for (keycode, down) in expected {
        tx.send(InputEvent::ClusterKey { keycode, down }).unwrap();
    }
    assert!(phone.wait_for(IO, |o| o.cluster_input_reports.len() >= expected.len()));
    phone.close();
    run.join().unwrap();

    let obs = phone.obs();
    assert_eq!(obs.input_reports, 0);
    let actual: Vec<_> = obs.cluster_input_reports.iter().map(|body| {
        let report = InputReport::decode(body.as_slice()).unwrap();
        let keys = report.key_event.unwrap().keys;
        assert_eq!(keys.len(), 1);
        (keys[0].keycode as u32, keys[0].down)
    }).collect();
    assert_eq!(actual, expected);
}

/// Driver side is announced once; day/night changes are sent on the live sensor channel.
#[test]
fn vehicle_driver_side_in_sdr_and_live_day_night_sensor() {
    use aahost::session::SessionControl;
    let phone = Arc::new(MockPhone::spawn());
    let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
    let mut session = sup.acquire(IO).expect("直连 + 握手");
    let _taps = tap(&mut session);
    session.set_right_hand_drive(true);
    session.set_initial_night_mode(true);
    let (tx, rx) = std::sync::mpsc::channel();
    session.set_control_rx(rx);
    let peer = phone.clone();
    let worker = std::thread::spawn(move || {
        let dark = [0x52, 2, 8, 1, 0x6a, 2, 8, 0];
        let light = [0x52, 2, 8, 0, 0x6a, 2, 8, 0];
        assert!(peer.wait_for(IO, |o| o.sensor_batches.iter().any(|s| s == &dark)));
        let sdr = aahost::proto::ServiceDiscoveryResponse::decode(peer.obs().sdr_response.unwrap().as_slice()).unwrap();
        assert_eq!(sdr.driver_position, Some(1));
        tx.send(SessionControl::NightMode(false)).unwrap();
        assert!(peer.wait_for(Duration::from_secs(2), |o| o.sensor_batches.last().is_some_and(|s| s == &light)));
        tx.send(SessionControl::NightMode(true)).unwrap();
        assert!(peer.wait_for(Duration::from_secs(2), |o| o.sensor_batches.last().is_some_and(|s| s == &dark)));
        peer.close();
    });
    session.run(IO);
    worker.join().unwrap();
    assert_eq!(phone.obs().connections, 1);
}

/// Ch9 waits for capture readiness, limits unacknowledged DATA and stops on close.
#[test]
fn microphone_open_pcm_credit_and_close() {
    let phone = Arc::new(MockPhone::spawn());
    let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
    let mut session = sup.acquire(IO).expect("直连 + 握手");
    let _taps = tap(&mut session);
    let source = Arc::new(aahost::microphone::Microphone::default());
    session.set_microphone(source.clone());
    let sender = phone.clone();
    let worker = std::thread::spawn(move || {
        wait_streaming(&sender);
        sender.send(9, false, 0x8005, vec![8, 1, 32, 1]); // open, one outstanding packet
        let until = std::time::Instant::now() + IO;
        let request = loop {
            if let Some(at) = source.request() { break at; }
            assert!(std::time::Instant::now() < until);
            std::thread::sleep(Duration::from_millis(2));
        };
        assert!(sender.obs().microphone.is_empty(), "must wait for car capture");
        source.ready(request, true);
        source.push(request, [0x1234; aahost::microphone::SAMPLES]);
        assert!(sender.wait_for(IO, |o| o.microphone.len() >= 2));
        source.push(request, [-7; aahost::microphone::SAMPLES]);
        std::thread::sleep(Duration::from_millis(35));
        assert_eq!(sender.obs().microphone.len(), 2);
        sender.send(9, false, 0x8004, vec![8, 1, 16, 1]);
        assert!(sender.wait_for(IO, |o| o.microphone.len() >= 3));
        sender.send(9, false, 0x8005, vec![8, 0]);
        assert!(sender.wait_for(IO, |o| o.microphone.len() >= 4));
        assert!(source.request().is_none());
        source.push(request, [9; aahost::microphone::SAMPLES]);
        sender.close();
    });
    let report = session.run(IO);
    worker.join().unwrap();
    let obs = phone.obs();
    let frames = obs.microphone;
    assert_eq!(frames.iter().map(|f| f.0).collect::<Vec<_>>(), [0x8006, 0, 0, 0x8006]);
    assert_eq!(frames[0].1, [8, 0, 16, 1]);
    assert_eq!(frames[3].1, [8, 0, 16, 1]);
    for (index, sample) in [(1, 0x1234i16), (2, -7i16)] {
        let body = &frames[index].1;
        assert_eq!(body.len(), 648);
        assert_ne!(&body[..8], &[0; 8]);
        assert!(body[8..].chunks_exact(2).all(|s| s == sample.to_le_bytes()));
    }
    assert_eq!(report.microphone_packets, 2);
}

/// S25 实测：先由媒体流、再由仪表流独立触发第 4097 帧掉线。交错推送两路，
/// 检查重启后的多字节 session_id、停止后的迟到包，以及跨过边界后的流控。
#[test]
fn audio_and_cluster_return_one_credit_past_4096_frames() {
    let phone = Arc::new(MockPhone::spawn());
    let mut sup = LinkSupervisor::new(LinkStrategy::Connect(phone.addr));
    let mut session = sup.acquire(IO).expect("直连 + 握手");
    let _taps = tap(&mut session);
    session.set_cluster_spec(Some(aahost::session::ClusterResolution::DEFAULT));
    let sender = Arc::clone(&phone);
    let feeder = std::thread::spawn(move || {
        assert!(sender.wait_for(IO, |o| o.channels_opened.len() == 11 && o.configs == 1));
        sender.send(5, false, 0x8002, vec![]);
        sender.send(5, false, 0, vec![0; 12]); // 停止后不应再回旧 sid 的 ACK
        sender.send(5, false, 0x8001, vec![0x08, 0xac, 0x02, 0x10, 0]); // sid 300
        sender.send(10, false, 0x8001, vec![0x08, 7, 0x10, 0]);
        for pts in 0..4100u64 {
            let mut pcm = pts.to_be_bytes().to_vec();
            pcm.extend_from_slice(&[0; 4]);
            sender.send(5, false, 0, pcm);
            let mut video = pts.to_be_bytes().to_vec();
            video.extend_from_slice(&[0, 0, 0, 1, 0x41, 1]);
            sender.send(10, false, 0, video);
        }
        let complete = sender.wait_for(IO, |o| o.acks.iter().filter(|a| a.0 == 10).count() >= 4100);
        sender.close();
        complete
    });
    let report = session.run(IO + RUN);
    assert!(feeder.join().unwrap(), "未收到全部确认：{:?}", report.end);
    let obs = phone.obs();
    let acks: Vec<_> = obs.acks.into_iter().filter(|a| matches!(a.0, 5 | 10)).collect();
    assert_eq!(acks.len(), 4 + 4100 * 2); // fixture 里有 4 条 ch5
    for (i, pair) in acks[4..].chunks_exact(2).enumerate() {
        assert_eq!(pair, [(5, 300, 1), (10, 7, 1)], "第 {} 对 DATA", i + 1);
    }
}

/// 车机中途接入时请手机补发关键帧：控制入口收到 `VideoKeyframe` 后，宿主在主屏
/// 通道上先撤销再重新授予画面焦点（两帧都是主动通告，与 aa-proxy-rs 的做法相同）。
/// 真机实测（AA 17.8）手机随即停止并重启画面流，重新发编码配置与关键帧；假手机
/// 照此回应，所以视频出口应再多收到一份编码配置和一个关键帧。
#[test]
fn keyframe_request_restarts_the_phone_video_stream() {
    use aahost::session::SessionControl;

    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let (mut sup, _) = adb_supervisor(adb);
    let mut session = sup.acquire(IO).expect("acquire");
    let taps = tap(&mut session);
    let (control_tx, control_rx) = std::sync::mpsc::channel();
    session.set_control_rx(control_rx);

    let count = |events: &[VideoEvent]| {
        let configs = events.iter().filter(|e| matches!(e, VideoEvent::Config(_))).count();
        let keyframes = events
            .iter()
            .filter(|e| matches!(e, VideoEvent::Frame { is_keyframe: true, .. }))
            .count();
        (configs, keyframes)
    };

    // 画面流已开始：一份编码配置 + 起始关键帧
    let report = session.run(Duration::from_secs(2));
    assert_eq!(report.end, SessionEnd::Deadline);
    let (configs, keyframes) = count(&taps.drain().0);
    assert!(configs >= 1 && keyframes >= 1, "画面流应已开始");
    assert_eq!(phone.obs().video_restarts, 0, "建链时的焦点授予不应触发重启");

    control_tx.send(SessionControl::VideoKeyframe { channel: 2 }).expect("会话在收");
    let report = session.run(Duration::from_secs(2));
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let (configs_after, keyframes_after) = count(&taps.drain().0);
    // 手机把画面流从头重发了一遍：这一轮收到的编码配置与关键帧，与画面流开始时一样多
    assert_eq!(
        (configs_after, keyframes_after),
        (configs, keyframes),
        "手机应重新发编码配置与关键帧（之后 {configs_after} 配置 {keyframes_after} 关键帧）"
    );
    let obs = phone.obs();
    assert_eq!(obs.video_restarts, 1);
    assert_eq!(
        obs.focus_notifications.split_at(obs.focus_notifications.len() - 2).1,
        [
            (2u8, vec![0x08, 0x02, 0x10, 0x01]), // NATIVE，主动通告
            (2u8, vec![0x08, 0x01, 0x10, 0x01]), // PROJECTED，主动通告
        ],
        "应先撤销再重新授予画面焦点：{:?}",
        obs.focus_notifications
    );
}

/// 仪表屏的声明要变时（例如车机连上并报告有仪表屏）：控制入口的 `Reconfigure`
/// 让会话立即结束，结束原因是 `Reconfigure`；supervisor 对它不等待、不回收；下一个
/// 会话按新的声明建立——服务发现多出仪表屏的两项服务，手机把它们也打开。
#[test]
fn reconfigure_rebuilds_the_session_with_a_new_cluster_declaration() {
    use aahost::proto::ServiceDiscoveryResponse;
    use aahost::session::{ClusterResolution, SessionControl};

    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let calls = adb.calls.clone();
    let (mut sup, _) = adb_supervisor(adb);

    // 第一个会话：不声明仪表屏，九个通道
    let mut session = sup.acquire(IO).expect("首连");
    let _taps = tap(&mut session);
    let (control_tx, control_rx) = std::sync::mpsc::channel();
    session.set_control_rx(control_rx);
    let report = session.run(Duration::from_millis(1500));
    assert_eq!(report.end, SessionEnd::Deadline);
    assert_eq!(phone.obs().channels_opened.len(), 9);

    // 请它重建：会话随即结束，而不是等到运行时限
    let start = std::time::Instant::now();
    control_tx.send(SessionControl::Reconfigure).expect("会话在收");
    let report = session.run(RUN);
    assert_eq!(report.end, SessionEnd::Reconfigure);
    assert!(start.elapsed() < Duration::from_secs(2), "应随即结束：{:?}", start.elapsed());
    assert_eq!(sup.release(report.end), Duration::ZERO, "计划内的收尾：不等待");
    drop(session);

    // 第二个会话：按 1280x720 声明仪表屏
    let mut session = sup.acquire(IO).expect("重建");
    let _taps = tap(&mut session);
    session.set_cluster_spec(Some(ClusterResolution::W1280H720));
    let report = session.run(Duration::from_millis(1500));
    assert_eq!(report.end, SessionEnd::Deadline);
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    let obs = phone.obs();
    // 观测记录跨会话累计：第二个会话打开的是最后 11 个通道
    let mut opened = obs.channels_opened[obs.channels_opened.len() - 11..].to_vec();
    opened.sort_unstable();
    assert_eq!(opened, (1..=11).collect::<Vec<u8>>(), "仪表屏的两个通道也被打开");
    let sdr = ServiceDiscoveryResponse::decode(obs.sdr_response.as_deref().unwrap()).expect("SDR 可解码");
    assert_eq!(sdr.channels.len(), 11);
    let cluster = sdr.channels[9].media_sink_service.as_ref().expect("服务 10 是媒体 sink");
    assert_eq!(cluster.video_configs[0].codec_resolution, Some(2), "VIDEO_1280x720");
    assert_eq!(force_stops(&calls.lock().unwrap()), 0, "重建不需要回收对端");
}

/// 车机在导航进行中才接入：控制入口的 `ResendNavigation` 让会话按当前快照再出一封
/// 完整的导航信件（RouteSet + 机动列表），与导航开始时的那封同样完整，投到信件出口。
#[test]
fn resend_navigation_re_emits_the_full_route_letter() {
    use aahost::session::SessionControl;
    use rgi::types::RouteGuidanceState;

    let phone = Arc::new(MockPhone::spawn());
    let adb = MockAdb::new(vec![("emulator-5554", "device")], phone.addr);
    let (mut sup, _) = adb_supervisor(adb);
    let mut session = sup.acquire(IO).expect("acquire");
    let taps = tap(&mut session);
    let (control_tx, control_rx) = std::sync::mpsc::channel();
    session.set_control_rx(control_rx);

    // 导航数据的回放已到：导航开始时的信件分三封——RouteSet、机动列表、距离
    let report = session.run(Duration::from_millis(1500));
    assert_eq!(report.end, SessionEnd::Deadline);
    let before = taps.drain().2;
    assert!(before.iter().any(|l| l.route.state == Some(RouteGuidanceState::RouteSet)), "{before:?}");
    assert!(before.iter().any(|l| !l.maneuvers.is_empty()), "{before:?}");

    // 车机此时接入：请它重发，信件出口再收到一封完整的（RouteSet 与机动列表在同一封里）
    control_tx.send(SessionControl::ResendNavigation).expect("会话在收");
    let report = session.run(Duration::from_millis(800));
    assert_eq!(report.end, SessionEnd::Deadline);
    let after = taps.drain().2;
    let full = after
        .iter()
        .filter(|l| l.route.state == Some(RouteGuidanceState::RouteSet) && !l.maneuvers.is_empty())
        .count();
    assert_eq!(full, 1, "应重发一封完整的信件：{after:?}");
}
