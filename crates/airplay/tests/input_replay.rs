//! Phase 2 反向通路端到端：labcar 注入触摸/dpad（HID 报文，经 AirPlay
//! `/command` 事件通道）→ `run_full` 泵解码 → 语义事件出口（aahost ch3
//! InputReport 的编码输入）。
//!
//! 覆盖：触摸两态（tip 1/0）、dpad press/release（0x00 释放报文）、
//! 未映射用法丢弃不崩。AA 侧编码（`aahost::input`）由其单测字节级对拍。

use std::time::Duration;

use airplay::labcar::{LabCar, LabMode};
use airplay::tunnel::{self, CarTunnelMode};
use aahost::input::InputEvent;
use catplay_hap::HomekitStorageFile;

const TIMEOUT: Duration = Duration::from_secs(8);

/// labcar 注入 → 泵解码 → 出口收到语义事件（触摸 + dpad 全对账）。
#[tokio::test]
async fn car_input_reaches_phone_as_events() {
    let car = LabCar::spawn_full(
        LabMode::Lenient,
        HomekitStorageFile::memory(),
        Default::default(),
        CarTunnelMode::Live,
    )
    .expect("labcar");
    let addr = car.addr();

    let session = airplay::client::connect(addr, HomekitStorageFile::memory(), TIMEOUT)
        .await
        .expect("connect");

    // 出口通道（demo 形态：aahost 拿 receiver 消费；此处直接断言）。
    // 信件源保持开放（持有 tx）——泵不早退，注入完成后才源尽收尾。
    let (input_tx, input_rx) = std::sync::mpsc::channel::<InputEvent>();
    let (letters_tx, letters_rx) = tokio::sync::mpsc::channel::<rgi::Letter>(1);

    let pump = tokio::spawn(async move {
        tunnel::run_full(&session, letters_rx, None, Some(input_tx), None, TIMEOUT, None).await
    });

    // 注入：等泵起稳（iAP2 握手需若干 RTT）
    tokio::time::sleep(Duration::from_millis(400)).await;
    let injector = car.input_injector();
    injector.send_touch(400, 240);
    injector.send_key(0x52); // dpad up
    injector.send_key(0x28); // select/enter
    injector.send_key(0x39); // Caps Lock：未收录用法（应被丢弃）
    injector.send_key(0xCD); // 媒体：播放/暂停
    injector.send_key(0xB5); // 媒体：下一曲
    tokio::time::sleep(Duration::from_millis(700)).await;

    // 断言出口事件序列
    let mut got = Vec::new();
    while let Ok(ev) = input_rx.try_recv() {
        got.push(ev);
    }
    assert_eq!(
        got,
        vec![
            InputEvent::Touch { down: true, x: 400, y: 240 },
            InputEvent::Touch { down: false, x: 400, y: 240 },
            InputEvent::Key { keycode: 19, down: true },  // dpad up
            InputEvent::Key { keycode: 19, down: false },
            InputEvent::Key { keycode: 66, down: true },  // select
            InputEvent::Key { keycode: 66, down: false },
            InputEvent::Key { keycode: 85, down: true },  // 播放/暂停
            InputEvent::Key { keycode: 85, down: false },
            InputEvent::Key { keycode: 87, down: true },  // 下一曲
            InputEvent::Key { keycode: 87, down: false },
        ],
        "出口事件序列（未收录 0x39 应被丢弃）: {got:?}"
    );

    // 泵收尾（letters 源尽 → 终末冲刷 → 正常 Ok 收尾）
    drop(letters_tx);
    // 冲刷期间保持车机在线；提前丢弃对端会触发真实的会话关闭事件。
    let media_report = pump.await.expect("pump join").expect("run_full Ok");
    drop(car);
    assert!(
        media_report.tunnel.identified,
        "iAP2 隧道应同时在线: {:?}",
        media_report.tunnel
    );
}

/// 车机拒绝媒体界面请求后的 modesChanged，输入及投影会话仍应保持。
#[tokio::test]
async fn rejected_modes_after_media_request_preserve_session() {
    use airplay::{labcar::CarIdentity, video::VideoRelayConfig};
    let car = LabCar::spawn_full(LabMode::Lenient, HomekitStorageFile::memory(),
        CarIdentity { reject_modes: true, ..Default::default() }, CarTunnelMode::Live).unwrap();
    let session = airplay::client::connect(car.addr(), HomekitStorageFile::memory(), TIMEOUT).await.unwrap();
    let (ltx, lrx) = tokio::sync::mpsc::channel(1);
    let (vtx, vrx) = tokio::sync::mpsc::channel(1);
    let (itx, irx) = std::sync::mpsc::channel();
    let pump = tokio::spawn(async move {
        tunnel::run_full(&session, lrx, Some((vrx, VideoRelayConfig::default())), Some(itx), None, TIMEOUT, None).await
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    car.input_injector().request_ui_url("nowplaying:");
    tokio::time::sleep(Duration::from_millis(400)).await;
    car.input_injector().send_key(0xB5);
    tokio::time::sleep(Duration::from_millis(400)).await;
    let events: Vec<_> = irx.try_iter().collect();
    assert_eq!(events, vec![
        InputEvent::Key { keycode: 65537, down: true },
        InputEvent::Key { keycode: 65537, down: false },
        InputEvent::Key { keycode: 87, down: true },
        InputEvent::Key { keycode: 87, down: false },
    ]);
    assert_eq!(car.report().modes_rejected, 1);
    assert!(!pump.is_finished(), "control rejection terminated session");
    drop(vtx);
    drop(ltx);
    pump.await.unwrap().unwrap();
}
