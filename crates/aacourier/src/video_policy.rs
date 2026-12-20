//! 主屏协商：以两个端点的能力为界。失败只影响本轮重试，稳定传输后才记忆。
use std::path::PathBuf;
use std::time::{Duration, Instant};

use aahost::session::{ClusterResolution as Size, MainDisplay, SessionEnd, SessionReport};
use uuid::Uuid;

use crate::identity::publish;

const STABLE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Auto,
    Limit1440,
    Avc,
    Retry,
}

impl Mode {
    pub fn configured() -> Self {
        match std::env::var("AAC_VIDEO_MODE").as_deref() {
            Ok("h264") => Self::Avc,
            Ok("1440p") => Self::Limit1440,
            Ok("retry") => Self::Retry,
            Ok("auto") => Self::Auto,
            Err(_) if std::env::var("AAC_MAIN_NATIVE").as_deref() == Ok("0") => Self::Avc,
            Err(_) => Self::Auto,
            _ => {
                eprintln!("[aacourier] AAC_VIDEO_MODE 无效，采用 H.264");
                Self::Avc
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Screen {
    pub id: Option<Uuid>,
    pub width: u32,
    pub height: u32,
    pub hevc: bool,
}

impl Screen {
    fn options(self) -> Vec<MainDisplay> {
        let (w, h) = (self.width, self.height);
        let Some(native) = MainDisplay::native(w, h) else {
            // 奇数边长向下对齐；超出最大画布仍按比例适配。
            if w < 800 || h < 480 {
                return vec![MainDisplay::fit(
                    Size::for_display(w, h).min(Size::W1920H1080),
                    w,
                    h,
                )];
            }
            if w <= 3840 && h <= 2160 {
                return Screen {
                    width: w & !1,
                    height: h & !1,
                    ..self
                }
                .options();
            }
            return self.reduced(Size::W3840X2160);
        };
        if !native.uses_hevc() {
            return vec![native];
        }
        let mut options = self.reduced(native.codec);
        if self.hevc {
            options[0] = native;
        }
        options
    }

    fn reduced(self, max: Size) -> Vec<MainDisplay> {
        [Size::W3840X2160, Size::W2560H1440, Size::W1920H1080]
            .into_iter()
            .filter(|&s| s <= max && (self.hevc || s == Size::W1920H1080))
            .map(|s| MainDisplay::fit(s, self.width, self.height))
            .collect()
    }
}

/// 偏好索引，不是认证凭据。磁盘不存储原始手机标识、MAC、设备名或 IP。
pub(crate) fn phone_id(id: &str) -> Uuid {
    let digest = ring::digest::digest(&ring::digest::SHA256, id.as_bytes());
    Uuid::from_slice(&digest.as_ref()[..16]).unwrap()
}

#[derive(Debug, Default)]
pub(crate) struct VideoPolicy {
    pub mode: Mode,
    pub directory: Option<PathBuf>,
    screen: Option<Screen>,
    phone: Option<Uuid>,
    generation: u64,
    options: Vec<MainDisplay>,
    index: usize,
    sent: Option<Instant>,
    stable: bool,
    // 无标识的手机也允许在紧接着的建链重试里降档，但不能写入持久档案。
    retry_until: Option<Instant>,
}

impl VideoPolicy {
    fn file(&self) -> Option<PathBuf> {
        let car = self.screen?.id?;
        let phone = self.phone?;
        Some(
            self.directory
                .as_ref()?
                .join(format!("video-{car}-{phone}.json")),
        )
    }

    fn select(&mut self) {
        let Some(screen) = self.screen else { return };
        self.options = screen.options();
        self.index = match self.mode {
            Mode::Avc => self.options.len() - 1,
            Mode::Limit1440 => usize::from(self.options[0].codec == Size::W3840X2160),
            Mode::Retry => 0,
            Mode::Auto => self.remembered().unwrap_or(0),
        };
        self.sent = None;
        self.stable = false;
        self.retry_until = None;
    }

    fn remembered(&self) -> Option<usize> {
        let s = self.screen?;
        let record: serde_json::Value =
            serde_json::from_slice(&std::fs::read(self.file()?).ok()?).ok()?;
        if record["screen"] != serde_json::json!([s.width, s.height, s.hevc]) {
            return None;
        }
        self.options
            .iter()
            .position(|d| record["codec_resolution"] == d.codec.codec_resolution())
    }

    pub fn connect(&mut self, screen: Screen) -> MainDisplay {
        if self.screen != Some(screen) {
            self.screen = Some(screen);
            self.select();
        }
        self.sent = None;
        self.stable = false;
        self.options[self.index]
    }

    pub fn begin(&mut self, phone: Option<Uuid>) -> Option<MainDisplay> {
        self.generation += 1;
        self.sent = None;
        self.stable = false;
        let retry = self
            .retry_until
            .is_some_and(|until| Instant::now() <= until);
        if !retry || (phone.is_some() && self.phone != phone) {
            self.phone = phone;
            self.select();
        } else if phone.is_none() {
            // 没有本次身份时只延用内存降档，不能把结果写给上一部手机。
            self.phone = None;
        }
        self.options.get(self.index).copied()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pushed(&mut self, generation: u64, now: Instant) {
        if generation == self.generation && !self.stable {
            self.sent.get_or_insert(now);
        }
    }

    pub fn confirm(&mut self, now: Instant) {
        if self.stable
            || !self
                .sent
                .is_some_and(|t| now.saturating_duration_since(t) >= STABLE)
        {
            return;
        }
        self.stable = true;
        self.retry_until = None;
        if !matches!(self.mode, Mode::Auto | Mode::Retry) {
            return;
        }
        let (Some(path), Some(s)) = (self.file(), self.screen) else {
            return;
        };
        let data = serde_json::json!({"screen":[s.width,s.height,s.hevc],"codec_resolution":self.options[self.index].codec.codec_resolution()});
        if let Err(e) = publish(&path, data.to_string().as_bytes(), true) {
            eprintln!("[aacourier] 视频偏好保存失败：{}", e.kind());
        }
    }

    pub fn phone_failure(report: &SessionReport) -> bool {
        report.main_start_timeout
            || (report.main_setup && !report.main_keyframe && report.end == SessionEnd::PeerClosed)
    }

    pub fn lower(&mut self, generation: u64, reason: &str) -> Option<MainDisplay> {
        if generation != self.generation || self.stable || self.index + 1 >= self.options.len() {
            return None;
        }
        self.index += 1;
        self.sent = None;
        self.generation += 1; // 同一轮两个端点同时失败只降一次。
        self.retry_until = Some(Instant::now() + Duration::from_secs(120));
        let next = self.options[self.index];
        eprintln!("[aacourier] {reason}：下次 AA 建链主屏降为 {next:?}");
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bmw() -> Screen {
        Screen {
            id: Some(Uuid::from_u128(27)),
            width: 2732,
            height: 794,
            hevc: true,
        }
    }

    #[test]
    fn match_dimensions_and_negotiate_before_using_hevc() {
        let mut policy = VideoPolicy::default();
        for (w, h, canvas, visible) in [
            (800, 480, Size::W800H480, (800, 480)),
            (1280, 480, Size::W1280H720, (1280, 480)),
            (1920, 720, Size::W1920H1080, (1920, 720)),
            (2560, 720, Size::W2560H1440, (2560, 720)),
            (2732, 794, Size::W3840X2160, (2732, 794)),
            (3840, 2160, Size::W3840X2160, (3840, 2160)),
        ] {
            let d = policy.connect(Screen {
                width: w,
                height: h,
                ..bmw()
            });
            assert_eq!((d.codec, d.visible()), (canvas, visible));
        }
        assert_eq!(
            policy
                .connect(Screen {
                    hevc: false,
                    ..bmw()
                })
                .visible(),
            (1920, 558)
        );
        for mode in [Mode::Limit1440, Mode::Avc] {
            let mut policy = VideoPolicy {
                mode,
                ..Default::default()
            };
            assert_eq!(
                policy.connect(bmw()).visible(),
                if mode == Mode::Avc {
                    (1920, 558)
                } else {
                    (2560, 744)
                }
            );
        }
    }

    #[test]
    fn remember_stable_pair_only_and_isolate_retry_and_capability_changes() {
        let directory = std::env::temp_dir().join(format!("aac-policy-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        let new = || VideoPolicy {
            directory: Some(directory.clone()),
            ..Default::default()
        };
        let mut policy = new();
        let a = Some(phone_id("phone-a"));
        let b = Some(phone_id("phone-b"));
        let now = Instant::now();
        policy.connect(bmw());
        assert_eq!(policy.begin(a).unwrap().visible(), (2732, 794));
        let first = policy.generation();
        assert_eq!(
            policy.lower(first, "reject").unwrap().visible(),
            (2560, 744)
        );
        assert!(policy.lower(first, "duplicate").is_none());
        assert_eq!(policy.begin(a).unwrap().visible(), (2560, 744));
        policy.pushed(first, now);
        policy.confirm(now + STABLE);
        assert!(!policy.file().unwrap().exists());
        policy.pushed(policy.generation(), now);
        policy.confirm(now + Duration::from_secs(2));
        assert!(!policy.file().unwrap().exists());
        policy.confirm(now + STABLE);
        assert!(policy
            .lower(policy.generation(), "ordinary disconnect")
            .is_none());
        let mut restarted = new();
        restarted.connect(bmw());
        assert_eq!(restarted.begin(a).unwrap().visible(), (2560, 744));
        assert_eq!(restarted.begin(b).unwrap().visible(), (2732, 794));
        restarted.connect(Screen {
            id: Some(Uuid::from_u128(55)),
            ..bmw()
        });
        assert_eq!(restarted.begin(a).unwrap().visible(), (2732, 794));
        assert_eq!(
            restarted
                .connect(Screen {
                    hevc: false,
                    ..bmw()
                })
                .visible(),
            (1920, 558)
        );
        assert_eq!(restarted.connect(bmw()).visible(), (2560, 744));
        restarted.mode = Mode::Retry;
        assert_eq!(restarted.begin(a).unwrap().visible(), (2732, 794));
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn zero_frame_rejection_is_not_ordinary_disconnect_or_static_screen() {
        let mut r = SessionReport {
            end: SessionEnd::PeerClosed,
            ..Default::default()
        };
        assert!(!VideoPolicy::phone_failure(&r));
        r.main_setup = true;
        assert!(VideoPolicy::phone_failure(&r));
        r.end = SessionEnd::Reconfigure;
        assert!(!VideoPolicy::phone_failure(&r));
        r.main_start_timeout = true;
        assert!(VideoPolicy::phone_failure(&r));
        r.main_start_timeout = false;
        r.main_keyframe = true;
        r.end = SessionEnd::PeerClosed;
        assert!(!VideoPolicy::phone_failure(&r));
    }
}
