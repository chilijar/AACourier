//! ch2 视频流事件管道（Phase 2：AA 画面 → CarPlay 屏幕流）。
//!
//! 从 [`crate::session`] 的 AV 消息处理抽出纯函数：CODEC_CONFIG（0x0001，
//! Annex-B SPS/PPS）与 DATA（0x0000，`[4B 帧号][Annex-B 一帧]`）两族消息转
//! [`VideoEvent`]——会话层（live 投喂）与 fixture 回放/测试共用同一实现
//! （与 [`crate::nav_pipeline`] 同构：L2 级回归不依赖模拟器/真机）。

/// ch2 视频事件（live 会话与回放的共同语言）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoEvent {
    /// 编码器配置：Annex-B SPS/PPS（原样——AirPlay 侧直接进 `push_avcc_config`）。
    Config(Vec<u8>),
    /// 多手机桥接：把本次 SDR 的画幅、会话代数和参数集原子地交给车侧。
    MainConfig { display: crate::session::MainDisplay, generation: u64, data: Vec<u8> },
    /// 一帧视频：Annex-B（已剥 DATA 消息的 10B 头）。
    Frame {
        /// AA 呈现时戳（µs，会话相对单调——DATA 头 body[2..10] BE；v2 的
        /// pts/media_clock 对齐源，v1 转发用到达时刻）。
        pts_us: u64,
        data: Vec<u8>,
        is_keyframe: bool,
    },
}

/// 读回放 fixture（`[2B msg_id][4B body_len][body]...`——与 nav-replay.bin
/// 同一容器格式，见 [`crate::nav_pipeline::load_replay`]）。
pub use crate::nav_pipeline::load_replay;

/// AV 消息 → 视频事件（仅视频通道——主屏 ch2 与仪表显示屏
/// [`crate::session::CLUSTER_VIDEO_CHANNEL`]——的 CODEC_CONFIG/DATA 两族；其余 None）。
///
/// **DATA 体格式**（body = 消息载荷剥去 2B msg_id 后；aa-proxy overlay.rs
/// 的 `frame_data[2..10]`/`[10..]` 是全消息坐标，换算到 body 即减 2，
/// 2026-12-04 真机字节 + 模拟器 uptime 对时实证）：
/// `[8B 呈现时戳 µs BE][Annex-B 一帧]`——剥 **8B**。两次踩坑记录：按 4B
/// 剥 → 每帧 4B 杂讯进 catplay 屏幕编解码器 → NAL 解析失败 → 流被关；
/// 按 10B 剥（误当全消息坐标）→ 吃掉起始码前 2B → keyframe 判定恒
/// false → 全帧被 needs_keyframe 拒。
pub fn on_av_message(channel: u8, msg_type: u16, body: &[u8]) -> Option<VideoEvent> {
    video_event(channel, msg_type, body, false)
}

/// 主屏高分辨率实验使用 HEVC，仪表和历史回放始终为 AVC。
pub(crate) fn video_event(channel: u8, msg_type: u16, body: &[u8], hevc: bool) -> Option<VideoEvent> {
    use crate::session::av_msg;
    if channel != 2 && channel != crate::session::CLUSTER_VIDEO_CHANNEL {
        return None;
    }
    match msg_type {
        av_msg::CODEC_CONFIG if !body.is_empty() => Some(VideoEvent::Config(body.to_vec())),
        av_msg::DATA if body.len() > 8 => {
            let pts_us = u64::from_be_bytes([
                body[0], body[1], body[2], body[3], body[4], body[5], body[6], body[7],
            ]);
            let data = &body[8..];
            Some(VideoEvent::Frame {
                pts_us,
                data: data.to_vec(),
                is_keyframe: if hevc {
                    start_codes(data).into_iter().any(|(start, len)| {
                        let header = &data[start + len..];
                        header.len() >= 2 && header[0] & 0x80 == 0 && header[1] & 7 != 0
                            && matches!(header[0] >> 1, 16..=21) // BLA、IDR、CRA
                    })
                } else {
                    is_keyframe_annexb(data)
                },
            })
        }
        _ => None,
    }
}

/// Annex-B 流是否含 IDR slice（NAL type 5）——keyframe 判定。
///
/// NAL 头 = 起始码后首字节，低 5 位是 nal_unit_type；5 = IDR（AA 流一帧一
/// slice，IDR 即关键帧）。起始码兼容 3B/4B 两种形态。
pub fn is_keyframe_annexb(data: &[u8]) -> bool {
    for (start, code_len) in start_codes(data) {
        let hdr = start + code_len;
        if hdr < data.len() && data[hdr] & 0x1f == 5 {
            return true;
        }
    }
    false
}

/// 数据是否以 Annex-B 起始码开头（结构合法性探针，labcar 车侧校验共用）。
pub fn starts_with_start_code(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])
}

/// 枚举 Annex-B 起始码位置：`(起始偏移, 起始码长度)`。
fn start_codes(data: &[u8]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i..].starts_with(&[0, 0, 0, 1]) {
            out.push((i, 4));
            i += 4;
        } else if data[i..].starts_with(&[0, 0, 1]) {
            out.push((i, 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hevc_irap_and_h264_idr_use_different_nal_types() {
        let mut body = vec![0; 8];
        body.extend_from_slice(&[0, 0, 0, 1, 0x40, 1, 0x0c, 0, 0, 1, 0x28, 1, 0xac]);
        for (header, expected) in [(0x28, true), (0x26, true), (0x2a, true), (0x02, false), (0x65, false)] {
            body[18] = header;
            assert!(matches!(video_event(2, 0, &body, true), Some(VideoEvent::Frame { is_keyframe, .. }) if is_keyframe == expected));
        }
        assert!(matches!(on_av_message(2, 0, &body), Some(VideoEvent::Frame { is_keyframe: true, .. })));
    }

    #[test]
    fn codec_config_and_data_extraction() {
        // CODEC_CONFIG：SPS/PPS 原样
        let cfg = [0x00, 0x00, 0x00, 0x01, 0x67, 0x64, 0x00, 0x28, 0x00, 0x00, 0x00, 0x01, 0x68, 0xee];
        assert_eq!(
            on_av_message(2, 0x0001, &cfg),
            Some(VideoEvent::Config(cfg.to_vec()))
        );
        // ch4/ch5 的 CODEC_CONFIG 非视频事件（音频编解码配置）
        assert_eq!(on_av_message(4, 0x0001, &cfg), None);
        // 仪表显示屏通道的视频消息同样是视频事件（形态与主屏一致）
        assert_eq!(on_av_message(crate::session::CLUSTER_VIDEO_CHANNEL, 0x0001, &cfg), Some(VideoEvent::Config(cfg.to_vec())));

        // DATA：[8B 时戳 µs BE][Annex-B]——剥 8B；IDR（0x65）→ keyframe
        let idr = [
            0x00, 0x00, 0x00, 0x02, 0x88, 0x03, 0xf5, 0x35, // 8B 头（真实形态）
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88,
        ];
        assert_eq!(
            on_av_message(2, 0x0000, &idr),
            Some(VideoEvent::Frame {
                pts_us: 0x0002_8803_f535,
                data: idr[8..].to_vec(),
                is_keyframe: true
            })
        );
        // 非 IDR（0x41 = type 1）→ 普通帧
        let p = [
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x01, 0x41, 0x9a,
        ];
        assert_eq!(
            on_av_message(2, 0x0000, &p),
            Some(VideoEvent::Frame { pts_us: 0, data: p[8..].to_vec(), is_keyframe: false })
        );
        // 空壳 DATA（≤8B）无事件
        assert_eq!(on_av_message(2, 0x0000, &[1; 8]), None);
    }

    #[test]
    fn keyframe_scan_forms() {
        // 3B 起始码 + IDR
        assert!(is_keyframe_annexb(&[0x00, 0x00, 0x01, 0x65, 0x88]));
        // 多 NAL：SPS/PPS 后跟 IDR
        assert!(is_keyframe_annexb(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x00, 0x00, 0x00, 0x01, 0x65, 0x88]));
        // 只有 SPS/PPS/非 IDR
        assert!(!is_keyframe_annexb(&[0x00, 0x00, 0x00, 0x01, 0x67, 0x00, 0x00, 0x00, 0x01, 0x41, 0x9a]));
        assert!(!is_keyframe_annexb(&[]));
        // 起始码探针
        assert!(starts_with_start_code(&[0x00, 0x00, 0x01, 0x65]));
        assert!(starts_with_start_code(&[0x00, 0x00, 0x00, 0x01, 0x67]));
        assert!(!starts_with_start_code(&[0x00, 0x00, 0x02, 0x01]));
    }

    /// 真机 fixture（2026-12-04 launcher 屏捕获）回放：首事件是配置，帧序
    /// 列含关键帧，全部帧以起始码开头。
    #[test]
    fn replay_real_ch2_fixture() {
        let bytes = include_bytes!("../fixtures/video-replay.bin");
        let msgs = load_replay(bytes);
        assert!(msgs.len() >= 8, "fixture 应含 8+ 条 ch2 消息: {}", msgs.len());

        let events: Vec<VideoEvent> = msgs
            .iter()
            .filter_map(|(mid, body)| on_av_message(2, *mid, body))
            .collect();
        assert!(!events.is_empty());

        // 首事件必须是配置（车机屏幕流须先 push_avcc_config 再推帧）
        assert!(matches!(events[0], VideoEvent::Config(_)), "首事件应为 Config: {:?}", events[0]);
        let frames: Vec<&VideoEvent> = events
            .iter()
            .filter(|e| matches!(e, VideoEvent::Frame { .. }))
            .collect();
        assert!(frames.len() >= 8, "帧数: {}", frames.len());
        // 首帧必须关键帧（catplay 屏幕流要求 needs_keyframe）
        assert!(matches!(frames[0], VideoEvent::Frame { is_keyframe: true, .. }), "首帧应为 IDR");
        // 全部帧结构合法（起始码开头）
        for f in &frames {
            if let VideoEvent::Frame { data, .. } = f {
                assert!(starts_with_start_code(data), "帧应以 Annex-B 起始码开头");
            }
        }
    }
}
