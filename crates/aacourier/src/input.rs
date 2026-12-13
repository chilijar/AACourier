//! 车机侧输入注入：模拟车机的按键与触摸，经会话的输入通道（ch3）送到手机。
//!
//! 注入文件每行一条指令；注入线程轮询该文件，读到内容即先清空再逐行执行
//! （"消费即清空"——与 aahost 的 AATAPFILE、labcar 的 AAHIDFILE 同一约定，
//! 所以同一条指令连续写两次也各算一次）：
//!
//! | 写法 | 含义 |
//! |---|---|
//! | `tap x,y`（或直接写 `x,y`） | 在视频流坐标 (x,y) 点击一次 |
//! | `key <按键名>` | 按一下 |
//! | `keydown <按键名>` / `keyup <按键名>` | 只按下 / 只抬起 |
//! | `keyframe [main\|cluster]` | 请手机补发一个关键帧（默认主屏；`cluster` = 仪表显示屏。
//! 调试用；车机会话接入时转发泵会自动请求） |
//!
//! 按键名可以是 Android 键码数字，或 [`aahost::input::named_keycode`] 表里的
//! 名字——车机硬按钮 `media` / `nav`，媒体键 `next` / `prev` / `play-pause` /
//! `play` / `pause`，导航键 `nav-prev` / `nav-next`，常规键 `home` / `back` /
//! `search` / `dpad-*` 等。
//!
//! 真车上这些事件来自 CarPlay 的 HID 通路（`airplay::input` 解码触摸与
//! 用法码）；两条来源汇入同一个 [`InputEvent`] 入口，会话层不区分。`keyframe`
//! 不是输入，走 AA 会话的控制通道（[`SessionControl`]）。

use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

use aahost::input::{named_keycode, InputEvent};
use aahost::session::SessionControl;

/// 主屏画面所在的 AA 通道（服务发现里的视频服务）。
const MAIN_VIDEO_CHANNEL: u8 = 2;
/// 仪表显示屏画面所在的 AA 通道。
const CLUSTER_VIDEO_CHANNEL: u8 = aahost::session::CLUSTER_VIDEO_CHANNEL;

/// 轮询注入文件的间隔。
const POLL: Duration = Duration::from_millis(100);
/// 按下与抬起之间的间隔（真机上两份 HID 报文之间也有自然间隔）。
const PRESS_HOLD: Duration = Duration::from_millis(60);

/// 一条注入指令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// 在视频流坐标点击一次。
    Tap(u32, u32),
    /// 按一下（按下 + 抬起）。
    KeyPress(u32),
    /// 只按下。
    KeyDown(u32),
    /// 只抬起。
    KeyUp(u32),
    /// 请手机补发一个关键帧（`cluster` = 仪表显示屏，否则是主屏）。
    Keyframe { cluster: bool },
}

/// 按键名或键码数字 → Android keycode。
pub fn resolve_key(token: &str) -> Option<u32> {
    if let Ok(code) = token.trim().parse::<u32>() {
        return Some(code);
    }
    named_keycode(token)
}

/// 解析一行注入指令（空行与 `#` 注释返回 None）。
pub fn parse_line(line: &str) -> Option<Result<Command, String>> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (verb, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let rest = rest.trim();
    match verb.to_ascii_lowercase().as_str() {
        "tap" => parse_tap(rest),
        "key" => parse_key(rest, Command::KeyPress),
        "keydown" => parse_key(rest, Command::KeyDown),
        "keyup" => parse_key(rest, Command::KeyUp),
        "keyframe" if rest.is_empty() => Some(Ok(Command::Keyframe { cluster: false })),
        "keyframe" if rest == "main" => Some(Ok(Command::Keyframe { cluster: false })),
        "keyframe" if rest == "cluster" => Some(Ok(Command::Keyframe { cluster: true })),
        _ if line.contains(',') => parse_tap(line),
        _ => Some(Err(format!("无法识别的指令 {line:?}"))),
    }
}

fn parse_tap(text: &str) -> Option<Result<Command, String>> {
    match text.trim().split_once(',') {
        Some((x, y)) if x.trim().parse::<u32>().is_ok() && y.trim().parse::<u32>().is_ok() => {
            let x = x.trim().parse().ok()?;
            let y = y.trim().parse().ok()?;
            Some(Ok(Command::Tap(x, y)))
        }
        _ => Some(Err(format!("点击坐标应为 x,y（两个非负整数），收到 {text:?}"))),
    }
}

fn parse_key(text: &str, make: fn(u32) -> Command) -> Option<Result<Command, String>> {
    match resolve_key(text) {
        Some(code) => Some(Ok(make(code))),
        None => Some(Err(format!("未知按键 {text:?}"))),
    }
}

/// 把一条指令展开为按顺序发出的事件。
pub fn events(cmd: Command) -> Vec<InputEvent> {
    match cmd {
        Command::Tap(x, y) => vec![
            InputEvent::Touch { down: true, x, y },
            InputEvent::Touch { down: false, x, y },
        ],
        Command::KeyPress(code) => vec![
            InputEvent::Key { keycode: code, down: true },
            InputEvent::Key { keycode: code, down: false },
        ],
        Command::KeyDown(code) => vec![InputEvent::Key { keycode: code, down: true }],
        Command::KeyUp(code) => vec![InputEvent::Key { keycode: code, down: false }],
        // 不是输入事件：经会话控制通道下发（见 inject）
        Command::Keyframe { .. } => vec![],
    }
}

/// 起注入线程：轮询 `path`，读到内容即清空并逐行执行，事件送到 `tx`，
/// `keyframe` 指令送到 `control`。
///
/// 目标会话可能还没建立或刚断开——两个槽位装的都是"当前会话的发送端"，
/// 断开期间的指令照常消费并丢弃，不会积压到下一次连接。
pub fn spawn(
    path: PathBuf,
    tx: std::sync::Arc<std::sync::Mutex<Option<Sender<InputEvent>>>>,
    control: std::sync::Arc<std::sync::Mutex<Option<Sender<SessionControl>>>>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("input-injector".into())
        .spawn(move || loop {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if !text.trim().is_empty() {
                    // 先清空再执行：执行期间写入的新指令留到下一轮
                    let _ = std::fs::write(&path, "");
                    for line in text.lines() {
                        inject(line, &tx, &control);
                    }
                }
            }
            std::thread::sleep(POLL);
        })
        .expect("spawn input injector")
}

/// 执行一行：解析 → 依次发送事件（每个事件之间留出间隔）。
fn inject(
    line: &str,
    tx: &std::sync::Arc<std::sync::Mutex<Option<Sender<InputEvent>>>>,
    control: &std::sync::Arc<std::sync::Mutex<Option<Sender<SessionControl>>>>,
) {
    let Some(cmd) = parse_line(line) else { return };
    let cmd = match cmd {
        Ok(cmd) => cmd,
        Err(e) => {
            eprintln!("[aacourier] 输入指令未执行：{e}");
            return;
        }
    };
    if let Command::Keyframe { cluster } = cmd {
        let channel = if cluster { CLUSTER_VIDEO_CHANNEL } else { MAIN_VIDEO_CHANNEL };
        let sent = control
            .lock()
            .unwrap()
            .as_ref()
            .map(|tx| tx.send(SessionControl::VideoKeyframe { channel }).is_ok())
            .unwrap_or(false);
        if sent {
            eprintln!(
                "[aacourier] 已请求手机补发{}关键帧",
                if cluster { "仪表屏" } else { "主屏" }
            );
        } else {
            eprintln!("[aacourier] 关键帧请求未送达（当前没有会话）：{line:?}");
        }
        return;
    }
    let evs = events(cmd);
    let press = matches!(cmd, Command::Tap(..) | Command::KeyPress(..));
    for (i, ev) in evs.iter().enumerate() {
        let sent = tx
            .lock()
            .unwrap()
            .as_ref()
            .map(|tx| tx.send(*ev).is_ok())
            .unwrap_or(false);
        if !sent {
            eprintln!("[aacourier] 输入指令未送达（当前没有会话）：{line:?}");
            return;
        }
        if press && i + 1 < evs.len() {
            std::thread::sleep(PRESS_HOLD);
        }
    }
    eprintln!("[aacourier] 已注入 {cmd:?}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_taps_in_both_forms() {
        assert_eq!(parse_line("tap 128,154"), Some(Ok(Command::Tap(128, 154))));
        assert_eq!(parse_line("128,154"), Some(Ok(Command::Tap(128, 154))));
        assert_eq!(parse_line("tap 12, 34"), Some(Ok(Command::Tap(12, 34))));
        assert!(matches!(parse_line("tap 12"), Some(Err(_))));
        assert!(matches!(parse_line("tap a,b"), Some(Err(_))));
    }

    /// 车机的"媒体""导航"硬按钮与媒体键。
    #[test]
    fn parses_car_buttons_and_media_keys() {
        assert_eq!(parse_line("key media"), Some(Ok(Command::KeyPress(65537))));
        assert_eq!(parse_line("key nav"), Some(Ok(Command::KeyPress(65538))));
        assert_eq!(parse_line("key play-pause"), Some(Ok(Command::KeyPress(85))));
        assert_eq!(parse_line("key next"), Some(Ok(Command::KeyPress(87))));
        assert_eq!(parse_line("key 87"), Some(Ok(Command::KeyPress(87))), "数字 = 键码");
        assert_eq!(parse_line("KEYDOWN dpad-up"), Some(Ok(Command::KeyDown(19))));
        assert_eq!(parse_line("keyup back"), Some(Ok(Command::KeyUp(4))));
        assert!(matches!(parse_line("key wat"), Some(Err(_))));
    }

    /// `keyframe` 不是按键：解析成独立指令，不产生输入事件；可选 `main` / `cluster`。
    #[test]
    fn parses_keyframe_request() {
        assert_eq!(parse_line("keyframe"), Some(Ok(Command::Keyframe { cluster: false })));
        assert_eq!(parse_line("keyframe main"), Some(Ok(Command::Keyframe { cluster: false })));
        assert_eq!(parse_line("keyframe cluster"), Some(Ok(Command::Keyframe { cluster: true })));
        assert!(events(Command::Keyframe { cluster: true }).is_empty());
        assert!(matches!(parse_line("keyframe 2"), Some(Err(_))), "只接受 main / cluster");
    }

    #[test]
    fn skips_blank_and_comment_lines() {
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("   "), None);
        assert_eq!(parse_line("# 点一下应用图块"), None);
    }

    /// 走真实文件与轮询线程：同一条指令连续写两次各算一次，多行按序执行，
    /// 处理后文件被清空（消费即清空）。
    ///
    /// 回归防护：首版按"文件偏移量"找新内容，重写成不短于旧偏移量的内容时
    /// 整条指令被漏读（模拟器实测 5 条只送达 2 条）。
    #[test]
    fn injector_consumes_every_rewrite_of_the_file() {
        use std::sync::{mpsc, Arc, Mutex};
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("aacourier-test-{}-injector", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("inject");
        std::fs::write(&path, "").unwrap();
        let slot: Arc<Mutex<Option<Sender<InputEvent>>>> = Arc::new(Mutex::new(None));
        let (tx, rx) = mpsc::channel();
        *slot.lock().unwrap() = Some(tx);
        let control: Arc<Mutex<Option<Sender<SessionControl>>>> = Arc::new(Mutex::new(None));
        spawn(path.clone(), Arc::clone(&slot), control);

        let take = |n: usize| {
            let mut got = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while got.len() < n {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "只收到 {} 条，期望 {n} 条", got.len());
                if let Ok(ev) = rx.recv_timeout(left.min(Duration::from_millis(200))) {
                    got.push(ev);
                }
            }
            got
        };
        let press = |code: u32| {
            vec![
                InputEvent::Key { keycode: code, down: true },
                InputEvent::Key { keycode: code, down: false },
            ]
        };
        // 同一条指令写两次：各算一次
        std::fs::write(&path, "key next\n").unwrap();
        assert_eq!(take(2), press(87));
        std::fs::write(&path, "key next\n").unwrap();
        assert_eq!(take(2), press(87));
        // 更短的指令接在后面（长度短于上一条）
        std::fs::write(&path, "key prev\n").unwrap();
        assert_eq!(take(2), press(88));
        // 多行按序
        std::fs::write(&path, "tap 10,20\n# 注释行\nkey play-pause\n").unwrap();
        assert_eq!(
            take(4),
            vec![
                InputEvent::Touch { down: true, x: 10, y: 20 },
                InputEvent::Touch { down: false, x: 10, y: 20 },
                InputEvent::Key { keycode: 85, down: true },
                InputEvent::Key { keycode: 85, down: false },
            ]
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "", "处理后文件应被清空");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 按一下 = 按下 + 抬起两条事件；点击同理（同一点位）。
    #[test]
    fn press_expands_to_down_and_up() {
        assert_eq!(
            events(Command::KeyPress(65538)),
            vec![
                InputEvent::Key { keycode: 65538, down: true },
                InputEvent::Key { keycode: 65538, down: false },
            ]
        );
        assert_eq!(
            events(Command::Tap(10, 20)),
            vec![
                InputEvent::Touch { down: true, x: 10, y: 20 },
                InputEvent::Touch { down: false, x: 10, y: 20 },
            ]
        );
        assert_eq!(events(Command::KeyUp(3)), vec![InputEvent::Key { keycode: 3, down: false }]);
    }
}
