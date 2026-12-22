//! 离线对照：同一 H.264 裁剪标尺，外层宽高不变，只改变配置封装与样本条目尺寸。
//! 输出为未加密的 VideoConfig 测试向量，不能直接向车机套接字写入。
use bytes::BytesMut;
use catplay_carplay::{
    screen::{ScreenFlag, ScreenFrame, ScreenFrameCodec},
    video::{hvcc_write_stsd_atom_from_old_format, AvccConfig, AvccConfigExtended},
};
use std::{fs, path::PathBuf, time::Duration};

fn main() -> std::io::Result<()> {
    let dir = PathBuf::from(std::env::args_os().nth(1).expect("需要一个新的输出目录"));
    fs::create_dir(&dir)?;
    // 1920×1080 标尺裁至 1920×558，取自实验室车机收到的 Annex B 配置。
    let cfg = AvccConfigExtended {
        avcc: AvccConfig {
            nal_size_len: 4,
            sps_pps: vec![
                0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x2a, 0xda, 1, 0xe0, 8, 0x9f, 1, 6, 2, 0x23, 1, 0x10,
                0, 0, 3, 0, 0x10, 0, 0, 3, 3, 0xc0, 0xf1, 0x83, 0x2a, 0, 0, 0, 1, 0x68, 0xce, 2,
                0xf2, 0xc8,
            ],
        },
        width: 1920,
        height: 558,
        hevc: false,
        respect_timestamps: true,
        video_latency: Duration::from_millis(75),
    };
    let base = ScreenFrame::config(&cfg);
    let mut tx = ScreenFrameCodec::unencrypted();
    let mut rx = ScreenFrameCodec::unencrypted();
    for (name, size) in [
        ("raw", None),
        ("source", Some((1920, 558))),
        ("display", Some((2732, 794))),
    ] {
        let mut frame = base.clone();
        if let Some((w, h)) = size {
            let entry = hvcc_write_stsd_atom_from_old_format(w, h, &base.data);
            frame.header.small_param[1] |= ScreenFlag::UseFormatDescription.bits();
            frame.data = BytesMut::from(entry.as_slice());
        }
        let mut wire = BytesMut::new();
        tx.encode(frame, &mut wire).unwrap();
        assert_eq!(&wire[16..24], &[0, 0, 0xf0, 0x44, 0, 0x80, 0x0b, 0x44]);
        assert_eq!(wire[6], if size.is_some() { 0x0e } else { 0x06 });
        fs::write(dir.join(format!("{name}.bin")), &wire)?;
        let packet = rx.decode(&mut wire).unwrap().unwrap();
        assert!(wire.is_empty());
        assert_eq!(packet.config_decode(cfg.video_latency).unwrap(), cfg);
        println!(
            "{name}: {} bytes, decoded SPS/PPS unchanged",
            packet.data.len()
        );
    }
    Ok(())
}
