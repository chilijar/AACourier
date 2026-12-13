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
//! 当前阶段（第一步）四路出口是落盘文件与计数；CarPlay 侧转发（视频 →
//! 屏幕流、音频 → 媒体/导航流、信件 → iAP2 控制隧道、车机输入 → ch3）
//! 是第二步，接入点就是 [`sinks::Sinks`] 所挂的同一组会话出口。

pub mod config;
pub mod daemon;
pub mod input;
pub mod sinks;

pub use config::Config;
pub use daemon::{run, RunSummary};
