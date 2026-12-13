//! 配置与命令行解析。

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use aahost::link::LinkStrategy;

use crate::carlink::CarTarget;

/// adb 形态的本地转发端口默认值（沿用 DHU 时代的 5278）。
pub const DEFAULT_LOCAL_PORT: u16 = 5278;
/// `--car auto` 用来做 mDNS 发现的网络接口默认值。
pub const DEFAULT_CAR_IFACE: &str = "wlan0";

/// 守护进程配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// 建链策略。
    pub link: LinkStrategy,
    /// 主动保活间隔（车机发 PING_REQUEST——与 SDR 声明的 ping 配置一致）。
    pub ping_interval: Duration,
    /// 停滞看门狗窗口：保活 ping 超过这么久没有应答 = 对端已死。
    pub stall_timeout: Duration,
    /// 视频落盘文件（Annex-B：SPS/PPS + 帧序列，ffplay / mpv 可直接播放）。
    /// 每次会话重新创建——文件内容恒为最近一次会话。
    pub video_dump: Option<PathBuf>,
    /// 音频落盘前缀：`<前缀>-media.pcm`（媒体音乐，AA ch5：48kHz 双声道）与
    /// `<前缀>-guidance.pcm`（导航播报，AA ch4：单声道，16k 或 48k），原始
    /// PCM s16le。采样率取自 SDR 声明的配置（线上 Setup 消息不携带音频
    /// 参数，无法从流中读出）。
    pub audio_dump: Option<PathBuf>,
    /// 导航信件日志（追加）：每封一行。
    pub letters_dump: Option<PathBuf>,
    /// 车机侧输入注入文件：每行一条指令（`tap x,y` / `key <按键名>` /
    /// `keydown` / `keyup`——车机的"媒体""导航"硬按钮、媒体键、方向键等，
    /// 见 [`crate::input`]）。
    pub input_file: Option<PathBuf>,
    /// 最长运行时长（`None` = 一直运行）。
    pub run_for: Option<Duration>,
    /// 心跳间隔。
    pub heartbeat: Duration,
    /// 逐消息调试日志。
    pub verbose: bool,
    /// SDR 是否用开发者身份（让侧载应用出现在车机桌面）。`None` = 按建链方式
    /// 自动：adb（开发验证）开，tcp / listen（量产形态）关。
    pub developer_identity: Option<bool>,
    /// CarPlay 连线（第二步第一段）：`Some` = 以手机角色连车机、保持 AirPlay
    /// 会话并完成 iAP2 握手（不发送媒体和信件）；`None` = 不连车机。
    pub car: Option<CarTarget>,
    /// CarPlay 配对记录文件（本机身份 + 已配对车机）。`None` = 仅内存。
    pub car_pairing: Option<PathBuf>,
    /// 向手机声明仪表显示屏（服务发现追加仪表视频 sink 与其输入源）。支持
    /// 仪表板屏的导航 App 会为这块屏单独建会话并推送画面。
    pub cluster_display: bool,
    /// 仪表显示屏视频落盘文件（Annex-B，每次会话覆盖；形态与 `video_dump` 相同）。
    pub cluster_dump: Option<PathBuf>,
    /// 经车机会话转发 AA 侧的四路数据（主屏画面、声音、导航信件、车机输入回传）。
    /// 须与 `car` 同用；不给则车机会话只握手。
    pub car_forward: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            link: LinkStrategy::Adb {
                serial: None,
                local_port: DEFAULT_LOCAL_PORT,
                bringup: true,
            },
            ping_interval: Duration::from_secs(1),
            stall_timeout: Duration::from_secs(5),
            video_dump: None,
            audio_dump: None,
            letters_dump: None,
            input_file: None,
            run_for: None,
            heartbeat: Duration::from_secs(10),
            verbose: false,
            developer_identity: None,
            car: None,
            car_pairing: None,
            cluster_display: false,
            cluster_dump: None,
            car_forward: false,
        }
    }
}

/// 用法说明。
pub const USAGE: &str = "aacourier —— AA 无感建链 + 接收（常驻守护进程）

用法：aacourier [选项]

建链方式（--link，默认 adb）：
  adb[/<serial>]        模拟器 / 调试手机：自动拉起 AA head unit server、
                        端口转发、断线重连、楔死回收（开发验证用）
  tcp/<ip:port>         直连（对端已是 TCP 服务端）
  listen/[<ip>]:<port>  本端监听，等手机连入（盒子无线形态）

选项：
  --port <n>            adb 形态的本地转发端口（默认 5278）
  --no-bringup          adb 形态只做端口转发，不拉起 / 不回收 AA 进程
  --video-dump <file>   视频落盘（Annex-B，每次会话覆盖）
  --cluster-display     手动向手机声明仪表显示屏。默认跟随车机：连上的车机有仪表屏
                        才声明；没有车机时（只接收、落盘）想收仪表画面就加这个
  --cluster-dump <file> 仪表显示屏视频落盘（Annex-B，每次会话覆盖）
  --audio-dump <prefix> 音频落盘（<prefix>-media.pcm / -guidance.pcm）
  --letters-dump <file> 导航信件日志（追加）
  --input-file <file>   车机输入注入文件（每行：tap x,y / key <按键名>，
                        如 key media、key nav、key next、key play-pause；
                        keyframe [main|cluster] = 请手机补发关键帧）
  --run-for <secs>      最长运行时长（默认一直运行）
  --verbose             逐消息调试日志
  --developer-mode     车机身份声明为官方开发用机——侧载（非 Play 安装）的
                        应用才会出现在车机桌面。adb 形态默认开启；tcp /
                        listen 形态默认关闭（--no-developer-mode 可强制关闭）

CarPlay 连线（第二步第一段：连上车机并完成 iAP2 握手，不发送媒体和导航信件）：
  --car <ip:port|auto>  连车机：固定地址（AirPlay RTSP 端口，通常 7000），或
                        auto = 每次连接前用 mDNS 发现可投屏的车机
  --car-iface <iface>   auto 发现用的网络接口（默认 wlan0）
  --car-pairing <file>  配对记录文件（本机身份 + 已配对车机）；不给 = 仅内存，
                        进程重启后要重新配对
  --car-forward         经车机会话转发收到的画面、声音、导航信件，并把车机
                        按键回传手机（须与 --car 同用；车机有仪表显示屏时，
                        仪表画面一并转发，手机会话按需重建一次）
  -h, --help            本说明";

/// 解析 `--link` 的值。
pub fn parse_link(kind: &str, local_port: u16, bringup: bool) -> Result<LinkStrategy, String> {
    let (kind, arg) = kind.split_once('/').unwrap_or((kind, ""));
    match kind {
        "adb" => Ok(LinkStrategy::Adb {
            serial: (!arg.is_empty()).then(|| arg.to_string()),
            local_port,
            bringup,
        }),
        "tcp" => {
            let addr: SocketAddr = arg
                .parse()
                .map_err(|_| format!("--link tcp 需要 ip:port，收到 {arg:?}"))?;
            Ok(LinkStrategy::Connect(addr))
        }
        "listen" => {
            let text = if arg.contains(':') { arg.to_string() } else { format!("0.0.0.0:{arg}") };
            let addr: SocketAddr = text
                .parse()
                .map_err(|_| format!("--link listen 需要 [<ip>:]<port>，收到 {arg:?}"))?;
            Ok(LinkStrategy::Listen(addr))
        }
        other => Err(format!("未知建链方式 {other:?}（可选 adb / tcp / listen）")),
    }
}

/// 解析命令行参数（不含程序名）。
pub fn parse_args(args: &[String]) -> Result<Config, String> {
    let mut cfg = Config::default();
    let mut link: Option<String> = None;
    let mut local_port = DEFAULT_LOCAL_PORT;
    let mut bringup = true;
    let mut car: Option<String> = None;
    let mut car_iface: Option<String> = None;
    let mut rest = args.iter().cloned();
    while let Some(arg) = rest.next() {
        let mut value = |name: &str| -> Result<String, String> {
            rest.next().ok_or_else(|| format!("{name} 需要一个参数"))
        };
        match arg.as_str() {
            "--link" => link = Some(value("--link")?),
            "--port" => {
                local_port = value("--port")?
                    .parse()
                    .map_err(|_| "--port 需要端口号".to_string())?
            }
            "--no-bringup" => bringup = false,
            "--video-dump" => cfg.video_dump = Some(PathBuf::from(value("--video-dump")?)),
            "--cluster-display" => cfg.cluster_display = true,
            "--cluster-dump" => cfg.cluster_dump = Some(PathBuf::from(value("--cluster-dump")?)),
            "--audio-dump" => cfg.audio_dump = Some(PathBuf::from(value("--audio-dump")?)),
            "--letters-dump" => cfg.letters_dump = Some(PathBuf::from(value("--letters-dump")?)),
            "--input-file" => cfg.input_file = Some(PathBuf::from(value("--input-file")?)),
            "--run-for" => {
                let secs: u64 = value("--run-for")?
                    .parse()
                    .map_err(|_| "--run-for 需要秒数".to_string())?;
                cfg.run_for = Some(Duration::from_secs(secs));
            }
            "--verbose" => cfg.verbose = true,
            "--developer-mode" => cfg.developer_identity = Some(true),
            "--no-developer-mode" => cfg.developer_identity = Some(false),
            "--car" => car = Some(value("--car")?),
            "--car-iface" => car_iface = Some(value("--car-iface")?),
            "--car-pairing" => cfg.car_pairing = Some(PathBuf::from(value("--car-pairing")?)),
            "--car-forward" => cfg.car_forward = true,
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("未知参数 {other:?}\n\n{USAGE}")),
        }
    }
    cfg.link = parse_link(link.as_deref().unwrap_or("adb"), local_port, bringup)?;
    if cfg.developer_identity.is_none() {
        cfg.developer_identity = Some(matches!(cfg.link, LinkStrategy::Adb { .. }));
    }
    if cfg.car_forward && car.is_none() {
        return Err("--car-forward 须与 --car 同用".into());
    }
    cfg.car = match (car.as_deref(), car_iface) {
        (None, None) => None,
        (None, Some(_)) => return Err("--car-iface 只与 --car auto 搭配".into()),
        (Some("auto"), iface) => Some(CarTarget::Discover {
            iface: iface.unwrap_or_else(|| DEFAULT_CAR_IFACE.into()),
        }),
        (Some(address), None) => Some(CarTarget::Address(
            address
                .parse()
                .map_err(|_| format!("--car 需要 ip:port 或 auto，收到 {address:?}"))?,
        )),
        (Some(_), Some(_)) => return Err("--car-iface 只与 --car auto 搭配".into()),
    };
    Ok(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aahost::link::HU_PORT;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_args_is_managed_adb_on_default_port() {
        let cfg = parse_args(&args(&[])).unwrap();
        assert_eq!(cfg.link, Config::default().link);
        assert_eq!(cfg.developer_identity, Some(true), "adb 形态默认用开发者身份");
        assert_eq!(cfg.link, LinkStrategy::Adb { serial: None, local_port: 5278, bringup: true });
    }

    #[test]
    fn adb_link_accepts_serial_and_port() {
        let cfg = parse_args(&args(&["--link", "adb/emulator-5556", "--port", "5290", "--no-bringup"])).unwrap();
        assert_eq!(
            cfg.link,
            LinkStrategy::Adb { serial: Some("emulator-5556".into()), local_port: 5290, bringup: false }
        );
    }

    #[test]
    fn tcp_and_listen_links() {
        let cfg = parse_args(&args(&["--link", "tcp/192.168.0.10:5277"])).unwrap();
        assert_eq!(cfg.link, LinkStrategy::Connect("192.168.0.10:5277".parse().unwrap()));
        // listen 省略 IP = 监听全部地址
        let cfg = parse_args(&args(&["--link", "listen/5277"])).unwrap();
        assert_eq!(cfg.link, LinkStrategy::Listen("0.0.0.0:5277".parse().unwrap()));
        let cfg = parse_args(&args(&["--link", "listen/127.0.0.1:5277"])).unwrap();
        assert_eq!(cfg.link, LinkStrategy::Listen("127.0.0.1:5277".parse().unwrap()));
    }

    #[test]
    fn sink_flags_and_run_for() {
        let cfg = parse_args(&args(&[
            "--video-dump", "v.h264",
            "--audio-dump", "/tmp/a",
            "--letters-dump", "l.log",
            "--input-file", "tap",
            "--run-for", "30",
            "--verbose",
        ]))
        .unwrap();
        assert_eq!(cfg.video_dump.as_deref(), Some(std::path::Path::new("v.h264")));
        assert_eq!(cfg.audio_dump.as_deref(), Some(std::path::Path::new("/tmp/a")));
        assert_eq!(cfg.letters_dump.as_deref(), Some(std::path::Path::new("l.log")));
        assert_eq!(cfg.input_file.as_deref(), Some(std::path::Path::new("tap")));
        assert_eq!(cfg.run_for, Some(Duration::from_secs(30)));
        assert!(cfg.verbose);
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse_args(&args(&["--link"])).is_err(), "缺参数");
        assert!(parse_args(&args(&["--link", "bogus"])).is_err(), "未知建链方式");
        assert!(parse_args(&args(&["--link", "tcp/nope"])).is_err(), "地址不合法");
        assert!(parse_args(&args(&["--port", "x"])).is_err(), "端口非数字");
        assert!(parse_args(&args(&["--wat"])).is_err(), "未知参数");
        // --help 以用法文本作为错误返回
        let err = parse_args(&args(&["--help"])).unwrap_err();
        assert!(err.starts_with("aacourier ——"));
    }

    /// 仪表显示屏：默认不声明；`--cluster-display` 开启，画面可单独落盘。
    #[test]
    fn cluster_flags() {
        let off = parse_args(&args(&[])).unwrap();
        assert!(!off.cluster_display && off.cluster_dump.is_none());
        let on = parse_args(&args(&["--cluster-display", "--cluster-dump", "cluster.h264"])).unwrap();
        assert!(on.cluster_display);
        assert_eq!(on.cluster_dump.as_deref(), Some(std::path::Path::new("cluster.h264")));
    }

    /// CarPlay 连线参数：固定地址 / 自动发现（接口可指定）、配对记录文件。
    #[test]
    fn car_flags() {
        assert_eq!(parse_args(&args(&[])).unwrap().car, None, "默认不连车机");
        let fixed = parse_args(&args(&["--car", "192.168.0.10:7000", "--car-pairing", "/var/lib/aac/pairing"])).unwrap();
        assert_eq!(fixed.car, Some(CarTarget::Address("192.168.0.10:7000".parse().unwrap())));
        assert_eq!(fixed.car_pairing.as_deref(), Some(std::path::Path::new("/var/lib/aac/pairing")));
        assert_eq!(parse_args(&args(&["--car", "auto"])).unwrap().car, Some(CarTarget::Discover { iface: "wlan0".into() }));
        let ifaced = parse_args(&args(&["--car", "auto", "--car-iface", "eth0"])).unwrap().car;
        assert_eq!(ifaced, Some(CarTarget::Discover { iface: "eth0".into() }));
    }

    #[test]
    fn rejects_bad_car_flags() {
        assert!(parse_args(&args(&["--car"])).is_err(), "缺参数");
        assert!(parse_args(&args(&["--car", "bogus"])).is_err(), "地址不合法");
        assert!(parse_args(&args(&["--car-iface", "eth0"])).is_err(), "接口须搭配 --car auto");
        assert!(parse_args(&args(&["--car", "10.0.0.1:7000", "--car-iface", "eth0"])).is_err(), "固定地址不接受接口");
        assert!(parse_args(&args(&["--car-forward"])).is_err(), "转发须有车机");
        assert!(parse_args(&args(&["--car", "auto", "--car-forward"])).unwrap().car_forward);
    }

    /// 开发者身份默认按建链方式自动：adb（开发验证）开，量产形态关；可被
    /// 命令行覆盖。
    #[test]
    fn developer_identity_defaults_by_link_and_can_be_overridden() {
        let auto = |link: &str| parse_args(&args(&["--link", link])).unwrap().developer_identity;
        assert_eq!(auto("adb"), Some(true));
        assert_eq!(auto("tcp/127.0.0.1:5277"), Some(false));
        assert_eq!(auto("listen/5277"), Some(false));
        let off = parse_args(&args(&["--no-developer-mode"])).unwrap().developer_identity;
        assert_eq!(off, Some(false));
        let on = parse_args(&args(&["--link", "listen/5277", "--developer-mode"])).unwrap().developer_identity;
        assert_eq!(on, Some(true));
    }

    /// 默认配置里的端口常量与设备侧端口不是一回事（本地 vs 设备）。
    #[test]
    fn default_local_port_is_distinct_from_device_port() {
        assert_ne!(DEFAULT_LOCAL_PORT, HU_PORT);
    }
}
