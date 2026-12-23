//! 车机输入 → AA InputReport（主屏 ch3、仪表屏 ch11）。
//!
//! [`InputEvent`]（语义事件）→ InputReport protobuf 手工编码（字段号见
//! aasdk `service/inputsource/message/*.proto`）：
//! - `TouchEvent`（字段 3）：`pointer_data{x(1), y(2), pointer_id(3)}` +
//!   `action(3)`（DOWN=0 / UP=1——aasdk PointerAction）
//! - `KeyEvent`（字段 4）：`keys[{keycode(1), down(2), metastate(3)}]`
//!
//! HID 用法码 → Android keycode 映射表亦在此（消费方是 airplay 的 HID
//! 解码器——CarPlay 车机的触摸/dpad 报文形态见 docs/wireless-protocol.md
//! §8.11）。

use crate::proto::aap_protobuf::service::media::sink::message::KeyCode;

/// AA 仪表地图放大键。
pub const ZOOM_IN_KEYCODE: u32 = KeyCode::KeycodeZoomIn as u32;
/// AA 仪表地图缩小键。
pub const ZOOM_OUT_KEYCODE: u32 = KeyCode::KeycodeZoomOut as u32;

/// 语义输入事件，由 AA 会话发往相应的输入通道。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// 触摸：绝对坐标（AA 主屏视频流坐标系），down=false 即 UP。
    Touch { down: bool, x: u32, y: u32 },
    /// 当前单指触点移动。
    TouchMove { x: u32, y: u32 },
    /// 车机旋钮的有符号相对步数（AA KEYCODE_ROTARY_CONTROLLER）。
    Rotary { delta: i32 },
    /// 按键：Android keycode（KEYCODE_*），down=false 即抬起。
    Key { keycode: u32, down: bool },
    /// 仪表屏按键，和主屏共用 KeyEvent 编码。
    ClusterKey { keycode: u32, down: bool },
}

/// 车机按键名 → Android keycode（取值 = AA `KeyCode` 枚举的线值）。
///
/// 车机侧的按键经 ch3 `KeyEvent` 送到手机。`65536+` 段是 AA 专有的车机硬按钮
/// （"媒体""导航"模式键等）——SDR 的 `keycodes_supported` 须已声明，手机才会
/// 接受。与 [`hid_usage_to_android_key`] 汇入同一个 [`InputEvent::Key`]。
pub fn named_keycode(name: &str) -> Option<u32> {
    let name = name.trim().to_ascii_lowercase();
    named_special(&name)
        // 文字输入：单个字母 a..z → KEYCODE_A..Z，单个数字 0..9 → KEYCODE_0..9
        .or_else(|| match name.as_bytes() {
            [c @ b'a'..=b'z'] => letter_or_digit(USAGE_PAGE_KEYBOARD, 0x04 + u16::from(c - b'a')),
            [b'0'] => Some(7),
            [c @ b'1'..=b'9'] => letter_or_digit(USAGE_PAGE_KEYBOARD, 0x1D + u16::from(c - b'0')),
            _ => None,
        })
}

/// 有专名的按键（`name` 已去空白、转小写）。
fn named_special(name: &str) -> Option<u32> {
    Some(match name {
        // 车机硬按钮（AA 专有键码）
        "media" => 65537,              // KEYCODE_MEDIA：切到媒体应用
        "nav" | "navigation" => 65538, // KEYCODE_NAVIGATION：切到导航应用
        "radio" => 65539,              // KEYCODE_RADIO
        "phone" => 65540,              // KEYCODE_TEL：切到电话应用
        // 媒体键（控制手机当前的媒体会话）
        "next" => 87,                  // KEYCODE_MEDIA_NEXT
        "prev" => 88,                  // KEYCODE_MEDIA_PREVIOUS
        "play-pause" => 85,            // KEYCODE_MEDIA_PLAY_PAUSE
        "stop" => 86,                  // KEYCODE_MEDIA_STOP
        "play" => 126,                 // KEYCODE_MEDIA_PLAY
        "pause" => 127,                // KEYCODE_MEDIA_PAUSE
        "rewind" => 89,                // KEYCODE_MEDIA_REWIND
        "fast-forward" => 90,          // KEYCODE_MEDIA_FAST_FORWARD
        "record" => 130,               // KEYCODE_MEDIA_RECORD
        // 音量与语音
        "volume-up" => 24,             // KEYCODE_VOLUME_UP
        "volume-down" => 25,           // KEYCODE_VOLUME_DOWN
        "mute" => 91,                  // KEYCODE_MUTE
        "voice" => 84,                 // 车机语音键 → KEYCODE_SEARCH（AA 语音搜索）
        // 导航键（翻看上一张 / 下一张转向卡）
        "nav-prev" | "navigate-previous" => 260, // KEYCODE_NAVIGATE_PREVIOUS
        "nav-next" | "navigate-next" => 261,     // KEYCODE_NAVIGATE_NEXT
        "nav-in" => 262,               // KEYCODE_NAVIGATE_IN（放大）
        "nav-out" => 263,              // KEYCODE_NAVIGATE_OUT（缩小）
        // 常规键
        "home" => 3,
        "back" => 4,
        "call" => 5,
        "endcall" => 6,
        "dpad-up" => 19,
        "dpad-down" => 20,
        "dpad-left" => 21,
        "dpad-right" => 22,
        "dpad-center" => 23,
        "enter" | "select" => 66,
        "search" => 84,
        "menu" => 82,
        "space" => 62,
        "tab" => 61,
        "backspace" | "del" => 67,
        _ => return None,
    })
}

/// HID 用法页：键盘 / 按键页（0x07）。
pub const USAGE_PAGE_KEYBOARD: u16 = 0x07;
/// HID 用法页：Consumer（媒体、音量、语音等控制键，0x0C）。
pub const USAGE_PAGE_CONSUMER: u16 = 0x0C;

/// 一条"车机按键 → 手机键码"的翻译项。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidKey {
    /// HID 用法页。
    pub page: u16,
    /// 页内用法。
    pub usage: u16,
    /// 对应的 Android keycode（= AA `KeyCode` 枚举的线值）。
    pub keycode: u32,
}

const K: u16 = USAGE_PAGE_KEYBOARD;
const C: u16 = USAGE_PAGE_CONSUMER;

/// 车机经 CarPlay HID 送来的按键 → Android 键码。
///
/// 车机 → 手机的输入承载是 HID（`/command` 通道的 `hidSendReport`）。本表覆盖
/// 车机常见会送的全部按键族，供 [`hid_key`] 查表；字母与数字键由
/// [`letter_or_digit`] 按算术映射，不在此列出。
///
/// 媒体键的用法值与 catplay 车机侧的媒体键描述符一致
/// （`vendor/catplay/carplay/catplay_hid/src/media_buttons.rs`）。
pub const HID_KEYS: &[HidKey] = &[
    // ── 键盘页：车机的方向 / 确认 / 返回 / Home ──
    HidKey { page: K, usage: 0x4A, keycode: 3 },   // Home → KEYCODE_HOME
    HidKey { page: K, usage: 0x29, keycode: 4 },   // Escape → KEYCODE_BACK
    HidKey { page: K, usage: 0x4F, keycode: 22 },  // Right Arrow → KEYCODE_DPAD_RIGHT
    HidKey { page: K, usage: 0x50, keycode: 21 },  // Left Arrow → KEYCODE_DPAD_LEFT
    HidKey { page: K, usage: 0x51, keycode: 20 },  // Down Arrow → KEYCODE_DPAD_DOWN
    HidKey { page: K, usage: 0x52, keycode: 19 },  // Up Arrow → KEYCODE_DPAD_UP
    HidKey { page: K, usage: 0x28, keycode: 66 },  // Enter → KEYCODE_ENTER
    HidKey { page: K, usage: 0x2A, keycode: 67 },  // Backspace → KEYCODE_DEL
    HidKey { page: K, usage: 0x2B, keycode: 61 },  // Tab → KEYCODE_TAB
    HidKey { page: K, usage: 0x2C, keycode: 62 },  // Space → KEYCODE_SPACE
    // ── Consumer 页：媒体控制 ──
    HidKey { page: C, usage: 0xB0, keycode: 126 }, // Play → KEYCODE_MEDIA_PLAY
    HidKey { page: C, usage: 0xB1, keycode: 127 }, // Pause → KEYCODE_MEDIA_PAUSE
    HidKey { page: C, usage: 0xCD, keycode: 85 },  // Play/Pause → KEYCODE_MEDIA_PLAY_PAUSE
    HidKey { page: C, usage: 0xB5, keycode: 87 },  // Scan Next Track → KEYCODE_MEDIA_NEXT
    HidKey { page: C, usage: 0xB6, keycode: 88 },  // Scan Previous Track → KEYCODE_MEDIA_PREVIOUS
    HidKey { page: C, usage: 0xB3, keycode: 90 },  // Fast Forward → KEYCODE_MEDIA_FAST_FORWARD
    HidKey { page: C, usage: 0xB4, keycode: 89 },  // Rewind → KEYCODE_MEDIA_REWIND
    HidKey { page: C, usage: 0xB7, keycode: 86 },  // Stop → KEYCODE_MEDIA_STOP
    HidKey { page: C, usage: 0xB2, keycode: 130 }, // Record → KEYCODE_MEDIA_RECORD
    // ── Consumer 页：音量 ──
    HidKey { page: C, usage: 0xE9, keycode: 24 },  // Volume Increment → KEYCODE_VOLUME_UP
    HidKey { page: C, usage: 0xEA, keycode: 25 },  // Volume Decrement → KEYCODE_VOLUME_DOWN
    HidKey { page: C, usage: 0xE2, keycode: 91 },  // Mute → KEYCODE_MUTE
    // ── Consumer 页：语音与导航 ──
    HidKey { page: C, usage: 0xCF, keycode: 84 },    // Voice Command → KEYCODE_SEARCH（AA 语音搜索）
    HidKey { page: C, usage: 0x29E, keycode: 65538 }, // AC Navigation Guidance → KEYCODE_NAVIGATION
    // ── Consumer 页（16 位用法：车机的"主页 / 返回 / 搜索"键）──
    HidKey { page: C, usage: 0x223, keycode: 3 },  // AC Home → KEYCODE_HOME
    HidKey { page: C, usage: 0x224, keycode: 4 },  // AC Back → KEYCODE_BACK
    HidKey { page: C, usage: 0x231, keycode: 84 }, // AC Search → KEYCODE_SEARCH
];

/// 键盘页的字母与数字：HID 0x04..=0x1D = a..z → `KEYCODE_A..Z`（29..=54），
/// 0x1E..=0x26 = 1..9 → `KEYCODE_1..9`（8..=16），0x27 = 0 → `KEYCODE_0`（7）。
pub fn letter_or_digit(page: u16, usage: u16) -> Option<u32> {
    if page != USAGE_PAGE_KEYBOARD {
        return None;
    }
    match usage {
        0x04..=0x1D => Some(29 + u32::from(usage - 0x04)),
        0x1E..=0x26 => Some(8 + u32::from(usage - 0x1E)),
        0x27 => Some(7),
        _ => None,
    }
}

/// HID 用法（页 + 页内用法）→ Android keycode。未收录返回 `None`。
pub fn hid_key(page: u16, usage: u16) -> Option<u32> {
    HID_KEYS
        .iter()
        .find(|k| k.page == page && k.usage == usage)
        .map(|k| k.keycode)
        .or_else(|| letter_or_digit(page, usage))
}

/// 1 字节 HID 报文里的用法码 → Android keycode。
///
/// 页按值域推断（键盘页不定义 ≥0xB0 的用法）：`< 0xB0` 是键盘页，`≥ 0xB0`
/// 是 Consumer 页。未收录返回 `None`。
pub fn hid_usage_to_android_key(usage: u8) -> Option<u32> {
    if usage >= 0xB0 {
        hid_key(USAGE_PAGE_CONSUMER, u16::from(usage))
    } else {
        hid_key(USAGE_PAGE_KEYBOARD, u16::from(usage))
    }
}

/// 翻译表能产出的全部 Android 键码（去重、升序）——SDR 的
/// `keycodes_supported` 据此声明：能翻译过来的键，手机才认。
pub fn translated_keycodes() -> Vec<i32> {
    let mut codes: Vec<i32> = HID_KEYS.iter().map(|k| k.keycode as i32).collect();
    codes.extend((0x04..=0x27).filter_map(|u| letter_or_digit(USAGE_PAGE_KEYBOARD, u)).map(|c| c as i32));
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// 编码 INPUT_REPORT 消息体（时间戳毫秒 + 单事件）。
///
/// 与 session 历史形态（send_tap）同构：Touch 走 TouchEvent(3)，Key 走
/// KeyEvent(4)，旋钮走 RelativeEvent(6)，共用 InputReport 信封（field1 = 毫秒时戳）。
pub fn encode_input_report(ts_ms: u64, ev: &InputEvent) -> Vec<u8> {
    fn push_varint(out: &mut Vec<u8>, mut v: u64) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                break;
            }
            out.push(b | 0x80);
        }
    }
    fn tag(out: &mut Vec<u8>, field: u64, wire: u8) {
        push_varint(out, (field << 3) | wire as u64);
    }
    let mut report = Vec::new();
    match ev {
        InputEvent::Touch { x, y, .. } | InputEvent::TouchMove { x, y } => {
            // TouchEvent.pointer_data（repeated，单指针）
            let mut pointer = Vec::new();
            tag(&mut pointer, 1, 0);
            push_varint(&mut pointer, *x as u64);
            tag(&mut pointer, 2, 0);
            push_varint(&mut pointer, *y as u64);
            tag(&mut pointer, 3, 0);
            push_varint(&mut pointer, 0); // pointer_id
            let mut touch = Vec::new();
            tag(&mut touch, 1, 2);
            push_varint(&mut touch, pointer.len() as u64);
            touch.extend_from_slice(&pointer);
            tag(&mut touch, 3, 0);
            let action = match ev {
                InputEvent::Touch { down: true, .. } => 0,
                InputEvent::Touch { down: false, .. } => 1,
                _ => 2,
            };
            push_varint(&mut touch, action);
            tag(&mut report, 1, 0);
            push_varint(&mut report, ts_ms);
            tag(&mut report, 3, 2);
            push_varint(&mut report, touch.len() as u64);
            report.extend_from_slice(&touch);
        }
        InputEvent::Rotary { delta } => {
            use crate::proto::aap_protobuf::service::inputsource::message::{
                relative_event::Rel, InputReport, RelativeEvent,
            };
            use prost::Message;
            return InputReport {
                timestamp: ts_ms,
                relative_event: Some(RelativeEvent {
                    data: vec![Rel { keycode: 65536, delta: *delta }],
                }),
                ..Default::default()
            }.encode_to_vec();
        }
        InputEvent::Key { keycode, down } | InputEvent::ClusterKey { keycode, down } => {
            // KeyEvent.keys[{keycode, down, metastate}]
            let mut key = Vec::new();
            tag(&mut key, 1, 0);
            push_varint(&mut key, *keycode as u64);
            tag(&mut key, 2, 0);
            push_varint(&mut key, *down as u64);
            tag(&mut key, 3, 0);
            push_varint(&mut key, 0); // metastate
            let mut key_event = Vec::new();
            tag(&mut key_event, 1, 2);
            push_varint(&mut key_event, key.len() as u64);
            key_event.extend_from_slice(&key);
            tag(&mut report, 1, 0);
            push_varint(&mut report, ts_ms);
            tag(&mut report, 4, 2);
            push_varint(&mut report, key_event.len() as u64);
            report.extend_from_slice(&key_event);
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 触摸编码：结构回读（Tag-Length-Value 手工解析对拍）。
    #[test]
    fn touch_report_roundtrip() {
        let body = encode_input_report(1234, &InputEvent::Touch { down: true, x: 400, y: 240 });
        // field1 varint = 1234
        assert_eq!(&body[0..3], &[0x08, 0xd2, 0x09]);
        // field3（tag 0x1a）LEN——负载含 TouchEvent{pointer(x=400,y=240,pid=0), action=0}
        assert_eq!(body[3], 0x1a);
        let len = body[4] as usize; // 触摸负载 < 128B
        let touch = &body[5..5 + len];
        // TouchEvent.field1 pointer：[0a 08] + Pointer{x=400(0x90 0x03), y=240(0xf0 0x01), pid=0}
        assert!(touch.starts_with(&[0x0a, 0x08, 0x08, 0x90, 0x03, 0x10, 0xf0, 0x01, 0x18, 0x00]));
        // TouchEvent.field3 action = 0（DOWN）
        assert!(touch.ends_with(&[0x18, 0x00]));
        assert_eq!(body.len(), 5 + len);
    }

    /// 按键编码：KeyEvent(4) 族 + DOWN/UP 两态。
    #[test]
    fn key_report_fields() {
        let body = encode_input_report(99, &InputEvent::Key { keycode: 19, down: true });
        // field1 varint=99 单字节（[08 63]）→ field4 tag 0x22 在 body[2]
        assert_eq!(&body[0..2], &[0x08, 0x63]);
        assert_eq!(body[2], 0x22);
        let len = body[3] as usize;
        let ke = &body[4..4 + len];
        // KeyEvent.field1 Key{x19, down=1, metastate=0}（6B）
        assert!(ke.starts_with(&[0x0a, 0x06, 0x08, 0x13, 0x10, 0x01, 0x18, 0x00]));
        assert_eq!(body.len(), 4 + len);

        let up = encode_input_report(100, &InputEvent::Key { keycode: 19, down: false });
        // UP：down=0
        assert!(up.windows(2).any(|w| w == [0x10, 0x00]));
    }

    /// HID 用法码映射：dpad 四向 + 确认/返回/Home + 媒体三键（原有映射保持
    /// 不变）；未收录的用法 None。
    #[test]
    fn hid_key_map() {
        assert_eq!(hid_usage_to_android_key(0x52), Some(19));
        assert_eq!(hid_usage_to_android_key(0x51), Some(20));
        assert_eq!(hid_usage_to_android_key(0x50), Some(21));
        assert_eq!(hid_usage_to_android_key(0x4f), Some(22));
        assert_eq!(hid_usage_to_android_key(0x28), Some(66));
        assert_eq!(hid_usage_to_android_key(0x29), Some(4));
        assert_eq!(hid_usage_to_android_key(0x4a), Some(3));
        assert_eq!(hid_usage_to_android_key(0xcd), Some(85));
        assert_eq!(hid_usage_to_android_key(0xb5), Some(87));
        assert_eq!(hid_usage_to_android_key(0xb6), Some(88));
        assert_eq!(hid_usage_to_android_key(0x00), None);
        assert_eq!(hid_usage_to_android_key(0x39), None); // Caps Lock：未收录
        assert_eq!(hid_usage_to_android_key(0xE0), None); // Consumer 0xE0（Volume）：未收录
    }

    /// 媒体控制键全族：播放 / 暂停 / 播放暂停 / 下一曲 / 上一曲 / 快进 / 快退 /
    /// 停止，与 catplay 车机侧媒体键描述符（media_buttons.rs）的用法值逐项对上。
    #[test]
    fn all_carplay_media_buttons_are_translated() {
        let cases = [
            (0xB0u8, 126u32, "Play"),
            (0xB1, 127, "Pause"),
            (0xCD, 85, "Play/Pause"),
            (0xB5, 87, "Next Track"),
            (0xB6, 88, "Previous Track"),
            (0xB3, 90, "Fast Forward"),
            (0xB4, 89, "Rewind"),
            (0xB7, 86, "Stop"),
            (0xB2, 130, "Record"),
        ];
        for (usage, keycode, name) in cases {
            assert_eq!(hid_usage_to_android_key(usage), Some(keycode), "{name}");
        }
    }

    /// 音量 / 语音 / 导航，以及 16 位用法（车机的主页 / 返回 / 搜索键）。
    #[test]
    fn volume_voice_and_navigation_keys_are_translated() {
        assert_eq!(hid_usage_to_android_key(0xE9), Some(24), "音量 +");
        assert_eq!(hid_usage_to_android_key(0xEA), Some(25), "音量 −");
        assert_eq!(hid_usage_to_android_key(0xE2), Some(91), "静音");
        assert_eq!(hid_usage_to_android_key(0xCF), Some(84), "语音命令 → 搜索键（真机实测）");
        assert_eq!(hid_usage_to_android_key(0x9E), None, "单字节 0x9E 不是导航指引（那是 16 位用法）");
        assert_eq!(hid_key(USAGE_PAGE_CONSUMER, 0x29E), Some(65538), "AC Navigation Guidance → 导航键");
        assert_eq!(hid_key(USAGE_PAGE_CONSUMER, 0x223), Some(3), "AC Home");
        assert_eq!(hid_key(USAGE_PAGE_CONSUMER, 0x224), Some(4), "AC Back");
        assert_eq!(hid_key(USAGE_PAGE_CONSUMER, 0x231), Some(84), "AC Search");
    }

    /// 文字输入：字母 a..z、数字 1..9 / 0、空格、退格、制表。
    #[test]
    fn letters_and_digits_are_translated() {
        assert_eq!(hid_usage_to_android_key(0x04), Some(29), "a → KEYCODE_A");
        assert_eq!(hid_usage_to_android_key(0x1D), Some(54), "z → KEYCODE_Z");
        assert_eq!(hid_usage_to_android_key(0x1E), Some(8), "1 → KEYCODE_1");
        assert_eq!(hid_usage_to_android_key(0x27), Some(7), "0 → KEYCODE_0");
        assert_eq!(hid_usage_to_android_key(0x2C), Some(62), "空格");
        assert_eq!(hid_usage_to_android_key(0x2A), Some(67), "退格");
        assert_eq!(hid_usage_to_android_key(0x2B), Some(61), "制表");
    }

    /// 能翻译的键码全部可枚举、无重复、升序——SDR 的键码声明与它一致。
    #[test]
    fn translated_keycodes_are_unique_and_sorted() {
        let codes = translated_keycodes();
        let mut sorted = codes.clone();
        sorted.sort_unstable();
        assert_eq!(codes, sorted);
        for pair in codes.windows(2) {
            assert_ne!(pair[0], pair[1], "键码重复");
        }
        for must in [3, 4, 19, 24, 25, 29, 54, 61, 62, 66, 67, 84, 85, 86, 87, 88, 89, 90, 91, 126, 127, 130, 65538] {
            assert!(codes.contains(&must), "缺少键码 {must}");
        }
    }

    /// 按键名表：车机"媒体""导航"硬按钮与标准媒体键的线值（AA KeyCode 枚举）。
    #[test]
    fn named_keycodes_match_aa_enum() {
        assert_eq!(named_keycode("media"), Some(65537));
        assert_eq!(named_keycode("nav"), Some(65538));
        assert_eq!(named_keycode("NAVIGATION"), Some(65538), "大小写不敏感");
        assert_eq!(named_keycode("next"), Some(87));
        assert_eq!(named_keycode("prev"), Some(88));
        assert_eq!(named_keycode("play-pause"), Some(85));
        assert_eq!(named_keycode("play"), Some(126));
        assert_eq!(named_keycode("pause"), Some(127));
        assert_eq!(named_keycode("nav-next"), Some(261));
        assert_eq!(named_keycode("back"), Some(4));
        assert_eq!(named_keycode("voice"), Some(84));
        assert_eq!(named_keycode("search"), Some(84));
        assert_eq!(named_keycode("volume-up"), Some(24));
        assert_eq!(named_keycode("mute"), Some(91));
        assert_eq!(named_keycode("stop"), Some(86));
        assert_eq!(named_keycode("rewind"), Some(89));
        assert_eq!(named_keycode("fast-forward"), Some(90));
        assert_eq!(named_keycode("a"), Some(29), "字母 a → KEYCODE_A");
        assert_eq!(named_keycode("Z"), Some(54), "字母 z → KEYCODE_Z");
        assert_eq!(named_keycode("0"), Some(7));
        assert_eq!(named_keycode("9"), Some(16));
        assert_eq!(named_keycode("space"), Some(62));
        assert_eq!(named_keycode("bogus"), None);
        // 车机硬按钮与标准媒体键都在 SDR 声明的键码表里（手机只接受已声明的键）
        let declared = [
            1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 81,
            84, 85, 87, 88, 126, 127, 268, 269, 270, 271, 65536, 65537, 65538, 65540,
        ];
        for name in ["media", "nav", "next", "prev", "play-pause", "play", "pause", "home", "back", "search"] {
            let code = named_keycode(name).unwrap();
            assert!(declared.contains(&(code as i32)), "{name} = {code} 未在 SDR 键码表中声明");
        }
    }
}
