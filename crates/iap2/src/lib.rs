//! # iap2 — iAP2 链路与会话层（信封）
//!
//! RGI 载荷（rgi crate 的信件）经本层封装为 iAP2 链路包：
//! `letter TLV → [40 40][total][msg_id][body] → [FF 5A][len][ctl][seq][ack][sess][cks]…`
//!
//! 移植基座：carplayd `crates/iap2-core`（公有领域，真机抓包验证）。方向覆盖：
//! 链路成帧（link）、RGI 订阅控制解析（msg，0x5200/0x5203 车机→手机）、
//! 发送会话状态机（session，纯字节无 I/O，传输层后续 crate 接入）。

pub mod identify;
pub mod link;
pub mod msg;
pub mod session;
pub mod wifi;

pub use session::{CourierSession, Event};
