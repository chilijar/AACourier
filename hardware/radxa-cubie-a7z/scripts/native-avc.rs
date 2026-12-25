//! Linux 开发板实验构建：4K HEVC → 原生 2732×794 AVC。仅原始图像队列可以丢帧。
use super::{AtomicBool, ForwardHub, Ordering};
use aahost::video_pipeline::VideoEvent;
use gst::prelude::*;
use gst_app::{AppSink, AppSrc};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{Receiver, Sender};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const NS: u64 = 1_000_000_000;
fn index(pts: gst::ClockTime) -> u64 {
    ((pts.nseconds() as u128 * 30 + 500_000_000) / NS as u128) as u64
}
struct Stamp {
    pts: u64,
    at: Instant,
    decode: Instant,
    crop: Instant,
    encode: Instant,
}
struct Stats {
    start: Instant,
    received: u64,
    sent: u64,
    lost: u64,
    pending: BTreeMap<u64, Stamp>,
    samples: Vec<[u64; 6]>,
}
impl Stats {
    fn new() -> Self {
        Self {
            start: Instant::now(),
            received: 0,
            sent: 0,
            lost: 0,
            pending: BTreeMap::new(),
            samples: vec![],
        }
    }
    fn report(&mut self) {
        let elapsed = self.start.elapsed();
        let n = self.samples.len();
        if n == 0 {
            return;
        }
        let mut med = [0; 6];
        let mut p95 = [0; 6];
        for j in 0..6 {
            self.samples.sort_unstable_by_key(|x| x[j]);
            med[j] = self.samples[(n - 1) / 2][j];
            p95[j] = self.samples[(n * 95).div_ceil(100) - 1][j];
        }
        eprintln!("[native] in={} out={} drop={} pending={} window={n}/{}ms us decode/crop/queue/encode/copy/total p50={med:?} p95={p95:?} max={}",self.received,self.sent,self.lost,self.pending.len(),elapsed.as_millis(),self.samples[n-1][5]);
        self.start = Instant::now();
        self.samples.clear();
    }
}
fn split(data: &[u8]) -> Option<(Vec<u8>, Vec<u8>, bool)> {
    let mut cfg = vec![];
    let mut frame = Vec::with_capacity(data.len());
    let mut key = false;
    let mut it = data
        .windows(3)
        .enumerate()
        .filter_map(|(i, s)| (s == [0, 0, 1]).then_some(i))
        .peekable();
    while let Some(i) = it.next() {
        let mut end = it.peek().copied().unwrap_or(data.len());
        while end > i + 3 && data[end - 1] == 0 {
            end -= 1;
        }
        let p = data.get(i + 3..end)?;
        let kind = p.first()? & 31;
        let dst = match kind {
            7 | 8 => &mut cfg,
            1 | 5 => {
                key |= kind == 5;
                &mut frame
            }
            6 | 9 | 12 => continue,
            _ => return None,
        };
        dst.extend_from_slice(&[0, 0, 0, 1]);
        dst.extend_from_slice(p);
    }
    (!frame.is_empty()).then_some((cfg, frame, key))
}
struct Encoder {
    pipe: gst::Pipeline,
    src: AppSrc,
    stats: Arc<Mutex<Stats>>,
    bus: gst::Bus,
}
impl Drop for Encoder {
    fn drop(&mut self) {
        let _ = self.pipe.set_state(gst::State::Null);
    }
}
impl Encoder {
    fn open(tx: Sender<VideoEvent>, threads: u32) -> Result<Self> {
        // 默认复制到紧凑的 NV12：视图在台架上更快，但 S25 切换动画实测较差。
        let allwinner = allwinner();
        let crop = if allwinner {
            // CedarC 输出 3840×2176，底部含 16 行对齐填充。
            "videocrop name=crop top=682 bottom=700 left=554 right=554 ! videoconvert"
        } else if use_view() {
            r#"capssetter name=crop caps="video/x-raw,width=(int)2732,height=(int)794""#
        } else {
            "videocrop name=crop top=682 bottom=684 left=554 right=554"
        };
        // 只扩展已解码原始帧队列；无预填等待，积压超过上限仍丢最旧画面。
        let raw_queue = std::env::var("AAC_RAW_QUEUE")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|n| (1..=4).contains(n))
            .unwrap_or(3);
        eprintln!("[native] raw_queue={raw_queue}");
        let decoder = if allwinner {
            "omxhevcvideodec name=dec afbc=false"
        } else {
            "mppvideodec name=dec"
        };
        let raw = if allwinner {
            "YV12,width=3840,height=2176"
        } else {
            "NV12,width=3840,height=2160"
        };
        let desc = format!("appsrc name=src is-live=true block=false max-buffers=4 format=time caps=\"video/x-h265,stream-format=byte-stream,alignment=au,framerate=30/1\" ! \
            h265parse ! \
            {decoder} ! \
            video/x-raw,format={raw} ! \
            {crop} ! \
            video/x-raw,format=NV12,width=2732,height=794 ! \
            queue name=q max-size-buffers={raw_queue} max-size-time=0 max-size-bytes=0 leaky=downstream ! \
            identity drop-allocation=true ! omxh264videoenc name=enc target-bitrate=12000000 ! \
            video/x-h264,profile=high,stream-format=byte-stream,alignment=au ! \
            appsink name=dst sync=false async=false max-buffers=2");
        let pipe = gst::parse::launch(&desc)?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "pipeline")?;
        let src = pipe.by_name("src").unwrap().downcast::<AppSrc>().unwrap();
        let sink = pipe.by_name("dst").unwrap().downcast::<AppSink>().unwrap();
        let stats = Arc::new(Mutex::new(Stats::new()));
        for name in ["dec", "crop", "q"] {
            let st = stats.clone();
            pipe.by_name(name)
                .unwrap()
                .static_pad("src")
                .unwrap()
                .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                    if name == "crop" && use_view() && !allwinner {
                        if let Some(b) = info.buffer_mut() {
                            let Some(v) = view(b) else {
                                READY.store(false, Ordering::Release);
                                eprintln!("[native] invalid frame layout");
                                return gst::PadProbeReturn::Drop;
                            };
                            *b = v;
                        }
                    }
                    if let Some(t) = info.buffer().and_then(|b| b.pts()) {
                        if let Some(s) = st.lock().unwrap().pending.get_mut(&index(t)) {
                            match name {
                                "dec" => s.decode = Instant::now(),
                                "crop" => s.crop = Instant::now(),
                                _ => s.encode = Instant::now(),
                            }
                        }
                    }
                    gst::PadProbeReturn::Ok
                });
        }
        let st = stats.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let end = Instant::now();
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let pts = buf.pts().ok_or(gst::FlowError::Error)?;
                    let seg = sample
                        .segment()
                        .and_then(|s| s.downcast_ref::<gst::ClockTime>())
                        .ok_or(gst::FlowError::Error)?;
                    let i = index(seg.to_running_time(pts).ok_or(gst::FlowError::Error)?);
                    let data = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                    let (cfg, data, is_keyframe) =
                        split(data.as_slice()).ok_or(gst::FlowError::Error)?;
                    let mut a = st.lock().unwrap();
                    let s = a.pending.remove(&i).ok_or(gst::FlowError::Error)?;
                    while a.pending.first_key_value().is_some_and(|(&k, _)| k < i) {
                        a.pending.pop_first();
                        a.lost += 1;
                    }
                    if a.sent == 0 {
                        if !is_keyframe || cfg.is_empty() {
                            return Err(gst::FlowError::Error);
                        }
                        tx.try_send(VideoEvent::Config(cfg))
                            .map_err(|_| gst::FlowError::Flushing)?;
                    }
                    tx.try_send(VideoEvent::Frame {
                        data,
                        pts_us: s.pts,
                        is_keyframe,
                    })
                    .map_err(|_| gst::FlowError::Flushing)?;
                    let us = |d: Duration| d.as_micros() as u64;
                    aahost::av_timing::mark(
                        "avc",
                        [
                            2,
                            s.pts,
                            i,
                            aahost::av_timing::now(),
                            us(s.decode - s.at),
                            us(s.crop - s.decode),
                            us(s.encode - s.crop),
                            us(end - s.encode),
                        ],
                    );
                    a.sent += 1;
                    a.samples.push([
                        us(s.decode - s.at),
                        us(s.crop - s.decode),
                        us(s.encode - s.crop),
                        us(end - s.encode),
                        us(end.elapsed()),
                        us(s.at.elapsed()),
                    ]);
                    if a.start.elapsed() >= Duration::from_secs(1) || a.sent == 1 {
                        a.report()
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        let bus = pipe.bus().unwrap();
        let obj = Self {
            pipe,
            src,
            stats,
            bus,
        };
        obj.pipe.set_state(gst::State::Playing)?;
        Ok(obj)
    }
    fn push(&self, data: Vec<u8>, pts: u64) -> Result<()> {
        let mut a = self.stats.lock().unwrap();
        let i = a.received;
        aahost::av_timing::mark(
            "push",
            [
                2,
                pts,
                i,
                aahost::av_timing::now(),
                data.len() as u64,
                a.pending.len() as u64,
                0,
                0,
            ],
        );
        // CedarC 首次分配帧缓冲约需一秒，允许有界启动积压。
        let limit = 64;
        if a.pending.len() >= limit {
            return Err("decoder backlog".into());
        }
        let now = Instant::now();
        a.pending.insert(
            i,
            Stamp {
                pts,
                at: now,
                decode: now,
                crop: now,
                encode: now,
            },
        );
        a.received += 1;
        drop(a);
        let mut buf = gst::Buffer::from_mut_slice(data);
        let b = buf.get_mut().unwrap();
        let t = gst::ClockTime::from_nseconds(i * NS / 30);
        b.set_pts(t);
        b.set_dts(t);
        b.set_duration(gst::ClockTime::from_nseconds(NS / 30));
        self.src.push_buffer(buf)?;
        Ok(())
    }
    fn check(&self) -> Result<()> {
        if let Some(msg) = self.bus.pop_filtered(&[gst::MessageType::Error]) {
            if let gst::MessageView::Error(e) = msg.view() {
                return Err(format!("{} {:?}", e.error(), e.debug()).into());
            }
        }
        if std::fs::read_to_string("/sys/class/thermal/thermal_zone0/temp")?
            .trim()
            .parse::<i32>()?
            >= 82000
        {
            return Err("thermal stop".into());
        }
        Ok(())
    }
}
fn allwinner() -> bool {
    true
}

fn use_view() -> bool {
    static VIEW: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *VIEW.get_or_init(|| std::env::var("AAC_CROP_VIEW").as_deref() == Ok("1"))
}

static READY: AtomicBool = AtomicBool::new(false);
pub(crate) fn init() {
    let start = Instant::now();
    let board = std::fs::read("/proc/device-tree/compatible").unwrap_or_default();
    let a733 = board.split(|b| *b == 0).any(|s| s == b"allwinner,sun60i-a733" || s == b"radxa,cubie-a7z");
    let enabled = std::env::var("AAC_A733_HW_TRANSCODE").as_deref() == Ok("1");
    let ok = a733 && enabled && gst::init().is_ok()
        && [
            if allwinner() {
                "omxhevcvideodec"
            } else {
                "mppvideodec"
            },
            "videoconvert",
            "h265parse",
            if use_view() && !allwinner() {
                "capssetter"
            } else {
                "videocrop"
            },
            "omxh264videoenc",
            "identity",
            "appsrc",
            "appsink",
        ]
        .iter()
        .all(|name| gst::ElementFactory::find(name).is_some());
    READY.store(ok, Ordering::Release);
    eprintln!(
        "[a733-native] init={ok} allwinner={} {:?}",
        allwinner(),
        start.elapsed()
    );
}
pub(crate) fn available() -> bool {
    READY.load(Ordering::Acquire)
}
fn relay(
    mut rx: Receiver<VideoEvent>,
    tx: Sender<VideoEvent>,
    hub: &ForwardHub,
    refresh: &AtomicBool,
) -> Result<()> {
    let mut enc = Encoder::open(tx.clone(), if allwinner() { 8 } else { 4 })?;
    // 空闲画面可能没有新 DATA。短暂等下一帧，超时仍请 AA 重开画面。
    let mut refresh_at = None;
    let mut prefix = None;
    let mut asked = None;
    let mut generation = None;
    let mut check = Instant::now();
    let mut source_start = Instant::now();
    let mut inputs = 0;
    let mut previous_pts: Option<u64> = None;
    let mut pts_gap = 0;
    let mut gap = Duration::ZERO;
    let mut last = Instant::now();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()?;
    while !tx.is_closed() {
        if refresh.swap(false, Ordering::AcqRel) {
            refresh_at = Some(Instant::now());
        }
        if check.elapsed() >= Duration::from_millis(500) {
            enc.check()?;
            check = Instant::now();
        }
        let ev = match rt
            .block_on(async { tokio::time::timeout(Duration::from_millis(200), rx.recv()).await })
        {
            Ok(Some(ev)) => ev,
            Ok(None) => break,
            Err(_) => {
                if refresh_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(200)) {
                    refresh_at = None;
                    hub.request_video_keyframe();
                } else if prefix.is_some() && asked.is_none() {
                    hub.request_video_keyframe();
                    asked = Some(Instant::now());
                }
                continue;
            }
        };
        match ev {
            VideoEvent::MainConfig {
                display,
                generation: g,
                data,
            } if display.visible() == (2732, 794) && display.uses_hevc() => {
                if generation.is_some_and(|old| old != g) {
                    previous_pts = None;
                    inputs = 0;
                    gap = Duration::ZERO;
                    pts_gap = 0;
                    drop(enc);
                    enc = Encoder::open(tx.clone(), if allwinner() { 8 } else { 4 })?;
                }
                generation = Some(g);
                prefix = Some(data);
                asked = None;
            }
            VideoEvent::Frame {
                mut data,
                pts_us,
                is_keyframe,
            } if generation.is_some() => {
                if prefix.is_some() && !is_keyframe {
                    if asked.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
                        hub.request_video_keyframe();
                        asked = Some(Instant::now());
                    }
                    continue;
                }
                // 手机的 IDR 不能代替输出端的 AVC IDR。只在编码线程发事件，避免阻塞声音和输入。
                let requested = refresh.swap(false, Ordering::AcqRel);
                if refresh_at.take().is_some()
                    || requested
                    || (is_keyframe && enc.stats.lock().unwrap().received > 0)
                {
                    let pad = enc
                        .pipe
                        .by_name("enc")
                        .and_then(|e| e.static_pad("src"))
                        .ok_or("x264 src pad")?;
                    if !pad.send_event(
                        gst_video::UpstreamForceKeyUnitEvent::builder()
                            .all_headers(true)
                            .build(),
                    ) {
                        return Err("x264 rejected IDR request".into());
                    }
                    eprintln!("[native] requested local AVC IDR");
                }
                if let Some(mut config) = prefix.take() {
                    config.append(&mut data);
                    data = config;
                }
                let now = Instant::now();
                inputs += 1;
                if let Some(prev) = previous_pts {
                    gap = gap.max(now.duration_since(last));
                    pts_gap = pts_gap.max(pts_us.saturating_sub(prev));
                } else {
                    source_start = now;
                }
                previous_pts = Some(pts_us);
                last = now;
                if source_start.elapsed() >= Duration::from_secs(1) {
                    eprintln!(
                        "[native] source={} ms={} maxGap={} backlog={} ptsGapUs={}",
                        inputs,
                        source_start.elapsed().as_millis(),
                        gap.as_millis(),
                        rx.len(),
                        pts_gap
                    );
                    inputs = 0;
                    pts_gap = 0;
                    source_start = now;
                    gap = Duration::ZERO;
                }
                enc.push(data, pts_us)?;
            }
            VideoEvent::Frame { .. } => (),
            _ => return Err("AA display changed".into()),
        }
    }
    Ok(())
}
pub(super) fn bridge(
    rx: Receiver<VideoEvent>,
    hub: Arc<ForwardHub>,
    refresh: Arc<AtomicBool>,
) -> Receiver<VideoEvent> {
    let (tx, out) = tokio::sync::mpsc::channel(6);
    std::thread::spawn(move || {
        if let Err(e) = relay(rx, tx.clone(), &hub, &refresh) {
            if !tx.is_closed() {
                eprintln!("[native] stopped: {e}");
                READY.store(false, Ordering::Release);
            }
        }
    });
    out
}

// 复用 MPP 的 NV12 内存。父缓冲区须保留到 x264 释放最后一个视图，避免解码池提前复用。
// UV 面的起点来自实际 VideoMeta（板上对齐至 2176 行），不能由可见高度反推。
fn view(parent: &gst::Buffer) -> Option<gst::Buffer> {
    use gst_video::{VideoFormat, VideoFrameFlags, VideoMeta};
    let m = parent.meta::<VideoMeta>()?;
    if m.width() != 3840
        || m.height() != 2160
        || m.format() != VideoFormat::Nv12
        || m.stride().len() != 2
    {
        return None;
    }
    let mut off = [0usize; 2];
    for p in 0..2 {
        let stride = usize::try_from(m.stride()[p]).ok()?;
        if stride < 3840 {
            return None;
        }
        off[p] = m.offset()[p].checked_add((682 >> p) * stride + 554)?;
        if off[p].checked_add(((794 >> p) - 1) * stride + 2732)? > parent.size() {
            return None;
        }
    }
    let mut dst = parent
        .copy_region(
            gst::BufferCopyFlags::MEMORY
                | gst::BufferCopyFlags::TIMESTAMPS
                | gst::BufferCopyFlags::FLAGS,
            ..,
        )
        .ok()?;
    let b = dst.get_mut()?;
    gst::meta::ParentBufferMeta::add(b, parent);
    VideoMeta::add_full(
        b,
        VideoFrameFlags::empty(),
        VideoFormat::Nv12,
        2732,
        794,
        &off,
        m.stride(),
    )
    .ok()?;
    Some(dst)
}
