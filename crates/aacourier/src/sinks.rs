//! 接收出口：会话事件 → 落盘文件 / 运行计数。
//!
//! 会话的四路出口（主屏视频 / 仪表显示屏视频 / 音频 / 信件）是无界通道，
//! 必须有人持续排空——每路一个排空线程：写文件（配置了才写）并累计计数。
//! 反向输入（ch3）不经过这里：它由会话自己轮询注入文件
//! （[`aahost::AaHostSession::set_input_file`]）。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{SystemTime, UNIX_EPOCH};

use aahost::audio_pipeline::AudioEvent;
use aahost::video_pipeline::VideoEvent;
use aahost::AaHostSession;

use crate::config::Config;
use crate::forward::ForwardHub;

/// 运行计数（心跳与收尾报告的数据源）。
#[derive(Debug, Default)]
pub struct Stats {
    pub video_frames: AtomicU64,
    pub video_keyframes: AtomicU64,
    pub video_bytes: AtomicU64,
    /// 仪表显示屏（手机为它单独推的一路画面）的帧 / 关键帧 / 字节数。
    pub cluster_frames: AtomicU64,
    pub cluster_keyframes: AtomicU64,
    pub cluster_bytes: AtomicU64,
    pub audio_media_events: AtomicU64,
    pub audio_media_samples: AtomicU64,
    pub audio_guidance_events: AtomicU64,
    pub audio_guidance_samples: AtomicU64,
    /// 产出的 RGI 信件封数（映射层每次快照变化产出的一封）。
    pub letters: AtomicU64,
}

impl Stats {
    fn bump(counter: &AtomicU64, by: u64) {
        counter.fetch_add(by, Ordering::Relaxed);
    }

    /// 一行摘要。
    pub fn snapshot(&self) -> String {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        format!(
            "视频 {} 帧（关键帧 {}，{:.1}MB）｜仪表视频 {} 帧（关键帧 {}）｜音频 媒体 {} 事件/{} 样本、导航 {} 事件/{} 样本｜信件 {} 封",
            get(&self.video_frames),
            get(&self.video_keyframes),
            get(&self.video_bytes) as f64 / 1e6,
            get(&self.cluster_frames),
            get(&self.cluster_keyframes),
            get(&self.audio_media_events),
            get(&self.audio_media_samples),
            get(&self.audio_guidance_events),
            get(&self.audio_guidance_samples),
            get(&self.letters),
        )
    }
}

/// 本会话的接收出口。
pub struct Sinks {
    /// 运行计数（跨会话累计）。
    pub stats: Arc<Stats>,
}

impl Default for Sinks {
    fn default() -> Self {
        Self::new()
    }
}

impl Sinks {
    pub fn new() -> Self {
        Self { stats: Arc::new(Stats::default()) }
    }

    /// 把四路出口接到会话上并启动排空线程。
    ///
    /// 落盘文件打不开不算失败——记一行后继续（接收与计数照常）。主屏画面、
    /// 音频与导航信件同时投给转发桥（没有车机会话时桥自行丢弃）。
    pub fn attach(&self, cfg: &Config, session: &mut AaHostSession, hub: &Arc<ForwardHub>) -> [std::thread::JoinHandle<()>; 2] {
        let (video_tx, video_rx) = mpsc::channel();
        let (cluster_tx, cluster_rx) = mpsc::channel();
        let (audio_tx, audio_rx) = mpsc::channel();
        let (letter_tx, letter_rx) = mpsc::channel();
        session.set_video_sink(video_tx);
        session.set_cluster_video_sink(cluster_tx);
        session.set_audio_sink(audio_tx);
        session.set_letter_sink(letter_tx);

        let video = cfg.video_dump.as_deref().and_then(|p| open(p, false));
        let main_thread = std::thread::Builder::new()
            .name("video-sink".into())
            .spawn({
                let stats = Arc::clone(&self.stats);
                let hub = Arc::clone(hub);
                move || drain_video(video_rx, video, stats, VideoStream::Main, Some(hub))
            })
            .expect("spawn video sink");

        let cluster = cfg.cluster_dump.as_deref().and_then(|p| open(p, false));
        let cluster_thread = std::thread::Builder::new()
            .name("cluster-sink".into())
            .spawn({
                let stats = Arc::clone(&self.stats);
                let hub = Arc::clone(hub);
                move || drain_video(cluster_rx, cluster, stats, VideoStream::Cluster, Some(hub))
            })
            .expect("spawn cluster sink");

        let audio = cfg.audio_dump.as_deref().map(|prefix| {
            let stem = prefix.with_extension(""); // 前缀里的点不当扩展名
            (
                open(&with_suffix(&stem, "-media.pcm"), false),
                open(&with_suffix(&stem, "-guidance.pcm"), false),
            )
        });
        std::thread::Builder::new()
            .name("audio-sink".into())
            .spawn({
                let stats = Arc::clone(&self.stats);
                let hub = Arc::clone(hub);
                move || drain_audio(audio_rx, audio, stats, Some(hub))
            })
            .expect("spawn audio sink");

        let letters = cfg.letters_dump.as_deref().and_then(|p| open(p, true));
        std::thread::Builder::new()
            .name("letters-sink".into())
            .spawn({
                let stats = Arc::clone(&self.stats);
                let hub = Arc::clone(hub);
                move || drain_letters(letter_rx, letters, stats, Some(hub))
            })
            .expect("spawn letters sink");
        [main_thread, cluster_thread]
    }
}

/// 打开落盘文件；失败时记一行并返回 `None`。
fn open(path: &Path, append: bool) -> Option<File> {
    let mut opts = OpenOptions::new();
    if append {
        opts.append(true).create(true);
    } else {
        opts.write(true).create(true).truncate(true);
    }
    match opts.open(path) {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!("[aacourier] 落盘文件 {} 无法打开：{e}（该路只计数不落盘）", path.display());
            None
        }
    }
}

fn with_suffix(stem: &Path, suffix: &str) -> std::path::PathBuf {
    let mut text = stem.to_string_lossy().into_owned();
    text.push_str(suffix);
    std::path::PathBuf::from(text)
}

/// 两路视频共用一套排空逻辑，各记各的计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoStream {
    Main,
    Cluster,
}

fn drain_video(
    rx: mpsc::Receiver<VideoEvent>,
    mut out: Option<File>,
    stats: Arc<Stats>,
    stream: VideoStream,
    hub: Option<Arc<ForwardHub>>,
) {
    let (frames, keyframes, bytes_total) = match stream {
        VideoStream::Main => (&stats.video_frames, &stats.video_keyframes, &stats.video_bytes),
        VideoStream::Cluster => (&stats.cluster_frames, &stats.cluster_keyframes, &stats.cluster_bytes),
    };
    for ev in rx {
        {
            let (bytes, keyframe) = match &ev {
                VideoEvent::Config(sps) | VideoEvent::MainConfig { data: sps, .. } => (sps.as_slice(), None),
                VideoEvent::Frame { data, is_keyframe, .. } => (data.as_slice(), Some(*is_keyframe)),
            };
            if let Some(kf) = keyframe {
                Stats::bump(frames, 1);
                if kf {
                    Stats::bump(keyframes, 1);
                }
            }
            Stats::bump(bytes_total, bytes.len() as u64);
            if let Some(f) = out.as_mut() {
                let _ = f.write_all(bytes);
            }
        }
        // 两路画面都进转发桥，各走各的登记位（仪表画面是否送到车机由车机决定）
        if let Some(hub) = hub.as_ref() {
            match stream {
                VideoStream::Main => {
                    ForwardHub::send_video(hub, ev);
                }
                VideoStream::Cluster => {
                    ForwardHub::send_cluster(hub, ev);
                }
            }
        }
    }
}

fn drain_audio(
    rx: mpsc::Receiver<AudioEvent>,
    mut out: Option<(Option<File>, Option<File>)>,
    stats: Arc<Stats>,
    hub: Option<Arc<ForwardHub>>,
) {
    for ev in rx {
        {
            let (is_media, data) = match &ev {
                AudioEvent::Media { data, .. } => (true, data),
                AudioEvent::Guidance { data, .. } => (false, data),
            };
            let counter = if is_media { &stats.audio_media_events } else { &stats.audio_guidance_events };
            Stats::bump(counter, 1);
            let samples = if is_media { &stats.audio_media_samples } else { &stats.audio_guidance_samples };
            Stats::bump(samples, (data.len() / 2) as u64);
            if let Some((media, guidance)) = out.as_mut() {
                let _ = if is_media { media.as_mut() } else { guidance.as_mut() }.map(|f| f.write_all(data));
            }
        }
        if let Some(hub) = hub.as_ref() {
            ForwardHub::send_audio(hub, ev);
        }
    }
}

/// 一封信件的日志行：时间戳 + 结构摘要 + 编码后的消息清单。
fn letter_line(letter: &rgi::Letter) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let msgs: Vec<String> = letter
        .encode()
        .iter()
        .map(|m| format!("0x{:04X} {}B", m.msg_id, m.payload.len()))
        .collect();
    format!("{} maneuvers={} lanes={} msgs=[{}]", ts, letter.maneuvers.len(), letter.lanes.len(), msgs.join(", "))
}

fn drain_letters(
    rx: mpsc::Receiver<rgi::Letter>,
    mut out: Option<File>,
    stats: Arc<Stats>,
    hub: Option<Arc<ForwardHub>>,
) {
    for letter in rx {
        Stats::bump(&stats.letters, 1);
        let line = letter_line(&letter);
        eprintln!("[aacourier] 信件 {line}");
        if let Some(f) = out.as_mut() {
            let _ = writeln!(f, "{line}");
        }
        if let Some(hub) = hub.as_ref() {
            ForwardHub::send_letter(hub, letter);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// 帧与编码配置都原样落盘，计数按帧累计（配置不计帧）。
    #[test]
    fn video_drain_writes_annexb_and_counts_frames() {
        let dir = std::env::temp_dir().join(format!("aacourier-test-{}-video", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("v.h264");
        let (tx, rx) = mpsc::channel();
        let stats = Arc::new(Stats::default());
        tx.send(VideoEvent::Config(vec![0, 0, 0, 1, 0x67])).unwrap();
        tx.send(VideoEvent::Frame { pts_us: 1, data: vec![0, 0, 0, 1, 0x65], is_keyframe: true }).unwrap();
        tx.send(VideoEvent::Frame { pts_us: 2, data: vec![0, 0, 0, 1, 0x41], is_keyframe: false }).unwrap();
        drop(tx);
        drain_video(rx, open(&path, false), Arc::clone(&stats), VideoStream::Main, None);
        assert_eq!(std::fs::read(&path).unwrap(), vec![0, 0, 0, 1, 0x67, 0, 0, 0, 1, 0x65, 0, 0, 0, 1, 0x41]);
        assert_eq!(stats.video_frames.load(Ordering::Relaxed), 2);
        assert_eq!(stats.video_keyframes.load(Ordering::Relaxed), 1);
        assert_eq!(stats.video_bytes.load(Ordering::Relaxed), 15);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 媒体与导航音频分文件、分计数；样本数按 i16 计。
    #[test]
    fn audio_drain_splits_media_and_guidance() {
        let dir = std::env::temp_dir().join(format!("aacourier-test-{}-audio", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let media_path = dir.join("a-media.pcm");
        let guidance_path = dir.join("a-guidance.pcm");
        let (tx, rx) = mpsc::channel();
        let stats = Arc::new(Stats::default());
        tx.send(AudioEvent::Media { pts_us: 1, data: vec![1, 0, 2, 0, 3, 0, 4, 0] }).unwrap();
        tx.send(AudioEvent::Guidance { pts_us: 2, data: vec![9, 0, 8, 0] }).unwrap();
        drop(tx);
        drain_audio(rx, Some((open(&media_path, false), open(&guidance_path, false))), Arc::clone(&stats), None);
        assert_eq!(std::fs::read(&media_path).unwrap(), vec![1, 0, 2, 0, 3, 0, 4, 0]);
        assert_eq!(std::fs::read(&guidance_path).unwrap(), vec![9, 0, 8, 0]);
        assert_eq!(stats.audio_media_events.load(Ordering::Relaxed), 1);
        assert_eq!(stats.audio_media_samples.load(Ordering::Relaxed), 4);
        assert_eq!(stats.audio_guidance_events.load(Ordering::Relaxed), 1);
        assert_eq!(stats.audio_guidance_samples.load(Ordering::Relaxed), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 没配落盘文件时只计数（出口仍被排空——通道不会积压）。
    #[test]
    fn drains_count_without_files() {
        let (tx, rx) = mpsc::channel();
        let stats = Arc::new(Stats::default());
        tx.send(VideoEvent::Frame { pts_us: 1, data: vec![0; 10], is_keyframe: false }).unwrap();
        drop(tx);
        drain_video(rx, None, Arc::clone(&stats), VideoStream::Main, None);
        assert_eq!(stats.video_frames.load(Ordering::Relaxed), 1);
        let text = stats.snapshot();
        assert!(text.contains("视频 1 帧") && text.contains("0.0MB"), "{text}");
    }

    /// 仪表显示屏视频：与主屏同一事件类型，但落盘与计数各自独立。
    #[test]
    fn cluster_video_drains_into_own_file_and_counters() {
        let dir = std::env::temp_dir().join(format!("aacourier-test-{}-cluster", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cluster.h264");
        let (tx, rx) = mpsc::channel();
        let stats = Arc::new(Stats::default());
        tx.send(VideoEvent::Config(vec![0, 0, 0, 1, 0x67])).unwrap();
        tx.send(VideoEvent::Frame { pts_us: 1, data: vec![0, 0, 0, 1, 0x65], is_keyframe: true }).unwrap();
        drop(tx);
        drain_video(rx, open(&path, false), Arc::clone(&stats), VideoStream::Cluster, None);
        assert_eq!(std::fs::read(&path).unwrap(), vec![0, 0, 0, 1, 0x67, 0, 0, 0, 1, 0x65]);
        assert_eq!((stats.cluster_frames.load(Ordering::Relaxed), stats.cluster_keyframes.load(Ordering::Relaxed)), (1, 1));
        assert_eq!(stats.video_frames.load(Ordering::Relaxed), 0, "主屏计数不受影响");
        let text = stats.snapshot();
        assert!(text.contains("仪表视频 1 帧（关键帧 1）"), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// 接了转发桥：主屏画面、仪表显示屏画面、音频、信件在计数之外还投给车机会话
    /// 各自的通道。
    #[test]
    fn drains_also_feed_the_forward_hub() {
        let hub = Arc::new(ForwardHub::default());
        let mut feed = hub.open();

        let (vtx, vrx) = mpsc::channel();
        let (ctx, crx) = mpsc::channel();
        vtx.send(VideoEvent::Frame { pts_us: 1, data: vec![0; 10], is_keyframe: false }).unwrap();
        ctx.send(VideoEvent::Frame { pts_us: 2, data: vec![0; 10], is_keyframe: false }).unwrap();
        drop((vtx, ctx));
        let stats = Arc::new(Stats::default());
        drain_video(vrx, None, Arc::clone(&stats), VideoStream::Main, Some(Arc::clone(&hub)));
        drain_video(crx, None, stats, VideoStream::Cluster, Some(Arc::clone(&hub)));
        assert!(feed.video.try_recv().is_ok(), "主屏画面进桥");
        assert!(feed.video.try_recv().is_err(), "仪表显示屏画面不进主屏的通道");
        assert!(feed.cluster.try_recv().is_ok(), "仪表显示屏画面进桥");

        let (atx, arx) = mpsc::channel();
        atx.send(AudioEvent::Media { pts_us: 1, data: vec![1, 0] }).unwrap();
        drop(atx);
        drain_audio(arx, None, Arc::new(Stats::default()), Some(Arc::clone(&hub)));
        assert!(matches!(feed.audio.try_recv(), Ok(AudioEvent::Media { .. })));

        let (ltx, lrx) = mpsc::channel();
        ltx.send(rgi::letter::fixed_letter()).unwrap();
        drop(ltx);
        drain_letters(lrx, None, Arc::new(Stats::default()), Some(Arc::clone(&hub)));
        assert!(feed.letters.try_recv().is_ok(), "信件进桥");
    }

    /// 信件日志行：编码后的消息 ID 与字节数。
    #[test]
    fn letter_line_lists_encoded_messages() {
        let letter = rgi::letter::fixed_letter();
        let line = letter_line(&letter);
        assert!(line.contains("maneuvers="), "{line}");
        assert!(line.contains("0x5201"), "固定信件应含 0x5201：{line}");
    }
}
