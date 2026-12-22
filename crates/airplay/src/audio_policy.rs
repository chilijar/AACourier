//! 按接收端声明匹配 PCM 输出；只在媒体播放期间临时借用主音频。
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

    pub(crate) fn select(formats: &[AudioFormatStruct], media: bool) -> Self {
        let (stream, kind, native, other) = if media {
            (
                StreamType::MainAudio,
                AudioType::Media,
                Self::Stereo,
                Self::Mono,
            )
        } else {
            (
                StreamType::AltAudio,
                AudioType::Default,
                Self::Mono,
                Self::Stereo,
            )
        };
        // 同一用途可能拆成多条；有明确用途时不混用旧版通用能力。
        for usage in [Some(kind), None, Some(AudioType::Compatibility)] {
            let mut outputs = AudioFormat::empty();
            for entry in formats {
                if entry.stream_type == stream && entry.audio_type == usage {
                    if let Some(mask) = entry.audio_output_formats {
                        outputs |= mask;
                    }
                }
            }
            if outputs.is_empty() {
                continue;
            }
            if outputs.contains(native.format()) {
                return native;
            }
            if outputs.contains(other.format()) {
                return other;
            }
            eprintln!("[audio] {stream:?}/{usage:?} 未声明可用的 48k PCM，沿用原配置");
            break;
        }
        native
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
        assert_eq!(Channels::select(&formats, false), Channels::Stereo);
        assert_eq!(Channels::select(&formats, true), Channels::Stereo);
        formats[1].audio_output_formats = Some(mono | stereo);
        assert_eq!(Channels::select(&formats, false), Channels::Mono);
        assert_eq!(Channels::select(&[], false), Channels::Mono);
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
