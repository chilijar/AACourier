//! # rgi — RGI 信件编码
//!
//! Route Guidance Information（iAP2 0x5200~0x5204）发送端：语义模型、TLV 构造、
//! 固定信件（Phase 1a）与回放脚本（Phase 1b，待实现）。
//!
//! 协议依据见 `docs/rgi-protocol.md`（normative 来源：mib2q 文档 + carplayd 公有领域实现，
//! 交叉验证）。载荷不含 iAP2 链路包头——会话层（courier crate，后续）负责壳。
//!
//! 发射顺序约束（违反会被车端丢弃）：`0x5202(机动 burst) → 0x5204(车道窗口) → 0x5201(激活)`。

pub mod aa_trip;
pub mod letter;
pub mod letter_caps;
pub mod msg;
pub mod script;
pub mod tlv;
pub mod types;

pub use aa_trip::{AaTripToRgi, LANE_WINDOW_MAX, NavLane, NavSnapshot, NavStep, NavStatus, maneuver_type_aa_to_rgi};
pub use letter_caps::{IdentifyCaps, enforce_letter};
pub use letter::{EncodedMessage, Letter, fixed_letter};
pub use msg::msg_id;
pub use script::{ScriptStep, fake_route, message_count};
