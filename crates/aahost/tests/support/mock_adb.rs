//! 假 adb：脚本化的 adb 操作面。
//!
//! "设备侧的 5277"由假手机充当；`adb forward` 用一条本地 TCP 代理模拟
//! （宿主连本地端口 ↔ 代理 ↔ 假手机），所以宿主侧代码走的是与真实
//! `adb forward` 相同的路径：连 127.0.0.1 的转发端口。

#![allow(dead_code)]

use std::io;
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aahost::link::{Adb, LinkError, HU_PORT};

pub struct MockAdb {
    devices: Vec<(String, String)>,
    /// "设备侧 head unit server" = 假手机。
    device_server: SocketAddr,
    /// 调用记录（shell 命令全文 / forward / root）。
    pub calls: Arc<Mutex<Vec<String>>>,
    /// head unit server 是否在监听。
    pub listening: Arc<AtomicBool>,
    /// 手机上是否挂着 Android Auto 首连授权页（`input tap` 后消失）。
    pub consent: Arc<AtomicBool>,
    /// `am force-stop` 的副作用（真机上 = AA 进程重启，楔死状态清零）。
    pub on_force_stop: Option<Box<dyn Fn() + Send>>,
    /// 已建立代理的本地端口。
    proxies: Mutex<Vec<u16>>,
}

impl MockAdb {
    /// `devices`：在线设备 `(序列号, 状态)`。
    pub fn new(devices: Vec<(&str, &str)>, device_server: SocketAddr) -> Self {
        Self {
            devices: devices
                .into_iter()
                .map(|(s, st)| (s.to_string(), st.to_string()))
                .collect(),
            device_server,
            calls: Arc::new(Mutex::new(Vec::new())),
            listening: Arc::new(AtomicBool::new(false)),
            consent: Arc::new(AtomicBool::new(false)),
            on_force_stop: None,
            proxies: Mutex::new(Vec::new()),
        }
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

/// 双向泵：任一方向结束即关断两端（把断开传给两边）。
fn pipe(mut a: TcpStream, mut b: TcpStream) {
    let clone = |s: &TcpStream| s.try_clone().expect("clone");
    let mut a_w = clone(&a);
    let mut b_w = clone(&b);
    let a_sh = clone(&a);
    std::thread::spawn(move || {
        let _ = io::copy(&mut a, &mut b_w);
        let _ = a_sh.shutdown(Shutdown::Both);
        let _ = b_w.shutdown(Shutdown::Both);
    });
    std::thread::spawn(move || {
        let _ = io::copy(&mut b, &mut a_w);
        let _ = a_w.shutdown(Shutdown::Both);
        let _ = b.shutdown(Shutdown::Both);
    });
}

impl Adb for MockAdb {
    fn devices(&self) -> Result<Vec<(String, String)>, LinkError> {
        Ok(self.devices.clone())
    }

    fn shell(&self, _serial: &str, cmd: &str) -> Result<String, LinkError> {
        self.calls.lock().unwrap().push(cmd.to_string());
        let out = if cmd.starts_with("getprop") {
            "1\n".to_string()
        } else if cmd.starts_with("ss -tln") {
            // 实抓形态（模拟器 AA 17.8）：`*:5277`
            if self.listening.load(Ordering::Relaxed) {
                "LISTEN      0      50           *:5277                     *:*                  \n".to_string()
            } else {
                "LISTEN      0      0            *:5555                     *:*                  \n".to_string()
            }
        } else if cmd.starts_with("am start-foreground-service") {
            self.listening.store(true, Ordering::Relaxed);
            "Starting service: Intent { cmp=com.google.android.projection.gearhead/.companion.DeveloperHeadUnitNetworkService }\n"
                .to_string()
        } else if cmd.starts_with("dumpsys activity activities") {
            // 实抓形态：topResumedActivity 行里带组件名
            let component = if self.consent.load(Ordering::Relaxed) {
                "com.google.android.projection.gearhead/com.google.android.apps.auto.components.preflight.phone.PreflightPhoneWelcomeActivity"
            } else {
                "com.google.android.apps.nexuslauncher/.NexusLauncherActivity"
            };
            format!("    topResumedActivity=ActivityRecord{{94a679a u0 {component} t450}}\n")
        } else if cmd.starts_with("uiautomator dump") {
            "UI hierchary dumped to: /sdcard/aacourier-ui.xml\n".to_string()
        } else if cmd.starts_with("cat /sdcard/aacourier-ui.xml") {
            "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?>\n<hierarchy rotation=\"0\">\n  <node index=\"0\" text=\"\" resource-id=\"com.google.android.projection.gearhead:id/exit_button\" bounds=\"[786,926][1017,1052]\" />\n  <node index=\"2\" text=\"Continue\" resource-id=\"com.google.android.projection.gearhead:id/continue_button\" clickable=\"true\" bounds=\"[714,2127][1017,2253]\" />\n</hierarchy>\n".to_string()
        } else if cmd.starts_with("input tap") {
            self.consent.store(false, Ordering::Relaxed);
            String::new()
        } else if cmd.starts_with("am force-stop") {
            self.listening.store(false, Ordering::Relaxed);
            if let Some(f) = &self.on_force_stop {
                f();
            }
            String::new()
        } else {
            String::new()
        };
        Ok(out)
    }

    fn forward(&self, _serial: &str, local: u16, remote: u16) -> Result<(), LinkError> {
        self.calls.lock().unwrap().push(format!("forward tcp:{local} tcp:{remote}"));
        if remote != HU_PORT {
            return Err(LinkError::Adb(format!("假 adb 只接受 remote = {HU_PORT}，收到 {remote}")));
        }
        let mut proxies = self.proxies.lock().unwrap();
        if !proxies.contains(&local) {
            let listener = TcpListener::bind(("127.0.0.1", local))
                .map_err(|e| LinkError::Adb(format!("假 adb forward 绑定 tcp:{local} 失败：{e}")))?;
            let target = self.device_server;
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { break };
                    if let Ok(peer) = TcpStream::connect(target) {
                        pipe(stream, peer);
                    }
                }
            });
            proxies.push(local);
        }
        Ok(())
    }

    fn root(&self) -> Result<String, LinkError> {
        self.calls.lock().unwrap().push("root".to_string());
        Ok("restarting adbd as root\n".to_string())
    }

    fn wait_for_device(&self, _serial: &str) -> Result<(), LinkError> {
        Ok(())
    }
}
