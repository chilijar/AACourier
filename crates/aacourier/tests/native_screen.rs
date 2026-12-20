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
    for hevc in [false, true] {
        let mut car = LabCar::spawn_full_with_alt(
            LabMode::Lenient,
            HomekitStorageFile::memory(),
            CarIdentity {
                main_size: Some((2732, 794)),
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
        assert_eq!(
            displays.main.visible(),
            if hevc { (2732, 794) } else { (1920, 558) }
        );
        if hevc {
            // FFmpeg lavfi color=green:size=3840x2160:rate=30, one libx265 frame,
            // x265-params bframes=0:info=0. VPS/SPS/PPS followed by IDR_N_LP.
            let bytes = include_bytes!("fixtures/green-4k.hevc");
            let idr = bytes
                .windows(5)
                .position(|w| w == [0, 0, 1, 0x28, 1])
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
            .expect("HEVC 关键帧应到达接收端");
            let screen = car.report().screen;
            assert!(screen.hevc);
            assert_eq!(screen.config_wh, Some((2732, 794)));
            assert_eq!(screen.keyframes, 1);
            assert_eq!(screen.annexb_errors, 0);
        }
        assert_eq!(car.report().alt_screen_opened, 0);
        link.stop();
        car.shutdown().await;
    }
}
