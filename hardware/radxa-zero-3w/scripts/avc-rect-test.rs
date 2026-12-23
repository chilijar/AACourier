//! Offline wire verification of the same module copied into the probe build.
use catplay_carplay::{screen, video};
#[path = "avc-rect.rs"]
mod rect;
use bytes::BytesMut;
use rect::Probe;
use screen::{ScreenFrame, ScreenFrameCodec, ScreenOpCode};

#[test]
fn mirrored_geometry_and_carplay_controls() {
    // https://openairplay.github.io/airplay-spec/screen_mirroring/stream_packets.html
    // iPad config + frame, bytes 40..64; 1280x720 display, 864x648 picture.
    let sample = [
        0, 0, 0x58, 0x44, 0, 0, 0x22, 0x44, 0, 0, 0x50, 0x43, 0, 0, 0x10, 0x42, 0, 0xc0, 0x57,
        0x44, 0, 0xc0, 0x21, 0x44,
    ];
    let mut tx = ScreenFrameCodec::unencrypted();
    let mut rx = ScreenFrameCodec::unencrypted();
    let mut wire = BytesMut::new();
    for op in [
        ScreenOpCode::VideoConfig,
        ScreenOpCode::VideoFrame,
        ScreenOpCode::KeepAlive,
    ] {
        let mut packet = ScreenFrame::default();
        packet.header.opcode = op;
        packet.header.params[0] = screen::Value64::from_u64(123);
        Probe::Rect {
            x: 208,
            y: 36,
            w: 864,
            h: 648,
        }
        .apply(&mut packet, (864, 648));
        tx.encode(packet, &mut wire).unwrap();
        assert_eq!(
            &wire[40..64],
            if op == ScreenOpCode::KeepAlive {
                &[0; 24]
            } else {
                &sample
            }
        );
        let decoded = rx.decode(&mut wire).unwrap().unwrap();
        assert_eq!(decoded.header.params[0].as_u64(), 123);
        assert!(wire.is_empty());
    }
    for (mode, xy, wh) in [
        ("rect-center", (406, 118), (1919, 557)),
        ("rect-origin", (0, 0), (1919, 557)),
        ("rect-fit", (0, 0), (2731, 793)),
    ] {
        let mut packet = ScreenFrame::default();
        packet.header.opcode = ScreenOpCode::VideoFrame;
        Probe::select(mode, (2732, 794))
            .unwrap()
            .apply(&mut packet, (1920, 558));
        assert_eq!(packet.header.params[4].as_f32_floor(), (1920, 558));
        assert_eq!(packet.header.params[5].as_f32_floor(), xy);
        assert_eq!(packet.header.params[6].as_f32_floor(), wh);
        assert!(Probe::select(mode, (2736, 800)).is_none());
    }
    assert!(Probe::select("raw", (2732, 794)).is_none());
}
