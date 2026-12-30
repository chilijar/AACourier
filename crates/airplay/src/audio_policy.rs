//! 按接收端声明匹配输出编码和 PCM 输入声道；只在媒体播放期间临时借用主音频。
use catplay_carplay::{
    modes::{
        EntityEnum, Resource, ResourceConstraint, ResourceID, ResourceManager,
        ResourceTransferPriority,
    },
    msg::{AudioFormat, AudioFormatStruct, AudioType, StreamType},
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Channels {
    Mono,
    Stereo,
}

impl Channels {
    pub(crate) fn format(self) -> AudioFormat {
        match self {
            Self::Mono => AudioFormat::PCM_48000_MONO,
            Self::Stereo => AudioFormat::PCM_48000_STEREO,
        }
    }

    pub(crate) fn convert(self, data: &[u8], media: bool) -> Vec<i16> {
        match (media, self) {
            (false, Self::Stereo) => data
                .chunks_exact(2)
                .flat_map(|b| [i16::from_le_bytes([b[0], b[1]]); 2])
                .collect(),
            (true, Self::Mono) => data
                .chunks_exact(4)
                .map(|b| {
                    let l = i16::from_le_bytes([b[0], b[1]]);
                    let r = i16::from_le_bytes([b[2], b[3]]);
                    ((i32::from(l) + i32::from(r)) / 2) as i16
                })
                .collect(),
            _ => aahost::audio_pipeline::pcm_le_i16(data),
        }
    }
}

/// 车机声明的输出流类型、线上编码及 PCM 输入声道。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Output {
    pub(crate) stream: StreamType,
    pub(crate) format: AudioFormat,
    pub(crate) channels: Channels,
}

impl Output {
    pub(crate) fn select(formats: &[AudioFormatStruct], media: bool) -> Option<Self> {
        let kind = if media { AudioType::Media } else { AudioType::Default };
        let streams: &[StreamType] = if media {
            &[StreamType::MainAudio, StreamType::MainHighAudio]
        } else {
            &[StreamType::AltAudio]
        };
        for usage in [Some(kind), None, Some(AudioType::Compatibility)] {
            for &stream in streams {
                let outputs = formats.iter()
                    .filter(|entry| entry.stream_type == stream && entry.audio_type == usage)
                    .filter_map(|entry| entry.audio_output_formats)
                    .fold(AudioFormat::empty(), |mask, next| mask | next);
                let candidates = if media {
                    [
                        (AudioFormat::PCM_48000_STEREO, Channels::Stereo),
                        (AudioFormat::AAC_LC_48000_STEREO, Channels::Stereo),
                        (AudioFormat::PCM_48000_MONO, Channels::Mono),
                        (AudioFormat::OPUS_48000_MONO, Channels::Mono),
                    ]
                } else {
                    [
                        (AudioFormat::PCM_48000_MONO, Channels::Mono),
                        (AudioFormat::PCM_48000_STEREO, Channels::Stereo),
                        (AudioFormat::OPUS_48000_MONO, Channels::Mono),
                        (AudioFormat::AAC_LC_48000_STEREO, Channels::Stereo),
                    ]
                };
                if let Some((format, channels)) = candidates.into_iter().find(|(f, _)| outputs.contains(*f)) {
                    return Some(Self { stream, format, channels });
                }
            }
        }
        // 老接收端可能完全省略 audioFormats，保留其 PCM 互通方式。
        if formats.is_empty() {
            let channels = if media { Channels::Stereo } else { Channels::Mono };
            return Some(Self { stream: streams[0], format: channels.format(), channels });
        }
        None
    }
}

// 事件源只有 PCM，不能用通道关闭代表曲目结束。短暂断续不来回通告，
// 车机中途收回音源后，同一段连续数据不能再次借用。
#[derive(Default)]
pub(crate) struct MediaLease {
    pub(crate) deadline: Option<Instant>,
    borrowed: bool,
}

impl MediaLease {
    pub(crate) fn packet(&mut self, main: &mut ResourceManager, now: Instant) -> bool {
        if self
            .deadline
            .replace(now + Duration::from_millis(750))
            .is_some()
            || main.entity() != EntityEnum::Accessory
            || main.is_borrowed()
        {
            return false;
        }
        self.borrowed = main.borrow_by_controller(&Resource::borrow(
            ResourceID::MainAudio,
            ResourceTransferPriority::NiceToHave,
            ResourceConstraint::Anytime,
        ));
        self.borrowed
    }

    pub(crate) fn expire(&mut self, main: &mut ResourceManager, now: Instant) -> bool {
        if self.deadline.is_none_or(|at| now < at) {
            return false;
        }
        self.deadline = None;
        std::mem::take(&mut self.borrowed)
            && main.is_borrowed()
            && main.entity() == EntityEnum::Controller
            && main.unborrow_by_controller(&Resource::unborrow(ResourceID::MainAudio))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ResourceConstraint::{Anytime, Never};

    #[test]
    fn exact_output_precedes_input_generic_and_other_streams() {
        let mono = AudioFormat::PCM_48000_MONO;
        let stereo = AudioFormat::PCM_48000_STEREO;
        let mut formats = vec![AudioFormatStruct {
            stream_type: StreamType::AltAudio,
            audio_type: None,
            audio_input_formats: None,
            audio_output_formats: Some(mono),
        }];
        formats.push(AudioFormatStruct {
            stream_type: StreamType::AltAudio,
            audio_type: Some(AudioType::Default),
            audio_input_formats: Some(mono),
            audio_output_formats: Some(stereo),
        });
        assert_eq!(Output::select(&formats, false).unwrap().channels, Channels::Stereo);
        assert_eq!(Output::select(&formats, true), None);
        formats[1].audio_output_formats = Some(mono | stereo);
        assert_eq!(Output::select(&formats, false).unwrap().channels, Channels::Mono);
        assert_eq!(Output::select(&[], false).unwrap().channels, Channels::Mono);
        assert_eq!(
            Channels::Stereo.convert(&[0, 128, 255, 127], false),
            [-32768, -32768, 32767, 32767]
        );
        assert_eq!(
            Channels::Mono.convert(&[0, 128, 0, 128, 255, 127, 255, 127], true),
            [-32768, 32767]
        );
    }

    #[test]
    fn bmw_dec30_advertised_outputs_select_matching_stream_and_codec() {
        // 实车 /info 的输出能力，禁止把 MainHighAudio 的 AAC 当作 MainAudio PCM。
        let formats = [
            AudioFormatStruct {
                stream_type: StreamType::MainAudio,
                audio_type: Some(AudioType::Default),
                audio_input_formats: Some(AudioFormat::OPUS_16000_MONO | AudioFormat::OPUS_24000_MONO),
                audio_output_formats: Some(AudioFormat::OPUS_16000_MONO | AudioFormat::OPUS_24000_MONO),
            },
            AudioFormatStruct {
                stream_type: StreamType::MainHighAudio,
                audio_type: Some(AudioType::Media),
                audio_input_formats: None,
                audio_output_formats: Some(AudioFormat::AAC_LC_48000_STEREO),
            },
            AudioFormatStruct {
                stream_type: StreamType::AltAudio,
                audio_type: Some(AudioType::Default),
                audio_input_formats: None,
                audio_output_formats: Some(AudioFormat::OPUS_48000_MONO),
            },
        ];
        assert_eq!(Output::select(&formats, true), Some(Output {
            stream: StreamType::MainHighAudio,
            format: AudioFormat::AAC_LC_48000_STEREO,
            channels: Channels::Stereo,
        }));
        assert_eq!(Output::select(&formats, false), Some(Output {
            stream: StreamType::AltAudio,
            format: AudioFormat::OPUS_48000_MONO,
            channels: Channels::Mono,
        }));
    }

    #[test]
    fn only_release_our_borrow_and_respect_accessory_takeover() {
        let mut main = ResourceManager::accessory_owned(Anytime, Anytime);
        let t = Instant::now();
        let mut lease = MediaLease::default();
        assert!(lease.packet(&mut main, t));
        assert!(!lease.packet(&mut main, t + Duration::from_millis(500)));
        assert!(!lease.expire(&mut main, t + Duration::from_secs(1)));
        assert!(lease.expire(&mut main, t + Duration::from_secs(2)));
        assert_eq!(main.entity(), EntityEnum::Accessory);
        assert!(lease.packet(&mut main, t + Duration::from_secs(3)));
        assert!(main.take_by_accessory(&Resource::take(
            ResourceID::MainAudio,
            ResourceTransferPriority::UserInitiated,
            Anytime,
            Anytime
        )));
        assert!(!lease.packet(&mut main, t + Duration::from_secs(3)));
        assert!(!lease.expire(&mut main, t + Duration::from_secs(4)));
        assert_eq!(main.entity(), EntityEnum::Accessory);
        main = ResourceManager::accessory_owned(Anytime, Never);
        assert!(!lease.packet(&mut main, t + Duration::from_secs(5)));
        assert!(!lease.expire(&mut main, t + Duration::from_secs(6)));
        main = ResourceManager::controller_owned();
        assert!(!lease.packet(&mut main, t + Duration::from_secs(7)));
        assert!(!lease.expire(&mut main, t + Duration::from_secs(8)));
        assert_eq!(main.entity(), EntityEnum::Controller);
    }
}
