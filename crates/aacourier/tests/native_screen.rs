//! 隔离的原生尺寸实验进程：同一台模拟车机可有副屏，但只协商主屏。
use std::{sync::Arc, time::Duration};

use aacourier::{
    carlink::{CarLink, CarLinkConfig, CarTarget},
    cluster::ClusterPlan,
    forward::ForwardHub,
};
use aahost::video_pipeline::VideoEvent;
use airplay::{
    labcar::{CarIdentity, LabCar, LabMode},
    tunnel::CarTunnelMode,
};
use catplay_hap::HomekitStorageFile;
use catplay_util::AsyncShutdown;

#[tokio::test]
async fn hevc_requires_acceptance_and_main_only_never_opens_stream_111() {
    std::env::remove_var("AAC_MAIN_NATIVE");
    std::env::remove_var("AAC_VIDEO_MODE");
    std::env::set_var("AAC_MAIN_ONLY", "1");
    for (hevc, views) in [(false, false), (true, false), (false, true), (true, true)] {
        std::env::set_var("AAC_VIEW_AREAS", if views { "1" } else { "0" });
        let mut car = LabCar::spawn_full_with_alt(
            LabMode::Lenient,
            HomekitStorageFile::memory(),
            CarIdentity {
                main_size: Some(if views { (2736, 800) } else { (2732, 794) }),
                main_view: Some((2736, 798)),
                hevc,
                ..Default::default()
            },
            CarTunnelMode::Live,
            Default::default(),
        )
        .unwrap();
        let hub = Arc::new(ForwardHub::default());
        let plan = Arc::new(ClusterPlan::new(false));
        let mut link = CarLink::spawn(CarLinkConfig {
            target: CarTarget::Address(car.addr()),
            pairing_file: None,
            connect_timeout: Duration::from_secs(8),
            discover_timeout: Duration::from_secs(3),
            retry_min: Duration::from_secs(1),
            retry_max: Duration::from_secs(2),
            forward: Some(hub.clone()),
            cluster: Some(plan.clone()),
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !car.tunnel_report().subscribed {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .unwrap();
        let displays = plan.wanted();
        assert_eq!(displays.cluster, None);
        assert_eq!(displays.main.uses_hevc(), hevc);
        let expected = match (hevc, views) {
            (true, true) => (2736, 798),
            (true, false) => (2732, 794),
            (false, true) => (1920, 560),
            (false, false) => (1920, 558),
        };
        assert_eq!(
            car.report()
                .offered_features
                .iter()
                .any(|f| f == "ViewAreas"),
            views
        );
        assert_eq!(displays.main.visible(), expected);
        {
            // FFmpeg lavfi color=green:size=3840x2160:rate=30, one libx265 frame,
            // x265-params bframes=0:info=0. VPS/SPS/PPS followed by IDR_N_LP.
            // AVC：同一颜色 1920×1080，libx264 baseline 单 slice，剥离 SEI。
            let bytes: &[u8] = if hevc {
                include_bytes!("fixtures/green-4k.hevc")
            } else {
                include_bytes!("fixtures/green-1080p.h264")
            };
            let idr = bytes
                .windows(4)
                .position(|w| w[..3] == [0, 0, 1] && w[3] == if hevc { 0x28 } else { 0x65 })
                .unwrap();
            assert!(hub.send_video(VideoEvent::Config(bytes[..idr].to_vec())));
            assert!(hub.send_video(VideoEvent::Frame {
                data: bytes[idr..].to_vec(),
                pts_us: 0,
                is_keyframe: true,
            }));
            tokio::time::timeout(Duration::from_secs(4), async {
                while car.report().screen.frames == 0 {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                }
            })
            .await
            .expect("主屏关键帧应到达接收端");
            let screen = car.report().screen;
            assert_eq!(screen.hevc, hevc);
            assert_eq!(screen.config_wh, Some(expected));
            assert_eq!(screen.keyframes, 1);
            assert_eq!(screen.annexb_errors, 0);
        }
        assert_eq!(car.report().alt_screen_opened, 0);
        link.stop();
        car.shutdown().await;
    }
}
