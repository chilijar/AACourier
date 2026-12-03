//! carplay-iap2-core — the transport-agnostic half of the iAP2 accessory protocol stack, extracted
//! from `carplayd`'s original `src/iap2/` so both the wired driver (`carplayd`'s own
//! `src/iap2/driver.rs`, FunctionFS-bound) and the wireless driver (`carplay-wireless`'s
//! `bt_driver.rs`, RFCOMM-bound) can share it without duplication.
//!
//! What moved here (pure protocol logic, zero I/O, zero USB references — confirmed by direct
//! inspection before this extraction, see docs/22): `link` (SOP/checksum link-layer framing),
//! `state` (the auth/identify state machine, `on_message`), `message` (the TLV builder +
//! `build_ident_info`), `mfi` (the MFi oracle client — a plain TCP client with no USB coupling
//! either). What did NOT move (irreducibly transport-specific, stayed in each driver's own crate):
//! FunctionFS descriptors/`ffs.rs` and the actual endpoint-opening/liveness-polling code for the
//! wired side; the RFCOMM socket/SDP/HCI bring-up code for the wireless side.

pub mod link;
pub mod message;
pub mod mfi;
/// CarPlay session-start handshake: `CarPlayStartSession` (0x4301) builder + `CarPlayAvailability`
/// (0x4300) parser. Additive over `message`; see the module header for the wired-path constraint.
pub mod session;
/// Authoritative iAP2/MFi4 message catalog generated from Apple's internal `.i2mspecarchive`
/// files (Xcode 27 CarPlaySimulator.devicekitplugin). The single source of protocol truth.
pub mod spec;
pub mod state;
