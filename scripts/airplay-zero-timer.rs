//! 在应用互操作补丁的临时工作区运行，见 build-diplay-aarch64.sh --test-link。
use catplay_iap2_link::{LSPPayload, LinkEvent, LinkLayer, LinkStatus, Packet, PacketOrDetect};
use catplay_util::ModSeq;
use iap2::link::msg_payload;
use std::sync::{Arc, Mutex};

#[test]
fn airplay_ack_is_piggybacked_only_with_all_four_zero_parameters() {
    for reliable in [true, false] {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sink = sent.clone();
        let mut host = LinkLayer::new(true, move |event| {
            if let LinkEvent::Write(PacketOrDetect::Packet(packet)) = event {
                sink.lock().unwrap().push(packet);
            }
        });
        let mut offer = LSPPayload::airplay();
        if reliable {
            offer.retransmission_timeout = 0;
            offer.max_retransmissions = 0;
        }
        offer.ack_timeout = 0;
        offer.max_ack = 0;
        let syn = Packet::new_syn(ModSeq(90), &offer);
        assert_eq!(syn.size(), 29);
        host.read(syn.into());
        host.reconcile(1);
        let seq = sent.lock().unwrap().pop().unwrap().header.seq;
        host.read(Packet::new_ack(ModSeq(90), seq, 0, None).into());
        host.csm().enqueue_tx(msg_payload(0x1d00, &[]));
        host.reconcile(2);
        let mut last = sent.lock().unwrap().pop().unwrap().header.seq;
        assert_eq!(last, seq + 1);
        // BMW 实测长度和次序，识别与证书内容用零填充。先驱动链路，再交付应用回复。
        for (n, id, len, replies) in [
            (91, 0x1d01, 916, &[0x1d02, 0xaa00][..]),
            (92, 0xaa01, 628, &[0xaa02][..]),
        ] {
            let payload = msg_payload(id, &vec![0; len - 16]);
            host.read(Packet::new_ack(ModSeq(n), last, 1, Some(payload)).into());
            host.reconcile(2);
            assert_eq!(host.status(), &LinkStatus::Writable);
            if reliable {
                assert_eq!(host.sleep(), None);
                assert!(sent.lock().unwrap().is_empty());
            } else {
                let ack = sent.lock().unwrap().pop().unwrap();
                assert_eq!(ack.size(), 9);
                assert_eq!(ack.header.ack, ModSeq(n));
            }
            for &reply in replies {
                host.csm().enqueue_tx(msg_payload(reply, &[]));
            }
            host.reconcile(3);
            let packets = std::mem::take(&mut *sent.lock().unwrap());
            assert_eq!(packets.len(), replies.len());
            for packet in packets {
                assert_eq!(packet.header.seq, last + 1);
                assert_eq!(packet.header.ack, ModSeq(n));
                last = packet.header.seq;
            }
        }
    }
}
