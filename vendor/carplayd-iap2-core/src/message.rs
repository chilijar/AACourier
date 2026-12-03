//! iap2/message.rs — iAP2 control-session message BODIES: the TLV substrate and the 0x1D01 builder.
//!
//! PURPOSE. Builds the payloads that ride inside link packets — chiefly `build_ident_info`, the
//! `0x1D01` IdentifyInformation that tells the iPhone who we are and what CarPlay transport we offer.
//! Pure bytes, unit-tested. Faithful port of `iap2_pi.c`'s `bb_*`/`tlv_*`/`build_ident_info`.
//!
//! TLV group layout: `[group_len BE16][param_id BE16][value...]`, `group_len = 4 + value.len()`;
//! strings are NUL-terminated, `none` groups carry no value.
//!
//! ⚠️ SESSION-CRITICAL — `declare_wired`. `build_ident_info(..., declare_wired)` optionally adds the
//! wired-CarPlay message ids `0x4301`(sent)/`0x4300`(received). Per Apple's authoritative catalog
//! these are `CarPlayStartSession` (0x4301, source=Accessory) and `CarPlayAvailability` (0x4300,
//! source=Device). It MUST be passed FALSE. Declaring the pair makes the iPhone commit to a wired
//! `CarPlayStartSession` (0x4301) session-start handshake and abandon the mDNS path — but we never
//! send `0x4301`, so it stalls and NCM never comes up. The NCM/CarPlay bearer is actually brought up
//! DECLARATIVELY by the USBHostTransportComponent (param 16, `TransportSupportsCarPlay`) below — NOT
//! by declaring wired. (Device-verified 2026-07-05; ref ncm_carplayd/ccpa/probes/iap2_auth.c:326-332.)

use crate::spec;

/// A TLV-group builder that grows a `Vec` (the C used a fixed caller buffer with an `ok` flag).
#[derive(Debug, Default)]
pub struct Tlv(pub Vec<u8>);

impl Tlv {
    pub fn new() -> Self {
        Self::default()
    }

    fn be16(&mut self, v: u16) {
        self.0.push((v >> 8) as u8);
        self.0.push((v & 0xff) as u8);
    }

    /// A null-terminated string parameter.
    pub fn str(&mut self, pid: u16, s: &str) {
        let n = s.len() + 1;
        self.be16((4 + n) as u16);
        self.be16(pid);
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
    }

    /// A raw-bytes parameter.
    pub fn bytes(&mut self, pid: u16, d: &[u8]) {
        self.be16((4 + d.len()) as u16);
        self.be16(pid);
        self.0.extend_from_slice(d);
    }

    pub fn u8v(&mut self, pid: u16, v: u8) {
        self.be16(5);
        self.be16(pid);
        self.0.push(v);
    }

    pub fn u16v(&mut self, pid: u16, v: u16) {
        self.be16(6);
        self.be16(pid);
        self.be16(v);
    }

    /// A `uint32` parameter (big-endian). Added for the CarPlay session-start builders
    /// (`session.rs`, e.g. `CarPlayStartSession` param 2 `Port`).
    pub fn u32v(&mut self, pid: u16, v: u32) {
        self.be16(8);
        self.be16(pid);
        self.0.extend_from_slice(&v.to_be_bytes());
    }

    /// An `int32` parameter (big-endian, two's complement) — e.g. `AssetInformation.AssetVersion`.
    pub fn i32v(&mut self, pid: u16, v: i32) {
        self.be16(8);
        self.be16(pid);
        self.0.extend_from_slice(&v.to_be_bytes());
    }

    /// A `bool` parameter — a single 0/1 byte (the iAP2 `bool` scalar type, distinct from the
    /// zero-length `none` presence type).
    pub fn boolv(&mut self, pid: u16, v: bool) {
        self.be16(5);
        self.be16(pid);
        self.0.push(v as u8);
    }

    /// A presence-only (empty value) parameter.
    pub fn none(&mut self, pid: u16) {
        self.be16(4);
        self.be16(pid);
    }
}

/// A single group: `[4+vlen BE16][pid BE16][value]` — the `group_one` helper (message-id list wrap).
pub fn group_one(pid: u16, value: &[u8]) -> Vec<u8> {
    let mut g = Tlv::new();
    g.bytes(pid, value);
    g.0
}

/// A raw BE16 list (used for the sent/received message-id lists inside params 6/7).
fn be16_list(ids: &[u16]) -> Vec<u8> {
    let mut v = Vec::with_capacity(ids.len() * 2);
    for &id in ids {
        v.extend_from_slice(&id.to_be_bytes());
    }
    v
}

/// IdentificationInformation param 6 (`MessagesSentByAccessory`): the exhaustive set of message ids
/// this accessory will SEND. Every id here is `Source::Accessory` in Apple's catalog — asserted by
/// `tests::declared_message_lists_are_direction_correct`. Names are Apple's authoritative message
/// names (see `spec::IAP2_MESSAGES`).
const SENT_MSG_IDS: &[u16] = &[
    spec::MSG_START_CALL_STATE_UPDATES,      // 0x4154
    spec::MSG_START_NOW_PLAYING_UPDATES,     // 0x5000
    spec::MSG_STOP_NOW_PLAYING_UPDATES,      // 0x5002
    spec::MSG_START_ROUTE_GUIDANCE_UPDATES,  // 0x5200
    spec::MSG_STOP_ROUTE_GUIDANCE_UPDATES,   // 0x5203
    // Call-control cluster 0x415A–0x4161 (all Source::Accessory). ⚠️ never wire-captured — see the
    // SESSION-CRITICAL incident note in `build_ident_info`.
    spec::MSG_INITIATE_CALL,      // 0x415A
    spec::MSG_ACCEPT_CALL,        // 0x415B
    spec::MSG_END_CALL,           // 0x415C
    spec::MSG_SWAP_CALLS,         // 0x415D
    spec::MSG_MERGE_CALLS,        // 0x415E
    spec::MSG_HOLD_STATUS_UPDATE, // 0x415F
    spec::MSG_MUTE_STATUS_UPDATE, // 0x4160
    spec::MSG_SEND_DTMF,          // 0x4161
];

/// IdentificationInformation param 7 (`MessagesReceivedFromDevice`): the exhaustive set of message
/// ids this accessory expects to RECEIVE. Every id here is `Source::Device` in Apple's catalog —
/// asserted by `tests::declared_message_lists_are_direction_correct`.
const RCV_MSG_IDS: &[u16] = &[
    spec::MSG_DEVICE_LANGUAGE_UPDATE,                    // 0x4E0A
    spec::MSG_DEVICE_TIME_UPDATE,                        // 0x4E0B
    spec::MSG_DEVICE_TRANSPORT_IDENTIFIER_NOTIFICATION,  // 0x4E0E
    spec::MSG_CALL_STATE_UPDATE,                         // 0x4155
    spec::MSG_NOW_PLAYING_UPDATE,                        // 0x5001
    spec::MSG_ROUTE_GUIDANCE_UPDATE,                     // 0x5201
    spec::MSG_ROUTE_GUIDANCE_MANEUVER_INFORMATION,       // 0x5202
];

/// Which bearer this identify declaration is for — selects which transport-component group (param
/// 16 or 24) `build_ident_info` builds. Everything else in the `0x1D01` body (name/version/message-id
/// lists/params 20/30) is shared, confirmed transport-independent.
#[derive(Debug, Clone, Copy)]
pub enum TransportComponent {
    /// USB-host transport (param 16, `IAP2-USBHost`), carrying the FunctionFS CarPlay interface
    /// number. This is the ONLY variant in production use today (wired CarPlay).
    Usb { cp_iface: u8 },
    /// Bluetooth/wireless CarPlay transport (param 24, `IAP2-Wireless`) — byte structure confirmed
    /// against `carlink_linux`'s own real BT capture fixture (see docs/22): component identifier 2,
    /// name "IAP2-Wireless", plus the `transportSupportsiAP2Connection`/`transportSupportsCarPlay`
    /// presence flags at sub-ids 2 and 4. No interface-number field — there's no USB analogue here.
    ///
    /// ⚠️ Device-confirmed 2026-07-07 (docs/22): param 24 alone is NOT sufficient -- a real iPhone
    /// rejected (`0x1D03`) an identify declaration missing the companion `bluetoothTransportComponent`
    /// (param 17) that the reference's own captured fixture always sends alongside it. `bt_mac` is
    /// that param's accessory-BT-MAC field -- confirmed cosmetic by the reference's own comment ("any
    /// 6 bytes accepted"), but its *presence* is load-bearing.
    Wireless { bt_mac: [u8; 6] },
}

/// Build the IdentifyInformation body (the `0x1D01` payload) — the accessory's capability declaration.
/// `declare_wired` adds the wired-CarPlay message ids (`0x4301` sent, `0x4300` received) — only
/// meaningful (and only ever passed true) alongside `TransportComponent::Usb`.
///
/// This is the DEFAULT emission: it delegates to [`build_ident_info_excluding`] with an empty
/// exclusion set, so its output is byte-for-byte identical to the historical device-verified payload
/// (the byte-exact tests below pin this).
pub fn build_ident_info(name: &str, transport: TransportComponent, declare_wired: bool) -> Vec<u8> {
    build_ident_info_excluding(name, transport, declare_wired, &[])
}

/// Append a complete `[len BE16][pid BE16][value]` TLV group to `out`, but only when `pid` is not in
/// `exclude`. This is the mechanism behind the `0x1D03 IdentificationRejected` parameter-strip retry
/// (§1.4 of the Apple behavioral reference): on a reject, the device tells us which top-level param
/// ids it refused; we rebuild the identity payload OMITTING exactly those, and re-send once.
fn push_group_if(out: &mut Vec<u8>, exclude: &[u16], pid: u16, group: &[u8]) {
    if !exclude.contains(&pid) {
        out.extend_from_slice(group);
    }
}

/// Build the IdentifyInformation body (`0x1D01`) OMITTING any top-level param whose id is in
/// `exclude`. With `exclude == &[]` this is byte-identical to [`build_ident_info`] (guaranteed by the
/// byte-exact tests). It is the retry-path builder for `0x1D03 IdentificationRejected`: decode the
/// rejected param ids via [`parse_rejected_param_ids`], pass them here, and re-send the result as a
/// fresh `0x1D01`.
///
/// Only TOP-LEVEL params are excludable (matching Apple's reference, which strips whole rejected
/// components/fields — e.g. `exclude = &[24]` drops the WirelessCarPlayTransportComponent group).
/// Sub-parameters within a group are never individually stripped.
pub fn build_ident_info_excluding(
    name: &str,
    transport: TransportComponent,
    declare_wired: bool,
    exclude: &[u16],
) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();

    // Each top-level param is built into a scratch `Tlv` and then conditionally appended, so that an
    // empty `exclude` reproduces the exact historical byte stream while a non-empty one drops whole
    // rejected groups. Scalar/string helpers here emit identical bytes to the previous direct-append
    // form — the byte-exact tests pin this.
    let mut push = |exclude: &[u16], pid: u16, build: &dyn Fn(&mut Tlv)| {
        let mut t = Tlv::new();
        build(&mut t);
        push_group_if(&mut out, exclude, pid, &t.0);
    };

    push(exclude, spec::ident::NAME, &|t| t.str(spec::ident::NAME, name)); // param 0
    push(exclude, spec::ident::MODEL_IDENTIFIER, &|t| {
        t.str(spec::ident::MODEL_IDENTIFIER, "Magic-Car-Link-1.00")
    }); // param 1
    push(exclude, spec::ident::MANUFACTURER, &|t| t.str(spec::ident::MANUFACTURER, "Magic Tec.")); // param 2
    push(exclude, spec::ident::SERIAL_NUMBER, &|t| {
        t.str(spec::ident::SERIAL_NUMBER, "2025.02.25.1521626a")
    }); // param 3
    push(exclude, spec::ident::FIRMWARE_VERSION, &|t| t.str(spec::ident::FIRMWARE_VERSION, "1.0.0")); // param 4
    push(exclude, spec::ident::HARDWARE_VERSION, &|t| t.str(spec::ident::HARDWARE_VERSION, "1.0.0")); // param 5

    // Params 6/7: raw BE16 lists of message ids the accessory sends / expects to receive.
    //
    // ⚠️ SESSION-CRITICAL, INCIDENT 2026-07-06: a change of this exact shape (declaring a new,
    // never-wire-verified capability here) previously broke the ENTIRE session -- not just the new
    // feature -- requiring a full carplayd+receiver restart and physical replug to recover. The
    // 0x415A-0x4161 call-control cluster below is even less certain than that incident's cause (it
    // comes from disassembly/strings, never wire-captured, and the reference project's OWN capture
    // never got this Communications plane negotiated at all). Test this declaration addition ALONE
    // — deploy, restart, replug, confirm the baseline session still establishes normally — BEFORE
    // adding any driver.rs send path for it (see docs on the hardware-buttons feature).
    let mut sent = be16_list(SENT_MSG_IDS);
    let mut rcv = be16_list(RCV_MSG_IDS);
    // The wired CarPlay session-start pair: CarPlayStartSession (0x4301, accessory-source, sent) and
    // CarPlayAvailability (0x4300, device-source, received). DECLARING these traps iOS in a wired
    // 0x4301 handshake we do not complete (see the module header + gadget.rs) — callers pass
    // declare_wired=false.
    if declare_wired {
        sent.extend_from_slice(&spec::MSG_CAR_PLAY_START_SESSION.to_be_bytes()); // 0x4301
        rcv.extend_from_slice(&spec::MSG_CAR_PLAY_AVAILABILITY.to_be_bytes()); // 0x4300
    }
    push(exclude, spec::ident::MESSAGES_SENT_BY_ACCESSORY, &|t| {
        t.bytes(spec::ident::MESSAGES_SENT_BY_ACCESSORY, &sent)
    }); // param 6
    push(exclude, spec::ident::MESSAGES_RECEIVED_FROM_DEVICE, &|t| {
        t.bytes(spec::ident::MESSAGES_RECEIVED_FROM_DEVICE, &rcv)
    }); // param 7

    push(exclude, spec::ident::POWER_PROVIDING_CAPABILITY, &|t| {
        t.u8v(spec::ident::POWER_PROVIDING_CAPABILITY, 2)
    }); // param 8 = Advanced
    push(exclude, spec::ident::MAXIMUM_CURRENT_DRAWN_FROM_DEVICE, &|t| {
        t.u16v(spec::ident::MAXIMUM_CURRENT_DRAWN_FROM_DEVICE, 0)
    }); // param 9
    push(exclude, spec::ident::CURRENT_LANGUAGE, &|t| t.str(spec::ident::CURRENT_LANGUAGE, "en")); // param 12
    push(exclude, spec::ident::SUPPORTED_LANGUAGE, &|t| t.str(spec::ident::SUPPORTED_LANGUAGE, "en")); // param 13

    // Param 16 — USB-host transport component. LOAD-BEARING: this component (name "IAP2-USBHost" +
    // the CarPlay interface number `cp_iface`) with the transport-supports-CarPlay presence flag is
    // what makes iOS switch to NCM/host and bring the CarPlay bearer up DECLARATIVELY — no
    // StartCarPlay/0x4301 message is needed (ref ncm_carplayd/ACTIVITY_LOG.md:640-646).
    //
    // Param 17 — bluetoothTransportComponent. Wire order matters here (17, then 20, then 24, matching
    // the reference's own captured fixture byte-for-byte, docs/22) even though TLV param IDs are
    // self-describing — untested whether iOS's parser is truly order-independent, so this doesn't
    // take the risk. Device-confirmed 2026-07-07: sending param 24 WITHOUT this companion param gets
    // an `0x1D03` reject instead of `0x1D02` IdentifyAccept.
    if let TransportComponent::Usb { cp_iface } = transport {
        use spec::ident::usb_host as sub;
        let mut g16 = Tlv::new();
        g16.u16v(sub::TRANSPORT_COMPONENT_IDENTIFIER, 1); // sub 0
        g16.str(sub::TRANSPORT_COMPONENT_NAME, "IAP2-USBHost"); // sub 1
        g16.none(sub::TRANSPORT_SUPPORTSI_AP2_CONNECTION); // sub 2 (TransportSupportsiAP2Connection)
        // sub 3 = USBHostTransportCarPlayInterfaceNumber (uint8): the accessory's NCM Control
        // Interface number. (Apple spec IdentificationInformation §16.3 — was mis-described as a
        // bare "CarPlay interface number" with no field name.)
        g16.u8v(sub::USB_HOST_TRANSPORT_CAR_PLAY_INTERFACE_NUMBER, cp_iface); // sub 3
        g16.none(sub::TRANSPORT_SUPPORTS_CAR_PLAY); // sub 4 (required — the CarPlay-capable flag)
        push(exclude, spec::ident::USB_HOST_TRANSPORT_COMPONENT, &|t| {
            t.bytes(spec::ident::USB_HOST_TRANSPORT_COMPONENT, &g16.0)
        }); // param 16
    }
    if let TransportComponent::Wireless { bt_mac } = transport {
        use spec::ident::bluetooth as sub;
        let mut g17 = Tlv::new();
        g17.u16v(sub::TRANSPORT_COMPONENT_IDENTIFIER, 1); // sub 0
        g17.str(sub::TRANSPORT_COMPONENT_NAME, "IAP2-Bluetooth"); // sub 1
        g17.none(sub::TRANSPORT_SUPPORTSI_AP2_CONNECTION); // sub 2
        // sub 3 = BluetoothTransportMediaAccessControlAddress (uint8[6]): the accessory's BT MAC,
        // a valid 6-byte IEEE EUI-48. Value is cosmetic per the reference ("any 6 bytes accepted")
        // but its PRESENCE is load-bearing (device-confirmed 2026-07-07, docs/22).
        g17.bytes(sub::BLUETOOTH_TRANSPORT_MEDIA_ACCESS_CONTROL_ADDRESS, &bt_mac); // sub 3
        push(exclude, spec::ident::BLUETOOTH_TRANSPORT_COMPONENT, &|t| {
            t.bytes(spec::ident::BLUETOOTH_TRANSPORT_COMPONENT, &g17.0)
        }); // param 17
    }

    // Param 20 — VehicleInformationComponent (Apple's authoritative name; the prior comment "an
    // identification component named after the accessory" was WRONG and caused the docs/22
    // "componentIdentifier" confusion). Sub 0 = Identifier (uint16), 1 = Name (utf8),
    // 2 = EngineType (enum: 0=Gasoline,1=Diesel,2=Electric,3=CNG), 6 = DisplayName (utf8). We
    // declare EngineType=Gasoline here (value 0).
    //
    // Full spec surface (see `spec::ident::vehicle_info`): additional OPTIONAL subs 8 MapsDisplayName,
    // 9 SiriName, 10 VehicleColorHexCode, 11 SupportedChargingConnectors (enum, 0=CCS1..8=NACS(AC)),
    // and 12..20 PowerForConnectorType* (uint32) describe EV/charging capability. We deliberately emit
    // only the four required-for-baseline fields; the rest are EV-vehicle metadata this wired-CarPlay
    // accessory has no reason to advertise (adding any is a device-verified opt-in like params 21/22).
    {
        use spec::ident::vehicle_info as sub;
        let mut g20 = Tlv::new();
        g20.u16v(sub::IDENTIFIER, 2); // sub 0
        g20.str(sub::NAME, name); // sub 1
        g20.u8v(sub::ENGINE_TYPE, sub::ENGINE_TYPE_GASOLINE); // sub 2 = EngineType::Gasoline (0)
        g20.str(sub::DISPLAY_NAME, name); // sub 6
        push(exclude, spec::ident::VEHICLE_INFORMATION_COMPONENT, &|t| {
            t.bytes(spec::ident::VEHICLE_INFORMATION_COMPONENT, &g20.0)
        }); // param 20
    }

    // Param 24 — WirelessCarPlayTransportComponent (Apple's authoritative name; byte-confirmed
    // against a real BT capture, docs/22). Sub 0 = TransportComponentIdentifier, 1 =
    // TransportComponentName, 2 = TransportSupportsiAP2Connection (none, required), 4 =
    // TransportSupportsCarPlay (none, required); optional sub 5 = TransportSupportsThemeAssets (not
    // declared). Must come after param 20 and alongside param 17 above, matching capture order.
    if let TransportComponent::Wireless { .. } = transport {
        use spec::ident::wireless_carplay as sub;
        let mut g24 = Tlv::new();
        g24.u16v(sub::TRANSPORT_COMPONENT_IDENTIFIER, 2); // sub 0
        g24.str(sub::TRANSPORT_COMPONENT_NAME, "IAP2-Wireless"); // sub 1
        g24.none(sub::TRANSPORT_SUPPORTSI_AP2_CONNECTION); // sub 2
        g24.none(sub::TRANSPORT_SUPPORTS_CAR_PLAY); // sub 4
        push(exclude, spec::ident::WIRELESS_CAR_PLAY_TRANSPORT_COMPONENT, &|t| {
            t.bytes(spec::ident::WIRELESS_CAR_PLAY_TRANSPORT_COMPONENT, &g24.0)
        }); // param 24
    }

    // Param 30 — RouteGuidanceDisplayComponent (Apple's authoritative name; the prior "location/
    // route-guidance component" comment was imprecise — the location component is param 22). Sub 0 =
    // Identifier (uint16), 1 = Name (utf8). Apple also defines seven OPTIONAL uint16 capacity fields
    // (sub 2 MaxCurrentRoadNameLength, 3 MaxDestinationNameLength, 4 MaxAfterManeuverRoadNameLength,
    // 5 MaxManeuverDescriptionLength, 6 MaxGuidanceManeuverStorageCapacity, 7
    // MaxLaneGuidanceDescriptionLength, 8 MaxLaneGuidanceStorageCapacity). We declare only the two
    // required fields today; a value of 0 / omission for the capacities means "not displayed to the
    // user" per the spec. FLAG: declaring the Max* capacities would opt into receiving the
    // corresponding route/lane-guidance detail — a behavioral change to weigh against a real drive,
    // not forced here. (See `spec::ident::route_guidance`.)
    {
        use spec::ident::route_guidance as sub;
        let mut g30 = Tlv::new();
        g30.u16v(sub::IDENTIFIER, 42); // sub 0
        g30.str(sub::NAME, "RouteGuidance"); // sub 1
        push(exclude, spec::ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT, &|t| {
            t.bytes(spec::ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT, &g30.0)
        }); // param 30
    }

    // `push`'s `&mut out` borrow ends at its last call above (NLL), so `out` is free to move out.
    out
}

/// Walk a `0x1D03 IdentificationRejected` TLV body and return the rejected TOP-LEVEL parameter ids
/// (§1.4 of the Apple behavioral reference). In IdentificationRejected each present top-level param
/// mirrors an IdentificationInformation (0x1D01) param id and marks that component/field as rejected
/// (e.g. param 24 = WirelessCarPlayTransportComponent rejected). Most are zero-length `none`
/// presence markers; params 6/7 carry a uint16 array of unsupported message ids as their value — we
/// return only the top-level id in every case, since [`build_ident_info_excluding`] strips whole
/// top-level groups.
///
/// The walk mirrors Apple's `I2MRichParser` delivered-size discipline: every group header is bounds-
/// checked against the remaining bytes before it is consumed; a truncated/malformed trailing group
/// stops the walk (returning the ids recovered so far) rather than panicking. `body` must be the TLV
/// body only — strip the `[40 40][total][msg_id]` 6-byte link header first.
pub fn parse_rejected_param_ids(body: &[u8]) -> Vec<u16> {
    let mut ids = Vec::new();
    let mut i = 0usize;
    while i + 4 <= body.len() {
        let glen = u16::from_be_bytes([body[i], body[i + 1]]) as usize;
        let pid = u16::from_be_bytes([body[i + 2], body[i + 3]]);
        // A group must be at least its 4-byte header and must fit in the remaining bytes.
        if glen < 4 || i + glen > body.len() {
            break;
        }
        ids.push(pid);
        i += glen;
    }
    ids
}

/// `AcceptCall` (0x415B) body -- EXPERIMENTAL, unwired (not called from driver.rs yet, see the
/// SESSION-CRITICAL note on `build_ident_info`'s param 6 list above). Empty body: `accessoryd`
/// strings confirm "AcceptCall message with no acceptAction parameter - falling back to
/// Accept/HoldAndAccept", so omitting the action parameter should trigger the sensible default
/// without needing to reverse-engineer its TLV encoding (never wire-captured).
pub fn build_accept_call() -> Vec<u8> {
    Vec::new()
}

/// `EndCall` (0x415C) body -- same rationale as `build_accept_call`: `accessoryd` strings confirm
/// "EndCall message with no endAction parameter - falling back to End/Decline".
pub fn build_end_call() -> Vec<u8> {
    Vec::new()
}

// ============================================================================================
// SESSION-CRITICAL, OPT-IN identify components (params 21 & 22) — NOT emitted by default.
// ============================================================================================
//
// ⚠️ `build_ident_info` above does NOT call either builder below, and MUST NOT be changed to do so
// without on-hardware verification. Adding a never-wire-verified capability group to the 0x1D01
// body has previously broken the ENTIRE session (see the INCIDENT 2026-07-06 note on param 6). These
// exist so a future feature can advertise vehicle-status / location capability from a driver that
// then follows through with the corresponding accessory messages (0xA101 VehicleStatusUpdate /
// 0xFFFB LocationInformation) — declaring a capability we never service is exactly the kind of
// change that stalls identify. Treat emitting either as a SESSION-CRITICAL opt-in: deploy the
// declaration ALONE, restart, replug, confirm the baseline session still establishes, THEN wire a
// data path. Names/ids are Apple-authoritative (iap2messages.json, IdentificationInformation 0x1D01).

/// Sub-parameter ids of IdentificationInformation param 21 (`VehicleStatusComponent`), Apple's
/// authoritative names (iap2messages.json 0x1D01 §21). Not (yet) mirrored in `spec.rs` — see the
/// coordinator request in the round-2 report. Sub 0 `Identifier` is uint16, sub 1 `Name` is utf8;
/// every capability sub (id ≥ 3) is a zero-length `none` PRESENCE flag meaning "the accessory can
/// report this datum in a VehicleStatusUpdate (0xA101)".
pub mod vehicle_status {
    /// Identifier — `uint16`. All Identifiers must be unique across identify components.
    pub const IDENTIFIER: u16 = 0;
    /// Name — `utf8`.
    pub const NAME: u16 = 1;
    /// Range — `none`.
    pub const RANGE: u16 = 3;
    /// OutsideTemperature — `none`.
    pub const OUTSIDE_TEMPERATURE: u16 = 4;
    /// InsideTemperature — `none`.
    pub const INSIDE_TEMPERATURE: u16 = 5;
    /// RangeWarning — `none` (unified range warning for single- or multi-EngineType vehicles).
    pub const RANGE_WARNING: u16 = 6;
    /// RangeGasoline — `none`.
    pub const RANGE_GASOLINE: u16 = 9;
    /// RangeDiesel — `none`.
    pub const RANGE_DIESEL: u16 = 10;
    /// RangeElectric — `none`.
    pub const RANGE_ELECTRIC: u16 = 11;
    /// RangeCNG — `none`.
    pub const RANGE_CNG: u16 = 12;
    /// RangeWarningGasoline — `none`.
    pub const RANGE_WARNING_GASOLINE: u16 = 13;
    /// RangeWarningDiesel — `none`.
    pub const RANGE_WARNING_DIESEL: u16 = 14;
    /// RangeWarningElectric — `none`.
    pub const RANGE_WARNING_ELECTRIC: u16 = 15;
    /// RangeWarningCNG — `none`.
    pub const RANGE_WARNING_CNG: u16 = 16;
    /// WiperStatus — `none`.
    pub const WIPER_STATUS: u16 = 17;
    /// BarometricPressure — `none`.
    pub const BAROMETRIC_PRESSURE: u16 = 18;
    /// Alerts — `none`.
    pub const ALERTS: u16 = 19;
    /// PassengerSeatStatus — `none`.
    pub const PASSENGER_SEAT_STATUS: u16 = 20;
    /// ElectricChargeInfo — `none`.
    pub const ELECTRIC_CHARGE_INFO: u16 = 21;
    /// MaxRangeInfo — `none`.
    pub const MAX_RANGE_INFO: u16 = 30;
}

/// Sub-parameter ids of IdentificationInformation param 22 (`LocationInformationComponent`),
/// Apple's authoritative names (iap2messages.json 0x1D01 §22). Sub 0 `Identifier` is uint16, sub 1
/// `Name` is utf8; every capability sub (id ≥ 17) is a zero-length `none` PRESENCE flag declaring
/// the accessory can generate the corresponding NMEA sentence / sensor stream in a
/// LocationInformation (0xFFFB) message.
pub mod location_info {
    /// Identifier — `uint16`. Identifiers shall be unique.
    pub const IDENTIFIER: u16 = 0;
    /// Name — `utf8`.
    pub const NAME: u16 = 1;
    /// GlobalPositioningSystemFixData — `none` (accessory can generate NMEA GPGGA sentences).
    pub const GLOBAL_POSITIONING_SYSTEM_FIX_DATA: u16 = 17;
    /// RecommendedMinimumSpecificGPSTransitData — `none` (NMEA GPRMC sentences).
    pub const RECOMMENDED_MINIMUM_SPECIFIC_GPS_TRANSIT_DATA: u16 = 18;
    /// GPSSatellitesInView — `none`.
    pub const GPS_SATELLITES_IN_VIEW: u16 = 19;
    /// VehicleSpeedData — `none` (NMEA PASCD sentences).
    pub const VEHICLE_SPEED_DATA: u16 = 20;
    /// VehicleGyroData — `none`.
    pub const VEHICLE_GYRO_DATA: u16 = 21;
    /// VehicleAccelerometerData — `none`.
    pub const VEHICLE_ACCELEROMETER_DATA: u16 = 22;
    /// VehicleHeadingData — `none`.
    pub const VEHICLE_HEADING_DATA: u16 = 23;
}

/// Build IdentificationInformation param 21 (`VehicleStatusComponent`) as a complete TLV group
/// (`[4+vlen BE16][pid=20 BE16][sub-TLVs]`), analogous to param 20's inline construction in
/// `build_ident_info`. `identifier` is the component's unique uint16 id, `name` its utf8 name, and
/// `capabilities` the ordered list of `vehicle_status::*` presence-flag sub-ids to advertise.
///
/// ⚠️ SESSION-CRITICAL opt-in — see the module banner above. This is NOT emitted by
/// `build_ident_info`; appending its output to the 0x1D01 body requires on-hardware verification.
pub fn build_vehicle_status_component(identifier: u16, name: &str, capabilities: &[u16]) -> Vec<u8> {
    let mut g = Tlv::new();
    g.u16v(vehicle_status::IDENTIFIER, identifier); // sub 0
    g.str(vehicle_status::NAME, name); // sub 1
    for &cap in capabilities {
        g.none(cap); // each capability is a zero-length presence flag
    }
    group_one(spec::ident::VEHICLE_STATUS_COMPONENT, &g.0) // param 21
}

/// Build IdentificationInformation param 22 (`LocationInformationComponent`) as a complete TLV group
/// (`[4+vlen BE16][pid=22 BE16][sub-TLVs]`). `capabilities` is the ordered list of `location_info::*`
/// presence-flag sub-ids to advertise.
///
/// ⚠️ SESSION-CRITICAL opt-in — see the module banner above. NOT emitted by `build_ident_info`.
pub fn build_location_information_component(
    identifier: u16,
    name: &str,
    capabilities: &[u16],
) -> Vec<u8> {
    let mut g = Tlv::new();
    g.u16v(location_info::IDENTIFIER, identifier); // sub 0
    g.str(location_info::NAME, name); // sub 1
    for &cap in capabilities {
        g.none(cap); // each capability is a zero-length presence flag
    }
    group_one(spec::ident::LOCATION_INFORMATION_COMPONENT, &g.0) // param 22
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tlv_encodings_match_c_layout() {
        let mut t = Tlv::new();
        t.str(0, "AB"); // group_len = 4 + 3 (AB\0) = 7
        assert_eq!(t.0, vec![0x00, 0x07, 0x00, 0x00, b'A', b'B', 0x00]);

        let mut u = Tlv::new();
        u.u8v(8, 2);
        assert_eq!(u.0, vec![0x00, 0x05, 0x00, 0x08, 0x02]);

        let mut w = Tlv::new();
        w.u16v(9, 0);
        assert_eq!(w.0, vec![0x00, 0x06, 0x00, 0x09, 0x00, 0x00]);

        let mut n = Tlv::new();
        n.none(2);
        assert_eq!(n.0, vec![0x00, 0x04, 0x00, 0x02]);
    }

    #[test]
    fn group_one_wraps_value() {
        // group_one(0x0000, cert) — the MFi cert/sig wrapper used for 0xAA01/0xAA03.
        assert_eq!(group_one(0x0000, &[0xAA, 0xBB]), vec![0x00, 0x06, 0x00, 0x00, 0xAA, 0xBB]);
    }

    #[test]
    fn ident_info_starts_with_name_group_and_declares_wired() {
        let body = build_ident_info("CarLink", TransportComponent::Usb { cp_iface: 1 }, true);
        // First group: str(0,"CarLink") -> len = 4 + 8 = 12 (0x0c), pid 0, "CarLink\0"
        assert_eq!(&body[0..4], &[0x00, 0x0C, 0x00, 0x00]);
        assert_eq!(&body[4..12], b"CarLink\0");
        // Wired ids must appear when declared.
        assert!(body.windows(2).any(|w| w == [0x43, 0x01]), "0x4301 sent id present");
        assert!(body.windows(2).any(|w| w == [0x43, 0x00]), "0x4300 recv id present");
        // And absent when not declared.
        let plain = build_ident_info("CarLink", TransportComponent::Usb { cp_iface: 1 }, false);
        assert!(!plain.windows(2).any(|w| w == [0x43, 0x01]));
    }

    #[test]
    fn declared_message_lists_are_direction_correct() {
        // Every id declared in param 6 (MessagesSentByAccessory) must originate AT the accessory,
        // and every id in param 7 (MessagesReceivedFromDevice) must originate at the device — per
        // Apple's authoritative `source` field (spec::source_of).
        for &id in SENT_MSG_IDS {
            assert_eq!(
                spec::source_of(id),
                Some(spec::Source::Accessory),
                "param-6 sent id {id:#06x} must be Source::Accessory"
            );
        }
        for &id in RCV_MSG_IDS {
            assert_eq!(
                spec::source_of(id),
                Some(spec::Source::Device),
                "param-7 rcv id {id:#06x} must be Source::Device"
            );
        }
        // The optional wired pair keeps the same direction discipline.
        assert_eq!(
            spec::source_of(spec::MSG_CAR_PLAY_START_SESSION),
            Some(spec::Source::Accessory),
            "CarPlayStartSession (0x4301) is accessory-sourced"
        );
        assert_eq!(
            spec::source_of(spec::MSG_CAR_PLAY_AVAILABILITY),
            Some(spec::Source::Device),
            "CarPlayAvailability (0x4300) is device-sourced"
        );
    }

    #[test]
    fn ident_info_usb_transport_matches_captured_param16_bytes() {
        let body = build_ident_info("CarLink", TransportComponent::Usb { cp_iface: 7 }, false);
        // param 16 group: 00 15 00 10  <u16v(0,1)=00 06 00 00 00 01>  <str(1,"IAP2-USBHost")=00 11 00 01 ..\0>
        //                 <none(2)=00 04 00 02>  <u8v(3,7)=00 05 00 03 07>  <none(4)=00 04 00 04>
        let mut expected = Vec::new();
        expected.extend_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x01]); // u16v(0,1)
        expected.extend_from_slice(&[0x00, 0x11, 0x00, 0x01]);
        expected.extend_from_slice(b"IAP2-USBHost\0");
        expected.extend_from_slice(&[0x00, 0x04, 0x00, 0x02]); // none(2)
        expected.extend_from_slice(&[0x00, 0x05, 0x00, 0x03, 0x07]); // u8v(3,7)
        expected.extend_from_slice(&[0x00, 0x04, 0x00, 0x04]); // none(4)

        let group_hdr = [0x00, (4 + expected.len()) as u8, 0x00, 0x10];
        let needle = [&group_hdr[..], &expected[..]].concat();
        assert!(
            body.windows(needle.len()).any(|w| w == needle.as_slice()),
            "param 16 group not found byte-exact in ident_info body"
        );
    }

    #[test]
    fn ident_info_wireless_transport_matches_captured_param24_bytes() {
        // Byte-exact against carlink_linux's real BT capture fixture (docs/22): componentIdentifier=2,
        // name "IAP2-Wireless", then the two "none" presence flags at sub-ids 2 and 4.
        let mac = [0x38, 0xba, 0xb0, 0x7d, 0xd3, 0x8d];
        let body = build_ident_info("CarLink", TransportComponent::Wireless { bt_mac: mac }, false);
        let mut value = Vec::new();
        value.extend_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x02]); // u16v(0,2)
        value.extend_from_slice(&[0x00, 0x12, 0x00, 0x01]); // "IAP2-Wireless" is 13 chars, len=4+14=18=0x12
        value.extend_from_slice(b"IAP2-Wireless\0");
        value.extend_from_slice(&[0x00, 0x04, 0x00, 0x02]); // none(2)
        value.extend_from_slice(&[0x00, 0x04, 0x00, 0x04]); // none(4)
        assert_eq!(value.len(), 32, "sub-TLVs must total 32 bytes per the captured fixture");

        let group_hdr = [0x00, (4 + value.len()) as u8, 0x00, 0x18]; // param 24 = 0x0018
        assert_eq!(group_hdr, [0x00, 0x24, 0x00, 0x18], "outer group header must match the capture exactly");
        let needle = [&group_hdr[..], &value[..]].concat();
        assert!(
            body.windows(needle.len()).any(|w| w == needle.as_slice()),
            "param 24 wireless transport group not found byte-exact in ident_info body"
        );
    }

    #[test]
    fn ident_info_wireless_transport_includes_required_param17_companion() {
        // Device-confirmed 2026-07-07 (docs/22): param 24 without this companion param 17
        // (bluetoothTransportComponent) gets an 0x1D03 reject from a real iPhone instead of
        // 0x1D02 IdentifyAccept. Byte-exact against the reference's own captured fixture.
        let mac = [0x38, 0xba, 0xb0, 0x7d, 0xd3, 0x8d];
        let body = build_ident_info("CarLink", TransportComponent::Wireless { bt_mac: mac }, false);
        let mut value = Vec::new();
        value.extend_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x01]); // u16v(0,1)
        value.extend_from_slice(&[0x00, 0x13, 0x00, 0x01]); // "IAP2-Bluetooth" is 14 chars, len=4+15=19=0x13
        value.extend_from_slice(b"IAP2-Bluetooth\0");
        value.extend_from_slice(&[0x00, 0x04, 0x00, 0x02]); // none(2)
        value.extend_from_slice(&[0x00, 0x0A, 0x00, 0x03]); // bytes(3, 6-byte MAC): len=4+6=10=0x0A
        value.extend_from_slice(&mac);
        assert_eq!(value.len(), 39, "sub-TLVs must total 39 bytes per the captured fixture");

        let group_hdr = [0x00, (4 + value.len()) as u8, 0x00, 0x11]; // param 17 = 0x0011
        assert_eq!(group_hdr, [0x00, 0x2B, 0x00, 0x11], "outer group header must match the capture exactly");
        let needle = [&group_hdr[..], &value[..]].concat();
        assert!(
            body.windows(needle.len()).any(|w| w == needle.as_slice()),
            "param 17 bluetoothTransportComponent group not found byte-exact in ident_info body"
        );
        // param 17 must appear BEFORE param 24 (matching the captured wire order).
        let pos17 = body.windows(4).position(|w| w == group_hdr).unwrap();
        let pos24 = body
            .windows(4)
            .position(|w| w == [0x00, 0x24, 0x00, 0x18])
            .unwrap();
        assert!(pos17 < pos24, "param 17 must precede param 24, matching capture order");
    }

    #[test]
    fn scalar_tlv_helpers_match_layout() {
        let mut a = Tlv::new();
        a.u32v(2, 0x0102_0304); // Port-style uint32: len = 8
        assert_eq!(a.0, vec![0x00, 0x08, 0x00, 0x02, 0x01, 0x02, 0x03, 0x04]);

        let mut b = Tlv::new();
        b.i32v(1, -2); // AssetVersion-style int32 (two's complement 0xFFFFFFFE)
        assert_eq!(b.0, vec![0x00, 0x08, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFE]);

        let mut c = Tlv::new();
        c.boolv(8, true); // SupportsMutualAuthentication-style bool: len = 5, one 0/1 byte
        assert_eq!(c.0, vec![0x00, 0x05, 0x00, 0x08, 0x01]);
        let mut d = Tlv::new();
        d.boolv(8, false);
        assert_eq!(d.0, vec![0x00, 0x05, 0x00, 0x08, 0x00]);
    }

    #[test]
    fn vehicle_status_component_byte_layout() {
        // param 21 group: [4+vlen][pid=0x15] <u16v(0,7)> <str(1,"VS")> <none(3)> <none(17)>
        let g = build_vehicle_status_component(
            7,
            "VS",
            &[vehicle_status::RANGE, vehicle_status::WIPER_STATUS],
        );
        let mut value = Vec::new();
        value.extend_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x07]); // u16v(0,7)
        value.extend_from_slice(&[0x00, 0x07, 0x00, 0x01, b'V', b'S', 0x00]); // str(1,"VS")
        value.extend_from_slice(&[0x00, 0x04, 0x00, 0x03]); // none(3) Range
        value.extend_from_slice(&[0x00, 0x04, 0x00, 0x11]); // none(17) WiperStatus
        let mut expected = vec![0x00, (4 + value.len()) as u8, 0x00, 0x15]; // param 21 = 0x0015
        expected.extend_from_slice(&value);
        assert_eq!(g, expected);
    }

    #[test]
    fn location_information_component_byte_layout() {
        // param 22 group: [4+vlen][pid=0x16] <u16v(0,3)> <str(1,"LOC")> <none(17)>
        let g = build_location_information_component(
            3,
            "LOC",
            &[location_info::GLOBAL_POSITIONING_SYSTEM_FIX_DATA],
        );
        let mut value = Vec::new();
        value.extend_from_slice(&[0x00, 0x06, 0x00, 0x00, 0x00, 0x03]); // u16v(0,3)
        value.extend_from_slice(&[0x00, 0x08, 0x00, 0x01, b'L', b'O', b'C', 0x00]); // str(1,"LOC")
        value.extend_from_slice(&[0x00, 0x04, 0x00, 0x11]); // none(17) GPGGA capable
        let mut expected = vec![0x00, (4 + value.len()) as u8, 0x00, 0x16]; // param 22 = 0x0016
        expected.extend_from_slice(&value);
        assert_eq!(g, expected);
    }

    /// Walk a top-level 0x1D01 body into its `(param_id)` sequence: each entry is
    /// `[group_len BE16][pid BE16][value(group_len-4)]`.
    fn top_level_param_ids(body: &[u8]) -> Vec<u16> {
        let mut ids = Vec::new();
        let mut i = 0;
        while i + 4 <= body.len() {
            let glen = u16::from_be_bytes([body[i], body[i + 1]]) as usize;
            let pid = u16::from_be_bytes([body[i + 2], body[i + 3]]);
            assert!(glen >= 4 && i + glen <= body.len(), "malformed TLV group at {i}");
            ids.push(pid);
            i += glen;
        }
        assert_eq!(i, body.len(), "trailing bytes after last TLV group");
        ids
    }

    #[test]
    fn default_ident_emission_excludes_optional_components() {
        // SESSION-CRITICAL guard: params 21 (VehicleStatusComponent) and 22
        // (LocationInformationComponent) must NEVER appear as top-level params in the default
        // 0x1D01 body for either transport — they are opt-in helpers only.
        for transport in [
            TransportComponent::Usb { cp_iface: 1 },
            TransportComponent::Wireless { bt_mac: [0; 6] },
        ] {
            for declare_wired in [false, true] {
                let body = build_ident_info("CarLink", transport, declare_wired);
                let ids = top_level_param_ids(&body);
                assert!(
                    !ids.contains(&spec::ident::VEHICLE_STATUS_COMPONENT),
                    "param 21 (VehicleStatusComponent) must not be emitted by default"
                );
                assert!(
                    !ids.contains(&spec::ident::LOCATION_INFORMATION_COMPONENT),
                    "param 22 (LocationInformationComponent) must not be emitted by default"
                );
                // Param 20 (VehicleInformationComponent) SHOULD still be present — it is baseline.
                assert!(
                    ids.contains(&spec::ident::VEHICLE_INFORMATION_COMPONENT),
                    "param 20 (VehicleInformationComponent) is baseline and must remain"
                );
            }
        }
    }

    #[test]
    fn build_ident_info_delegates_byte_identically_with_empty_exclude() {
        // SESSION-CRITICAL: the default emission (empty exclude) MUST be byte-for-byte identical to
        // the historical device-verified payload for EVERY transport / declare_wired combination.
        for transport in [
            TransportComponent::Usb { cp_iface: 1 },
            TransportComponent::Usb { cp_iface: 7 },
            TransportComponent::Wireless { bt_mac: [0x38, 0xba, 0xb0, 0x7d, 0xd3, 0x8d] },
        ] {
            for declare_wired in [false, true] {
                let default_body = build_ident_info("CarLink", transport, declare_wired);
                let excluding_empty =
                    build_ident_info_excluding("CarLink", transport, declare_wired, &[]);
                assert_eq!(
                    default_body, excluding_empty,
                    "empty-exclude output must equal build_ident_info byte-for-byte"
                );
            }
        }
    }

    #[test]
    fn excluding_drops_only_the_named_top_level_params() {
        let transport = TransportComponent::Usb { cp_iface: 1 };
        let full = build_ident_info("CarLink", transport, false);
        let full_ids = top_level_param_ids(&full);
        // Sanity: the baseline USB body contains these top-level params.
        for pid in [
            spec::ident::NAME,
            spec::ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT,
            spec::ident::VEHICLE_INFORMATION_COMPONENT,
        ] {
            assert!(full_ids.contains(&pid), "baseline must contain param {pid}");
        }

        // Strip the RouteGuidanceDisplayComponent (30) + VehicleInformationComponent (20).
        let exclude = [
            spec::ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT,
            spec::ident::VEHICLE_INFORMATION_COMPONENT,
        ];
        let stripped = build_ident_info_excluding("CarLink", transport, false, &exclude);
        let stripped_ids = top_level_param_ids(&stripped);
        assert!(!stripped_ids.contains(&spec::ident::ROUTE_GUIDANCE_DISPLAY_COMPONENT));
        assert!(!stripped_ids.contains(&spec::ident::VEHICLE_INFORMATION_COMPONENT));
        // Every OTHER top-level param that was present must still be present, in the same order.
        let expected: Vec<u16> = full_ids.iter().copied().filter(|id| !exclude.contains(id)).collect();
        assert_eq!(stripped_ids, expected, "only the excluded params may be dropped, order preserved");
    }

    #[test]
    fn excluding_the_first_param_still_produces_valid_tlv() {
        // Excluding param 0 (Name) must simply omit its group and leave the rest well-formed.
        let transport = TransportComponent::Usb { cp_iface: 1 };
        let body = build_ident_info_excluding("CarLink", transport, false, &[spec::ident::NAME]);
        let ids = top_level_param_ids(&body); // panics if malformed
        assert!(!ids.contains(&spec::ident::NAME));
        assert_eq!(ids.first(), Some(&spec::ident::MODEL_IDENTIFIER), "param 1 is now first");
    }

    #[test]
    fn parse_rejected_param_ids_single_none_param() {
        // One rejected top-level `none` param 24 (WirelessCarPlayTransportComponent): 00 04 00 18.
        let body = [0x00, 0x04, 0x00, 0x18];
        assert_eq!(parse_rejected_param_ids(&body), vec![0x0018]);
    }

    #[test]
    fn parse_rejected_param_ids_multiple_params_including_valued() {
        // param 30 (none), param 6 (uint16[] value = [0x415A]), param 20 (none).
        let mut body = Vec::new();
        body.extend_from_slice(&[0x00, 0x04, 0x00, 0x1E]); // none(30)
        body.extend_from_slice(&[0x00, 0x06, 0x00, 0x06, 0x41, 0x5A]); // bytes(6, [0x41,0x5A])
        body.extend_from_slice(&[0x00, 0x04, 0x00, 0x14]); // none(20)
        assert_eq!(parse_rejected_param_ids(&body), vec![30, 6, 20]);
    }

    #[test]
    fn parse_rejected_param_ids_empty_body() {
        assert_eq!(parse_rejected_param_ids(&[]), Vec::<u16>::new());
    }

    #[test]
    fn parse_rejected_param_ids_stops_on_truncated_trailing_group() {
        // A valid none(24) then a truncated group header claiming len 0x0008 with only 2 bytes left:
        // the walk yields the recovered id and stops rather than reading OOB.
        let body = [0x00, 0x04, 0x00, 0x18, 0x00, 0x08, 0x00, 0x1E]; // second group needs 8 bytes, only 4 present
        assert_eq!(parse_rejected_param_ids(&body), vec![0x0018]);
    }

    #[test]
    fn parse_rejected_param_ids_stops_on_undersized_group_len() {
        // A group advertising len < 4 (here 0x0003) is malformed — stop.
        let body = [0x00, 0x03, 0x00, 0x18];
        assert_eq!(parse_rejected_param_ids(&body), Vec::<u16>::new());
    }

    #[test]
    fn parse_rejected_param_ids_round_trips_with_builder_exclusion() {
        // A device that rejects the WirelessCarPlayTransportComponent (24) sends 0x1D03 with a
        // present param 24; feeding parse_rejected_param_ids -> build_ident_info_excluding must drop
        // exactly that top-level group.
        let reject_body = [0x00, 0x04, 0x00, 0x18]; // none(24)
        let rejected = parse_rejected_param_ids(&reject_body);
        assert_eq!(rejected, vec![spec::ident::WIRELESS_CAR_PLAY_TRANSPORT_COMPONENT]);
        let transport = TransportComponent::Wireless { bt_mac: [0; 6] };
        let retry = build_ident_info_excluding("CarLink", transport, false, &rejected);
        let ids = top_level_param_ids(&retry);
        assert!(
            !ids.contains(&spec::ident::WIRELESS_CAR_PLAY_TRANSPORT_COMPONENT),
            "the rejected param 24 must be absent from the retry payload"
        );
    }
}
