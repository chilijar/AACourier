//! 主屏协商：以两个端点的能力为界。**没有自动降档，也没有档位记忆**——
//! 启动失败只结束本轮会话，下次建链仍按车机能力重选同一档；手动限制用
//! `AAC_VIDEO_MODE`（`h264` / `1440p`）。
use aahost::session::{ClusterResolution as Size, MainDisplay};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Mode {
    #[default]
    Auto,
    Limit1440,
    Avc,
}

impl Mode {
    pub fn configured() -> Self {
        match std::env::var("AAC_VIDEO_MODE").as_deref() {
            Ok("h264") => Self::Avc,
            Ok("1440p") => Self::Limit1440,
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

#[derive(Debug, Default)]
pub(crate) struct VideoPolicy {
    pub mode: Mode,
    screen: Option<Screen>,
    options: Vec<MainDisplay>,
    index: usize,
    generation: u64,
}

impl VideoPolicy {
    fn select(&mut self) {
        let Some(screen) = self.screen else { return };
        self.options = screen.options();
        self.index = match self.mode {
            Mode::Auto => 0,
            Mode::Limit1440 => usize::from(self.options[0].codec == Size::W3840X2160),
            Mode::Avc => self.options.len() - 1,
        };
    }

    pub fn connect(&mut self, screen: Screen) -> MainDisplay {
        if self.screen != Some(screen) {
            self.screen = Some(screen);
            self.select();
        }
        self.options[self.index]
    }

    /// 手机会话建链时取本次声明的主屏档位；每会话递增的序号用于视频配置换代判定。
    pub fn begin(&mut self) -> Option<MainDisplay> {
        self.generation += 1;
        self.options.get(self.index).copied()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bmw(hevc: bool) -> Screen {
        Screen { width: 2732, height: 794, hevc }
    }

    #[test]
    fn match_dimensions_by_capability_and_manual_modes() {
        let mut policy = VideoPolicy::default();
        for (w, h, canvas, visible) in [
            (800, 480, Size::W800H480, (800, 480)),
            (1280, 480, Size::W1280H720, (1280, 480)),
            (1920, 720, Size::W1920H1080, (1920, 720)),
            (2560, 720, Size::W2560H1440, (2560, 720)),
            (2732, 794, Size::W3840X2160, (2732, 794)),
            (3840, 2160, Size::W3840X2160, (3840, 2160)),
        ] {
            let d = policy.connect(Screen { width: w, height: h, ..bmw(true) });
            assert_eq!((d.codec, d.visible()), (canvas, visible));
        }
        assert_eq!(policy.connect(bmw(false)).visible(), (1920, 558));
        for (mode, visible) in [(Mode::Limit1440, (2560, 744)), (Mode::Avc, (1920, 558))] {
            let mut policy = VideoPolicy { mode, ..Default::default() };
            assert_eq!(policy.connect(bmw(true)).visible(), visible);
        }
    }

    /// 车机能力不变时，同档位跨会话稳定：序号递增，选项不变。
    #[test]
    fn every_session_uses_the_same_top_option() {
        let mut policy = VideoPolicy::default();
        policy.connect(bmw(true));
        let first = policy.begin().unwrap();
        assert_eq!(first.visible(), (2732, 794));
        let generation = policy.generation();
        assert_eq!(policy.begin().unwrap(), first);
        assert_ne!(policy.generation(), generation);
        // 能力变化仍按新车机重选：HEVC 失效后只剩 H.264 档。
        assert_eq!(policy.connect(bmw(false)).visible(), (1920, 558));
    }

    #[test]
    fn odd_and_oversized_screens_align_or_reduce() {
        let mut policy = VideoPolicy::default();
        assert_eq!(policy.connect(Screen { width: 2733, height: 795, hevc: false }).visible(), (1920, 558));
        let wide = policy.connect(Screen { width: 5120, height: 1440, hevc: false });
        assert_eq!((wide.codec, wide.visible()), (Size::W1920H1080, (1920, 540)));
        let tiny = policy.connect(Screen { width: 480, height: 360, hevc: false });
        assert_eq!((tiny.codec, tiny.visible()), (Size::W800H480, (800, 480)));
    }
}
