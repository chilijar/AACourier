//! # courier-android —— AACourier 的 Android 桥（JNI）
//!
//! 手机 App 形态的入口库：编译为 `libcourier.so`，Kotlin 侧
//! `System.loadLibrary("courier")` 后调用。桥内是 courier-live-demo 的
//! 真车拓扑（无 labcar）：
//!
//! ```text
//! AA App（本机 127.0.0.1:5277 head unit server）      车机（WiFi 网段）
//!   ↕ aahost（ch6 信件 / ch2 视频 / ch4+ch5 音频）       ↕
//!   └──────── run_full 合并泵（iAP2 + 屏幕流 + 音频流 + HID 回传）────────┘
//! ```
//!
//! 状态经 `bridgeStatus()` 轮询（JNI 拉字符串——v1 无回调）；
//! 配对状态落 app files 目录（`HomekitStorageFile::file`——首配 PIN 后
//! 后续连接走 pair-verify 快路径）。
//!
//! 前置（用户手动，一次性）：AA App 开发者模式 + Start head unit server
//! （AA 设置页连点 "Version and permission info"——见 docs/real-car.md）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::JNIEnv;

use aahost::session::AaHostSession;
use airplay::tunnel;

/// 桥全局状态（status 轮询 + 停止旗）。
struct Bridge {
    status: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

/// logcat 日志器（把 `log` 门面记录——含 catplay 内部日志——转发
/// logcat，tag AACourier）。装一次，失败静默（重复启动）。
struct LogcatLogger;

impl log::Log for LogcatLogger {
    fn enabled(&self, _metadata: &log::Metadata) -> bool {
        true
    }
    fn log(&self, record: &log::Record) {
        alog(&format!("[{}] {}", record.level(), record.args()));
    }
    fn flush(&self) {}
}

fn install_logger() {
    let _ = log::set_boxed_logger(Box::new(LogcatLogger));
    log::set_max_level(if cfg!(debug_assertions) {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    });
}

fn bridge() -> &'static Bridge {
    BRIDGE.get_or_init(|| Bridge {
        status: Arc::new(Mutex::new("未启动".into())),
        stop: Arc::new(AtomicBool::new(false)),
    })
}

fn set_status(msg: impl Into<String>) {
    let msg = msg.into();
    alog(&msg);
    *bridge().status.lock().unwrap() = msg;
}

/// logcat 输出（tag = AACourier；桌面构建退化为 eprintln——便于本机调试）。
fn alog(msg: &str) {
    #[cfg(target_os = "android")]
    {
        use std::ffi::CString;
        const ANDROID_LOG_INFO: i32 = 4;
        unsafe {
            __android_log_print(
                ANDROID_LOG_INFO,
                b"AACourier\0".as_ptr(),
                b"%s\0".as_ptr(),
                CString::new(msg).unwrap_or_default().as_ptr(),
            );
        }
    }
    #[cfg(not(target_os = "android"))]
    eprintln!("[android-bridge] {msg}");
}

#[cfg(target_os = "android")]
extern "C" {
    fn __android_log_print(prio: i32, tag: *const u8, fmt: *const u8, ...) -> i32;
}

/// 启动桥（后台线程；立即返回）。
///
/// - `aa_addr`：本机 AA head unit server 地址（通常是 `127.0.0.1:5277`）
/// - `car_addr`：车机 AirPlay RTSP 地址（`ip:7000`）
/// - `storage_path`：配对状态落盘路径（app files 目录下的文件名）
/// - `run_secs`：运行时长（秒）
#[no_mangle]
pub extern "C" fn Java_com_aacourier_app_MainActivity_startBridge(
    mut env: JNIEnv,
    _class: JClass,
    aa_addr: JString,
    car_addr: JString,
    storage_path: JString,
    run_secs: jint,
) -> jstring {
    let aa_addr: String = env.get_string(&aa_addr).map(|s| s.into()).unwrap_or_default();
    let car_addr: String = env.get_string(&car_addr).map(|s| s.into()).unwrap_or_default();
    let storage_path: String = env.get_string(&storage_path).map(|s| s.into()).unwrap_or_default();
    let run_secs = run_secs.max(30) as u64;

    if aa_addr.is_empty() || car_addr.is_empty() {
        return to_jstring(&mut env, "参数不完整：需要 AA 地址与车机地址");
    }

    bridge().stop.store(false, Ordering::Relaxed);
    install_logger();
    set_status(format!("启动中（AA {aa_addr} → 车机 {car_addr}，{run_secs}s）"));

    let status = bridge().status.clone();
    let stop = bridge().stop.clone();
    std::thread::spawn(move || {
        run_bridge(status, stop, aa_addr, car_addr, storage_path, run_secs);
    });

    to_jstring(&mut env, "启动中")
}

/// 查询桥状态（Kotlin 轮询用）。
#[no_mangle]
pub extern "C" fn Java_com_aacourier_app_MainActivity_bridgeStatus(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    let s = bridge().status.lock().unwrap().clone();
    to_jstring(&mut env, &s)
}

/// mDNS 扫描车机（`_airplay._tcp`——`airplay::discover`；Kotlin 须从
/// 工作线程调用：本调用内起一次性 runtime 阻塞等待）。
///
/// 返回 `名字@ip:port` 分号分隔列表（仅可投屏端点）；空串 = 无发现；
/// `ERR:` 前缀 = 扫描失败（组播受限等——回退手填 IP）。
#[no_mangle]
pub extern "C" fn Java_com_aacourier_app_MainActivity_scanCars(
    mut env: JNIEnv,
    _class: JClass,
    jiface: JString,
    timeout_ms: jint,
) -> jstring {
    let iface: String = env.get_string(&jiface).map(|s| s.into()).unwrap_or_else(|_| "wlan0".into());
    let timeout = Duration::from_millis(timeout_ms.clamp(500, 15000) as u64);
    alog(&format!("mDNS 扫描 _airplay._tcp（iface {iface}，{timeout:?}）"));
    let out = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => match rt.block_on(airplay::discover::scan_airplay(&iface, timeout)) {
            Ok(cars) => cars
                .iter()
                .filter(|c| c.features.contains(catplay_carplay::common::AirPlayFeature::SCREEN))
                .map(|c| format!("{}@{}", c.instance, c.addr))
                .collect::<Vec<_>>()
                .join(";"),
            Err(e) => format!("ERR: {e:?}"),
        },
        Err(e) => format!("ERR: runtime: {e:?}"),
    };
    to_jstring(&mut env, &out)
}

/// 停止桥（置旗——AA 会话按 run_secs 自然收尾后桥退出；提前终止走
/// Activity 退出杀进程）。
#[no_mangle]
pub extern "C" fn Java_com_aacourier_app_MainActivity_stopBridge(_env: JNIEnv, _class: JClass) {
    bridge().stop.store(true, Ordering::Relaxed);
    *bridge().status.lock().unwrap() = "已请求停止".into();
}

fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    env.new_string(s)
        .map(|j| j.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// 桥主体（后台线程）：aahost 线程 + tokio 运行时（AirPlay 会话 + 合并泵）。
fn run_bridge(
    status: Arc<Mutex<String>>,
    stop: Arc<AtomicBool>,
    aa_addr: String,
    car_addr: String,
    storage_path: String,
    run_secs: u64,
) {
    let set = move |msg: String| {
        alog(&msg);
        *status.lock().unwrap() = msg;
    };

    // ① 三源通道：信件/视频/音频（aahost 同步线程 → tokio 桥）
    let (std_ltx, std_lrx) = std::sync::mpsc::channel::<rgi::Letter>();
    let (tokio_ltx, tokio_lrx) = tokio::sync::mpsc::channel::<rgi::Letter>(64);
    let (tokio_vtx, tokio_vrx) = tokio::sync::mpsc::channel::<aahost::video_pipeline::VideoEvent>(64);
    let (tokio_atx, tokio_arx) = tokio::sync::mpsc::channel::<aahost::audio_pipeline::AudioEvent>(64);
    let (std_vtx, std_vrx) = std::sync::mpsc::channel::<aahost::video_pipeline::VideoEvent>();
    let (std_atx, std_arx) = std::sync::mpsc::channel::<aahost::audio_pipeline::AudioEvent>();
    {
        let tx = tokio_ltx.clone();
        std::thread::spawn(move || {
            while let Ok(letter) = std_lrx.recv() {
                if tx.blocking_send(letter).is_err() {
                    break;
                }
            }
        });
        let tx = tokio_vtx.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = std_vrx.recv() {
                if tx.blocking_send(ev).is_err() {
                    break;
                }
            }
        });
        let tx = tokio_atx.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = std_arx.recv() {
                if tx.blocking_send(ev).is_err() {
                    break;
                }
            }
        });
    }

    // ② 反向输入：run_full 的 input 出口直接接 aahost 的 input_rx（同步通道）
    let (input_tx, input_rx) = std::sync::mpsc::channel::<aahost::input::InputEvent>();

    // ③ aahost 线程：本机 AA App（5277 head unit server）
    let aa_addr2 = aa_addr.clone();
    let set2 = set.clone();
    std::thread::spawn(move || {
        let mut session = match AaHostSession::connect(&aa_addr2, Duration::from_secs(20)) {
            Ok(s) => s,
            Err(e) => {
                set2(format!("AA 连接失败 {aa_addr2}: {e:?}（检查 AA 开发者模式 + Start head unit server）"));
                return;
            }
        };
        alog("aahost 已连接（版本交换 + TLS + AUTH_COMPLETE）");
        session.set_letter_sink(std_ltx);
        session.set_video_sink(std_vtx);
        session.set_audio_sink(std_atx);
        session.set_input_rx(input_rx);
        let report = session.run(Duration::from_secs(run_secs + 10));
        alog(&format!(
            "aahost 会话结束：ch6 信件 {} 条 / NAV 拍 {} 次",
            report.nav_letters, report.nav_positions
        ));
    });

    // ④ tokio 运行时：AirPlay 会话（车机）+ 合并泵
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("tokio runtime");
    let result = rt.block_on(async move {
        set(format!("连接车机 {car_addr} …"));
        let peer: std::net::SocketAddr = match car_addr.parse() {
            Ok(p) => p,
            Err(e) => {
                set(format!("车机地址无效 {car_addr}: {e}"));
                return;
            }
        };
        // 配对状态落盘（首配 SRP PIN 后，后续走 pair-verify 快路径）
        let homekit = if storage_path.is_empty() {
            catplay_hap::HomekitStorageFile::memory()
        } else {
            catplay_hap::HomekitStorageFile::file(&storage_path)
                .unwrap_or_else(|e| {
                    alog(&format!("配对存储降级内存形态: {e:?}"));
                    catplay_hap::HomekitStorageFile::memory()
                })
        };
        let session = match airplay::client::connect(peer, homekit, Duration::from_secs(60)).await {
            Ok(s) => s,
            Err(e) => {
                set(format!("车机连接失败: {e:?}"));
                return;
            }
        };
        let summary = airplay::client::summarize(&session);
        set(format!("AirPlay 会话建立：{}", summary.car_model));

        match tunnel::run_full(
            &session,
            tokio_lrx,
            Some((tokio_vrx, airplay::video::VideoRelayConfig::default())),
            Some(input_tx),
            Some(tokio_arx),
            Duration::from_secs(run_secs),
        )
        .await
        {
            Ok(report) => {
                set(format!(
                    "收尾：信件 {} 条 / 视频 {} 帧 / 音频 {}+{} 样本 / iAP2 {}",
                    report.tunnel.letters_sent,
                    report.video.frames_pushed,
                    report.audio.media_samples,
                    report.audio.guidance_samples,
                    if report.tunnel.identified { "通" } else { "未通" }
                ));
            }
            Err(e) => {
                // 超时是预期收尾形态（真导航不自然停订）
                if matches!(e, tunnel::TunnelError::Timeout(_)) {
                    set(format!("运行满 {run_secs}s 收尾（正常形态）"));
                } else {
                    set(format!("隧道结束: {e}"));
                }
            }
        }
        drop(session);
    });
    let _ = result;
    drop(tokio_ltx);
    drop(tokio_vtx);
    drop(tokio_atx);
    if stop.load(Ordering::Relaxed) {
        alog("桥已按停止请求收尾");
    }
}
