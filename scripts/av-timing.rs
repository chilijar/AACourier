//! 原生转码台架诊断。只记单调时间、通道、PTS、尺寸和阶段，不记录载荷。
use std::{
    io::{BufWriter, Write},
    sync::{mpsc, OnceLock},
    time::Instant,
};

struct Recorder {
    start: Instant,
    tx: mpsc::SyncSender<(&'static str, [u64; 8])>,
}

fn recorder() -> Option<&'static Recorder> {
    static TRACE: OnceLock<Option<Recorder>> = OnceLock::new();
    TRACE
        .get_or_init(|| {
            let path = std::env::var_os("AAC_AV_TIMING")?;
            use std::os::unix::fs::OpenOptionsExt;
            let file = std::fs::OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(0o600)
                .open(path)
                .ok()?;
            let (tx, rx) = mpsc::sync_channel::<(&'static str, [u64; 8])>(512);
            let start = Instant::now();
            let epoch = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_micros();
            std::thread::Builder::new()
                .name("av-timing".into())
                .spawn(move || {
                    let mut out = BufWriter::new(file);
                    if writeln!(out, "epoch {epoch}").is_err() {
                        return;
                    }
                    let mut flush = Instant::now();
                    for (tag, values) in rx.into_iter().take(100_000) {
                        let [a, b, c, d, e, f, g, h] = values;
                        if writeln!(out, "{tag} {a} {b} {c} {d} {e} {f} {g} {h}").is_err() {
                            break;
                        }
                        if flush.elapsed().as_millis() >= 500 {
                            if out.flush().is_err() {
                                break;
                            }
                            flush = Instant::now();
                        }
                    }
                })
                .ok()?;
            Some(Recorder { start, tx })
        })
        .as_ref()
}

/// 进程内统一时间轴，微秒。
pub fn now() -> u64 {
    recorder().map_or(0, |r| r.start.elapsed().as_micros() as u64)
}

/// 队列满时舍弃诊断行，不阻塞投影。
pub fn mark(tag: &'static str, values: [u64; 8]) {
    if let Some(r) = recorder() {
        let _ = r.tx.try_send((tag, values));
    }
}
