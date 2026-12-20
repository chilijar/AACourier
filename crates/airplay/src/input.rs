//! # input — Phase 2 反向通路：CarPlay HID 报文 → AA 输入事件
//!
//! 车机 → 手机的输入承载是 **HID**（`/command` 通道的 `hidSendReport`），
//! 报文格式随车机在 `/info.hidDevices[].hidDescriptor` 自声明。本解码器
//! 实现社区实证的主流形态（docs/wireless-protocol.md §8.11）：
//!
//! - **触摸**（Audi `eso_touchScreen` 同款 5B 绝对坐标）：
//!   `[tip<<7 | 保留][X u16 LE][Y u16 LE]`——tip=1 按下 / 0 抬起；
//! - **按键**（1B 用法码）：`[usage]` 按下，`[0x00]` 抬起（释放上一键——
//!   解码器有状态）；`< 0xB0` 按键盘页解释（0x52 上/0x51 下/0x50 左/0x4F 右/
//!   0x28 确认/0x29 返回/0x4A Home/字母数字…），`≥ 0xB0` 按 Consumer 页解释
//!   （0xCD 播放暂停/0xB5 下一曲/0xB6 上一曲/0xB0 播放/0xB1 暂停/0xB3 快进/
//!   0xB4 快退/0xB7 停止/0xE9 0xEA 0xE2 音量/0xCF 语音 → 搜索键）；
//! - **按键**（2B 小端 16 位用法）：Consumer 页扩展用法（0x223 主页/0x224
//!   返回/0x231 搜索/0x29E 导航指引），`[0x00, 0x00]` 抬起；
//! - **按键**（1B 数组索引，需 [`HidDecoder::with_media_buttons`]）：catplay
//!   车机侧媒体键描述符的形态（1..=6 = 播放/暂停/播放暂停/下一曲/上一曲/
//!   导航指引）。全表见 [`aahost::input::HID_KEYS`]。
//!
//! 解码产物是语义事件 [`InputEvent`]（Android keycode 域）——编码进
//! ch3 InputReport 由 [`aahost::input::encode_input_report`] 完成。
//! Siri 键**不走 HID**（`requestSiri` 命令——真车注意），夜间模式走
//! `setNightMode`。

use aahost::input::{hid_key, hid_usage_to_android_key, InputEvent, USAGE_PAGE_CONSUMER};

/// catplay 车机侧媒体键描述符的报文形态：1 字节"数组索引"报文，值是描述符里
/// 用法表的序号而不是用法本身（`vendor/catplay/carplay/
/// catplay_hid/src/media_buttons.rs`——`Data, Array, Absolute`）。
///
/// | 字节 | 用法 | 键 |
/// |---|---|---|
/// | 0 | — | 松开 |
/// | 1 / 2 / 3 | 0xB0 / 0xB1 / 0xCD | 播放 / 暂停 / 播放暂停 |
/// | 4 / 5 | 0xB5 / 0xB6 | 下一曲 / 上一曲 |
/// | 6 | 0x29E | 导航指引（车机"导航"键） |
const MEDIA_BUTTON_ARRAY: [u32; 6] = [126, 127, 85, 87, 88, 65538];

/// HID 报文解码器（有状态——键盘报文的"释放 = 0x00"需要记上一用法）。
#[derive(Debug)]
pub struct HidDecoder {
    /// 上一条按下报文翻译出的键码，供 0x00 释放报文使用。
    last_key: Option<u32>,
    /// 兼容 catplay 媒体键描述符的数组索引报文（见 [`MEDIA_BUTTON_ARRAY`]）。
    ///
    /// 默认关闭：该形态下字节 1..=6 是媒体键序号，与"原始用法码"形态里的
    /// 键盘字母 a..f（0x04..=0x06）冲突。按车机在 `/info.hidDevices[]`
    /// 声明的描述符选择——v1 不读描述符，由调用方显式开启。
    media_buttons: bool,
}

impl Default for HidDecoder {
    fn default() -> Self {
        Self { last_key: None, media_buttons: false }
    }
}

impl HidDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开启 catplay 媒体键描述符兼容（数组索引报文）。
    pub fn with_media_buttons(mut self) -> Self {
        self.media_buttons = true;
        self
    }

    /// 解码一条 `hidSendReport` 报文；无法识别的形态返回 None（观察不中断）。
    ///
    /// - 5 字节：触摸绝对坐标；
    /// - 1 字节：`[usage]` 按下（`< 0xB0` 键盘页、`≥ 0xB0` Consumer 页），
    ///   `[0x00]` 抬起；
    /// - 2 字节：小端 16 位用法（Consumer 页扩展用法，如 AC Home 0x223），
    ///   `[0x00, 0x00]` 抬起。
    pub fn decode(&mut self, report: &[u8]) -> Option<InputEvent> {
        match report.len() {
            5 => {
                // 触摸（绝对坐标 5B）：tip = byte0 bit7
                let tip = report[0] & 0x80 != 0;
                let x = u16::from_le_bytes([report[1], report[2]]) as u32;
                let y = u16::from_le_bytes([report[3], report[4]]) as u32;
                Some(InputEvent::Touch { down: tip, x, y })
            }
            1 => {
                let usage = report[0];
                if usage == 0 {
                    return self.release();
                }
                let keycode = if self.media_buttons {
                    u16::from(usage).checked_sub(1)
                        .and_then(|i| MEDIA_BUTTON_ARRAY.get(usize::from(i)).copied())
                        .or_else(|| hid_usage_to_android_key(usage))
                } else {
                    hid_usage_to_android_key(usage)
                }?;
                self.press(keycode)
            }
            2 => {
                let usage = u16::from_le_bytes([report[0], report[1]]);
                if usage == 0 {
                    return self.release();
                }
                let keycode = hid_key(USAGE_PAGE_CONSUMER, usage)?;
                self.press(keycode)
            }
            _ => None,
        }
    }

    fn press(&mut self, keycode: u32) -> Option<InputEvent> {
        self.last_key = Some(keycode);
        Some(InputEvent::Key { keycode, down: true })
    }

    fn release(&mut self) -> Option<InputEvent> {
        let keycode = self.last_key.take()?;
        Some(InputEvent::Key { keycode, down: false })
    }
}

/// 车机 HID 描述符中已知的报文布局。
#[derive(Clone, Copy)]
pub(crate) enum ReportLayout {
    TouchSlots,
    SingleTouch,
    Knob,
    MediaArray,
}

impl ReportLayout {
    /// 按设备声明的 usage 与字段布局识别，不按厂商、设备名或 UUID 判断。
    pub(crate) fn from_descriptor(descriptor: &[u8]) -> Option<Self> {
        let has = |bytes: &[u8]| descriptor.windows(bytes.len()).any(|item| item == bytes);
        match descriptor {
            [0x05, 0x0d, 0x09, 0x04, 0xa1, 0x01, ..]
                if descriptor.windows(2).filter(|w| *w == [0x09, 0x22]).count() == 2
                    && has(&[0x09, 0x38, 0x75, 8, 0x95, 1, 0x81, 2])
                    && has(&[0x09, 0x33, 0x75, 1, 0x95, 1, 0x81, 2]) => Some(Self::TouchSlots),
            // 单触点：Touch bit0、7 位 padding，随后 X/Y 各占 16 位。
            [0x05, 0x0d, 0x09, 0x04, 0xa1, 0x01, ..]
                if has(&[0x09, 0x33, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 1, 0x81, 2,
                         0x75, 7, 0x95, 1, 0x81, 1, 0x05, 1, 0x09, 0x30])
                    && has(&[0x09, 0x31])
                    && descriptor.windows(6).filter(|w| *w == [0x75, 16, 0x95, 1, 0x81, 2]).count() == 2
                    => Some(Self::SingleTouch),
            [0x05, 1, 0x09, 8, 0xa1, 1, ..]
                if has(&[0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 8, 0x95, 1, 0x81, 6])
                    && has(&[0x05, 9, 0x09, 1]) => Some(Self::Knob),
            [0x05, 0x0c, 0x09, 1, 0xa1, 1, ..]
                if has(&[0x0a, 0, 0, 0x0a, 0xb0, 0, 0x0a, 0xb1, 0, 0x0a, 0xcd, 0,
                        0x0a, 0xb5, 0, 0x0a, 0xb6, 0, 0x0a, 0x9e, 2])
                    && has(&[0x75, 8, 0x95, 1, 0x81, 0]) => Some(Self::MediaArray),
            _ => None,
        }
    }
}

/// 已识别布局的触点、旋钮与媒体键状态。
#[derive(Default)]
pub(crate) struct CarInput {
    touch: Option<(u8, u32, u32)>,
    knob_buttons: u8,
    media: HidDecoder,
}

impl CarInput {
    pub(crate) fn decode(&mut self, layout: ReportLayout, report: &[u8], out: &mut Vec<InputEvent>) {
        match (layout, report) {
            (ReportLayout::SingleTouch, [flags, xl, xh, yl, yh]) => {
                let x = u32::from(u16::from_le_bytes([*xl, *xh]));
                let y = u32::from(u16::from_le_bytes([*yl, *yh]));
                if flags & 1 != 0 {
                    match self.touch.replace((0, x, y)) {
                        None => out.push(InputEvent::Touch { down: true, x, y }),
                        Some((_, px, py)) if (px, py) != (x, y) => out.push(InputEvent::TouchMove { x, y }),
                        _ => {}
                    }
                } else if let Some((_, x, y)) = self.touch.take() {
                    out.push(InputEvent::Touch { down: false, x, y });
                }
            }
            (ReportLayout::TouchSlots, data) if data.len() == 12 => {
                let contacts = data.chunks_exact(6);
                if let Some((id, x, y)) = self.touch {
                    // AA currently uses one pointer. Follow the same slot until it lifts.
                    if !contacts.clone().any(|c| c[0] == id && c[1] & 1 != 0) {
                        out.push(InputEvent::Touch { down: false, x, y });
                        self.touch = None;
                    }
                }
                let active = self.touch.map(|(id, _, _)| id);
                if let Some(c) = contacts.filter(|c| c[1] & 1 != 0)
                    .find(|c| active.is_none_or(|id| c[0] == id)) {
                    let x = u16::from_le_bytes([c[2], c[3]]) as u32;
                    let y = u16::from_le_bytes([c[4], c[5]]) as u32;
                    let previous = self.touch.replace((c[0], x, y));
                    match previous {
                        None => out.push(InputEvent::Touch { down: true, x, y }),
                        Some((_, old_x, old_y)) if (old_x, old_y) != (x, y) => out.push(InputEvent::TouchMove { x, y }),
                        _ => {}
                    }
                }
            }
            (ReportLayout::Knob, [buttons, axes @ .., wheel]) if axes.is_empty() || axes.len() == 2 => {
                for (mask, keycode) in [(1, 23), (2, 3), (4, 4)] {
                    if (buttons ^ self.knob_buttons) & mask != 0 {
                        out.push(InputEvent::Key { keycode, down: buttons & mask != 0 });
                    }
                }
                self.knob_buttons = *buttons;
                if *wheel != 0 {
                    out.push(InputEvent::Rotary { delta: i32::from(*wheel as i8) });
                }
                for (&axis, (negative, positive)) in axes.iter().zip([(21, 22), (19, 20)]) {
                    let delta = axis as i8;
                    if delta != 0 {
                        let keycode = if delta < 0 { negative } else { positive };
                        out.extend([InputEvent::Key { keycode, down: true }, InputEvent::Key { keycode, down: false }]);
                    }
                }
            }
            (ReportLayout::MediaArray, [index]) => {
                let key = match index {
                    7 => self.media.press(90),
                    8 => self.media.press(89),
                    0 => self.media.release(),
                    1..=6 => self.media.press(MEDIA_BUTTON_ARRAY[usize::from(*index - 1)]),
                    _ => None,
                };
                out.extend(key);
            }
            _ => {}
        }
    }
}

/// 将车机绝对触摸坐标映射到 AA 视频画布。
pub(crate) fn scale_touch(event: InputEvent, from: (u32, u32), to: (u32, u32)) -> InputEvent {
    let scale = |v: u32, src: u32, dst: u32| {
        if src == 0 || dst == 0 { return v; }
        (u64::from(v.min(src)) * u64::from(dst) / u64::from(src)).min(u64::from(dst - 1)) as u32
    };
    match event {
        InputEvent::Touch { down, x, y } => InputEvent::Touch { down, x: scale(x, from.0, to.0), y: scale(y, from.1, to.1) },
        InputEvent::TouchMove { x, y } => InputEvent::TouchMove { x: scale(x, from.0, to.0), y: scale(y, from.1, to.1) },
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diplay_touch_uses_one_slot_and_releases_at_the_previous_position() {
        let mut decoder = CarInput::default();
        let mut events = Vec::new();
        decoder.decode(ReportLayout::TouchSlots, &[0, 1, 0xb0, 4, 0x1c, 2, 1, 1, 4, 0, 5, 0], &mut events);
        decoder.decode(ReportLayout::TouchSlots, &[0, 0, 0, 0, 0, 0, 1, 1, 4, 0, 5, 0], &mut events);
        assert_eq!(scale_touch(events[0], (2400, 1080), (1920, 1080)), InputEvent::Touch { down: true, x: 960, y: 540 });
        assert_eq!(events[1], InputEvent::Touch { down: false, x: 1200, y: 540 });
        assert_eq!(events[2], InputEvent::Touch { down: true, x: 4, y: 5 });
    }

    #[test]
    fn single_touch_descriptor_uses_low_bit_and_visible_area() {
        // BMW /info：主屏逻辑坐标上限 2732×794，单指与旋钮是两个独立设备。
        let descriptor = [
            5, 13, 9, 4, 0xa1, 1, 5, 13, 9, 0x22, 0xa1, 2, 5, 13, 9, 0x33,
            0x15, 0, 0x25, 1, 0x75, 1, 0x95, 1, 0x81, 2, 0x75, 7, 0x95, 1, 0x81, 1,
            5, 1, 9, 0x30, 0x15, 0, 0x26, 0xac, 10, 0x75, 16, 0x95, 1, 0x81, 2,
            9, 0x31, 0x15, 0, 0x26, 0x1a, 3, 0x75, 16, 0x95, 1, 0x81, 2, 0xc0, 0xc0,
        ];
        let layout = ReportLayout::from_descriptor(&descriptor).unwrap();
        let mut decoder = CarInput::default();
        let mut events = Vec::new();
        decoder.decode(layout, &[1, 0x56, 5, 0x8d, 1], &mut events);
        decoder.decode(layout, &[1, 0xac, 10, 0x1a, 3], &mut events);
        decoder.decode(layout, &[0; 5], &mut events);
        let scaled = events.into_iter().map(|ev| scale_touch(ev, (2732, 794), (1920, 558))).collect::<Vec<_>>();
        assert_eq!(scaled, [
            InputEvent::Touch { down: true, x: 960, y: 279 },
            InputEvent::TouchMove { x: 1919, y: 557 },
            InputEvent::Touch { down: false, x: 1919, y: 557 },
        ]);
    }

    #[test]
    fn knob_rotation_retains_signed_steps_and_center_release() {
        let descriptor = [
            5, 1, 9, 8, 0xa1, 1, 5, 9, 9, 1, 0x15, 0, 0x25, 1, 0x75, 1, 0x95, 1, 0x81, 2,
            5, 12, 0x75, 1, 0x95, 1, 0x81, 1, 10, 0x24, 2, 0x15, 0, 0x25, 1, 0x75, 1,
            0x95, 1, 0x81, 2, 0x75, 5, 0x95, 1, 0x81, 1, 5, 1, 9, 0x30, 9, 0x31, 0x15,
            0x81, 0x25, 127, 0x75, 8, 0x95, 2, 0x81, 2, 5, 1, 9, 0x38, 0x15, 0x81, 0x25,
            127, 0x75, 8, 0x95, 1, 0x81, 6, 0xc0,
        ];
        let layout = ReportLayout::from_descriptor(&descriptor).unwrap();
        let mut decoder = CarInput::default();
        let mut events = Vec::new();
        decoder.decode(layout, &[0, 0, 0, 3], &mut events);
        decoder.decode(ReportLayout::Knob, &[1, 0xfe], &mut events);
        decoder.decode(ReportLayout::Knob, &[0, 0], &mut events);
        assert_eq!(events, [
            InputEvent::Rotary { delta: 3 },
            InputEvent::Key { keycode: 23, down: true },
            InputEvent::Rotary { delta: -2 },
            InputEvent::Key { keycode: 23, down: false },
        ]);
        let wire = aahost::input::encode_input_report(1, &events[2]);
        // RelativeEvent, KEYCODE_ROTARY_CONTROLLER=65536, int32 -2 符号扩展为 10 字节。
        assert_eq!(wire, [0x08, 1, 0x32, 17, 0x0a, 15, 8, 0x80, 0x80, 4, 0x10,
            0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 1]);
    }

    #[test]
    fn diplay_media_and_knob_reports_preserve_press_and_release() {
        let mut decoder = CarInput::default();
        let mut events = Vec::new();
        decoder.decode(ReportLayout::MediaArray, &[3], &mut events);
        decoder.decode(ReportLayout::MediaArray, &[0], &mut events);
        decoder.decode(ReportLayout::Knob, &[4, 0, 0, 0], &mut events);
        decoder.decode(ReportLayout::Knob, &[0, 0, 0, 0], &mut events);
        assert_eq!(events, [InputEvent::Key { keycode: 85, down: true }, InputEvent::Key { keycode: 85, down: false },
                            InputEvent::Key { keycode: 4, down: true }, InputEvent::Key { keycode: 4, down: false }]);
    }

    /// 触摸 5B：tip 坐标两态。
    #[test]
    fn touch_report() {
        let mut d = HidDecoder::new();
        let down = [0x80, 0x90, 0x01, 0xf0, 0x00]; // tip=1, (400, 240)
        assert_eq!(d.decode(&down), Some(InputEvent::Touch { down: true, x: 400, y: 240 }));
        let up = [0x00, 0x90, 0x01, 0xf0, 0x00];
        assert_eq!(d.decode(&up), Some(InputEvent::Touch { down: false, x: 400, y: 240 }));
    }

    /// dpad 1B：按下 + 释放（0x00 记上一用法码）。
    #[test]
    fn dpad_press_release() {
        let mut d = HidDecoder::new();
        assert_eq!(d.decode(&[0x52]), Some(InputEvent::Key { keycode: 19, down: true }));
        assert_eq!(d.decode(&[0x00]), Some(InputEvent::Key { keycode: 19, down: false }));
        // 无先验的裸释放 → None
        assert_eq!(d.decode(&[0x00]), None);
    }

    /// 未映射用法与未知长度：丢弃不崩。
    #[test]
    fn unknown_reports() {
        let mut d = HidDecoder::new();
        assert_eq!(d.decode(&[0x39]), None); // Caps Lock：未收录
        assert_eq!(d.decode(&[1, 2, 3]), None); // 未知长度
        assert_eq!(d.decode(&[]), None);
    }

    /// 媒体控制键：下一曲 / 上一曲 / 暂停 / 播放 / 播放暂停 / 快进 / 快退 /
    /// 停止，按下与释放成对。
    #[test]
    fn media_buttons_press_and_release() {
        let cases: [(u8, u32); 8] = [
            (0xB5, 87),  // 下一曲
            (0xB6, 88),  // 上一曲
            (0xB1, 127), // 暂停
            (0xB0, 126), // 播放
            (0xCD, 85),  // 播放暂停
            (0xB3, 90),  // 快进
            (0xB4, 89),  // 快退
            (0xB7, 86),  // 停止
        ];
        for (usage, keycode) in cases {
            let mut d = HidDecoder::new();
            assert_eq!(d.decode(&[usage]), Some(InputEvent::Key { keycode, down: true }), "usage {usage:#04x}");
            assert_eq!(d.decode(&[0x00]), Some(InputEvent::Key { keycode, down: false }), "release {usage:#04x}");
        }
    }

    /// 全表对拍：翻译表里每个 ≤ 0xFF 的用法按 1 字节报文解、每个 16 位用法按
    /// 2 字节小端报文解，都得到表里的键码；随后发释放报文得到同键抬起。
    #[test]
    fn every_translated_key_decodes_from_its_hid_report() {
        let mut covered = 0;
        for key in aahost::input::HID_KEYS {
            let mut d = HidDecoder::new();
            let down = if key.usage <= 0xFF {
                d.decode(&[key.usage as u8])
            } else {
                d.decode(&key.usage.to_le_bytes())
            };
            assert_eq!(down, Some(InputEvent::Key { keycode: key.keycode, down: true }), "{key:?}");
            let release = if key.usage <= 0xFF { d.decode(&[0]) } else { d.decode(&[0, 0]) };
            assert_eq!(release, Some(InputEvent::Key { keycode: key.keycode, down: false }), "release {key:?}");
            covered += 1;
        }
        assert!(covered >= 27, "翻译表条目数 {covered}");
    }

    /// catplay 媒体键描述符形态（数组索引）：1..=6，0 = 松开。
    #[test]
    fn media_button_array_form() {
        let expect = [126u32, 127, 85, 87, 88, 65538];
        for (i, keycode) in expect.iter().enumerate() {
            let mut d = HidDecoder::new().with_media_buttons();
            assert_eq!(d.decode(&[(i + 1) as u8]), Some(InputEvent::Key { keycode: *keycode, down: true }));
            assert_eq!(d.decode(&[0]), Some(InputEvent::Key { keycode: *keycode, down: false }));
        }
        // 默认（原始用法码）形态下同样的字节是键盘 a..f
        let mut d = HidDecoder::new();
        assert_eq!(d.decode(&[4]), Some(InputEvent::Key { keycode: 29, down: true }), "键盘用法 0x04 = 字母 a");
        // 开启后原始用法码仍可用（0xB5 下一曲）
        let mut d = HidDecoder::new().with_media_buttons();
        assert_eq!(d.decode(&[0xB5]), Some(InputEvent::Key { keycode: 87, down: true }));
    }
}
