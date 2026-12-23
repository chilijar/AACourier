//! Experimental geometry for the temporary transmitter only. See hardware/radxa-zero-3w/README.md.
use crate::screen::{ScreenFrame, ScreenOpCode, Value64};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Probe {
    Entry(u32, u32),
    Rect { x: u32, y: u32, w: u32, h: u32 },
}

impl Probe {
    pub fn select(mode: &str, display: (u32, u32)) -> Option<Self> {
        if display != (2732, 794) {
            return None;
        }
        let (w, h) = display;
        match mode.trim() {
            "source" => Some(Self::Entry(1920, 558)),
            "display" => Some(Self::Entry(w, h)),
            "rect-center" => Some(Self::Rect {
                x: 406,
                y: 118,
                w: 1920,
                h: 558,
            }),
            "rect-origin" => Some(Self::Rect {
                x: 0,
                y: 0,
                w: 1920,
                h: 558,
            }),
            "rect-fit" => Some(Self::Rect { x: 0, y: 0, w, h }),
            _ => None,
        }
    }

    pub fn apply(self, packet: &mut ScreenFrame, src: (u32, u32)) {
        if !matches!(
            packet.header.opcode,
            ScreenOpCode::VideoConfig | ScreenOpCode::VideoFrame
        ) {
            return;
        }
        match self {
            Self::Entry(w, h) if packet.header.opcode == ScreenOpCode::VideoConfig => {
                let entry = crate::video::hvcc_write_stsd_atom_from_old_format(w, h, &packet.data);
                packet.header.small_param[1] |=
                    crate::screen::ScreenFlag::UseFormatDescription.bits();
                packet.data = entry.as_slice().into();
            }
            Self::Entry(..) => (),
            Self::Rect { x, y, w, h } => {
                // AirPlay mirroring sample, not a documented CarPlay destination rect.
                packet.header.params[4] = Value64::from_f32_floor(src.0, src.1);
                packet.header.params[5] = Value64::from_f32_floor(x, y);
                packet.header.params[6] = Value64::from_f32_floor(w - 1, h - 1);
            }
        }
    }
}
