//! Shared framing (`[u32 BE len][json bytes]`, matching `crates/ui/src/video_client.rs`'s
//! length-prefixed convention) and a reconnect-with-backoff TCP client for the metadata broadcast
//! `carplayd` serves (mirrors `crates/control/src/wire.rs::run`'s reconnect shape). Read-only: this
//! client only ever receives, never sends anything back.

use crate::types::{Maneuver, MetadataMessage, NowPlaying, RouteGuidance};
use std::io::Read;
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

/// Guard against a corrupt/desynced length prefix wedging the reader on a huge allocation --
/// matches `video_client.rs`'s own `MAX_MSG` guard.
const MAX_MSG: usize = 1 << 20;

/// Shared, generation-counted snapshot a GTK (or any) client polls from its own main loop. A
/// `Mutex`, not an `AtomicBool`-style primitive (used elsewhere in this project for single-bool
/// state), since metadata is a multi-field snapshot.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct MetadataState {
    pub now_playing: NowPlaying,
    pub route_guidance: RouteGuidance,
    pub maneuver: Maneuver,
    /// Bumped on every applied update, so a poller can cheaply detect "did anything change"
    /// without deep-comparing the whole snapshot every tick (mirrors `carplay-control`'s own
    /// staleness-generation idiom).
    pub generation: u64,
}

pub type SharedMetadata = Arc<Mutex<MetadataState>>;

/// Connect-and-reconnect loop against `carplayd`'s metadata port. Runs forever; call from a
/// dedicated thread.
pub fn run(addr: String, shared: SharedMetadata) {
    loop {
        match TcpStream::connect(&addr) {
            Ok(stream) => {
                log::info!("[metadata] connected to {addr}");
                serve(stream, &shared);
                log::warn!("[metadata] {addr} disconnected — reconnecting");
            }
            Err(e) => {
                log::warn!("[metadata] connect {addr} failed: {e} — retrying");
            }
        }
        thread::sleep(Duration::from_millis(500));
    }
}

fn serve(mut stream: TcpStream, shared: &SharedMetadata) {
    loop {
        let mut len_buf = [0u8; 4];
        if stream.read_exact(&mut len_buf).is_err() {
            return;
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > MAX_MSG {
            log::warn!("[metadata] implausible frame length {len} — dropping connection");
            return;
        }
        let mut buf = vec![0u8; len];
        if stream.read_exact(&mut buf).is_err() {
            return;
        }
        match serde_json::from_slice::<MetadataMessage>(&buf) {
            Ok(msg) => apply(shared, msg),
            Err(e) => log::warn!("[metadata] malformed message ({len} B): {e}"),
        }
    }
}

/// Merge an incoming message into the shared snapshot (safe even if the server ever sends raw
/// deltas instead of pre-merged snapshots -- merging a fully-populated snapshot is equivalent to a
/// full replace, so this is correct either way) and bump the generation counter.
fn apply(shared: &SharedMetadata, msg: MetadataMessage) {
    let mut state = shared.lock().unwrap();
    match msg {
        MetadataMessage::NowPlaying(np) => state.now_playing.merge(np),
        MetadataMessage::RouteGuidance(rg) => state.route_guidance.merge(rg),
        MetadataMessage::Maneuver(m) => state.maneuver.merge(m),
    }
    state.generation = state.generation.wrapping_add(1);
}

/// Encode one message as a length-prefixed frame ready to write to a socket -- used by both
/// `carplayd` (the server, broadcasting) and tests here.
pub fn encode_frame(msg: &MetadataMessage) -> Vec<u8> {
    let json = serde_json::to_vec(msg).expect("MetadataMessage always serializes");
    let mut framed = Vec::with_capacity(4 + json.len());
    framed.extend_from_slice(&(json.len() as u32).to_be_bytes());
    framed.extend_from_slice(&json);
    framed
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    #[test]
    fn client_connects_and_applies_a_broadcast_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let shared: SharedMetadata = Arc::new(Mutex::new(MetadataState::default()));

        let shared_for_thread = shared.clone();
        let addr_for_thread = addr.clone();
        thread::spawn(move || run(addr_for_thread, shared_for_thread));

        let (mut server_stream, _) = listener.accept().unwrap();
        let msg = MetadataMessage::NowPlaying(NowPlaying {
            title: Some("Test Track".into()),
            ..Default::default()
        });
        server_stream.write_all(&encode_frame(&msg)).unwrap();

        // Poll briefly for the background thread to apply it (real network + thread scheduling).
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        loop {
            if shared.lock().unwrap().now_playing.title.as_deref() == Some("Test Track") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "timed out waiting for metadata to apply");
            thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn implausible_frame_length_drops_the_connection_not_panics() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let client = TcpStream::connect(addr).unwrap();
        let (mut server_stream, _) = listener.accept().unwrap();
        server_stream.write_all(&(MAX_MSG as u32 + 1).to_be_bytes()).unwrap();

        let shared: SharedMetadata = Arc::new(Mutex::new(MetadataState::default()));
        serve(client, &shared); // must return promptly, not panic or hang
        assert_eq!(shared.lock().unwrap().generation, 0);
    }
}
