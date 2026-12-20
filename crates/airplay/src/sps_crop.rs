//! Rewrite H.264 / HEVC SPS display cropping for the 4:2:0 progressive AA stream.

/// Crop a centered H.264 display window without decoding the image.
pub(crate) fn crop_annex_b(data: &mut Vec<u8>, encoded: (u32, u32), visible: (u32, u32)) -> bool {
    crop_stream(data, encoded, visible, false)
}

/// HEVC uses a two-byte NAL header and a conformance window in the SPS.
pub(crate) fn crop_hevc(data: &mut Vec<u8>, encoded: (u32, u32), visible: (u32, u32)) -> bool {
    crop_stream(data, encoded, visible, true)
}

fn crop_stream(data: &mut Vec<u8>, encoded: (u32, u32), visible: (u32, u32), hevc: bool) -> bool {
    let valid_dimension = |dimension: u32| dimension != 0 && dimension & 1 == 0;
    if ![encoded.0, encoded.1, visible.0, visible.1]
        .into_iter()
        .all(valid_dimension)
        || visible.0 > encoded.0
        || visible.1 > encoded.1
    {
        return false;
    }

    // In progressive 4:2:0, each crop unit is two luma pixels in either direction.
    let horizontal = (encoded.0 - visible.0) / 2;
    let vertical = (encoded.1 - visible.1) / 2;
    let left = horizontal / 2;
    let top = vertical / 2;
    let extra_crop = [left, horizontal - left, top, vertical - top];

    let mut matched = false;
    let mut edits = Vec::new();
    let Some(first) = start_code(data, 0) else {
        return false;
    };
    if data[..first.0].iter().any(|&byte| byte != 0) {
        return false;
    }
    let mut start = Some(first);
    while let Some((_, nal_start)) = start {
        start = start_code(data, nal_start);
        let nal_end = start.map_or(data.len(), |(prefix, _)| prefix);
        let nal = &data[nal_start..nal_end];
        let Some(&header) = nal.first() else { continue };
        let header_len = if hevc {
            // SPS_NUT, layer 0, temporal_id_plus1 == 1.
            if !nal.starts_with(&[0x42, 0x01]) {
                continue;
            }
            2
        } else {
            if header & 0x9f != 7 || header & 0x60 == 0 {
                continue;
            }
            1
        };

        // Annex-B trailing_zero_8bits are outside the NAL. Keep them in place.
        let payload = &nal[header_len..];
        let payload_len = payload
            .iter()
            .rposition(|&byte| byte != 0)
            .map_or(0, |end| end + 1);
        if let Some(crop) = crop_sps(&payload[..payload_len], encoded, visible, extra_crop, hevc) {
            matched = true;
            if let SpsCrop::Rewrite(payload) = crop {
                let start = nal_start + header_len;
                edits.push((start..start + payload_len, payload));
            }
        }
    }

    // No allocations or frame copies on the common path with no SPS.
    for (range, payload) in edits.into_iter().rev() {
        data.splice(range, payload);
    }
    matched
}

/// Return the start code's beginning and the NAL header's position.
fn start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    data[from..].iter().enumerate().find_map(|(offset, &byte)| {
        let one = from + offset;
        if byte != 1 || offset < 2 || data[one - 2..one] != [0, 0] {
            return None;
        }
        let zeros = if offset >= 3 && data[one - 3] == 0 {
            3
        } else {
            2
        };
        Some((one - zeros, one + 1))
    })
}

enum SpsCrop {
    AlreadyVisible,
    Rewrite(Vec<u8>),
}

fn crop_sps(
    payload: &[u8],
    encoded: (u32, u32),
    visible: (u32, u32),
    extra_crop: [u32; 4],
    hevc: bool,
) -> Option<SpsCrop> {
    let rbsp = unescape_rbsp(payload)?;
    let mut bits = BitReader::new(&rbsp)?;
    let field = if hevc {
        hevc_crop_field(&mut bits)?
    } else {
        crop_field(&mut bits)?
    };
    if field.display == visible {
        return Some(SpsCrop::AlreadyVisible);
    }
    if field.display != encoded {
        return None;
    }

    let mut writer = BitWriter::default();
    writer.copy_bits(&rbsp, 0..field.start);
    writer.push(true);
    for (existing, extra) in field.offsets.into_iter().zip(extra_crop) {
        writer.ue(existing.checked_add(extra)?);
    }
    // Copy the rest of the SPS verbatim through rbsp_stop_one_bit. Only the
    // alignment zeros after it may change when the Exp-Golomb fields change length.
    writer.copy_bits(&rbsp, field.end..bits.stop + 1);
    Some(SpsCrop::Rewrite(escape_rbsp(&writer.bytes)))
}

struct CropField {
    start: usize,
    end: usize,
    offsets: [u32; 4], // left, right, top, bottom
    display: (u32, u32),
}

// H.265 §7.3.2.2.1 and §7.3.3: profile_tier_level precedes picture size.
fn hevc_crop_field(bits: &mut BitReader<'_>) -> Option<CropField> {
    bits.read(4)?; // sps_video_parameter_set_id
    let layers = bits.read(3)? as usize;
    if layers > 6 {
        return None;
    }
    bits.flag()?;
    bits.skip(96)?; // general profile (88 bits including constraints) + level
    let mut sub = [(false, false); 6];
    for entry in &mut sub[..layers] {
        *entry = (bits.flag()?, bits.flag()?);
    }
    if layers > 0 {
        bits.skip((8 - layers) * 2)?;
    }
    for &(profile, level) in &sub[..layers] {
        if profile {
            bits.skip(88)?;
        }
        if level {
            bits.skip(8)?;
        }
    }
    if bits.ue()? > 15 || bits.ue()? != 1 {
        return None;
    } // 4:2:0 only
    let width = bits.ue()?;
    let height = bits.ue()?;
    let field = read_window(bits, width, height)?;
    // Only accept 8-bit samples. Leave the following syntax, including VUI, untouched.
    if bits.ue()? != 0 || bits.ue()? != 0 || bits.ue()? > 12 || bits.pos >= bits.stop {
        return None;
    }
    Some(field)
}

fn crop_field(bits: &mut BitReader<'_>) -> Option<CropField> {
    let profile = bits.read(8)?;
    let constraints = bits.read(8)?;
    bits.read(8)?; // level_idc
    if constraints & 3 != 0 || bits.ue()? > 31 {
        return None;
    }
    match profile {
        66 | 77 => {} // Baseline and Main imply 8-bit 4:2:0.
        100 => {
            if bits.ue()? != 1 || bits.ue()? != 0 || bits.ue()? != 0 {
                return None; // chroma_format_idc, bit_depth_luma/chroma_minus8
            }
            bits.read(1)?; // qpprime_y_zero_transform_bypass_flag
            if bits.read(1)? != 0 {
                skip_scaling_lists(bits)?;
            }
        }
        _ => return None,
    }

    if bits.ue()? > 12 {
        return None; // log2_max_frame_num_minus4
    }
    match bits.ue()? {
        0 if bits.ue()? > 12 => return None, // log2_max_pic_order_cnt_lsb_minus4
        0 | 2 => {}
        1 => {
            bits.read(1)?; // delta_pic_order_always_zero_flag
            bits.se()?; // offset_for_non_ref_pic
            bits.se()?; // offset_for_top_to_bottom_field
            let cycle = bits.ue()?;
            if cycle > 255 {
                return None;
            }
            for _ in 0..cycle {
                bits.se()?; // offset_for_ref_frame
            }
        }
        _ => return None,
    }
    bits.ue()?; // max_num_ref_frames
    bits.read(1)?; // gaps_in_frame_num_value_allowed_flag
    let width = macroblock_dimension(bits.ue()?)?;
    let height = macroblock_dimension(bits.ue()?)?;
    if bits.read(1)? == 0 {
        return None; // frame_mbs_only_flag: interlaced uses different crop units.
    }
    bits.read(1)?; // direct_8x8_inference_flag

    let field = read_window(bits, width, height)?;
    if bits.flag()? {
        skip_vui(bits)?;
    }
    if bits.pos != bits.stop {
        return None;
    }
    Some(field)
}

fn read_window(bits: &mut BitReader<'_>, width: u32, height: u32) -> Option<CropField> {
    let start = bits.pos;
    let mut offsets = [0; 4];
    if bits.read(1)? != 0 {
        for offset in &mut offsets {
            *offset = bits.ue()?;
        }
    }
    let end = bits.pos;
    let [left, right, top, bottom] = offsets;
    let display = (
        width.checked_sub(left.checked_add(right)?.checked_mul(2)?)?,
        height.checked_sub(top.checked_add(bottom)?.checked_mul(2)?)?,
    );
    Some(CropField {
        start,
        end,
        offsets,
        display,
    })
}

fn macroblock_dimension(minus_one: u32) -> Option<u32> {
    minus_one.checked_add(1)?.checked_mul(16)
}

fn skip_scaling_lists(bits: &mut BitReader<'_>) -> Option<()> {
    for index in 0..8 {
        if bits.read(1)? == 0 {
            continue;
        }
        let size = if index < 6 { 16 } else { 64 };
        let mut scale = 8;
        for _ in 0..size {
            let delta = bits.se()?;
            if !(-128..=127).contains(&delta) {
                return None;
            }
            scale = (scale + delta).rem_euclid(256);
            // Once nextScale is zero, the rest of the list has no coded deltas.
            if scale == 0 {
                break;
            }
        }
    }
    Some(())
}

// Validate the optional suffix reaches the stop bit without interpreting its values.
fn skip_vui(bits: &mut BitReader<'_>) -> Option<()> {
    if bits.flag()? && bits.read(8)? == 255 {
        bits.read(32)?; // sar_width, sar_height
    }
    if bits.flag()? {
        bits.flag()?; // overscan_appropriate_flag
    }
    if bits.flag()? {
        bits.read(4)?; // video_format, video_full_range_flag
        if bits.flag()? {
            bits.read(24)?; // colour_primaries, transfer_characteristics, matrix_coefficients
        }
    }
    if bits.flag()? {
        bits.ue()?; // chroma_sample_loc_type_top_field
        bits.ue()?; // chroma_sample_loc_type_bottom_field
    }
    if bits.flag()? {
        bits.read(32)?; // num_units_in_tick
        bits.read(32)?; // time_scale
        bits.flag()?; // fixed_frame_rate_flag
    }
    let nal_hrd = bits.flag()?;
    if nal_hrd {
        skip_hrd(bits)?;
    }
    let vcl_hrd = bits.flag()?;
    if vcl_hrd {
        skip_hrd(bits)?;
    }
    if nal_hrd || vcl_hrd {
        bits.flag()?; // low_delay_hrd_flag
    }
    bits.flag()?; // pic_struct_present_flag
    if bits.flag()? {
        bits.flag()?; // motion_vectors_over_pic_boundaries_flag
        for _ in 0..6 {
            bits.ue()?; // byte/bit denominators, MV limits, reorder and buffering depths
        }
    }
    Some(())
}

fn skip_hrd(bits: &mut BitReader<'_>) -> Option<()> {
    let count_minus_one = bits.ue()?;
    if count_minus_one > 31 {
        return None;
    }
    bits.read(8)?; // bit_rate_scale, cpb_size_scale
    for _ in 0..=count_minus_one {
        bits.ue()?; // bit_rate_value_minus1
        bits.ue()?; // cpb_size_value_minus1
        bits.flag()?; // cbr_flag
    }
    bits.read(20)?; // four length fields
    Some(())
}

fn unescape_rbsp(payload: &[u8]) -> Option<Vec<u8>> {
    let mut rbsp = Vec::with_capacity(payload.len());
    let mut zeros = 0;
    for (index, &byte) in payload.iter().enumerate() {
        if zeros == 2 && byte <= 3 {
            if byte != 3 || *payload.get(index + 1)? > 3 {
                return None;
            }
            zeros = 0;
            continue;
        }
        rbsp.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    Some(rbsp)
}

fn escape_rbsp(rbsp: &[u8]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(rbsp.len());
    let mut zeros = 0;
    for &byte in rbsp {
        if zeros == 2 && byte <= 3 {
            payload.push(3);
            zeros = 0;
        }
        payload.push(byte);
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    payload
}

fn bit_at(bytes: &[u8], pos: usize) -> bool {
    bytes[pos / 8] & (0x80 >> (pos % 8)) != 0
}

struct BitReader<'a> {
    bytes: &'a [u8],
    pos: usize,
    stop: usize,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> Option<Self> {
        let last = *bytes.last()?;
        if last == 0 {
            return None;
        }
        let stop = bytes.len().checked_mul(8)? - 1 - last.trailing_zeros() as usize;
        Some(Self {
            bytes,
            pos: 0,
            stop,
        })
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        let end = self.pos.checked_add(count)?;
        if end > self.stop {
            return None;
        }
        self.pos = end;
        Some(())
    }

    fn read(&mut self, count: usize) -> Option<u32> {
        let end = self.pos.checked_add(count)?;
        if end > self.stop {
            return None;
        }
        let value = (self.pos..end).fold(0, |value, pos| {
            (value << 1) | u32::from(bit_at(self.bytes, pos))
        });
        self.pos = end;
        Some(value)
    }

    fn flag(&mut self) -> Option<bool> {
        Some(self.read(1)? != 0)
    }

    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.read(1)? == 0 {
            zeros += 1;
            if zeros == 32 {
                return None;
            }
        }
        Some((1 << zeros) - 1 + self.read(zeros)?)
    }

    fn se(&mut self) -> Option<i32> {
        let code = self.ue()?;
        let half = (code / 2) as i32;
        Some(if code & 1 == 0 { -half } else { half + 1 })
    }
}

#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    pos: usize,
}

impl BitWriter {
    fn push(&mut self, bit: bool) {
        if self.pos & 7 == 0 {
            self.bytes.push(0);
        }
        if bit {
            self.bytes[self.pos / 8] |= 0x80 >> (self.pos % 8);
        }
        self.pos += 1;
    }

    fn copy_bits(&mut self, bytes: &[u8], range: std::ops::Range<usize>) {
        for pos in range {
            self.push(bit_at(bytes, pos));
        }
    }

    fn ue(&mut self, value: u32) {
        let code = u64::from(value) + 1;
        let leading = code.ilog2();
        for _ in 0..leading {
            self.push(false);
        }
        for shift in (0..=leading).rev() {
            self.push(code & (1 << shift) != 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s22_hevc_offsets_include_existing_encoder_padding() {
        // S22 AA 18.2 ch2 VPS/SPS/PPS 中的 SPS；芯片将 2160 补齐到 2176。
        let mut data = vec![
            0, 0, 0, 1, 66, 1, 1, 1, 96, 0, 0, 3, 0, 176, 0, 0, 3, 0, 0, 3, 0, 150, 160, 1, 224,
            32, 2, 32, 124, 78, 90, 238, 76, 146, 234, 106, 10, 12, 10, 5, 218, 20, 37,
        ];
        assert!(crop_hevc(&mut data, (3840, 2160), (2732, 794)));
        let rbsp = unescape_rbsp(&data[6..]).unwrap();
        let field = hevc_crop_field(&mut BitReader::new(&rbsp).unwrap()).unwrap();
        assert_eq!(field.display, (2732, 794));
        assert_eq!(field.offsets, [277, 277, 341, 350]);
    }

    // x265 3840x2160 testsrc2; expected SPS from FFmpeg hevc_metadata with
    // crop_left=554:crop_right=554:crop_top=682:crop_bottom=684.
    #[test]
    fn hevc_window_matches_ffmpeg_and_preserves_the_other_nals() {
        let original = [
            66, 1, 1, 1, 96, 0, 0, 3, 0, 144, 0, 0, 3, 0, 0, 3, 0, 150, 160, 1, 224, 32, 2, 28, 89,
            110, 146, 147, 11, 192, 90, 2, 0, 0, 3, 0, 2, 0, 0, 3, 0, 60, 16,
        ];
        let expected = [
            66, 1, 1, 1, 96, 0, 0, 3, 0, 144, 0, 0, 3, 0, 0, 3, 0, 150, 160, 1, 224, 32, 2, 28, 96,
            17, 96, 8, 176, 5, 88, 2, 175, 150, 233, 41, 48, 188, 5, 160, 32, 0, 0, 3, 0, 32, 0, 0,
            3, 3, 193,
        ];
        for prefix in [&[0, 0, 1][..], &[0, 0, 0, 1]] {
            let other = [0, 0, 1, 0x44, 1, 0xc0, 0x73, 0xc1, 0x89];
            let mut data = [prefix, &original, &other].concat();
            let reference = [prefix, &expected, &other].concat();
            assert!(!crop_hevc(&mut data, (1920, 1080), (1920, 558)));
            for _ in 0..2 {
                assert!(crop_hevc(&mut data, (3840, 2160), (2732, 794)));
                assert_eq!(data, reference);
            }
        }
    }

    // ffmpeg -f lavfi -i color=s=1920x1080:r=30000/1001 -frames:v 1
    // -c:v libx264 -profile:v high -pix_fmt yuv420p -color_primaries bt709
    // -color_trc bt709 -colorspace bt709 -f h264 orig.h264
    const HIGH_SPS: &[u8] = &[
        0x67, 0x64, 0x00, 0x28, 0xac, 0xd9, 0x40, 0x78, 0x02, 0x27, 0xe5, 0xc0, 0x5a, 0x81, 0x01,
        0x00, 0xa0, 0x00, 0x00, 0x7d, 0x20, 0x00, 0x1d, 0x4c, 0x01, 0xe3, 0x06, 0x32, 0xc0,
    ];

    fn assert_crop(input: &[u8], output: &[u8], visible: (u32, u32), offsets: [u32; 4]) {
        let before = unescape_rbsp(&input[1..]).unwrap();
        let after = unescape_rbsp(&output[1..]).unwrap();
        let mut before_bits = BitReader::new(&before).unwrap();
        let mut after_bits = BitReader::new(&after).unwrap();
        let before_crop = crop_field(&mut before_bits).unwrap();
        let after_crop = crop_field(&mut after_bits).unwrap();
        assert_eq!(input[0], output[0]);
        assert_eq!(after_crop.display, visible);
        assert_eq!(after_crop.offsets, offsets);
        let bits = |bytes: &[u8], range: std::ops::Range<usize>| {
            range.map(|pos| bit_at(bytes, pos)).collect::<Vec<_>>()
        };
        assert_eq!(
            bits(&before, 0..before_crop.start),
            bits(&after, 0..after_crop.start)
        );
        assert_eq!(
            bits(&before, before_crop.end..before_bits.stop + 1),
            bits(&after, after_crop.end..after_bits.stop + 1)
        );
    }

    #[test]
    fn crops_aa_fixture_configuration_and_preserves_pps() {
        let fixture = include_bytes!("../../aahost/fixtures/video-replay.bin");
        assert_eq!(&fixture[..2], &[0, 1]); // CODEC_CONFIG
        let size = u32::from_be_bytes(fixture[2..6].try_into().unwrap()) as usize;
        let config = &fixture[6..6 + size];
        let mut cropped = config.to_vec();
        assert!(crop_annex_b(&mut cropped, (800, 480), (786, 474)));

        let (old_pps, _) = start_code(config, 4).unwrap();
        let (new_pps, _) = start_code(&cropped, 4).unwrap();
        assert_eq!(&cropped[..4], &[0, 0, 0, 1]);
        assert_eq!(config[old_pps..], cropped[new_pps..]);
        assert_crop(
            &config[4..old_pps],
            &cropped[4..new_pps],
            (786, 474),
            [3, 4, 1, 2],
        );
    }

    #[test]
    fn keeps_high_profile_alignment_crop_and_is_idempotent() {
        let encoded = (1920, 1080); // coded height is 1088
        let visible = (1906, 1066);
        let mut data = [&[0, 0, 1][..], HIGH_SPS].concat();
        assert!(crop_annex_b(&mut data, encoded, visible));
        assert_crop(HIGH_SPS, &data[3..], visible, [3, 4, 3, 8]);

        let cropped = data.clone();
        assert!(crop_annex_b(&mut data, encoded, visible));
        assert_eq!(data, cropped);
    }

    #[test]
    fn preserves_main_profile_hrd_and_emulation_prevention() {
        // x264 Main, 1280x720 @ 30 fps, nal-hrd=cbr; timing includes 00 00 03 sequences.
        let sps = [
            0x67, 0x4d, 0x40, 0x1f, 0xec, 0xa0, 0x28, 0x02, 0xdd, 0x80, 0x88, 0x00, 0x00, 0x03,
            0x00, 0x08, 0x00, 0x00, 0x03, 0x01, 0xe3, 0x14, 0x00, 0x07, 0xa1, 0x20, 0x00, 0xf4,
            0x27, 0x36, 0x18, 0x03, 0xc6, 0x0c, 0x65, 0x80,
        ];
        let visible = (1266, 714);
        let mut data = [&[0, 0, 1][..], &sps].concat();
        assert!(crop_annex_b(&mut data, (1280, 720), visible));
        assert_crop(&sps, &data[3..], visible, [3, 4, 1, 2]);
    }

    #[test]
    fn updates_matching_in_band_sps_and_preserves_all_other_bytes() {
        let encoded = (1920, 1080);
        let visible = (1918, 1080);
        let mut unsupported = HIGH_SPS.to_vec();
        unsupported[1] = 110; // High 10
        let malformed = &HIGH_SPS[..HIGH_SPS.len() - 2]; // truncated VUI
        let prefix = [&[0, 0, 0, 1][..], &unsupported, &[0, 0, 1], malformed, &[0]].concat();
        let idr = [0, 0, 1, 0x65, 0x88, 0, 0, 3, 1, 0x20, 0, 0];
        let mut frame = [
            prefix.as_slice(),
            &[0, 0, 0, 1],
            HIGH_SPS,
            &[0, 0, 1],
            HIGH_SPS,
            &idr,
        ]
        .concat();
        let mut sps = [&[0, 0, 1][..], HIGH_SPS].concat();
        assert!(crop_annex_b(&mut sps, encoded, visible));
        assert!(crop_annex_b(&mut frame, encoded, visible));
        assert_eq!(frame, [prefix.as_slice(), &[0], &sps, &sps, &idr].concat());
    }

    #[test]
    fn leaves_nonmatching_or_invalid_input_unchanged() {
        let mut data = [&[0, 0, 1][..], HIGH_SPS].concat();
        let original = data.clone();
        assert!(!crop_annex_b(&mut data, (1920, 1088), (1906, 1066)));
        assert!(!crop_annex_b(&mut data, (1920, 1080), (1907, 1066)));
        assert!(!crop_annex_b(&mut data, (1920, 1080), (1922, 1080)));
        assert_eq!(data, original);

        let mut frame = vec![0, 0, 1, 0x65, 0x88, 0x83];
        frame.resize(1024 * 1024, 0x55);
        let original = frame.clone();
        let address = frame.as_ptr();
        assert!(!crop_annex_b(&mut frame, (1920, 1080), (1906, 1066)));
        assert_eq!(frame.as_ptr(), address);
        assert_eq!(frame, original);
    }
}
