use std::io::Result;

fn main() -> Result<()> {
    println!("cargo:rerun-if-changed=proto");
    println!("cargo:rerun-if-changed=certs");

    // 编译 1c 需要的 proto 子集（aasdk v1.6 族，与 AA 17.8 兼容字段集）
    let subset = [
        // 控制通道（握手/发现/开通道/ping/auth）
        "aap_protobuf/service/control/message/AuthResponse.proto",
        "aap_protobuf/service/control/message/ChannelOpenRequest.proto",
        "aap_protobuf/service/control/message/ChannelOpenResponse.proto",
        "aap_protobuf/service/control/message/PingRequest.proto",
        "aap_protobuf/service/control/message/PingResponse.proto",
        "aap_protobuf/service/control/message/ServiceDiscoveryRequest.proto",
        "aap_protobuf/service/control/message/ServiceDiscoveryResponse.proto",
        "aap_protobuf/service/control/message/AudioFocusNotification.proto",
        "aap_protobuf/service/control/message/AudioFocusRequest.proto",
        "aap_protobuf/service/control/message/AudioFocusRequestType.proto",
        "aap_protobuf/service/control/message/AudioFocusStateType.proto",
        "aap_protobuf/service/control/message/NavFocusNotification.proto",
        "aap_protobuf/service/control/message/NavFocusType.proto",
        "aap_protobuf/service/control/message/ByeByeRequest.proto",
        "aap_protobuf/service/control/message/ByeByeResponse.proto",
        "aap_protobuf/service/control/ControlMessageType.proto",
        // 强制服务（手机侧 SD 验收要求；完整 Service.proto 的 import 闭包）
        "aap_protobuf/service/Service.proto",
        "aap_protobuf/service/sensorsource/SensorSourceService.proto",
        "aap_protobuf/service/media/sink/MediaSinkService.proto",
        "aap_protobuf/service/media/source/MediaSourceService.proto",
        "aap_protobuf/service/media/source/message/MicrophoneRequest.proto",
        "aap_protobuf/service/media/source/message/MicrophoneResponse.proto",
        "aap_protobuf/service/media/source/message/Ack.proto",
        "aap_protobuf/service/media/shared/message/AudioConfiguration.proto",
        "aap_protobuf/service/inputsource/InputSourceService.proto",
        "aap_protobuf/service/media/sink/message/KeyBindingRequest.proto",
        "aap_protobuf/service/inputsource/message/InputReport.proto",
        "aap_protobuf/service/bluetooth/BluetoothService.proto",
        "aap_protobuf/service/phonestatus/PhoneStatusService.proto",
        "aap_protobuf/service/vendorextension/VendorExtensionService.proto",
        "aap_protobuf/service/radio/RadioService.proto",
        "aap_protobuf/service/mediaplayback/MediaPlaybackStatusService.proto",
        "aap_protobuf/service/mediabrowser/MediaBrowserService.proto",
        "aap_protobuf/service/genericnotification/GenericNotificationService.proto",
        "aap_protobuf/service/wifiprojection/WifiProjectionService.proto",
        // 导航状态通道（Trip 数据）
        "aap_protobuf/service/navigationstatus/message/NavigationCue.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationCurrentPosition.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationDestination.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationDestinationDistance.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationDistance.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationLane.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationManeuver.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationNextTurnDistanceEvent.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationNextTurnEvent.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationRoad.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationState.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationStatus.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationStatusStart.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationStatusStop.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationStep.proto",
        "aap_protobuf/service/navigationstatus/message/NavigationStepDistance.proto",
        "aap_protobuf/service/navigationstatus/NavigationStatusService.proto",
        "aap_protobuf/service/navigationstatus/NavigationStatusMessageId.proto",
    ];

    let mut config = prost_build::Config::new();
    config.compile_well_known_types().bytes(["."]);

    config.compile_protos(&subset, &["proto"])?;
    Ok(())
}
