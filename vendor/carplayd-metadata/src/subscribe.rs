//! Outbound subscribe-message bodies: `StartNowPlayingUpdates` (0x5000) and
//! `StartRouteGuidanceUpdates` (0x5200). Both are accessory-source (Apple `source=0`), i.e. the
//! accessory BUILDS and SENDS them. `carplayd`'s existing `message::build_ident_info` already
//! declares both as sendable (IdentificationInformation param 6 MessagesSentByAccessory) and already
//! declares the `RouteGuidanceDisplayComponent` (id 42, IdentificationInformation param 30) these
//! subscribes depend on -- that was the hardest prerequisite to get right and it predates this crate.
//! These builders just produce the raw message bodies; `carplayd`'s link layer frames and sends them
//! the same way it already sends 0xAA01/0xAA03/0x1D01.
//!
//! Message ids (Apple's authoritative names, decoded from `CarPlaySimulator.devicekitplugin`):

/// `StartNowPlayingUpdates` (accessory-source). Body = field-selection declaration.
pub const MSG_START_NOW_PLAYING_UPDATES: u16 = 0x5000;
/// `StopNowPlayingUpdates` (accessory-source). No parameters per Apple's spec.
pub const MSG_STOP_NOW_PLAYING_UPDATES: u16 = 0x5002;
/// `StartRouteGuidanceUpdates` (accessory-source).
pub const MSG_START_ROUTE_GUIDANCE_UPDATES: u16 = 0x5200;
/// `StopRouteGuidanceUpdates` (accessory-source). Single optional param
/// `0` RouteGuidanceDisplayComponentID (uint16).
pub const MSG_STOP_ROUTE_GUIDANCE_UPDATES: u16 = 0x5203;

/// `StartRouteGuidanceUpdates` (0x5200) body. Validated field-by-field against Apple's spec:
///
/// - group(pid `0` **RouteGuidanceDisplayComponentID**, uint16) = 0x002a (42), the declared
///   `RouteGuidanceDisplayComponent` id;
/// - group(pid `1` **SourceName**, presence-only) -> opt in to receive SourceName(19) in
///   RouteGuidanceUpdate;
/// - group(pid `2` **SourceSupportsRouteGuidance**, presence-only) -> opt in to receive
///   SourceSupportsRouteGuidance(20).
///
/// NOTE (spec, not a change): Apple param `3` **SupportsExitInfo** is NOT requested here, so the
/// device will not send `ExitInfo`(13) in RouteGuidanceManeuverInformation. This matches the
/// device-verified capture; opting in would be a behavioral wire change and is intentionally
/// deferred.
pub fn build_start_route_guidance_updates() -> Vec<u8> {
    vec![0x00, 0x06, 0x00, 0x00, 0x00, 0x2a, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x02]
}

/// `StartNowPlayingUpdates` (0x5000) body -- wire-verified against the reference project's own
/// stock-CCPA capture (`WIRED_METADATA_PLANE.md`, ttylog:4272), NOT guessed: a field-selection
/// declaration, two groups of presence-only (empty-value) params naming exactly which fields we
/// want pushed. An earlier empty-body guess compiled and sent fine but iOS silently never responded
/// to it -- device-confirmed 2026-07-06 (see docs/17) that a subscribe with no field list gets
/// ignored, matching this project's own "iOS only sends what we correctly declare AND request"
/// finding.
///
/// Field selectors validated against Apple's `StartNowPlayingUpdates` (0x5000) parameter table
/// (`MediaItemAttributes` group 0, `PlaybackAttributes` group 1). All selector ids below are valid
/// Apple sub-param ids. The parser (`tlv::parse_now_playing`) additionally handles genre/composer/
/// track#/count/bundleId when present, but those are not requested here -- so the device-verified
/// wire stays byte-for-byte unchanged.
pub fn build_start_now_playing_updates() -> Vec<u8> {
    vec![
        // group 0 MediaItemAttributes (len 0x18=24): field selectors Title(1), Duration(4),
        // AlbumTitle(6), Artist(12=0x0c), ArtworkFileTransferIdentifier(26=0x1a).
        0x00, 0x18, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x04, 0x00, 0x04, 0x00,
        0x06, 0x00, 0x04, 0x00, 0x0c, 0x00, 0x04, 0x00, 0x1a,
        // group 1 PlaybackAttributes (len 0x10=16): field selectors PlaybackStatus(0),
        // PlaybackElapsedTimeInMilliseconds(1), PlaybackAppName(7).
        0x00, 0x10, 0x00, 0x01, 0x00, 0x04, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00,
        0x07,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_guidance_subscribe_echoes_declared_component_id_42() {
        let body = build_start_route_guidance_updates();
        // group(0x0000, len=6): 00 06 00 00 00 2a -- value 0x002a = 42.
        assert_eq!(&body[0..6], &[0x00, 0x06, 0x00, 0x00, 0x00, 0x2a]);
    }

    #[test]
    fn now_playing_subscribe_matches_the_wire_captured_bytes() {
        let body = build_start_now_playing_updates();
        assert_eq!(body.len(), 40);
        // group id0 MediaItem header + first two field selectors.
        assert_eq!(&body[0..12], &[0x00, 0x18, 0x00, 0x00, 0x00, 0x04, 0x00, 0x01, 0x00, 0x04, 0x00, 0x04]);
        // group id1 Playback header, starting right after the 24-byte MediaItem group.
        assert_eq!(&body[24..28], &[0x00, 0x10, 0x00, 0x01]);
    }
}
