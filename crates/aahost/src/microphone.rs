//! Bounded microphone PCM for one AA session. Samples are never written to disk.
use std::{collections::VecDeque, sync::Mutex, time::Instant};

/// One packet is 20 ms of 16 kHz mono PCM.
pub const SAMPLES: usize = 320;

#[derive(Debug, Default)]
struct State {
    request: Option<Instant>,
    ready: Option<bool>,
    queue: VecDeque<(Instant, [i16; SAMPLES])>,
}

/// Shared between the AA session and the car audio pump.
#[derive(Debug, Default)]
pub struct Microphone(Mutex<State>);

impl Microphone {
    /// Current phone capture request; used to identify stale audio streams after a reopen.
    pub fn request(&self) -> Option<Instant> { self.0.lock().unwrap().request }

    pub(crate) fn set_request(&self, request: Option<Instant>) {
        *self.0.lock().unwrap() = State { request, ..State::default() };
    }

    /// Report whether car capture could be set up for this request.
    pub fn ready(&self, request: Instant, ready: bool) {
        let mut state = self.0.lock().unwrap();
        if state.request == Some(request) {
            state.ready = Some(ready);
            if !ready { state.queue.clear(); }
        }
    }

    pub(crate) fn readiness(&self) -> Option<bool> { self.0.lock().unwrap().ready }

    /// Queue recent samples only for the active capture request.
    pub fn push(&self, request: Instant, samples: [i16; SAMPLES]) {
        let mut state = self.0.lock().unwrap();
        if state.request == Some(request) && state.ready == Some(true) {
            if state.queue.len() == 5 { state.queue.pop_front(); }
            state.queue.push_back((Instant::now(), samples));
        }
    }

    pub(crate) fn pop(&self) -> Option<[i16; SAMPLES]> {
        let mut state = self.0.lock().unwrap();
        while let Some((at, samples)) = state.queue.pop_front() {
            if at.elapsed().as_millis() < 120 { return Some(samples); }
        }
        None
    }
}
