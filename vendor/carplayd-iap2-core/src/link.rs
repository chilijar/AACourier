//! iap2/link.rs — the iAP2 LINK layer: SOP framing, two's-complement checksum, seq/ack windowing.
//!
//! PURPOSE. Every iAP2 control message rides inside a link-layer packet; this module builds and parses
//! those packets (SYN, bare ACK, and data/control frames) and tracks the sequence/ack numbers. Pure
//! byte logic, no I/O — the driver owns the endpoints. Faithful port of `iap2_pi.c`'s
//! `send_msg`/`send_bare_ack`/RX-header parse, unit-tested against the exact 26-byte SYN captured on
//! the device.
//!
//! PACKET LAYOUT:
//!   [SOP1=FF][SOP2=5A][len BE16][ctl][seq][ack][sess][hdr_cks]   (9-byte header)
//!   [payload...][payload_cks]                                     (only when len > 9)
//! `len` is the whole packet length; a bare ACK is header-only (len=9) and does NOT consume a seq.

pub const SOP1: u8 = 0xFF;
pub const SOP2: u8 = 0x5A;
pub const CTL_SYN: u8 = 0x80;
pub const CTL_ACK: u8 = 0x40;

/// The fixed 6-byte detect prelude (`FF 55 02 00 EE 10`) — not a link packet, sent before SYN.
pub const DETECT: [u8; 6] = [0xFF, 0x55, 0x02, 0x00, 0xEE, 0x10];

/// The 16-byte SYN link parameters (from `iap2_pi.c`: max pkt/retransmit/cumulative-ack timings).
pub const SYN_PARAMS: [u8; 16] = [1, 32, 0x10, 0x00, 0x07, 0xD0, 0x07, 0xD0, 30, 6, 1, 0, 1, 2, 1, 1];

/// Two's-complement checksum: `(0x100 - (Σ bytes & 0xff)) & 0xff`.
pub fn cks(b: &[u8]) -> u8 {
    let sum: u32 = b.iter().map(|&x| x as u32).sum();
    ((0x100 - (sum & 0xff)) & 0xff) as u8
}

/// A received link packet with its header parsed. `payload` is the post-header region as the C treats
/// it (`b[9..]`, i.e. it still carries the trailing payload-checksum byte).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rx {
    pub ctl: u8,
    pub seq: u8,
    pub ack: u8,
    pub sess: u8,
    pub payload: Vec<u8>,
}

impl Rx {
    /// Both SYN and ACK control bits set — the link-up SYN-ACK.
    pub fn is_syn_ack(&self) -> bool {
        (self.ctl & 0xC0) == 0xC0
    }
}

/// The accessory link endpoint: our outgoing seq and the peer's last seq (echoed as ack).
#[derive(Debug, Default)]
pub struct Link {
    pub my_seq: u8,
    pub peer_seq: u8,
}

impl Link {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a SYN packet carrying the 16-byte link params (consumes a seq).
    pub fn build_syn(&mut self, params: &[u8; 16]) -> Vec<u8> {
        let total = 9 + 16 + 1;
        let mut pkt = vec![
            SOP1, SOP2, (total >> 8) as u8, (total & 0xff) as u8, CTL_SYN, self.my_seq, 0, 0,
        ];
        self.my_seq = self.my_seq.wrapping_add(1);
        pkt.push(cks(&pkt[..8]));
        pkt.extend_from_slice(params);
        pkt.push(cks(params));
        pkt
    }

    /// Build a control-session message packet (consumes a seq).
    pub fn build_msg(&mut self, sess: u8, msg_id: u16, body: &[u8]) -> Vec<u8> {
        let payload = msg_payload(msg_id, body);
        let total = 9 + payload.len() + 1;
        let mut pkt = vec![
            SOP1, SOP2, (total >> 8) as u8, (total & 0xff) as u8,
            CTL_ACK, self.my_seq, self.peer_seq, sess,
        ];
        self.my_seq = self.my_seq.wrapping_add(1);
        pkt.push(cks(&pkt[..8]));
        pkt.extend_from_slice(&payload);
        pkt.push(cks(&payload));
        pkt
    }

    /// Build a packet whose payload is sent RAW on `sess` — no `[40 40][total][msg_id]` control
    /// wrapper. Needed by the **File Transfer session (session 2)**, whose datagrams are bare
    /// `[id][opcode][args…]` (the album-artwork path: Accept `[id][01]` / Success `[id][05]`).
    /// Consumes a seq like `build_msg`. See ccpa_custom `iap2d/src/metadata.rs`.
    pub fn build_raw(&mut self, sess: u8, payload: &[u8]) -> Vec<u8> {
        let total = 9 + payload.len() + 1;
        let mut pkt = vec![
            SOP1, SOP2, (total >> 8) as u8, (total & 0xff) as u8,
            CTL_ACK, self.my_seq, self.peer_seq, sess,
        ];
        self.my_seq = self.my_seq.wrapping_add(1);
        pkt.push(cks(&pkt[..8]));
        pkt.extend_from_slice(payload);
        pkt.push(cks(payload));
        pkt
    }

    /// Build a bare ACK — header only, does NOT consume a seq (echoes `my_seq-1`), like `send_bare_ack`.
    pub fn build_ack(&self) -> Vec<u8> {
        let mut a = vec![
            SOP1, SOP2, 0, 9, CTL_ACK, self.my_seq.wrapping_sub(1), self.peer_seq, 0,
        ];
        a.push(cks(&a[..8]));
        a
    }

    /// Parse the FIRST link packet from a received buffer, recording the peer seq. `None` if it is
    /// not a valid SOP frame: too short, wrong magic, a declared length that doesn't fit the buffer,
    /// or a bad header/payload checksum. The checksum verification (audit finding: a prior version
    /// accepted any buffer starting with the magic bytes regardless of checksum, silently desyncing
    /// peer_seq on a bit-flipped or torn USB read) is kept — it's the only place in the stack that
    /// can catch wire corruption.
    ///
    /// COALESCED READS: we bound the packet by its own `declared_len` rather than requiring it to
    /// equal `b.len()`. The `/dev/android_iap2` char device can hand us more than one link packet
    /// in a single read — in particular the iPhone piggybacks `0xAA05 AuthSuccess` with the next
    /// `0x1D00 StartIdentification` frame, so that read carries two packets. Parsing just the first
    /// (and letting the driver's per-packet ACK make the iPhone retransmit the rest) matches the
    /// proven `iap2_auth.c`, which processes one message per read. The prior `declared_len != b.len()`
    /// rejection silently dropped that coalesced AuthSuccess and stalled authentication at SignSent.
    pub fn parse(&mut self, b: &[u8]) -> Option<Rx> {
        if b.len() < 9 || b[0] != SOP1 || b[1] != SOP2 {
            return None;
        }
        let declared_len = ((b[2] as usize) << 8) | b[3] as usize;
        // The first packet must be a complete link frame (>=9 header bytes) that fits in the read.
        if declared_len < 9 || declared_len > b.len() {
            return None;
        }
        let pkt = &b[..declared_len]; // ignore any trailing coalesced packet(s)
        if cks(&pkt[..8]) != pkt[8] {
            return None;
        }
        let payload = if declared_len > 9 {
            let body = &pkt[9..];
            // The trailing byte is the payload checksum (see msg_payload/build_msg); the C's own
            // `payload` slice included it, so Rx.payload keeps that shape, but we still verify it.
            let (data, sum_byte) = body.split_at(body.len() - 1);
            if cks(data) != sum_byte[0] {
                return None;
            }
            body.to_vec()
        } else {
            Vec::new()
        };
        let rx = Rx { ctl: pkt[4], seq: pkt[5], ack: pkt[6], sess: pkt[7], payload };
        self.peer_seq = rx.seq;
        Some(rx)
    }
}

/// The control-session payload: `[40 40][total BE16][msg_id BE16][body]`, `total = 6 + body.len()`.
pub fn msg_payload(msg_id: u16, body: &[u8]) -> Vec<u8> {
    let total = 6 + body.len();
    let mut pl = vec![
        0x40, 0x40, (total >> 8) as u8, (total & 0xff) as u8, (msg_id >> 8) as u8, (msg_id & 0xff) as u8,
    ];
    pl.extend_from_slice(body);
    pl
}

/// Byte length of the FIRST link packet in `b` (its declared length), or `None` if `b` doesn't start
/// with a plausible frame. Lets a caller walk a COALESCED read packet-by-packet instead of dropping
/// everything after the first — required by the File-Transfer session (album artwork), whose ~26 data
/// fragments arrive several-per-read and are never retransmitted once ACKed, so a first-packet-only
/// drain silently truncates the file (observed 2026-07-12: a 92 KB JPEG completed at 47 KB).
pub fn packet_len(b: &[u8]) -> Option<usize> {
    if b.len() < 9 || b[0] != SOP1 || b[1] != SOP2 {
        return None;
    }
    let declared_len = ((b[2] as usize) << 8) | b[3] as usize;
    if declared_len < 9 || declared_len > b.len() {
        return None;
    }
    Some(declared_len)
}

/// Extract the message id from a control-session payload, if well-formed (`40 40` prefix, ≥6 bytes).
pub fn parse_msg_id(payload: &[u8]) -> Option<u16> {
    if payload.len() < 6 || payload[0] != 0x40 || payload[1] != 0x40 {
        return None;
    }
    Some(((payload[4] as u16) << 8) | payload[5] as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_device_vectors() {
        // SYN header (first 8 bytes) checksum from the live capture = 0x0d.
        assert_eq!(cks(&[0xFF, 0x5A, 0x00, 0x1A, 0x80, 0x00, 0x00, 0x00]), 0x0D);
        // SYN param checksum from the live capture = 0xf7.
        assert_eq!(cks(&SYN_PARAMS), 0xF7);
    }

    #[test]
    fn build_syn_matches_captured_bytes() {
        // The exact 26-byte SYN observed on the device:
        // ff 5a 00 1a 80 00 00 00 0d 01 20 10 00 07 d0 07 d0 1e 06 01 00 01 02 01 01 f7
        let expected: [u8; 26] = [
            0xFF, 0x5A, 0x00, 0x1A, 0x80, 0x00, 0x00, 0x00, 0x0D, 0x01, 0x20, 0x10, 0x00, 0x07,
            0xD0, 0x07, 0xD0, 0x1E, 0x06, 0x01, 0x00, 0x01, 0x02, 0x01, 0x01, 0xF7,
        ];
        let mut link = Link::new();
        assert_eq!(link.build_syn(&SYN_PARAMS), expected);
        assert_eq!(link.my_seq, 1, "SYN consumes a seq");
    }

    #[test]
    fn msg_payload_and_parse_roundtrip() {
        let pl = msg_payload(0xAA01, &[1, 2, 3]);
        // [40 40][00 09][AA 01][01 02 03], total = 6 + 3 = 9
        assert_eq!(pl, vec![0x40, 0x40, 0x00, 0x09, 0xAA, 0x01, 1, 2, 3]);
        assert_eq!(parse_msg_id(&pl), Some(0xAA01));
        assert_eq!(parse_msg_id(&[0x40, 0x41]), None);
    }

    #[test]
    fn bare_ack_is_header_only() {
        let mut link = Link::new();
        link.my_seq = 3;
        link.peer_seq = 7;
        let a = link.build_ack();
        assert_eq!(a.len(), 9);
        assert_eq!(a[5], 2, "ack echoes my_seq-1");
        assert_eq!(a[6], 7, "ack carries peer_seq");
        assert_eq!(a[8], cks(&a[..8]));
    }

    #[test]
    fn parse_records_peer_seq_and_detects_syn_ack() {
        let mut link = Link::new();
        // ctl 0xC0 = SYN|ACK. Header checksum must be correct now that parse() verifies it:
        // cks(&[FF,5A,00,09,C0,2A,00,00]) = 0xB4.
        let header = [SOP1, SOP2, 0, 9, 0xC0, 42, 0, 0];
        let mut pkt = header.to_vec();
        pkt.push(cks(&header));
        let rx = link.parse(&pkt).unwrap();
        assert!(rx.is_syn_ack());
        assert_eq!(link.peer_seq, 42);
        assert!(link.parse(&[0x00, 0x00]).is_none());
    }

    #[test]
    fn parse_rejects_bad_header_checksum() {
        let mut link = Link::new();
        // Same header as above but with a deliberately wrong checksum byte (0 instead of 0xB4) --
        // must now be rejected rather than silently accepted with a corrupted peer_seq.
        assert!(link.parse(&[SOP1, SOP2, 0, 9, 0xC0, 42, 0, 0, 0]).is_none());
        assert_eq!(link.peer_seq, 0, "a rejected packet must not update peer_seq");
    }

    #[test]
    fn parse_rejects_declared_length_mismatch() {
        let mut link = Link::new();
        let header = [SOP1, SOP2, 0, 26, 0xC0, 42, 0, 0]; // declares 26 bytes, but only 9 supplied
        let mut pkt = header.to_vec();
        pkt.push(cks(&header));
        assert!(link.parse(&pkt).is_none());
    }

    #[test]
    fn parse_rejects_bad_payload_checksum() {
        let mut link = Link::new();
        let mut pkt = link.build_msg(1, 0xAA01, &[1, 2, 3]);
        let last = pkt.len() - 1;
        pkt[last] ^= 0xFF; // corrupt the trailing payload checksum byte
        assert!(link.parse(&pkt).is_none());
    }

    #[test]
    fn parse_first_packet_of_coalesced_read() {
        // Regression: the iPhone piggybacks 0xAA05 AuthSuccess with the next 0x1D00 frame in a
        // single /dev/android_iap2 read. parse() must return the FIRST packet (not drop the whole
        // buffer because declared_len != b.len()), and the trailing packet must remain parseable.
        let mut sender = Link::new();
        sender.peer_seq = 5;
        let p1 = sender.build_msg(1, 0xAA05, &[]); // AuthSuccess
        let p2 = sender.build_msg(1, 0x1D00, &[]); // StartIdentification, coalesced behind it
        let seq1 = p1[5];
        let mut buf = p1.clone();
        buf.extend_from_slice(&p2);

        let mut rx_link = Link::new();
        let rx = rx_link.parse(&buf).expect("first packet parses despite trailing data");
        assert_eq!(parse_msg_id(&rx.payload), Some(0xAA05));
        assert_eq!(rx_link.peer_seq, seq1, "peer_seq is the FIRST packet's seq");
        // the trailing coalesced packet is independently parseable (driver/retransmit handles it)
        let rx2 = rx_link.parse(&buf[p1.len()..]).expect("second packet parses");
        assert_eq!(parse_msg_id(&rx2.payload), Some(0x1D00));
    }
}
