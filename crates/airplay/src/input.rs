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

#[cfg(test)]
mod tests {
    use super::*;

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
        let mut d = HidDecoder::new().with_media_buttons();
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
