//! courier-live-demo：**1c 真数据全链**——两种形态：
//!
//! - **实验室**（默认）：单进程三角色（labcar Live 校验 + aahost 线程 +
//!   courier 隧道）；
//! - **真车**（`--car <ip:port>`）：跳过 labcar，直连真实车机的 AirPlay
//!   RTSP 端口（v1 手动 IP——mDNS/BLE 发现在 W1/W2 接入后自动化），
//!   aahost 线程照旧（本机 5277 收 Trip）→ 真数据信件过 iAP2 控制隧道
//!   → **HUD 箭头判据以车机实际显示为准**。
//!
//! 用法：
//! - `courier-live-demo [aa-addr] [run-secs]`（实验室；默认 127.0.0.1:5278、120s）
//! - `courier-live-demo --car <ip:port> [aa-addr] [run-secs]`（真车）
//!
//! 环境就绪链：模拟器 + AA head unit server（首连授权已过）+ adb forward 5278 +
//! amapilot 导航在跑（外部驱动：手机分享 intent 设目的地 + AATAPFILE 点选路行，
//! 见 docs/wireless-protocol.md §8.5 的全自动脚本链）。真车形态的完整流程
//! 见 docs/real-car.md（runbook）。

use std::time::Duration;

use airplay::client;
use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::{self, CarTunnelMode};
use aahost::session::AaHostSession;

#[tokio::main]
async fn main() {
    // 参数：[--car <ip:port|auto>] [aa-addr] [run-secs]
    // 注意：无 --car 时首个位置参数须原样保留给 aa-addr——peekable 预看形态
    // （match scrutinee 会消耗元素，_ 分支拿不回）
    let mut args = std::env::args().skip(1).peekable();
    let car_addr = if args.peek().is_some_and(|a| a == "--car") {
        args.next(); // 消耗 --car 本身
        Some(
            args.next().unwrap_or_else(|| {
                panic!("--car 需要车机地址 ip:port（AirPlay RTSP，通常 :7000）或 auto（mDNS 发现）")
            }),
        )
    } else {
        None
    };
    let aa_addr = args.next().unwrap_or_else(|| "127.0.0.1:5278".into());
    let run_secs: u64 = args
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);

    // ① labcar（仅实验室形态）：车侧（Live 校验模式——真数据流）
    let mut car = if car_addr.is_none() {
        Some(
            LabCar::spawn_full(
                LabMode::Lenient,
                catplay_hap::HomekitStorageFile::memory(),
                Default::default(),
                CarTunnelMode::Live,
            )
            .unwrap_or_else(|e| panic!("labcar: {e}")),
        )
    } else {
        None
    };
    if let Some(c) = car.as_ref() {
        println!("[live] labcar 起车（Live 模式），监听 {}", c.addr());
    }

    // ② aahost 线程：AA 宿主连 5278 → ch6 → 映射 → 信件进 std mpsc
    let (std_tx, std_rx) = std::sync::mpsc::channel::<rgi::Letter>();
    // tokio 桥：std mpsc → tokio mpsc（run_live 的信件入口）
    let (tokio_tx, tokio_rx) = tokio::sync::mpsc::channel::<rgi::Letter>(64);
    std::thread::spawn(move || {
        while let Ok(letter) = std_rx.recv() {
            if tokio_tx.blocking_send(letter).is_err() {
                break; // 隧道收尾
            }
        }
    });
    // Phase 2：视频桥（ch2 → VideoEvent → AirPlay 屏幕流；AAVIDEO=0 关闭）
    let video_on = std::env::var("AAVIDEO").map_or(true, |v| v != "0");
    let (tokio_video_tx, tokio_video_rx) =
        tokio::sync::mpsc::channel::<aahost::video_pipeline::VideoEvent>(64);
    let video_feed = if video_on {
        let (std_vtx, std_vrx) =
            std::sync::mpsc::channel::<aahost::video_pipeline::VideoEvent>();
        let tx = tokio_video_tx.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = std_vrx.recv() {
                if tx.blocking_send(ev).is_err() {
                    break; // 屏幕流收尾
                }
            }
        });
        Some(std_vtx)
    } else {
        println!("[live] AAVIDEO=0：视频转发关闭（仅信件）");
        None
    };

    // Phase 2：音频桥（ch4/ch5 PCM → AirPlay 双音频流；AAAUDIO=0 关闭）
    let audio_on = std::env::var("AAAUDIO").map_or(true, |v| v != "0");
    let (tokio_audio_tx, tokio_audio_rx) =
        tokio::sync::mpsc::channel::<aahost::audio_pipeline::AudioEvent>(64);
    let audio_feed = if audio_on {
        let (std_atx, std_arx) = std::sync::mpsc::channel::<aahost::audio_pipeline::AudioEvent>();
        let tx = tokio_audio_tx.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = std_arx.recv() {
                if tx.blocking_send(ev).is_err() {
                    break; // 音频流收尾
                }
            }
        });
        Some(std_atx)
    } else {
        println!("[live] AAAUDIO=0：音频转发关闭");
        None
    };

    // Phase 2：反向输入通道（AirPlay HID 解码事件 → aahost ch3 InputReport）
    let (input_tx, input_rx) = std::sync::mpsc::channel::<aahost::input::InputEvent>();

    let aa_addr2 = aa_addr.clone();
    std::thread::spawn(move || {
        let mut session =
            match AaHostSession::connect(&aa_addr2, Duration::from_secs(20)) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[live] aahost 连接失败 {aa_addr2}: {e:?}");
                    return;
                }
            };
        eprintln!("[live] aahost 已连接（版本交换 + TLS + AUTH_COMPLETE）");
        session.set_letter_sink(std_tx);
        if let Some(vtx) = video_feed {
            session.set_video_sink(vtx);
        }
        if let Some(atx) = audio_feed {
            session.set_audio_sink(atx);
        }
        session.set_input_rx(input_rx);
        let report = session.run(Duration::from_secs(run_secs + 10));
        eprintln!(
            "[live] aahost 会话结束：ch6 信件 {} 条，NAV 快照拍 {} 次",
            report.nav_letters, report.nav_positions
        );
    });

    // ③ courier：手机角色连对端（labcar 或真车）→ run_live 隧道
    //    真车形态：`--car auto` 走 mDNS 发现（`AAIFACE` 环境变量指定网络
    //    接口，默认 wlan0——WSL2 NAT 组播受限，真机/直连网络可用）；
    //    显式 ip:port 直连（v1 手动形态）
    let peer = match car_addr.as_deref() {
        Some("auto") => {
            let iface = std::env::var("AAIFACE").unwrap_or_else(|_| "wlan0".into());
            println!("[live] mDNS 扫描 _airplay._tcp（iface {iface}，5s 窗口）…");
            let cars = match airplay::discover::scan_airplay(&iface, Duration::from_secs(5)).await {
                Ok(c) => c,
                Err(e) => panic!("mDNS 发现失败: {e:?}（可改 --car <ip:port> 手动指定）"),
            };
            println!("[live] 发现 {} 个 AirPlay 端点:", cars.len());
            for c in &cars {
                println!("  {} @ {} model={:?}", c.instance, c.addr, c.model);
            }
            match cars.into_iter().find(|c| c.features.contains(catplay_carplay::common::AirPlayFeature::SCREEN)) {
                Some(c) => {
                    println!("[live] 选定可投屏端点: {} @ {}", c.instance, c.addr);
                    c.addr
                }
                None => panic!("无可投屏端点（含 SCREEN 特征）——改 --car <ip:port> 手动指定"),
            }
        }
        Some(a) => a
            .parse()
            .unwrap_or_else(|e| panic!("--car 地址 {a}: {e}")),
        None => car.as_ref().unwrap().addr(),
    };
    println!("[live] courier 连接 {peer} …");
    let homekit = catplay_hap::HomekitStorageFile::memory();
    let session = client::connect(peer, homekit, Duration::from_secs(60))
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let summary = client::summarize(&session);
    println!("[live] AirPlay 会话建立：{summary:?}");

    // AAHIDFILE：车机输入模拟（Phase 2 反向通路全链路回程）——每行
    // "tap <x> <y>" 或 "key <up|down|left|right|select|back|home|0xNN>"，
    // labcar → AirPlay HID → 手泵解码 → aahost ch3 → AA App（消费即清空）。
    if let Some(c) = car.as_ref() {
        if let Ok(path) = std::env::var("AAHIDFILE") {
            let injector = c.input_injector();
            let display_path = path.clone();
            std::thread::spawn(move || {
                let mut last = String::new();
                loop {
                    if let Ok(content) = std::fs::read_to_string(&path) {
                        if !content.is_empty() && content != last {
                            last = content.clone();
                            let _ = std::fs::write(&path, "");
                            for line in content.lines().filter(|l| !l.trim().is_empty()) {
                                let mut it = line.trim().split_whitespace();
                                match (it.next(), it.next(), it.next()) {
                                    (Some("tap"), Some(x), Some(y)) => {
                                        if let (Ok(x), Ok(y)) = (x.parse::<u16>(), y.parse::<u16>()) {
                                            eprintln!("[live] HID 注入 tap ({x},{y})");
                                            injector.send_touch(x, y);
                                        }
                                    }
                                    (Some("key"), Some(k), None) => {
                                        if let Some(usage) = parse_key_usage(k) {
                                            eprintln!("[live] HID 注入 key {k}");
                                            injector.send_key(usage);
                                        }
                                    }
                                    _ => eprintln!("[live] HID 行无法解析：{line:?}"),
                                }
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            });
            println!("[live] AAHIDFILE 输入注入就绪（{display_path}）");
        }
    }

    println!(
        "[live] 起合并泵（iAP2 信件隧道{}，{}s 收尾）…",
        if video_on { " + 屏幕视频流" } else { "" },
        run_secs
    );
    // 超时（TunnelError::Timeout）是正常收尾形态（真导航不会自然停订）；
    // 车侧 NoRouteSet 停订（导航结束）则是优雅收尾——两者都取手机侧报告判定。
    // aahost 会话结束（信件+视频源尽）时经终末冲刷窗口正常收尾。
    let video_input = video_on.then(|| {
        (
            tokio_video_rx,
            airplay::video::VideoRelayConfig::default(),
        )
    });
    // 主线程不再持有发送端——源尽早退（终末冲刷）依赖通道两侧都只由
    // 投喂方持有（aahost 结束即关）
    drop(tokio_video_tx);
    let audio_input = audio_on.then_some(tokio_audio_rx);
    // 主线程不再持有发送端——源尽早退（终末冲刷）依赖通道两侧都只由
    // 投喂方持有（aahost 结束即关）
    drop(tokio_audio_tx);
    let (media_report, exited_ok) =
        match tunnel::run_full(&session, tokio_rx, video_input, Some(input_tx), audio_input, Duration::from_secs(run_secs), None).await {
            Ok(r) => (r, true),
            Err(e) => {
                // 真车形态下超时是预期收尾（报告不可得——车侧统计才是权威判据）
                println!("[live] 隧道收尾: {e:?}");
                (tunnel::MediaReport::default(), false)
            }
        };
    // 手机侧计数仅在正常收尾（Ok）形态下可得；超时/停订收尾看车侧统计
    if exited_ok {
        if video_on {
            println!(
                "[live] 视频转发：{} 帧（关键帧 {}，{}B）{}",
                media_report.video.frames_pushed,
                media_report.video.keyframes_pushed,
                media_report.video.bytes_pushed,
                if media_report.video.frames_skipped > 0 {
                    format!("，丢帧 {}", media_report.video.frames_skipped)
                } else {
                    String::new()
                }
            );
        }
        if audio_on {
            println!(
                "[live] 音频转发：媒体 {} 事件/{} 样本，导航 {} 事件/{} 样本，溢出 {} 样本",
                media_report.audio.media_events,
                media_report.audio.media_samples,
                media_report.audio.guidance_events,
                media_report.audio.guidance_samples,
                media_report.audio.overflow_samples
            );
        }
    }
    drop(session);

    // ④ 报告：实验室看车侧校验（labcar 的逐消息/容量断言）；真车看手机侧
    //    隧道报告（identified/subscribed/letters_sent——车机实际 HUD 显示
    //    由人眼判读，runbook 见 docs/real-car.md）
    tokio::time::sleep(Duration::from_millis(300)).await;
    if let Some(c) = car.as_mut() {
        // Phase 2：车侧屏幕流统计（视频转发的权威判据——手机侧报告在
        // Timeout 收尾形态下不可得）
        if video_on {
            let s = &c.report().screen;
            println!(
                "\n[live] ===== 车侧屏幕流 ===== {} 帧（关键帧 {}，{}B，结构违规 {}）配置 {:?}",
                s.frames, s.keyframes, s.bytes, s.annexb_errors, s.config_wh
            );
        }
        let tunnel_car = c.tunnel_report();
        println!("\n[live] ===== 车侧隧道报告 ===== {tunnel_car:#?}");
        let ok = tunnel_car.identified
            && tunnel_car.subscribed
            && !tunnel_car.letters.is_empty()
            && tunnel_car.checks.iter().all(|ch| ch.ok);
        drop(c);
        if ok {
            println!(
                "[live] 真数据全链 OK 🎉（收信 {} 封：{:?}）",
                tunnel_car.letters.len(),
                tunnel_car.letters
            );
        } else {
            println!(
                "[live] 未完成（identified={} subscribed={} letters={} 失败校验={:?}）",
                tunnel_car.identified,
                tunnel_car.subscribed,
                tunnel_car.letters.len(),
                tunnel_car.failures()
            );
            std::process::exit(1);
        }
    } else {
        println!("\n[live] ===== 手机侧隧道报告 ===== {:#?}", media_report.tunnel);
        let tunnel_report = &media_report.tunnel;
        let ok = tunnel_report.identified
            && tunnel_report.subscribed
            && tunnel_report.letters_sent > 0;
        if ok {
            println!(
                "[live] 真车链路信件投递完成 🎉（{} 条消息出站）——HUD 箭头以车机实际显示为准",
                tunnel_report.letters_sent
            );
        } else {
            println!(
                "[live] 隧道未完成（identified={} subscribed={} sent={}）——排查见 docs/real-car.md",
                tunnel_report.identified, tunnel_report.subscribed, tunnel_report.letters_sent
            );
            std::process::exit(1);
        }
    }
}

/// AAHIDFILE 的 key 名 → HID 键盘页用法码。
fn parse_key_usage(k: &str) -> Option<u8> {
    match k {
        "up" | "dpad_up" => Some(0x52),
        "down" | "dpad_down" => Some(0x51),
        "left" | "dpad_left" => Some(0x50),
        "right" | "dpad_right" => Some(0x4F),
        "select" | "enter" => Some(0x28),
        "back" => Some(0x29),
        "home" => Some(0x4A),
        _ => u8::from_str_radix(k.trim_start_matches("0x"), 16).ok(),
    }
}
