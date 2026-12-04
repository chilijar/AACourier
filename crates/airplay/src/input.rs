//! # input — Phase 2 反向通路：CarPlay HID 报文 → AA 输入事件
//!
//! 车机 → 手机的输入承载是 **HID**（`/command` 通道的 `hidSendReport`），
//! 报文格式随车机在 `/info.hidDevices[].hidDescriptor` 自声明。本解码器
//! 实现社区实证的主流形态（docs/wireless-protocol.md §8.11）：
//!
//! - **触摸**（Audi `eso_touchScreen` 同款 5B 绝对坐标）：
//!   `[tip<<7 | 保留][X u16 LE][Y u16 LE]`——tip=1 按下 / 0 抬起；
//! - **dpad/按键**（1B 键盘用法码）：
//!   `[usage]` 按下（0x52 上/0x51 下/0x50 左/0x4F 右/0x28 确认/0x29 返回/
//!   0x4A Home），`[0x00]` 抬起（释放上一 usage——解码器有状态）；
//!   ≥0xB0 区间按 Consumer 页解释（媒体键）。
//!
//! 解码产物是语义事件 [`InputEvent`]（Android keycode 域）——编码进
//! ch3 InputReport 由 [`aahost::input::encode_input_report`] 完成。
//! Siri 键**不走 HID**（`requestSiri` 命令——真车注意），夜间模式走
//! `setNightMode`。

use aahost::input::{hid_usage_to_android_key, InputEvent};

/// HID 报文解码器（有状态——键盘报文的"释放 = 0x00"需要记上一用法码）。
#[derive(Debug, Default)]
pub struct HidDecoder {
    last_key: Option<u8>,
}

impl HidDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// 解码一条 `hidSendReport` 报文；无法识别的形态返回 None（观察不中断）。
    pub fn decode(&mut self, report: &[u8]) -> Option<InputEvent> {
        match report.len() {
            5 => {
                // 触摸（绝对坐标 5B）：tip = byte0 bit7
                let tip = report[0] & 0x80 != 0;
                let x = u16::from_le_bytes([report[1], report[2]]) as u32;
                let y = u16::from_le_bytes([report[3], report[4]]) as u32;
                Some(InputEvent::Touch { down: tip, x, y })
            }
            1 => match report[0] {
                0 => {
                    // 键盘释放报文：0x00 = 抬起上一用法码
                    let usage = self.last_key.take()?;
                    let keycode = hid_usage_to_android_key(usage)?;
                    Some(InputEvent::Key { keycode, down: false })
                }
                usage => {
                    let keycode = hid_usage_to_android_key(usage)?;
                    self.last_key = Some(usage);
                    Some(InputEvent::Key { keycode, down: true })
                }
            },
            _ => None,
        }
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
        assert_eq!(d.decode(&[0x2a]), None); // 键盘页无映射区间
        assert_eq!(d.decode(&[1, 2, 3]), None); // 未知长度
        assert_eq!(d.decode(&[]), None);
    }
}
