//! mfi.rs — MFi authentication client: offloads Apple's MFi cert/sign to the CCPA over TCP.
//!
//! TWO DISTINCT PLANES — do not conflate them:
//!   (a) THIS coprocessor-oracle plane: a private `op/status` TCP protocol (below) to the MFi 2.0C
//!       chip living on the CCPA. It performs the actual cryptographic primitives — reading the
//!       accessory certificate and signing a challenge digest. Conceptually it mirrors Apple's MFi4
//!       auth-coprocessor messages (`spec::MFI_*`, e.g. RequestAuthCert/AuthCert 0x5112/0x5113 and
//!       the challenge-response 0x5115/0x5216), but the ON-WIRE bytes here are `mfi_oracle.c`'s own
//!       framing, NOT MFi4 messages — don't "correct" them toward the MFi4 spec.
//!   (b) The on-wire iAP2 AUTHENTICATION plane the iPhone speaks: 0xAA00–0xAA06
//!       (RequestAuthenticationCertificate … AuthenticationSucceeded — see
//!       `spec::MSG_REQUEST_AUTHENTICATION_CERTIFICATE` and neighbors). That plane lives in
//!       `state.rs`. The oracle output from (a) is what we wrap and emit as 0xAA01
//!       (AuthenticationCertificate) and 0xAA03 (AuthenticationResponse) on plane (b).
//!
//! PURPOSE. Wired CarPlay requires MFi (Made-for-iPhone) coprocessor authentication inside the iAP2
//! handshake (on-wire messages 0xAA00–0xAA05). The Pi has no MFi chip; the CCPA does. So a tiny
//! `mfi_oracle` runs on the CCPA and we call it over the CCPA's NCM link (TCP `192.168.50.2:5290`)
//! to fetch the accessory certificate and sign the iPhone's challenge. This is the ONLY role the
//! CCPA plays.
//!
//! WIRE PROTOCOL (from `mfi_oracle.c`, plane (a)): request `op(1)|len(2 BE)|payload`; response
//! `status(1)|len(2 BE)|payload`, status 0x00 = OK. op 0x01 = CopyCertificate (~945 B) → feeds
//! 0xAA01; op 0x02 = CreateSignature (20-byte SHA-1 digest → 128 B) → feeds 0xAA03. The MFi 2.0C
//! chip is flaky under rapid reads, so cert and sign each retry 5× with a 400 ms recovery delay.
//! `oracle_ready()` (a cheap TCP connect) gates the flip so a handshake never starts before MFi is
//! answerable.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

pub const ORACLE: &str = "192.168.50.2:5290";
const RETRIES: u32 = 5;
const RETRY_DELAY: Duration = Duration::from_millis(400);
/// Overall deadline for one request's response (header + body), NOT a per-syscall timeout. Audit
/// finding: `set_read_timeout` only bounds each individual `recv()`, not the cumulative
/// `read_exact()` -- a trickling response (consistent with the documented "flaky under rapid
/// reads" chip behavior) could stall a single request far longer than intended, in the worst case
/// for many multiples of this value, one read timeout renewal at a time.
const RESPONSE_DEADLINE: Duration = Duration::from_secs(3);

/// Is the MFi oracle reachable (CCPA link up + oracle listening)? Cheap TCP connect, no chip read —
/// used to gate the flip so we never flip before MFi is answerable.
pub fn oracle_ready() -> bool {
    ORACLE
        .parse()
        .ok()
        .and_then(|addr| TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok())
        .is_some()
}

/// Fetch the accessory certificate (op `0x01`), retrying through transient chip failures.
pub fn cert() -> Option<Vec<u8>> {
    retry(|| request(0x01, &[]))
}

/// Sign a challenge digest (op `0x02`), retrying through transient chip failures.
pub fn sign(challenge: &[u8]) -> Option<Vec<u8>> {
    retry(|| request(0x02, challenge))
}

fn retry(mut f: impl FnMut() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    for _ in 0..RETRIES {
        if let Some(v) = f() {
            return Some(v);
        }
        std::thread::sleep(RETRY_DELAY);
    }
    None
}

/// One oracle round-trip. Returns the payload on status `0x00`, else `None`.
fn request(op: u8, payload: &[u8]) -> Option<Vec<u8>> {
    let addr = ORACLE.parse().ok()?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2)).ok()?;
    let len = u16::try_from(payload.len()).ok()?;
    let mut req = vec![op, (len >> 8) as u8, (len & 0xff) as u8];
    req.extend_from_slice(payload);
    s.write_all(&req).ok()?;

    let deadline = Instant::now() + RESPONSE_DEADLINE;
    let mut hdr = [0u8; 3];
    read_exact_by(&mut s, &mut hdr, deadline)?;
    if hdr[0] != 0x00 {
        return None;
    }
    let n = ((hdr[1] as usize) << 8) | hdr[2] as usize;
    if n == 0 || n > 2048 {
        return None;
    }
    let mut body = vec![0u8; n];
    read_exact_by(&mut s, &mut body, deadline)?;
    Some(body)
}

/// Like `Read::read_exact`, but bounded by an overall wall-clock `deadline` covering the whole
/// fill, not a fixed timeout re-applied to each underlying `recv()`. Re-derives the per-syscall
/// timeout from the remaining budget before every read so a trickling sender cannot extend the
/// total wait past `deadline` one short read at a time.
fn read_exact_by(s: &mut TcpStream, buf: &mut [u8], deadline: Instant) -> Option<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero() {
            return None;
        }
        s.set_read_timeout(Some(remaining)).ok()?;
        match s.read(&mut buf[filled..]) {
            Ok(0) => return None, // peer closed before filling the buffer
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return None, // timeout or real I/O error
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    /// A response trickling in slower than the per-read timeout but under the OVERALL deadline
    /// must still succeed -- proves this is not just a tighter single-shot timeout.
    #[test]
    fn succeeds_on_slow_trickle_within_overall_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            for byte in [1u8, 2, 3, 4, 5] {
                std::thread::sleep(Duration::from_millis(120));
                sock.write_all(&[byte]).unwrap();
            }
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut buf = [0u8; 5];
        assert_eq!(read_exact_by(&mut client, &mut buf, deadline), Some(()));
        assert_eq!(buf, [1, 2, 3, 4, 5]);
        server.join().unwrap();
    }

    /// A response that never fully arrives must fail once the OVERALL deadline passes, not hang
    /// indefinitely by getting a fresh per-syscall timeout on every partial read (the bug this
    /// fixes: the old code re-applied a fixed 3s timeout to each `recv()`, so a sender emitting one
    /// byte every ~2.9s could stall the whole read far past the intended budget).
    #[test]
    fn fails_once_overall_deadline_passes_even_with_partial_progress() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            // Sends 2 of 5 needed bytes, each spaced under the deadline, then goes silent forever.
            sock.write_all(&[1]).unwrap();
            std::thread::sleep(Duration::from_millis(150));
            sock.write_all(&[2]).unwrap();
            std::thread::sleep(Duration::from_secs(5));
        });
        let mut client = TcpStream::connect(addr).unwrap();
        let start = Instant::now();
        let deadline = start + Duration::from_millis(400);
        let mut buf = [0u8; 5];
        assert_eq!(read_exact_by(&mut client, &mut buf, deadline), None);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "must fail near the overall deadline (~400ms), not hang for multiple read-timeout renewals; took {:?}",
            start.elapsed()
        );
        drop(server); // the spawned thread outlives the test; detach rather than join its 5s sleep
    }
}
