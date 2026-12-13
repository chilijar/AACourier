//! ch4/ch5 音频流事件管道（Phase 2：AA 音频 → CarPlay 音频流）。
//!
//! 与 [`crate::video_pipeline`] 同构：AV DATA 消息（`[8B 时戳 µs BE][载荷]`，
//! messenger::Timestamp 前置——aasdk `AudioMediaSinkService::handleMediaWith
//! TimestampIndication` 同源实证）剥头转 [`AudioEvent`]。**载荷是裸 PCM**——
//! 本仓 SDR 的音频 sink 声明即 PCM（ch4 导航播报 16k/48k 单声道、ch5 媒体
//! 48k 双声道），手机侧因此零转码直投 CarPlay 音频流。
//!
//! **通道语义**（2026-12-13 真机更正）：AA 的 `AudioStreamType` 是
//! `GUIDANCE = 1 / SYSTEM_AUDIO = 2 / MEDIA = 3 / TELEPHONY = 4`。SDR 的
//! 服务 4 声明类型 1（导航播报），服务 5 声明类型 3（媒体音乐）——所以
//! **ch4 是导航播报、ch5 才是媒体**。此前代码把两者标反了；真机实测
//! （AA 17.8：amapilot 的 TTS 播报走 ch4，浏览器里播放的音乐走 ch5）与
//! 枚举一致。

/// ch4/ch5 音频事件（live 会话与回放的共同语言）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioEvent {
    /// 导航播报（ch4，`AUDIO_STREAM_GUIDANCE` → CarPlay AltAudio）：PCM 字节
    /// （i16 LE，单声道 16k 或 48k）。
    Guidance { pts_us: u64, data: Vec<u8> },
    /// 媒体音乐（ch5，`AUDIO_STREAM_MEDIA` → CarPlay MainAudio）：PCM 字节
    /// （i16 LE，48k 双声道）。
    Media { pts_us: u64, data: Vec<u8> },
}

impl AudioEvent {
    /// 呈现时戳（µs，会话相对单调）。
    pub fn pts_us(&self) -> u64 {
        match self {
            Self::Media { pts_us, .. } | Self::Guidance { pts_us, .. } => *pts_us,
        }
    }

    /// PCM 字节载荷。
    pub fn data(&self) -> &[u8] {
        match self {
            Self::Media { data, .. } | Self::Guidance { data, .. } => data,
        }
    }
}

/// 读回放 fixture（`[2B msg_id][4B body_len][body]...`——与 nav/video 回放
/// 同一容器格式，见 [`crate::nav_pipeline::load_replay`]）。
pub use crate::nav_pipeline::load_replay;

/// AV 消息 → 音频事件（仅 ch4/ch5 的 DATA；其余 None）。
///
/// DATA 体 = `[8B 呈现时戳 µs BE][PCM 样本]`（i16 LE——SDR 声明的
/// 16bit 形态）。
pub fn on_av_message(channel: u8, msg_type: u16, body: &[u8]) -> Option<AudioEvent> {
    use crate::session::av_msg;
    if !matches!(channel, 4 | 5) {
        return None;
    }
    match msg_type {
        av_msg::DATA if body.len() > 8 => {
            let pts_us = u64::from_be_bytes([
                body[0], body[1], body[2], body[3], body[4], body[5], body[6], body[7],
            ]);
            let data = body[8..].to_vec();
            match channel {
                4 => Some(AudioEvent::Guidance { pts_us, data }),
                _ => Some(AudioEvent::Media { pts_us, data }),
            }
        }
        _ => None,
    }
}

/// PCM 字节 → i16 LE 样本（奇数字节丢弃尾部半样本）。
pub fn pcm_le_i16(data: &[u8]) -> Vec<i16> {
    data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_data_extraction() {
        // ch4 DATA：[8B 时戳][PCM]（时戳 µs——与视频同构）——ch4 是导航播报
        let guidance = [0u8, 0, 0, 0, 0x5f, 0x5e, 0x10, 0, 0x01, 0x00, 0xff, 0xff];
        assert_eq!(
            on_av_message(4, 0x0000, &guidance),
            Some(AudioEvent::Guidance { pts_us: 0x5f5e_1000, data: vec![1, 0, 0xff, 0xff] })
        );
        // ch5 → 媒体音乐；ch2 不产音频事件（视频通道）
        let media = [0u8; 10];
        assert_eq!(
            on_av_message(5, 0x0000, &media),
            Some(AudioEvent::Media { pts_us: 0, data: vec![0, 0] })
        );
        assert_eq!(on_av_message(2, 0x0000, &guidance), None);
        // 空壳（≤8B）与 CODEC_CONFIG 不产事件
        assert_eq!(on_av_message(4, 0x0000, &[1; 8]), None);
        assert_eq!(on_av_message(4, 0x0001, &[1; 12]), None);
    }

    #[test]
    fn pcm_conversion() {
        assert_eq!(pcm_le_i16(&[0x01, 0x00, 0xff, 0xff]), vec![1, -1]);
        assert_eq!(pcm_le_i16(&[0x34, 0x12]), vec![0x1234]);
        assert_eq!(pcm_le_i16(&[0x01]), Vec::<i16>::new()); // 尾部半样本丢弃
    }
}
