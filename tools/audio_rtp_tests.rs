//! AudioRtp with the reorder buffer of rtc_host_stubs.rs, inside rtc_host_test:
//! what counts as a lost audio packet, and what must not.
use super::*;
use crate::pipeline::recovery::lab51::{TEST_LOCK, force, take};

const FIRST: (u16, u32) = (65_530, u32::MAX - 4_800); // both wrap within a few packets
const FULLBAND_20MS: u8 = 31 << 3;

struct Rig {
    rtp: AudioRtp,
    out: Vec<Bytes>,
    _lock: std::sync::MutexGuard<'static, ()>,
}
impl Drop for Rig {
    fn drop(&mut self) {
        force(false, false, false);
    }
}
impl Rig {
    fn new(plc: bool) -> Self {
        let _lock = TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        force(true, plc, false);
        Self { rtp: AudioRtp::new(48_000, 111), out: vec![], _lock }
    }
    fn raw(&mut self, seq: u16, ts: u32, payload: &[u8]) {
        let mut packet = Packet::default();
        packet.header.payload_type = 111;
        packet.header.sequence_number = seq;
        packet.header.timestamp = ts;
        packet.payload = Bytes::copy_from_slice(payload);
        self.rtp.receive(packet, &mut self.out);
    }
    /// Packet `i` of a steady stream, recognizable by its second byte.
    fn send(&mut self, i: u16) {
        self.raw(FIRST.0.wrapping_add(i), FIRST.1.wrapping_add(u32::from(i) * 960), &[FULLBAND_20MS, i as u8, 7]);
    }
    fn stream(&mut self, packets: impl IntoIterator<Item = u16>) {
        packets.into_iter().for_each(|i| self.send(i));
    }
    /// The packets handed over; -1 is a block to conceal.
    fn order(&self) -> Vec<i32> {
        self.out.iter().map(|p| p.get(1).map_or(-1, |&i| i32::from(i))).collect()
    }
    /// lost, late, ambiguous, lost ms.
    fn counts(&self) -> [i64; 4] {
        let columns = take().columns();
        ["audio_lost", "audio_late", "audio_ambiguous", "audio_lost_ms"]
            .map(|name| columns.iter().find(|c| c.0 == name).unwrap().1)
    }
}

#[test]
fn a_confirmed_loss_is_marked_in_its_place() {
    for (gap, marks) in [(1, 1), (2, 2), (3, 3), (5, 3), (10, 3), (11, 0)] {
        let mut r = Rig::new(true);
        r.stream((0..33).filter(|i| !(10..10 + gap).contains(i)));
        let mut expected: Vec<i32> = (0..10).collect();
        expected.extend(vec![-1; marks]);
        expected.extend(10 + i32::from(gap)..32);
        assert_eq!(r.order(), expected, "{gap} lost");
        assert_eq!(r.counts(), [gap.into(), 0, 0, i64::from(gap) * 20]);
    }
}

#[test]
fn observing_counts_without_marking_and_off_does_nothing() {
    let mut r = Rig::new(false);
    r.stream((0..30).filter(|i| *i != 10));
    assert!(!r.order().contains(&-1));
    assert_eq!(r.counts(), [1, 0, 0, 20]);
    let seen = r.order();
    drop(r);
    let mut off = Rig::new(false);
    force(false, true, false);
    force(false, false, false);
    off.stream((0..30).filter(|i| *i != 10));
    assert_eq!(off.order(), seen);
    assert!(off.rtp.losses.newest.is_none());
    assert_eq!(off.counts(), [0; 4]);
}

#[test]
fn disorder_and_duplicates_are_not_losses() {
    let mut r = Rig::new(true);
    r.stream([0, 1, 2, 4, 3, 3, 5, 8, 7, 6, 6, 9, 2, 10, 11, 10, 12, 12, 13]);
    assert_eq!(r.order(), (0..13).collect::<Vec<_>>());
    assert_eq!(r.counts(), [0; 4]);
}

#[test]
fn what_comes_after_its_place_is_gone_is_late_once_and_never_played() {
    let mut r = Rig::new(true);
    r.stream((0..20).filter(|i| *i != 5));
    r.stream([5, 5, 5]);
    r.stream(20..30);
    let order = r.order();
    assert_eq!(order.iter().filter(|i| **i == -1).count(), 1);
    assert!(!order.contains(&5));
    assert_eq!(r.counts(), [1, 1, 0, 20]);
}

#[test]
fn silence_is_not_filled() {
    // DTX: the sequence goes on, the timestamp jumps.
    let mut r = Rig::new(true);
    let ts = |i: u32| FIRST.1.wrapping_add(i * 960);
    for i in 0..10 {
        r.raw(i, ts(i.into()), &[FULLBAND_20MS, i as u8, 7]);
    }
    for i in 10..20 {
        r.raw(i, ts(u32::from(i) + 20), &[FULLBAND_20MS, i as u8, 7]);
    }
    assert_eq!(r.order(), (0..19).collect::<Vec<_>>());
    assert_eq!(r.counts(), [0; 4]);
    drop(r);
    // A packet lost next to a one-byte DTX frame: counted, nothing to continue.
    let mut r = Rig::new(true);
    for i in (0..20).filter(|i| *i != 10) {
        let body: &[u8] = if i == 9 { &[FULLBAND_20MS] } else { &[FULLBAND_20MS, i as u8, 7] };
        r.raw(i, ts(i.into()), body);
    }
    assert!(r.out.iter().all(|p| !p.is_empty()));
    assert_eq!(r.counts(), [1, 0, 0, 20]);
}

#[test]
fn a_gap_that_does_not_add_up_is_ambiguous() {
    let ts = |i: u16| FIRST.1.wrapping_add(u32::from(i) * 960);
    let ten_ms = 30 << 3;
    // (timestamps after the loss are off by, header of the packets after it)
    for (shift, toc) in [(960, FULLBAND_20MS), (480, FULLBAND_20MS), (0, ten_ms), (500_000, FULLBAND_20MS)] {
        let mut r = Rig::new(true);
        for i in (0..30).filter(|i| *i != 10) {
            let after = i > 10;
            let toc = if after { toc } else { FULLBAND_20MS };
            r.raw(i, ts(i).wrapping_add(if after { shift } else { 0 }), &[toc, i as u8, 7]);
        }
        assert!(r.out.iter().all(|p| !p.is_empty()), "{shift} {toc}");
        assert_eq!(r.counts()[..3], [0, 0, 1], "{shift} {toc}");
    }
}

#[test]
fn an_empty_packet_from_the_network_is_neither_sound_nor_a_marker() {
    for plc in [false, true] {
        let mut r = Rig::new(plc);
        for i in 0..30u16 {
            let body: &[u8] = if i % 10 == 5 { &[] } else { &[FULLBAND_20MS, i as u8, 7] };
            r.raw(i, u32::from(i) * 960, body);
        }
        assert_eq!(r.order(), (0..29).filter(|i| i % 10 != 5).collect::<Vec<_>>());
        assert_eq!(r.counts(), [0; 4]);
    }
}

#[test]
fn another_source_or_a_restart_starts_again() {
    let mut r = Rig::new(true);
    r.stream(0..20);
    let mut packet = Packet::default();
    (packet.header.payload_type, packet.header.ssrc) = (111, 9);
    for i in 0..20u16 {
        let mut p = packet.clone();
        p.header.sequence_number = FIRST.0.wrapping_add(22 + i);
        p.header.timestamp = FIRST.1.wrapping_add((22 + u32::from(i)) * 960);
        p.payload = Bytes::copy_from_slice(&[FULLBAND_20MS, 22 + i as u8, 7]);
        r.rtp.receive(p, &mut r.out);
    }
    assert!(!r.order().contains(&-1));
    assert_eq!(r.counts()[0], 0);
}

#[test]
fn markers_do_not_take_the_place_of_sound() {
    let play = |plc| {
        let mut r = Rig::new(plc);
        // Nobody collects the packets: the limit of 32 is for sound alone.
        r.stream((0..80).filter(|i| i % 8 != 5));
        r.order().into_iter().filter(|i| *i >= 0).collect::<Vec<_>>()
    };
    let (control, variant) = (play(false), play(true));
    assert_eq!(control.len(), MAX_PENDING_AUDIO_PACKETS);
    assert_eq!(control, variant);
}

#[test]
fn durations_come_from_the_opus_header() {
    for (packet, units) in [
        (&[][..], None),
        (&[0][..], Some(480)),
        (&[3 << 3][..], Some(2_880)),
        (&[13 << 3][..], Some(960)),
        (&[16 << 3][..], Some(120)),
        (&[FULLBAND_20MS][..], Some(960)),
        (&[FULLBAND_20MS | 1][..], Some(1_920)),
        (&[FULLBAND_20MS | 3, 6][..], Some(5_760)),
        (&[FULLBAND_20MS | 3, 7][..], None),
        (&[FULLBAND_20MS | 3, 0][..], None),
        (&[FULLBAND_20MS | 3][..], None),
    ] {
        assert_eq!(opus_units(packet), units, "{packet:?}");
    }
}

/// Seeded loss, disorder and duplicates: every loss is found, none is invented,
/// and the sound handed over is the same with and without concealment.
#[test]
fn random_networks_are_read_exactly() {
    for seed in 1..=60u32 {
        let mut random = seed;
        let mut below = |n: u32| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 8) % n
        };
        let loss = [0, 10, 30, 50][seed as usize % 4];
        let (mut sent, mut lost) = (vec![], 0);
        for i in 0..1_500u32 {
            if (20..1_450).contains(&i) && below(1_000) < loss {
                lost += 1;
                continue;
            }
            sent.push((i * 20 + below(50), i as u16));
            if below(50) == 0 {
                sent.push((i * 20 + 40, i as u16));
            }
        }
        sent.sort();
        let play = |plc| {
            let mut r = Rig::new(plc);
            let mut all = vec![];
            for (_, i) in &sent {
                r.send(*i);
                all.append(&mut r.out);
            }
            (all, r.counts())
        };
        let ((control, counts), (variant, with_plc)) = (play(false), play(true));
        assert_eq!(counts, [lost, 0, 0, lost * 20], "seed {seed}");
        assert_eq!(counts, with_plc);
        assert!(control.iter().eq(variant.iter().filter(|p| !p.is_empty())));
        assert_eq!(loss == 0, control == variant);
    }
}

// ---- through the session and the worker loop -----------------------------------
struct Quiet;
impl crate::session::RtcSessionBackend for Quiet {
    fn handle_channel_open(&mut self, _: &mut crate::Peer, _: u16) {}
    fn handle_channel_message(&mut self, _: &mut crate::Peer, _: u16, _: &[u8]) {}
    fn send_gamepad_frame(&mut self, _: &mut crate::Peer, _: crate::input::GamepadFrame, _: bool) -> bool {
        true
    }
    fn send_pointer_event(&mut self, _: &mut crate::Peer, _: crate::input::PointerEvent) {}
    fn server_video_size(&self) -> Option<(u32, u32)> {
        None
    }
}

/// 60 packets, number 20 missing, one at a time through the real loop. The app
/// collects them as they come, or never.
fn through_the_worker(collect: bool) -> (Vec<Bytes>, i64, i64) {
    use crate::peer_connection::event::*;
    let folder = std::env::temp_dir().join(format!("gv-host-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::env::set_current_dir(&folder).unwrap();
    let _lock = TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut peer = crate::Peer::default();
    peer.events.push_back(RTCPeerConnectionEvent::OnTrack(RTCTrackEvent::OnOpen(OpenTrack {
        track_id: crate::AUDIO_TRACK.to_owned(),
        receiver_id: crate::AUDIO_RECEIVER,
        ssrc: 7,
    })));
    let (transport, push) = crate::transport::RtcTransport::for_test(Default::default(), Default::default());
    let config = crate::session::RtcSessionConfig {
        quality: Default::default(),
        recording: Default::default(),
        stun_server: "",
        route_probe: "",
        audio_sample_rate: 48_000,
        audio_payload_type: crate::AUDIO_PT,
        decoder: crate::streaming::video::DecoderConfig,
        startup: Default::default(),
    };
    let screen = std::sync::Arc::new(crate::streaming::video::DirectVideoOutput::new(960, 544));
    let s = crate::session::RtcSession::with_transport(peer, transport, Quiet, config, screen).unwrap();
    force(true, true, false); // the session has just read the markers: none here
    let got = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let out = got.clone();
    crate::worker::run_for_test(s, false, move |worker| {
        let take = || worker.audio_rx.try_iter().flatten().collect::<Vec<_>>();
        for i in (0..60u16).filter(|i| *i != 20) {
            let mut d = vec![0x80, crate::AUDIO_PT];
            d.extend(i.to_be_bytes());
            d.extend((u32::from(i) * 960).to_be_bytes());
            d.extend([0, 0, 0, 7, FULLBAND_20MS, i as u8, 7]);
            push(&d, Instant::now());
            std::thread::sleep(Duration::from_millis(3));
            if collect {
                out.lock().unwrap().extend(take());
            }
        }
        std::thread::sleep(Duration::from_millis(50));
        out.lock().unwrap().extend(take());
    })
    .unwrap();
    let columns = take().columns();
    let count = |name: &str| columns.iter().find(|c| c.0 == name).unwrap().1;
    let (lost, dropped) = (count("audio_lost"), count("audio_local_drop"));
    force(false, false, false);
    (std::mem::take(&mut *got.lock().unwrap()), lost, dropped)
}

#[test]
fn the_worker_tells_network_losses_from_its_own() {
    let (got, lost, dropped) = through_the_worker(true);
    let sound = got.iter().filter(|p| !p.is_empty()).count();
    assert_eq!((got.len() - sound, lost, dropped), (1, 1, 0));
    assert_eq!(sound, 58, "all but the lost one and the last, still waiting for the next");
    let (got, lost, dropped) = through_the_worker(false);
    let sound = got.iter().filter(|p| !p.is_empty()).count() as i64;
    assert_eq!(lost, 1, "a full channel is not the network");
    assert!(dropped > 0);
    assert_eq!(sound + dropped, 58, "every packet is either handed over or counted");
}
