//! # audio — Phase 2：AA 音频流 → CarPlay 音频流转发
//!
//! **PCM 输入，按车机能力编码输出**：本仓 SDR 的音频 sink 声明即 PCM（ch4 导航播报
//! 16k/48k 单声道 / ch5 媒体音乐 48k 双声道）——AA App 因此直接发 PCM，
//! 按车机输出声道数写入 PCM 环，声道不同时做复制或下混。
//! catplay 根据协商的 PCM、AAC-LC 或 Opus 格式编码并发送。
//!
//! ```text
//! aahost（ch4/ch5）                          AirPlay 手机角色
//!   DATA(0x0000) [8B 时戳][PCM i16 LE] ──→ AudioEvent
//!                                            │
//!              setup_audio(MainAudio, Media, PCM_48000_STEREO) ← ch5 媒体音乐
//!              setup_audio(AltAudio,  Default, PCM 48k mono/stereo) ← ch4 导航播报
//!                                            │
//!   RelayRecorder.init(ring, control) ← catplay RTP 任务（环生产者交我）
//!                                            │ ring.write(样本) + control
//!                                            ▼
//!              catplay audio_tx（编码/打包 → RTP/UDP）→ 车机喇叭
//! ```
//!
//! 机制（catplay 实证）：发送侧的输入是 [`AudioRecorder`] trait——catplay
//! 的 RTP 任务创建 PCM 环（生产者给 recorder、消费者给编码器），recorder
//! 自主决定何时灌数据、何时 `control.start()` 开传。本实现把环转交给
//! [`AudioPump`]（事件到达即写环；首事件启动传输）。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use catplay_carplay::{
    audio::{
        AudioPlayer, AudioPlayerBox, AudioPlayerEvent, RingConsumer, RingSegment, AudioRecorder, AudioRecorderBox, AudioRecorderControl, AudioRecorderEvent,
        AudioStreamBasicDescription, RingProducer, WriteReport,
    },
    carplay_tx::{AirPlayTransmitter, AirPlayTransmitterProxyRef, TeardownGuard},
    msg::{AudioFormat, AudioType, StreamType},
    rtsp_frame::{RtspError, RtspResult},
};
use tokio::sync::mpsc;

use aahost::audio_pipeline::AudioEvent;
use crate::audio_policy::{Channels, Output};

/// 音频流延迟（RTSP SETUP 声明——语音导航要求低延迟，30ms 形态）。
const AUDIO_LATENCY: Duration = Duration::from_millis(30);

/// 转发观测报告（手机侧）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioReport {
    /// 媒体流事件数 / 写入样本数。
    pub media_events: usize,
    pub media_samples: usize,
    /// 导航流事件数 / 写入样本数。
    pub guidance_events: usize,
    pub guidance_samples: usize,
    /// 环溢出丢弃的样本数（编码器消费速度跟不上时）。
    pub overflow_samples: usize,
    /// RTP 录音器尚未装配时丢弃的样本数。
    pub unready_samples: usize,
}

/// 转发错误。
#[derive(Debug)]
pub enum AudioError {
    /// `setup_audio` 失败（RTSP 层）。
    Setup(RtspError),
}

impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Setup(e) => write!(f, "setup_audio 失败: {e}"),
        }
    }
}
impl std::error::Error for AudioError {}

/// 录音器持有的环状态（init 后由 RTP 任务装配；AudioPump 写入方）。
struct RecorderRing {
    ring: RingProducer<i16>,
    control: AudioRecorderControl,
    started: bool,
}

/// 转发录音器（AirPlay 音频发送的 PCM 源）。
///
/// [`AudioRecorder::init`] 把环与控制柄存入共享槽——实际写入方是
/// [`AudioPump`]（事件到达即写）；本类型只是 catplay 装配协议的载体。
struct RelayRecorder {
    ring_slot: Arc<Mutex<Option<RecorderRing>>>,
}

impl AudioRecorder for RelayRecorder {
    type Sample = i16;

    fn init(
        &mut self,
        ring: RingProducer<i16>,
        _format: AudioStreamBasicDescription,
        control: AudioRecorderControl,
    ) -> RtspResult<()> {
        self.ring_slot
            .lock()
            .unwrap()
            .replace(RecorderRing { ring, control, started: false });
        Ok(())
    }

    fn on_event(&mut self, _event: AudioRecorderEvent) {}
}

struct Capture {
    source: Arc<aahost::microphone::Microphone>,
    request: Instant,
    ring: Option<RingConsumer<i16>>,
    packet: [i16; aahost::microphone::SAMPLES],
    filled: usize,
    rate: u32,
    phase: u32,
    sum: i32,
    count: i32,
    received: usize,
}

impl AudioPlayer for Capture {
    type Sample = i16;

    fn init(&mut self, ring: RingConsumer<i16>, format: AudioStreamBasicDescription) -> RtspResult<()> {
        if format.channels_per_frame != 1 || format.sample_rate < 16000 {
            return Err(RtspError::NotSupported);
        }
        self.rate = format.sample_rate;
        self.ring = Some(ring);
        Ok(())
    }

    fn on_event(&mut self, event: AudioPlayerEvent) {
        if event != AudioPlayerEvent::AddedDataToRing { return; }
        let Some(ring) = self.ring.as_mut() else { return };
        let n = ring.stat().readable;
        for seg in ring.iter_segments(n, false) {
            let RingSegment::Data(samples) = seg else { continue };
            for &sample in samples {
                self.sum += i32::from(sample);
                self.count += 1;
                self.phase += 16000;
                if self.phase >= self.rate {
                    self.phase -= self.rate;
                    self.packet[self.filled] = (self.sum / self.count) as i16;
                    self.sum = 0;
                    self.count = 0;
                    self.filled += 1;
                    if self.filled == self.packet.len() {
                        self.source.push(self.request, self.packet);
                        self.filled = 0;
                        self.received += 1;
                        if self.received == 1 || self.received.is_multiple_of(250) {
                            eprintln!("[mic] CarPlay PCM packets={}", self.received);
                        }
                    }
                }
            }
        }
    }
}

/// 单条音频流的转发端（环槽 + 流守卫）。
struct AudioStream {
    ring_slot: Arc<Mutex<Option<RecorderRing>>>,
    _guard: TeardownGuard<StreamType>,
    channels: Channels,
}

impl AudioStream {
    async fn setup(
        transmitter: &AirPlayTransmitterProxyRef,
        output: Output,
        audio_type: AudioType,
    ) -> Result<Self, AudioError> {
        let Output { stream: stream_type, format, channels } = output;
        eprintln!("[audio] SETUP {stream_type:?}/{audio_type:?} {format:?}");
        let ring_slot: Arc<Mutex<Option<RecorderRing>>> = Arc::new(Mutex::new(None));
        let recorder = RelayRecorder { ring_slot: ring_slot.clone() };
        let recorder: AudioRecorderBox<i16> = Box::new(recorder);
        let guard = transmitter
            .setup_audio(AUDIO_LATENCY, stream_type, format, audio_type, None, recorder)
            .await
            .map_err(AudioError::Setup)?;
        Ok(Self { ring_slot, _guard: guard, channels })
    }

    /// 写一个 PCM 字节载荷进环；返回 (写入样本数, 溢出丢弃样本数)。
    ///
    /// 环满时 `write` 走 Partial（尾部样本丢弃——溢出计数）。
    fn write_pcm(&mut self, samples: &[i16]) -> (usize, usize) {
        let mut written = 0;
        let mut overflow = 0usize;
        if let Some(r) = self.ring_slot.lock().unwrap().as_mut() {
            written = samples.len();
            if let WriteReport::Partial { written: w } = r.ring.write(samples) {
                written = w;
                overflow = samples.len().saturating_sub(w);
            }
            if !r.started {
                // 首数据开传（环已预填——catplay 的 start 语义）
                r.control.start();
                r.started = true;
            }
            r.control.added_data_to_ring();
        }
        (written, overflow)
    }
}

/// 音频转发核心（媒体 + 导航双流；可嵌入任意泵）。
///
/// 与 [`crate::video::VideoPump`] 同构：**不碰 pop_command**（命令循环归
/// 承载泵），事件处理内联更新 [`AudioReport`]。
pub struct AudioPump {
    media: Option<AudioStream>,
    capture: Option<(Arc<aahost::microphone::Microphone>, Instant, TeardownGuard<StreamType>)>,
    media_output: Output,
    guidance: AudioStream,
    report: AudioReport,
}

impl AudioPump {
    /// 按车机 `/info` 选择媒体和辅助音频的流类型、48 kHz 编码与声道数。
    pub async fn start(transmitter: &AirPlayTransmitterProxyRef) -> Result<Self, AudioError> {
        let formats = &transmitter.info_cached().audio_formats;
        let media_output = Output::select(formats, true)
            .ok_or(AudioError::Setup(RtspError::NotSupported))?;
        let guidance_output = Output::select(formats, false)
            .ok_or(AudioError::Setup(RtspError::NotSupported))?;
        let media = AudioStream::setup(transmitter, media_output, AudioType::Media).await?;
        let guidance = AudioStream::setup(transmitter, guidance_output, AudioType::Default).await?;
        Ok(Self { media: Some(media), capture: None, media_output, guidance, report: AudioReport::default() })
    }

    pub(crate) async fn update_capture(
        &mut self,
        tx: &AirPlayTransmitterProxyRef,
        source: Option<Arc<aahost::microphone::Microphone>>,
        telephony: bool,
    ) -> Result<(), AudioError> {
        let request = source.and_then(|source| source.request().map(|at| (source, at)));
        if let Some((old, at, _)) = &self.capture {
            if request.as_ref().is_some_and(|(source, time)| Arc::ptr_eq(old, source) && at == time) {
                return Ok(());
            }
            self.capture = None;
            tx.drain_teardown_queue().await.map_err(AudioError::Setup)?;
        }
        if let Some((source, at)) = request {
            let kind = if telephony { AudioType::Telephony } else { AudioType::SpeechRecognition };
            let formats = tx.info_cached().audio_formats.iter().find(|f| {
                f.stream_type == StreamType::MainAudio && f.audio_type == Some(kind)
            }).and_then(|f| Some(f.audio_input_formats? & f.audio_output_formats?));
            let format = [AudioFormat::PCM_16000_MONO, AudioFormat::PCM_24000_MONO,
                          AudioFormat::PCM_32000_MONO, AudioFormat::PCM_48000_MONO]
                .into_iter().find(|f| formats.is_some_and(|a| a.contains(*f)));
            if let Some(format) = format {
                self.media = None;
                tx.drain_teardown_queue().await.map_err(AudioError::Setup)?;
                if source.request() == Some(at) {
                    let player: AudioPlayerBox<i16> = Box::new(Capture {
                        source: source.clone(), request: at, ring: None,
                        packet: [0; aahost::microphone::SAMPLES], filled: 0,
                        rate: 0, phase: 0, sum: 0, count: 0, received: 0,
                    });
                    let recorder = Box::new(RelayRecorder { ring_slot: Arc::new(Mutex::new(None)) });
                    match tx.setup_audio(AUDIO_LATENCY, StreamType::MainAudio, format, kind, Some(player), recorder).await {
                        Ok(guard) => {
                            source.ready(at, true);
                            self.capture = Some((source, at, guard));
                            eprintln!("[mic] CarPlay {kind:?} setup {format:?}");
                            return Ok(());
                        }
                        Err(e) => eprintln!("[mic] CarPlay setup failed: {e}"),
                    }
                }
            } else {
                eprintln!("[mic] car has no compatible mono PCM {kind:?} input/output");
            }
            source.ready(at, false);
        }
        if self.media.is_none() {
            self.media = Some(AudioStream::setup(tx, self.media_output, AudioType::Media).await?);
        }
        Ok(())
    }

    /// 处理一个音频事件（PCM 写环；环未装配时静默丢弃——RTP 任务未就绪）。
    pub fn on_event(&mut self, ev: AudioEvent) {
        let (stream, is_media) = match &ev {
            AudioEvent::Media { .. } => {
                let Some(media) = &mut self.media else { return };
                (media, true)
            }
            AudioEvent::Guidance { .. } => (&mut self.guidance, false),
        };
        let samples = stream.channels.convert(ev.data(), is_media);
        let (written, overflow) = stream.write_pcm(&samples);
        if is_media {
            self.report.media_events += 1;
            self.report.media_samples += written;
        } else {
            self.report.guidance_events += 1;
            self.report.guidance_samples += written;
        }
        self.report.overflow_samples += overflow;
        self.report.unready_samples += samples.len() - written - overflow;
    }

    /// 观测报告快照。
    pub fn report(&self) -> &AudioReport {
        &self.report
    }

    /// 消费泵取终态报告（drop 泵即双流 TEARDOWN）。
    pub fn into_report(self) -> AudioReport {
        self.report
    }
}

/// 独立转发泵（音频单流形态，测试/工具用——正常形态并入
/// [`crate::tunnel::run_full`]）。
pub async fn run_audio(
    transmitter: &AirPlayTransmitterProxyRef,
    mut events: mpsc::Receiver<AudioEvent>,
    timeout: Duration,
) -> Result<AudioReport, AudioError> {
    let mut pump = AudioPump::start(transmitter).await?;
    let deadline = std::time::Instant::now() + timeout;
    let mut events_open = true;
    loop {
        if std::time::Instant::now() > deadline {
            return Ok(pump.into_report()); // 超时按正常收尾（报告携带）
        }
        let ev = tokio::select! {
            ev = events.recv(), if events_open => match ev {
                Some(ev) => Some(ev),
                None => { events_open = false; None }
            },
            // 独立形态不持命令循环——只等事件与 deadline（音频泵无命令交互）
            _ = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => None,
        };
        if !events_open {
            return Ok(pump.into_report());
        }
        if let Some(ev) = ev {
            pump.on_event(ev);
        }
    }
}
