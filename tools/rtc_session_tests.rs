//! Scenarios over the production session pump and RTP receiver: synthetic H.264
//! packets go in through the receive FIFO, PLIs and access units come out.
use super::*;
use crate::peer_connection::{event::*, state::RTCPeerConnectionState::*};
use crate::streaming::video::{DecoderConfig, DirectVideoOutput, VideoDecodeWorker};
use crate::xhome::Profile;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

const PT: u8 = 102;
const RTX_PT: u8 = 103;
const FRAME: u32 = 1500; // 90 kHz / 60 fps

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

// ---- synthetic stream --------------------------------------------------------
#[derive(Clone, Debug)]
struct Rtp {
    pt: u8,
    seq: u16,
    ts: u32,
    marker: bool,
    payload: Vec<u8>,
}
impl Rtp {
    fn datagram(&self) -> Vec<u8> {
        let mut d = vec![0x80, self.pt | u8::from(self.marker) << 7];
        d.extend(self.seq.to_be_bytes());
        d.extend(self.ts.to_be_bytes());
        d.extend(VIDEO_SSRC.to_be_bytes());
        d.extend(&self.payload);
        d
    }
    fn packet(&self) -> rtp::Packet {
        rtp::Packet {
            header: rtp::Header {
                marker: self.marker,
                payload_type: self.pt,
                sequence_number: self.seq,
                timestamp: self.ts,
                ssrc: VIDEO_SSRC,
                extensions: Vec::new(),
            },
            payload: Bytes::copy_from_slice(&self.payload),
        }
    }
    fn rtx(&self, seq: u16) -> Rtp {
        let mut payload = self.seq.to_be_bytes().to_vec();
        payload.extend(&self.payload);
        Rtp { pt: RTX_PT, seq, payload, ..self.clone() }
    }
}

/// Builds frames with consecutive sequence numbers and timestamps.
struct Encoder {
    seq: u16,
    ts: u32,
}
impl Encoder {
    fn new() -> Self {
        Self { seq: 65_500, ts: 90_000 }
    }
    /// `slices` packets, one slice each. An IDR also starts with an SPS of the
    /// size given in macroblocks.
    fn frame(&mut self, idr: Option<(u8, u8)>, slices: usize) -> Vec<Rtp> {
        self.ts = self.ts.wrapping_add(FRAME);
        let mut nals: Vec<Vec<u8>> = Vec::new();
        if let Some((w, h)) = idr {
            nals.push(vec![0x67, w, h, 1]);
        }
        for i in 0..slices {
            let first = if i == 0 { 0x88 } else { 0x40 };
            let head = if idr.is_some() { 0x65 } else { 0x41 };
            nals.push(vec![head, first, i as u8, (self.ts / FRAME) as u8, 0xAA]);
        }
        let last = nals.len() - 1;
        nals.into_iter()
            .enumerate()
            .map(|(i, payload)| {
                let seq = self.seq;
                self.seq = self.seq.wrapping_add(1);
                Rtp { pt: PT, seq, ts: self.ts, marker: i == last, payload }
            })
            .collect()
    }
    fn p(&mut self) -> Vec<Rtp> {
        self.frame(None, 2)
    }
    fn idr(&mut self) -> Vec<Rtp> {
        self.frame(Some((80, 45)), 2)
    }
}

// ---- session -----------------------------------------------------------------
struct NoBackend;
impl session::RtcSessionBackend for NoBackend {
    fn handle_channel_open(&mut self, _: &mut Peer, _: u16) {}
    fn handle_channel_message(&mut self, _: &mut Peer, _: u16, _: &[u8]) {}
    fn send_gamepad_frame(&mut self, _: &mut Peer, _: input::GamepadFrame, _: bool) -> bool {
        true
    }
    fn send_pointer_event(&mut self, _: &mut Peer, _: input::PointerEvent) {}
    fn server_video_size(&self) -> Option<(u32, u32)> {
        None
    }
}

/// Closing a session writes its logs to the relative path `ux0:data/…`, so every
/// test session runs from a temporary folder.
fn leave_the_repo() {
    let folder = std::env::temp_dir().join(format!("gv-host-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    std::env::set_current_dir(&folder).unwrap();
}

struct Rig {
    s: session::RtcSession<NoBackend>,
    push: Box<dyn Fn(&[u8], Instant)>,
    enc: Encoder,
}
impl Rig {
    fn new(quality: Profile) -> Self {
        leave_the_repo();
        *session::LAST_IDR_AT.lock().unwrap() = None;
        session::KEYFRAME_URGENT.store(false, Relaxed);
        keyframe::HOLDOFF_AT_START.store(true, Relaxed);
        media::set_negotiated_rtx_map(HashMap::from([(RTX_PT, PT)]));
        let mut peer = Peer::default();
        peer.events.push_back(RTCPeerConnectionEvent::OnConnectionStateChangeEvent(Connected));
        peer.events.push_back(RTCPeerConnectionEvent::OnTrack(RTCTrackEvent::OnOpen(OpenTrack {
            track_id: VIDEO_TRACK.to_owned(),
            receiver_id: 1,
            ssrc: VIDEO_SSRC,
        })));
        let (transport, push) = transport::RtcTransport::for_test(Default::default());
        let config = session::RtcSessionConfig {
            quality,
            recording: Default::default(),
            stun_server: "",
            route_probe: "",
            audio_sample_rate: 48_000,
            audio_payload_type: 111,
            decoder: DecoderConfig,
        };
        let out = Arc::new(DirectVideoOutput::new(960, 544));
        let s = session::RtcSession::with_transport(peer, transport, NoBackend, config, out).unwrap();
        let mut rig = Self { s, push: Box::new(push), enc: Encoder::new() };
        rig.pump();
        rig
    }
    fn pump(&mut self) {
        block_on(self.s.pump()).unwrap();
    }
    fn send(&mut self, frame: &[Rtp]) {
        for p in frame {
            (self.push)(&p.datagram(), Instant::now());
        }
        self.pump();
    }
    fn p(&mut self) -> u32 {
        let f = self.enc.p();
        self.send(&f);
        f[0].ts
    }
    fn idr(&mut self) -> u32 {
        let f = self.enc.idr();
        self.send(&f);
        f[0].ts
    }
    fn idr_refused(&mut self) -> u32 {
        let f = self.enc.idr();
        self.s.video.decoder.refuse.lock().unwrap().push(f[0].ts);
        self.send(&f);
        f[0].ts
    }
    /// Pumps every ms without packets.
    fn quiet(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            std::thread::sleep(ms(1));
            self.pump();
        }
    }
    /// 60 fps of P frames.
    fn play(&mut self, time: Duration) {
        let until = Instant::now() + time;
        while Instant::now() < until {
            self.p();
            self.quiet(ms(15));
        }
    }
    fn plis(&self) -> usize {
        self.s.peer.plis.len()
    }
    fn submitted(&self) -> Vec<u32> {
        self.s.video.decoder.log.lock().unwrap().iter().map(|s| s.ts).collect()
    }
    fn open(&self) -> bool {
        self.s.video.rtp.recovery_open()
    }
}

fn safe() -> Profile {
    Profile { safe_recovery: true, ..Default::default() }
}

#[test]
fn refused_idr_holds_dependents_until_one_gets_in() {
    let mut r = Rig::new(safe());
    let (a, b) = (r.idr(), r.p());
    r.quiet(ms(300));
    let refused = r.idr_refused();
    assert!(r.open());
    for _ in 0..3 {
        r.p();
    }
    assert_eq!(r.submitted(), [a, b, refused], "no dependent P reaches the queue");
    assert_eq!(r.plis(), 0, "holdoff after the refused arrival");
    r.play(ms(290));
    assert_eq!(r.plis(), 1, "the held request survives the refused arrival");
    let good = r.idr();
    assert!(!r.open());
    let next = r.p();
    assert_eq!(r.submitted(), [a, b, refused, good, next]);
}

/// Baseline (experiment off): documents what stays as it was.
#[test]
fn off_keeps_the_previous_behaviour() {
    let mut r = Rig::new(Profile::default());
    r.idr();
    r.quiet(ms(300));
    r.idr_refused();
    let dependent = r.p();
    assert_eq!(r.submitted().last(), Some(&dependent), "concealed: an IDR had just arrived");
    r.quiet(ms(320));
    let before = r.plis();
    r.quiet(ms(2_500));
    assert_eq!(r.plis(), before, "nobody asks during silence");
    assert_eq!(metrics::METRICS.pli_retry.load(Relaxed), 0);
}

#[test]
fn a_held_request_is_not_lost_when_refused_idrs_keep_arriving() {
    let mut r = Rig::new(safe());
    r.idr();
    r.quiet(ms(300));
    r.idr_refused();
    r.quiet(ms(200));
    r.idr_refused(); // voids the held request; the same pump asks again
    assert_eq!(r.plis(), 0);
    r.quiet(ms(290));
    assert_eq!(r.plis(), 1);
}

#[test]
fn silence_asks_again_and_stops_once_repaired() {
    let mut r = Rig::new(safe());
    r.idr();
    r.quiet(ms(300));
    r.idr_refused();
    r.quiet(ms(2_600));
    let sent = r.s.peer.plis.clone();
    assert_eq!(sent.len(), 3, "held one, then two retries");
    assert!(sent.windows(2).all(|w| w[1] - w[0] >= ms(995)), "{sent:?}");
    r.idr();
    assert!(!r.open());
    r.quiet(ms(1_200));
    assert_eq!(r.plis(), sent.len(), "nothing more once repaired");
}

/// Retry policy and the production gate on a virtual clock.
#[test]
fn a_minute_of_silence_respects_the_gate_and_the_limit() {
    use crate::keyframe::{KeyframeGate, Verdict};
    use crate::recovery::idr_wait::{Answer, LIMIT, Retry};
    let t = Instant::now();
    for idr_age_at_start in [0, 150, 400] {
        let (mut gate, mut retry, mut sent) = (KeyframeGate::new(true), Retry::new(true), vec![]);
        for i in 0..60_000u64 {
            let now = t + ms(i);
            let retrying = retry.poll(now, true, true);
            let verdict = gate.poll(now, i == 0 || retrying, i == 0, Some(u128::from(i + idr_age_at_start)));
            let answer = match verdict {
                Verdict::Idle => Answer::Idle,
                Verdict::Held { .. } => Answer::Held,
                Verdict::Cooldown => Answer::Cooldown,
                Verdict::Send { .. } => Answer::Asked,
            };
            retry.observe(now, retrying, answer);
            if answer == Answer::Asked {
                assert!(i + idr_age_at_start >= 280, "holdoff");
                sent.push(i);
            }
        }
        assert_eq!(sent.len(), 1 + usize::from(LIMIT));
        assert!(sent.windows(2).all(|w| w[1] - w[0] >= 1_000));
        // Storm protection: with three PLIs in 4 s the next waits 2 s.
        for w in sent.windows(4) {
            let others = &w[..3];
            assert!(w[3] - others[0] >= 4_000 || w[3] - w[2] >= 2_000, "{sent:?}");
        }
    }
}

#[test]
fn incompatible_idr_is_not_a_repair() {
    let mut r = Rig::new(safe());
    r.idr();
    let big = r.enc.frame(Some((120, 68)), 2);
    r.send(&big);
    let n = r.submitted().len();
    r.p();
    assert!(r.open());
    assert_eq!(r.submitted().len(), n);
    let good = r.idr();
    assert_eq!(r.submitted().last(), Some(&good));
    assert!(!r.open());
}

#[test]
fn damaged_idr_holds_its_dependents() {
    let mut r = Rig::new(safe());
    let a = r.idr();
    let mut broken = r.enc.idr();
    broken.remove(2); // loses the last slice and the marker
    r.send(&broken);
    for _ in 0..4 {
        r.p();
        r.quiet(ms(60)); // past the repair window
    }
    assert!(r.open());
    assert_eq!(r.submitted(), [a]);
    let good = r.idr();
    r.quiet(ms(2));
    assert_eq!(r.submitted(), [a, good]);
}

#[test]
fn an_idr_lost_by_the_decoder_reopens_the_wait() {
    let mut r = Rig::new(safe());
    let a = r.idr();
    assert!(!r.open());
    *r.s.video.decoder.lost.lock().unwrap() = Some(a);
    r.pump();
    assert!(r.open());
    assert_eq!(r.s.video.decoder.resyncs.load(Relaxed), 1);
    let blocked = r.p();
    assert!(!r.submitted().contains(&blocked));
    let b = r.idr();
    // A late report about the older one changes nothing.
    *r.s.video.decoder.lost.lock().unwrap() = Some(a);
    r.pump();
    assert!(!r.open());
    assert_eq!(r.submitted(), [a, b]);
}

#[test]
fn disconnected_never_asks_and_a_new_session_starts_clean() {
    let mut r = Rig::new(safe());
    r.idr();
    r.quiet(ms(300));
    r.idr_refused();
    r.s.peer.events.push_back(RTCPeerConnectionEvent::OnConnectionStateChangeEvent(Disconnected));
    r.pump();
    r.quiet(ms(300)); // the request held by the gate is the old path
    let before = r.plis();
    r.quiet(ms(1_500));
    assert_eq!(r.plis(), before);
    let mut fresh = Rig::new(safe());
    fresh.idr();
    assert!(!fresh.open());
    fresh.quiet(ms(1_200));
    assert_eq!(fresh.plis(), 0);
}

#[test]
fn a_refused_pli_is_counted_apart_from_a_sent_one() {
    let mut r = Rig::new(safe());
    r.idr();
    r.quiet(ms(300));
    metrics::reset_session_metrics();
    r.s.peer.refuse_pli = true;
    r.idr_refused();
    r.quiet(ms(290));
    let m = &metrics::METRICS;
    assert_eq!((m.pli_queued.load(Relaxed), m.pli_failed.load(Relaxed), m.pli_sent.load(Relaxed)), (0, 1, 0));
    r.s.peer.refuse_pli = false;
    r.quiet(ms(1_100));
    assert_eq!((m.pli_queued.load(Relaxed), m.pli_sent.load(Relaxed), m.pli_retry.load(Relaxed)), (1, 1, 1));
}

#[test]
fn the_pass_timers_skip_input_only_returns() {
    let mut r = Rig::new(Profile { input_priority: true, ..Default::default() });
    let f: Vec<Rtp> = (0..40).flat_map(|_| r.enc.p()).collect();
    metrics::reset_session_metrics();
    for p in &f {
        (r.push)(&p.datagram(), Instant::now());
    }
    r.pump();
    let m = &metrics::METRICS;
    assert!(r.s.receive_cut);
    assert_eq!(m.media_pass_max_us.load(Relaxed), 0, "16 packets, then back to input");
    assert!(r.submitted().is_empty());
    while r.s.receive_cut {
        r.pump();
    }
    assert!(m.media_pass_max_us.load(Relaxed) > 0);
}

/// 60 ms of packets that each take 1 ms to decrypt. One is lost and its repair
/// reached the socket 8 ms after the marker, inside the 12 ms window, but sits
/// in the FIFO behind a burst. `slow` runs the same stream with both settings.
fn repaired_in_a_backlog(deadlines: bool) -> (usize, bool, Vec<u32>) {
    use crate::media_stage::assembler::REPAIR_WINDOW_POLICY;
    let parked = REPAIR_WINDOW_POLICY.swap(0, Relaxed); // the plain 12 ms window
    let mut r = Rig::new(Profile { input_priority: true, arrival_deadlines: deadlines, ..Default::default() });
    r.idr();
    r.s.peer.read_cost = ms(1);
    std::thread::sleep(ms(60));
    let t = Instant::now() - ms(50);
    let holed = r.enc.frame(None, 4);
    let want = holed[0].ts;
    for (i, p) in holed.iter().enumerate().filter(|(i, _)| *i != 1) {
        (r.push)(&p.datagram(), t + Duration::from_micros(i as u64 * 100));
    }
    // Duplicates of old packets: cost time, carry nothing.
    for i in 0..40 {
        (r.push)(&holed[0].datagram(), t + ms(1) + Duration::from_micros(i * 100));
    }
    (r.push)(&holed[1].rtx(9).datagram(), t + ms(8));
    let mut pumps = 0;
    while pumps == 0 || r.s.receive_cut {
        r.pump();
        pumps += 1;
    }
    r.quiet(ms(30));
    REPAIR_WINDOW_POLICY.store(parked, Relaxed);
    (pumps, r.submitted().contains(&want), r.submitted())
}

#[test]
fn a_repair_waiting_in_the_fifo_beats_its_deadline() {
    let (pumps, repaired, _) = repaired_in_a_backlog(true);
    assert!(pumps > 10, "the burst outlasts the 16.667 ms cut: {pumps}");
    assert!(repaired);
    let (_, repaired, _) = repaired_in_a_backlog(false);
    assert!(!repaired, "without the experiment the deadline fires first");
}

#[test]
fn webrtc_timers_lag_at_most_250_ms_and_catch_up() {
    let mut r = Rig::new(Profile { input_priority: true, arrival_deadlines: true, ..Default::default() });
    r.s.peer.read_cost = ms(2);
    let now = Instant::now();
    r.s.peer.deadline = Some(now - ms(300));
    r.s.transport.seen = now - ms(900); // nothing read for a while
    for _ in 0..30 {
        (r.push)(&[0u8; 20], now - ms(900));
    }
    r.pump();
    while r.s.peer.timeouts.is_empty() {
        r.pump();
    }
    let fired = r.s.peer.timeouts[0];
    assert!(Instant::now() - fired >= ms(240), "media pass inside the burst uses the bounded clock");
    while r.s.receive_cut {
        r.pump();
    }
    let deadline = Instant::now();
    r.s.peer.deadline = Some(deadline);
    r.pump();
    assert!(*r.s.peer.timeouts.last().unwrap() >= deadline, "drained: the real time again");
}

// ---- assembly does not depend on where the receive pass was cut ---------------
struct Rng(u64);
impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

/// (arrival µs, packet), sorted. Losses, reordering, repairs that come in time
/// or late, and stalls that release everything at once.
fn schedule(seed: u64) -> Vec<(u64, Rtp)> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut enc = Encoder::new();
    let mut out = Vec::new();
    let mut rtx_seq = 0u16;
    let mut stall_until = 0;
    for i in 0..24u64 {
        let t = 10_000 + i * 16_667;
        if rng.below(8) == 0 {
            stall_until = t + 17_000 + rng.below(60_000);
        }
        let idr = (i == 0 || rng.below(12) == 0).then_some((80, 45));
        let slices = 1 + rng.below(7) as usize;
        for (k, p) in enc.frame(idr, slices).into_iter().enumerate() {
            let mut at = t + k as u64 * (100 + rng.below(2_500));
            match rng.below(12) {
                0 => {
                    if rng.below(4) != 0 {
                        out.push((at + 3_000 + rng.below(60_000), p.rtx(rtx_seq)));
                        rtx_seq += 1;
                    }
                    continue;
                }
                1 => at += rng.below(9_000),
                _ => {}
            }
            out.push((at.max(stall_until), p));
        }
    }
    out.sort_by_key(|(at, _)| *at);
    out
}

/// Feeds a schedule that lies in the past. `cut(i)`: end the pass after packet i.
fn assemble(
    schedule: &[(u64, Rtp)],
    base: u64,
    mut cut: impl FnMut(usize) -> bool,
    ticks: bool,
) -> (Vec<(u32, Vec<u8>, bool)>, u64) {
    let worker = VideoDecodeWorker::default();
    let mut rtp = receiver::VideoRtp::new();
    rtp.configure(false, true);
    let mut kf = false;
    let mut dropped = 0;
    let mut tick = base;
    let mut drained = receiver::VideoSampleStats::default();
    for (i, (at, p)) in schedule.iter().enumerate() {
        if ticks {
            // An idle pump every 500 µs, as if processing took no time.
            while tick < base + at {
                rtp.flush_expired(&worker, &mut kf, &mut drained, tick);
                tick += 500;
            }
        }
        rtp.socket_stamp = Some(base + at);
        dropped += rtp.receive(&worker, p.packet(), &mut kf).dropped;
        if cut(i) {
            rtp.flush_expired(&worker, &mut kf, &mut drained, base + at);
        }
    }
    let end = base + schedule.last().unwrap().0 + 400_000;
    rtp.flush_expired(&worker, &mut kf, &mut drained, end);
    dropped += drained.dropped;
    let log = std::mem::take(&mut *worker.log.lock().unwrap());
    (log.into_iter().map(|s| (s.ts, s.data, s.idr)).collect(), dropped.into())
}

#[test]
fn assembly_is_invariant_to_receive_cuts() {
    std::sync::LazyLock::force(&receiver::RX_CLOCK);
    media::set_negotiated_rtx_map(HashMap::from([(RTX_PT, PT)]));
    std::thread::sleep(ms(1_000)); // the schedules must end in the past
    let budget = &crate::media_stage::assembler::ADAPTIVE_BUDGET_US;
    let kept = budget.load(Relaxed);
    let (mut damaged, mut complete, mut differs_by_seed) = (0, 0, 0);
    for seed in 1..=400 {
        let plan = schedule(seed);
        let mut rng = Rng(seed);
        let run = |cut: &mut dyn FnMut(usize) -> bool, ticks| {
            budget.store(kept, Relaxed);
            assemble(&plan, 1_000, cut, ticks)
        };
        let ideal = run(&mut |_| true, true);
        assert_eq!(run(&mut |_| false, false), ideal, "seed {seed}: one pass");
        assert_eq!(run(&mut |i| i % 16 == 15, false), ideal, "seed {seed}: every 16");
        assert_eq!(run(&mut |_| rng.below(5) == 0, false), ideal, "seed {seed}: random");
        damaged += ideal.1;
        complete += ideal.0.len();
        differs_by_seed += u64::from(ideal.1 > 0);
    }
    budget.store(kept, Relaxed);
    assert!(damaged > 400 && complete > 4_000 && differs_by_seed > 200, "{damaged} {complete}");
}

#[test]
fn a_packet_without_a_stamp_expires_nothing() {
    std::sync::LazyLock::force(&receiver::RX_CLOCK);
    std::thread::sleep(ms(300));
    let worker = VideoDecodeWorker::default();
    let mut rtp = receiver::VideoRtp::new();
    rtp.configure(false, true);
    let (mut kf, mut enc) = (false, Encoder::new());
    let mut feed = |rtp: &mut receiver::VideoRtp, p: &Rtp, at: Option<u64>| {
        rtp.socket_stamp = at;
        rtp.receive(&worker, p.packet(), &mut kf).dropped
    };
    for p in enc.idr() {
        feed(&mut rtp, &p, Some(1_000));
    }
    let holed = enc.frame(None, 3);
    feed(&mut rtp, &holed[0], Some(10_000));
    feed(&mut rtp, &holed[2], Some(10_100));
    // ~290 ms later on the wall clock, stamp unknown.
    assert_eq!(feed(&mut rtp, &holed[1], None), 0);
    assert_eq!(worker.log.lock().unwrap().len(), 2, "completed, not expired");
}

#[test]
fn a_backlog_before_the_first_packet_keeps_its_spacing() {
    // Both clocks share one epoch: packets that waited while the session was
    // being set up are not all "at zero".
    std::sync::LazyLock::force(&receiver::RX_CLOCK);
    std::thread::sleep(ms(200));
    assert_eq!(receiver::shadow_us(123_456), 123_456);
}

#[test]
fn the_access_unit_is_moved_not_copied() {
    // The assembler's own buffer is the one the decode queue receives: its
    // capacity (grown while assembling) would be trimmed by a copy.
    let mut r = Rig::new(Profile::default());
    let f = r.enc.frame(Some((80, 45)), 5);
    r.send(&f);
    let log = r.s.video.decoder.log.lock().unwrap();
    let data = &log[0].data;
    let mut want = Vec::new();
    for p in &f {
        want.extend([0, 0, 0, 1]);
        want.extend(&p.payload);
    }
    assert_eq!(data, &want);
    assert!(data.capacity() > data.len());
}

// ---- controls through the worker loop -------------------------------------------
/// Records what would reach the data channel. Every turn of the loop costs 20 ms.
struct Pad(Arc<std::sync::Mutex<Vec<input::GamepadFrame>>>);
impl session::RtcSessionBackend for Pad {
    fn handle_channel_open(&mut self, _: &mut Peer, _: u16) {}
    fn handle_channel_message(&mut self, _: &mut Peer, _: u16, _: &[u8]) {}
    fn send_gamepad_frame(&mut self, _: &mut Peer, frame: input::GamepadFrame, _: bool) -> bool {
        self.0.lock().unwrap().push(frame);
        true
    }
    fn send_pointer_event(&mut self, _: &mut Peer, _: input::PointerEvent) {}
    fn server_video_size(&self) -> Option<(u32, u32)> {
        std::thread::sleep(ms(20));
        None
    }
}

fn play_pad(edges: bool, play: impl FnOnce(&worker::RtcWorker) + Send + 'static) -> Vec<input::GamepadFrame> {
    leave_the_repo();
    let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (transport, _push) = transport::RtcTransport::for_test(Default::default());
    let config = session::RtcSessionConfig {
        quality: Profile { input_edges: edges, ..Default::default() },
        recording: Default::default(),
        stun_server: "",
        route_probe: "",
        audio_sample_rate: 48_000,
        audio_payload_type: 111,
        decoder: DecoderConfig,
    };
    let out = Arc::new(DirectVideoOutput::new(960, 544));
    let s = session::RtcSession::with_transport(Peer::default(), transport, Pad(sent.clone()), config, out).unwrap();
    worker::run_for_test(s, edges, play).unwrap();
    std::mem::take(&mut *sent.lock().unwrap())
}

fn pad(a: f32, stick: f32) -> input::GamepadFrame {
    input::GamepadFrame { a, left_thumb_x_axis: stick, ..Default::default() }
}

/// Five 4 ms taps while the loop takes 20 ms a turn.
fn tap(w: &worker::RtcWorker) {
    w.send_gamepad_frame(pad(0., 0.));
    std::thread::sleep(ms(30));
    for i in 0..5 {
        let stick = i as f32 / 10.;
        w.send_gamepad_frame(pad(1., stick));
        std::thread::sleep(ms(4));
        w.send_gamepad_frame(pad(0., stick + 0.05));
        std::thread::sleep(ms(66));
    }
    std::thread::sleep(ms(80));
}

fn presses(sent: &[input::GamepadFrame]) -> usize {
    sent.windows(2).filter(|w| w[0].a == 0. && w[1].a == 1.).count()
}

#[test]
fn short_presses_survive_a_slow_loop_only_with_the_experiment() {
    let with = play_pad(true, tap);
    assert_eq!(presses(&with), 5);
    let last = with.last().unwrap();
    assert_eq!((last.a, (last.left_thumb_x_axis * 100.).round()), (0., 45.), "released, newest stick");
    let without = play_pad(false, tap);
    assert!(presses(&without) < 5, "{}", presses(&without));
    assert_eq!(without.last().unwrap().a, 0.);
}

#[test]
fn a_guide_pulse_and_held_buttons_end_released() {
    for edges in [false, true] {
        let sent = play_pad(edges, |w| {
            w.send_gamepad_frame(pad(1., 0.));
            std::thread::sleep(ms(50));
            w.send_gamepad_pulse(input::GamepadFrame { nexus: 1., ..Default::default() });
            for i in 0..40 {
                w.send_gamepad_frame(pad(if i < 5 { 1. } else { 0. }, 0.));
                std::thread::sleep(ms(10));
            }
        });
        assert!(sent.iter().any(|f| f.nexus == 1.));
        let last = sent.last().unwrap();
        assert_eq!((last.nexus, last.a), (0., 0.), "edges {edges}");
    }
}
