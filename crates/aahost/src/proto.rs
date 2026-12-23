//! prost 生成的 protobuf 类型（aasdk aap_protobuf 子集）+ 编码桥。
//!
//! 模块树按 proto 包层级嵌套（prost 跨包引用按 `super::super::` 生成，
//! 必须与包路径同构）：`aap_protobuf.service.control.message` 等。

#[allow(clippy::all)]
pub mod aap_protobuf {
    pub mod shared {
        include!(concat!(env!("OUT_DIR"), "/aap_protobuf.shared.rs"));
    }

    pub mod service {
        pub mod control {
            pub mod message {
                include!(concat!(
                    env!("OUT_DIR"),
                    "/aap_protobuf.service.control.message.rs"
                ));
            }
        }
        pub mod navigationstatus {
            include!(concat!(
                env!("OUT_DIR"),
                "/aap_protobuf.service.navigationstatus.rs"
            ));
            pub mod message {
                include!(concat!(
                    env!("OUT_DIR"),
                    "/aap_protobuf.service.navigationstatus.message.rs"
                ));
            }
        }
        pub mod sensorsource {
            include!(concat!(
                env!("OUT_DIR"),
                "/aap_protobuf.service.sensorsource.rs"
            ));
            pub mod message {
                include!(concat!(
                    env!("OUT_DIR"),
                    "/aap_protobuf.service.sensorsource.message.rs"
                ));
            }
        }
        pub mod media {
            pub mod sink {
                include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.media.sink.rs"));
                pub mod message {
                    include!(concat!(
                        env!("OUT_DIR"),
                        "/aap_protobuf.service.media.sink.message.rs"
                    ));
                }
            }
            pub mod source {
                include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.media.source.rs"));
                pub mod message {
                    include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.media.source.message.rs"));
                }
            }
            pub mod shared {
                pub mod message {
                    include!(concat!(
                        env!("OUT_DIR"),
                        "/aap_protobuf.service.media.shared.message.rs"
                    ));
                }
            }
        }
        pub mod bluetooth {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.bluetooth.rs"));
            pub mod message {
                include!(concat!(
                    env!("OUT_DIR"),
                    "/aap_protobuf.service.bluetooth.message.rs"
                ));
            }
        }
        pub mod phonestatus {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.phonestatus.rs"));
        }
        pub mod vendorextension {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.vendorextension.rs"));
        }
        pub mod radio {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.radio.rs"));
            pub mod message {
                include!(concat!(
                    env!("OUT_DIR"),
                    "/aap_protobuf.service.radio.message.rs"
                ));
            }
        }
        pub mod mediaplayback {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.mediaplayback.rs"));
        }
        pub mod mediabrowser {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.mediabrowser.rs"));
        }
        pub mod genericnotification {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.genericnotification.rs"));
        }
        pub mod wifiprojection {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.wifiprojection.rs"));
        }
        pub mod inputsource {
            include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.inputsource.rs"));
            pub mod message {
                include!(concat!(
                    env!("OUT_DIR"),
                    "/aap_protobuf.service.inputsource.message.rs"
                ));
            }
        }
        include!(concat!(env!("OUT_DIR"), "/aap_protobuf.service.rs"));
    }
}

// ─── 重导出（会话层使用的类型） ─────────────────────────────────────────

pub use aap_protobuf::service::control::message::{
    AuthResponse, AudioFocusNotification, ChannelOpenRequest, ChannelOpenResponse,
    ConnectionConfiguration, NavFocusNotification, PingConfiguration, PingRequest, PingResponse,
    ServiceDiscoveryRequest, ServiceDiscoveryResponse,
};
pub use aap_protobuf::service::control::message::DriverPosition;
pub use aap_protobuf::service::control::message::NavFocusType;
pub use aap_protobuf::service::navigationstatus::NavigationStatusService;
pub use aap_protobuf::service::Service;
pub use aap_protobuf::shared::MessageStatus;

/// MessageStatus 枚举的便捷常量（proto2 enum 经 prost 为 i32）。
impl MessageStatus {
    pub const Success: i32 = 0;
}

// ─── 编码桥（prost Message::encode 的薄封装） ──────────────────────────

fn enc<M: prost::Message>(m: &M) -> Result<Vec<u8>, prost::EncodeError> {
    let mut buf = Vec::new();
    m.encode(&mut buf)?;
    Ok(buf)
}

pub fn auth_response_bytes(m: &AuthResponse) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
pub fn ping_response_bytes(m: &PingResponse) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
pub fn channel_open_response_bytes(m: &ChannelOpenResponse) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
pub fn nav_focus_notification_bytes(m: &NavFocusNotification) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
pub fn audio_focus_notification_bytes(m: &AudioFocusNotification) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
pub fn ping_request_bytes(m: &PingRequest) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
pub fn service_discovery_response_bytes(m: &ServiceDiscoveryResponse) -> Result<Vec<u8>, prost::EncodeError> {
    enc(m)
}
