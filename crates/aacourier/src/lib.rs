//! # aacourier —— AACourier 守护进程（pi 板部署形态）
//!
//! 把 [`aahost`] 的会话层组装成常驻服务：
//!
//! ```text
//! 手机（AA App） ──TCP──▶ 无感建链（aahost::link：自动拉起 / 转发 / 重连 / 回收）
//!                              │
//!                              ▼
//!                        AA 会话（aahost::session）
//!                              │
//!        ┌──────────────┬──────┴───────┬──────────────┐
//!        ▼              ▼              ▼              ▼
//!     视频 ch2       音频 ch4/5     导航 ch6        输入 ch3（反向）
//!   （Annex-B 落盘）（PCM 落盘）  （→ RGI 信件）  （车机按键 / 触摸 ← 注入文件）
//! ```
//!
//! 第一步的四路出口是落盘文件与计数。第二步（CarPlay 通道）分两段：
//! 第一段 [`carlink`]——守护进程以手机角色连车机，建立并保持 AirPlay 会话，
//! 完成 iAP2 控制隧道握手（识别、认证），配对记录落盘、断线重连，`--car`
//! 开启，不发送任何媒体或信件；第二段——把四路出口接到这条会话上（视频 →
//! 屏幕流、音频 → 媒体/导航流、信件 → iAP2 控制隧道、车机输入 → ch3），
//! 尚未开始。
//!
//! ```text
//! 守护进程
//!   ├─ AA 侧：无感建链 → AA 会话 → 四路出口（落盘 / 计数）
//!   └─ CarPlay 侧（--car）：定位车机 → AirPlay 会话 → iAP2 握手 ──▶ 保持 · 重连
//!                                              （四路出口的接入点，第二段）
//! ```

pub mod carlink;
pub mod cluster;
pub mod config;
pub mod forward;
pub mod daemon;
mod identity;
mod video_policy;
pub mod input;
pub mod sinks;

pub use carlink::{CarLink, CarLinkConfig, CarStatus, CarTarget};
pub use config::Config;
pub use daemon::{run, RunSummary};
