//! 车机输入 → AA ch3 InputReport（触摸 + dpad/按键——Phase 2 反向通路）。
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

/// 语义输入事件（AirPlay HID 解码的产物，aahost ch3 的编码输入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// 触摸：绝对坐标（AA 视频流坐标系，800x480），down=false 即 UP。
    Touch { down: bool, x: u32, y: u32 },
    /// 按键：Android keycode（KEYCODE_*），down=false 即抬起。
    Key { keycode: u32, down: bool },
}

/// HID 键盘页用法码 → Android keycode（KeyEvent.keycode 的取值域）。
///
/// 覆盖 dpad/确认/返回/Home 与媒体键（1B 报文里的 ≥0xB0 值按 Consumer 页
/// 解释——键盘页不定义该区间）。未映射用法返回 None（丢弃并计观察）。
pub fn hid_usage_to_android_key(usage: u8) -> Option<u32> {
    match usage {
        0x52 => Some(19),  // KEYCODE_DPAD_UP
        0x51 => Some(20),  // KEYCODE_DPAD_DOWN
        0x50 => Some(21),  // KEYCODE_DPAD_LEFT
        0x4F => Some(22),  // KEYCODE_DPAD_RIGHT
        0x28 => Some(66),  // KEYCODE_ENTER（Select/确认）
        0x29 => Some(4),   // KEYCODE_BACK
        0x4A => Some(3),   // KEYCODE_HOME
        0xCD => Some(85),  // Consumer Play/Pause → KEYCODE_MEDIA_PLAY_PAUSE
        0xB5 => Some(87),  // Consumer Next → KEYCODE_MEDIA_NEXT
        0xB6 => Some(88),  // Consumer Prev → KEYCODE_MEDIA_PREVIOUS
        _ => None,
    }
}

/// 编码 ch3 INPUT_REPORT 消息体（时间戳毫秒 + 单事件）。
///
/// 与 session 历史形态（send_tap）同构：Touch 走 TouchEvent(3)，Key 走
/// KeyEvent(4)——两族都在同一 InputReport 信封里（field1 = 毫秒时戳）。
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
        InputEvent::Touch { down, x, y } => {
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
            push_varint(&mut touch, if *down { 0 } else { 1 }); // DOWN/UP
            tag(&mut report, 1, 0);
            push_varint(&mut report, ts_ms);
            tag(&mut report, 3, 2);
            push_varint(&mut report, touch.len() as u64);
            report.extend_from_slice(&touch);
        }
        InputEvent::Key { keycode, down } => {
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

    /// HID 用法码映射：dpad 四向 + 确认/返回/Home + 媒体三键；未映射 None。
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
        assert_eq!(hid_usage_to_android_key(0x2a), None); // 无映射区间
    }
}
