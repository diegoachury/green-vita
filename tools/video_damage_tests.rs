//! greenvita-51 video: passive gap and damage diagnosis, and the opt-in wait
//! before the request of a damage episode. Synthetic packets only.
//! The measurements are not part of the suite. The cost needs an idle computer:
//!   rtc-host --ignored --nocapture --test-threads=1 video51_cost
//!   rtc-host --ignored --nocapture --test-threads=1 video51_excess_01ms
use super::*;
use crate::recovery::lab51;
use std::sync::{MutexGuard, PoisonError};

/// Holds the global switches for one test and turns them off afterwards.
struct Lab(#[allow(dead_code)] MutexGuard<'static, ()>);
impl Lab {
    fn new(observe: bool, pli: bool) -> Self {
        let lock = lab51::TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        lab51::force(observe, false, pli);
        Self(lock)
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        lab51::force(false, false, false);
    }
}

const NAMES: [&str; 6] =
    ["video_gap_ambiguous", "damage_episodes", "damage_bursts", "damage_run_max", "pli_deferred", "pli_delay_max_us"];
/// Takes the window: gaps, episodes, bursts, longest run, deferred, longest wait.
fn counts() -> [i64; 6] {
    let window = lab51::take();
    let columns = window.columns();
    NAMES.map(|name| columns.iter().find(|(n, _)| *n == name).unwrap().1)
}

/// Stamps ahead of the process clock are ignored: synthetic times that start at
/// zero need a process at least this old.
fn past(time: Duration) {
    std::thread::sleep(time.saturating_sub(receiver::RX_CLOCK.elapsed()));
}

// ---- passive diagnosis, straight into the receiver -----------------------------
struct Feed {
    rtp: receiver::VideoRtp,
    worker: VideoDecodeWorker,
    enc: Encoder,
    /// Socket time, µs.
    at: u64,
    kf: bool,
}
impl Feed {
    /// With an IDR already in the queue.
    fn new() -> Self {
        let mut f = Self::cold();
        let idr = f.enc.idr();
        f.send(&idr);
        f
    }
    fn cold() -> Self {
        past(ms(2_000));
        media::set_negotiated_rtx_map(HashMap::from([(RTX_PT, PT)]));
        let mut rtp = receiver::VideoRtp::new();
        rtp.configure(false, true);
        Self { rtp, worker: Default::default(), enc: Encoder::new(), at: 1_000, kf: false }
    }
    fn send(&mut self, packets: &[Rtp]) {
        for p in packets {
            self.at += 100;
            self.rtp.socket_stamp = Some(self.at);
            self.rtp.receive(&self.worker, p.packet(), &mut self.kf);
        }
    }
    fn wait(&mut self, time: u64) {
        self.at += time;
        let mut stats = Default::default();
        self.rtp.flush_expired(&self.worker, &mut self.kf, &mut stats, self.at);
    }
    /// A whole frame, then the rest of its 16.7 ms.
    fn p(&mut self) {
        let f = self.enc.p();
        self.send(&f);
        self.wait(16_000);
    }
    fn damaged(&mut self) {
        let mut f = self.enc.frame(None, 3);
        f.remove(1);
        self.send(&f);
        self.wait(16_000);
    }
    /// Sequence numbers that carry nothing, as the sender pads.
    fn padding(&mut self, n: usize) -> Vec<Rtp> {
        (0..n)
            .map(|_| {
                let seq = self.enc.seq;
                self.enc.seq = seq.wrapping_add(1);
                Rtp { pt: PT, seq, ts: self.enc.ts, marker: false, payload: vec![] }
            })
            .collect()
    }
    /// Everything has settled, without new packets.
    fn counts(&mut self) -> [i64; 6] {
        self.wait(400_000);
        counts()
    }
}

#[test]
fn video51_a_jump_is_ambiguous_only_when_nothing_explains_it() {
    let _lab = Lab::new(true, false);
    // (name, jumps expected, what happens between two frames)
    type Case = (&'static str, i64, fn(&mut Feed));
    let cases: [Case; 14] = [
        ("nothing", 0, |_| {}),
        ("a whole frame lost", 1, |f| drop(f.enc.p())),
        ("three frames lost in a row are one jump", 1, |f| (0..3).for_each(|_| drop(f.enc.p()))),
        ("padding received", 0, |f| {
            let pad = f.padding(5);
            f.send(&pad);
        }),
        ("padding lost: same picture as a lost frame", 1, |f| drop(f.padding(2))),
        ("padding received in part", 1, |f| {
            let pad = f.padding(3);
            f.send(&[pad[0].clone(), pad[2].clone()]);
        }),
        ("padding received twice and out of order", 0, |f| {
            let pad = f.padding(3);
            f.send(&[pad[2].clone(), pad[0].clone(), pad[0].clone(), pad[1].clone()]);
        }),
        ("padding late, after the next frame", 0, |f| {
            let pad = f.padding(2);
            f.p();
            f.send(&pad);
        }),
        ("padding repaired by RTX", 0, |f| {
            let pad = f.padding(1);
            f.p();
            f.send(&[pad[0].rtx(1)]);
        }),
        ("a frame repaired by RTX, then again", 0, |f| {
            let lost = f.enc.p();
            f.send(&[lost[0].rtx(1), lost[1].rtx(2), lost[1].rtx(3)]);
        }),
        ("a frame that comes after the next one", 0, |f| {
            let late = f.enc.p();
            f.p();
            f.send(&late);
        }),
        ("a repair after 300 ms no longer counts", 1, |f| {
            let lost = f.enc.p();
            f.p();
            f.wait(300_000);
            f.send(&[lost[0].rtx(1), lost[1].rtx(2)]);
        }),
        ("the console skips a frame before numbering it", 0, |f| f.enc.ts = f.enc.ts.wrapping_add(FRAME)),
        ("the numbering restarts", 0, |f| f.enc.seq = f.enc.seq.wrapping_add(20_000)),
    ];
    // Around every kind of boundary, the wrap of sequence and time included.
    for (seq, ts) in [(100, 90_000), (65_530, u32::MAX - 2 * FRAME), (65_534, u32::MAX - 10), (32_766, (1 << 31) - 10)] {
        for (name, expected, event) in &cases {
            lab51::force(true, false, false);
            let mut f = Feed::cold();
            (f.enc.seq, f.enc.ts) = (seq, ts);
            let idr = f.enc.idr();
            f.send(&idr);
            f.p();
            event(&mut f);
            for _ in 0..3 {
                f.p();
            }
            assert_eq!(f.counts()[..2], [*expected, 0], "{name}, from {seq}");
        }
    }
}

#[test]
fn video51_known_damage_is_not_also_a_jump() {
    let _lab = Lab::new(true, false);
    let mut f = Feed::new();
    let mut tail = f.enc.frame(None, 3);
    tail.truncate(1);
    f.send(&tail); // loses its last packets
    f.p();
    f.p();
    f.damaged(); // a hole inside
    f.p();
    assert_eq!(f.counts(), [0, 2, 0, 1, 0, 0]);
}

#[test]
fn video51_damage_is_grouped_in_runs_of_consecutive_units() {
    let _lab = Lab::new(true, false);
    let mut f = Feed::new();
    for run in [1, 2, 1, 3, 5] {
        for _ in 0..run {
            f.damaged();
        }
        f.p();
        f.p();
    }
    // Two of them are single. An open run counts without waiting for its end.
    f.damaged();
    f.damaged();
    assert_eq!(f.counts(), [0, 6, 4, 5, 0, 0]);
    // Repaired in time: not damage.
    let holed = f.enc.frame(None, 3);
    f.send(&[holed[0].clone(), holed[2].clone()]);
    f.wait(2_000);
    f.send(&[holed[1].rtx(7)]);
    f.p();
    assert_eq!(f.counts(), [0; 6]);
}

/// Copies that come after their unit left the assembler.
#[test]
fn video51_late_copies_never_count_a_unit_twice() {
    let _lab = Lab::new(true, false);
    let mut f = Feed::new();
    let good = f.enc.frame(None, 3);
    f.send(&good);
    f.send(&good[..2]); // part of it again, at once
    f.p();
    f.send(&good[1..]); // and after the next one
    f.send(&[good[0].rtx(1), good[2].rtx(2)]);
    f.wait(60_000);
    assert_eq!(f.counts(), [0; 6], "good stays good");
    let mut holed = f.enc.frame(None, 3);
    let missing = holed.remove(1);
    f.send(&holed);
    f.wait(15_000); // parked for a repair
    f.wait(60_000); // and given up
    f.send(&[missing.rtx(3)]);
    f.send(&holed);
    f.p();
    f.send(&holed[..1]);
    f.wait(60_000);
    assert_eq!(f.counts(), [0, 1, 0, 1, 0, 0], "bad is bad once");
    // It did reach the queue in the end, whole: the late copy opened it again.
    let late = f.worker.log.lock().unwrap().iter().filter(|s| s.ts == holed[0].ts).count();
    assert_eq!(late, 1);
    // Copies of both after everything was judged.
    f.p();
    f.wait(300_000);
    f.send(&good[..1]);
    f.send(&holed);
    f.wait(60_000);
    f.p();
    assert_eq!(f.counts(), [0; 6]);
}

#[test]
fn video51_the_start_of_a_session_is_not_an_episode() {
    let _lab = Lab::new(true, false);
    let mut f = Feed::cold();
    f.damaged();
    f.damaged();
    let mut idr = f.enc.idr();
    idr.remove(1);
    f.send(&idr);
    f.wait(60_000);
    assert_eq!(f.counts(), [0; 6]);
}

/// One run over a schedule with losses, reordering, RTX and stalls: what reached
/// the decode queue, and after each packet whether an IDR was asked for.
struct Trail {
    units: Vec<(u32, Vec<u8>, bool)>,
    asks: Vec<bool>,
    drops: Vec<u32>,
    /// Taken once, at the end: taking them starts the repair-time estimate, which
    /// runs on the wall clock and would make two equal runs differ.
    nacks: Vec<(u16, u16)>,
    resyncs: u32,
}
impl Trail {
    fn same_stream(&self, other: &Self) -> bool {
        self.units == other.units && self.drops == other.drops && self.nacks == other.nacks && self.resyncs == other.resyncs
    }
}
fn trail(seed: u64, deadlines: bool) -> Trail {
    let plan = schedule(seed);
    let mut f = Feed::cold();
    f.rtp.configure(seed % 2 == 0, deadlines);
    let (mut asks, mut drops) = (Vec::new(), Vec::new());
    for (at, p) in &plan {
        let mut kf = false;
        f.rtp.socket_stamp = Some(1_000 + at);
        let dropped = f.rtp.receive(&f.worker, p.packet(), &mut kf).dropped;
        let mut stats = receiver::VideoSampleStats::default();
        f.rtp.flush_expired(&f.worker, &mut kf, &mut stats, 1_000 + at);
        f.rtp.poll_damage_ask(&mut kf, Instant::now());
        asks.push(kf);
        drops.push(dropped + stats.dropped);
    }
    let log = std::mem::take(&mut *f.worker.log.lock().unwrap());
    let resyncs = f.worker.resyncs.load(Relaxed);
    let units = log.into_iter().map(|s| (s.ts, s.data, s.idr)).collect();
    Trail { units, asks, drops, nacks: f.rtp.take_pending_nacks(), resyncs }
}

#[test]
fn video51_watching_changes_nothing() {
    let _lab = Lab::new(false, false);
    let budget = &crate::media_stage::assembler::ADAPTIVE_BUDGET_US;
    let kept = budget.load(Relaxed);
    let (mut asks, mut episodes, mut gaps) = (0, 0, 0);
    for seed in 1..=400 {
        let run = |observe| {
            budget.store(kept, Relaxed);
            lab51::force(observe, false, false);
            let trail = trail(seed, true);
            (trail, counts())
        };
        let (off, none) = run(false);
        let (on, seen) = run(true);
        assert!(off.same_stream(&on) && off.asks == on.asks, "seed {seed}");
        assert_eq!(none, [0; 6], "off counts nothing");
        assert_eq!(seen[4..], [0, 0], "watching defers nothing");
        asks += off.asks.iter().filter(|kf| **kf).count();
        episodes += seen[1];
        gaps += seen[0];
    }
    budget.store(kept, Relaxed);
    println!("400 schedules: {asks} asks, {episodes} episodes, {gaps} jumps");
    assert!(asks > 100 && episodes > 50, "the schedules exercise it: {asks} {episodes}");
}

// ---- the wait before the gate, through the session pump -----------------------
/// A session 300 ms after its first IDR, so the gate would send at once.
fn playing(quality: Profile) -> Rig {
    let mut r = Rig::new(quality);
    r.idr();
    r.quiet(ms(300));
    lab51::force(true, false, true); // the session read its markers (none) already
    r
}
/// Loses a packet in the middle and waits until the repair window has passed.
/// Returns when the pump that gave the frame up ended.
fn damage(r: &mut Rig) -> Instant {
    let mut f = r.enc.frame(None, 3);
    f.remove(1);
    damage_with(r, &f)
}
fn damage_with(r: &mut Rig, packets: &[Rtp]) -> Instant {
    let before = metrics::METRICS.dam_holes.load(Relaxed) + metrics::METRICS.dam_markerless.load(Relaxed);
    r.send(packets);
    let start = Instant::now();
    while metrics::METRICS.dam_holes.load(Relaxed) + metrics::METRICS.dam_markerless.load(Relaxed) == before {
        assert!(start.elapsed() < ms(200), "never given up");
        std::thread::sleep(Duration::from_micros(200));
        r.pump();
    }
    Instant::now()
}

#[test]
fn video51_off_asks_in_the_same_pump() {
    let _lab = Lab::new(false, false);
    for observe in [false, true] {
        let mut r = playing(Profile::default());
        lab51::force(observe, false, false);
        damage(&mut r);
        assert_eq!(r.plis(), 1, "observe={observe}");
        assert_eq!(counts()[4..], [0, 0]);
    }
}

#[test]
fn video51_the_first_complete_unit_ends_the_wait() {
    let _lab = Lab::new(false, false);
    let mut r = playing(Profile::default());
    damage(&mut r);
    assert_eq!(r.plis(), 0);
    assert!(r.open(), "the episode itself is open as ever");
    r.quiet(ms(10));
    assert_eq!(r.plis(), 0);
    let p = r.p();
    assert_eq!(r.plis(), 1, "in the pump of the complete unit");
    assert_eq!(r.submitted().last(), Some(&p), "and that unit is decoded as before");
    r.play(ms(400));
    assert_eq!(r.plis(), 1, "once");
    let [.., deferred, delay] = counts();
    assert_eq!(deferred, 1);
    assert!((10_000..50_000).contains(&delay), "{delay}");
}

#[test]
fn video51_silence_ends_the_wait_after_50_ms() {
    let _lab = Lab::new(false, false);
    let mut r = playing(Profile::default());
    let given_up = damage(&mut r);
    r.quiet(ms(45));
    assert_eq!(r.plis(), 0);
    r.quiet(ms(400));
    assert_eq!(r.plis(), 1, "one, although nothing arrives");
    let waited = r.s.peer.plis[0] - given_up;
    assert!(waited >= ms(49) && waited < ms(70), "{waited:?}");
    let [.., deferred, delay] = counts();
    assert!(deferred == 1 && (50_000..70_000).contains(&delay), "{deferred} {delay}");
}

#[test]
fn video51_a_burst_waits_once_from_its_first_loss() {
    let _lab = Lab::new(false, false);
    let mut r = playing(Profile::default());
    // Two damaged units: below the limit that freezes the picture.
    let given_up = damage(&mut r);
    damage(&mut r);
    r.quiet(ms(60).saturating_sub(given_up.elapsed()));
    assert_eq!(r.plis(), 1, "the second loss does not extend the wait");
    assert!(r.s.peer.plis[0] - given_up < ms(70));
    r.play(ms(400));
    assert_eq!(r.plis(), 1);
    assert_eq!(counts()[1..5], [1, 1, 2, 1]);
}

#[test]
fn video51_an_idr_cancels_the_wait() {
    let _lab = Lab::new(false, false);
    for quality in [Profile::default(), safe()] {
        let mut r = playing(quality);
        damage(&mut r);
        r.quiet(ms(5));
        r.idr();
        assert!(!r.open());
        r.play(ms(500));
        assert_eq!(r.plis(), 0, "nothing left to repair");
        let [.., deferred, delay] = counts();
        assert_eq!((deferred, delay), (1, 0));
    }
}

/// The queue refuses the IDR that came during the wait: not a repair, so the
/// request survives, merged with the one the refusal makes.
#[test]
fn video51_a_refused_idr_does_not_cancel_the_wait() {
    let _lab = Lab::new(false, false);
    for quality in [Profile::default(), safe()] {
        let mut asked = Vec::new();
        for pli in [false, true] {
            let mut r = playing(quality);
            lab51::force(true, false, pli);
            damage(&mut r);
            let before = r.plis();
            assert_eq!(before, usize::from(!pli));
            // Far enough from that PLI for the gate's 300 ms, or the gate drops
            // the refusal's request when its holdoff ends (with and without us).
            r.quiet(ms(25));
            r.idr_refused();
            let refused = Instant::now();
            assert!(r.open(), "still broken");
            r.quiet(ms(330));
            assert!(r.open());
            assert_eq!(r.plis(), before + 1, "pli={pli}: one after the holdoff");
            let last = *r.s.peer.plis.last().unwrap();
            assert!(last - refused >= ms(278), "the gate's holdoff stands");
            asked.push(last - refused);
            r.idr();
            assert!(!r.open());
        }
        assert!(asked[0].abs_diff(asked[1]) < ms(25), "{asked:?}");
    }
}

#[test]
fn video51_the_gate_still_decides() {
    let _lab = Lab::new(false, false);
    // Holdoff: the IDR is 100 ms old when the damage comes.
    let mut r = Rig::new(Profile::default());
    r.idr();
    let idr = Instant::now();
    lab51::force(true, false, true);
    r.quiet(ms(100));
    damage(&mut r);
    r.p();
    assert_eq!(r.plis(), 0, "out of the wait, held by the gate");
    r.play(ms(260));
    assert_eq!(r.plis(), 1);
    assert!(r.s.peer.plis[0] - idr >= ms(279));
    // Cooldown: the episode's request comes < 300 ms after the last PLI.
    let mut r = playing(Profile::default());
    damage(&mut r);
    r.p();
    assert_eq!(r.plis(), 1);
    r.idr();
    *session::LAST_IDR_AT.lock().unwrap() = None; // only the cooldown is left
    damage(&mut r);
    r.p();
    assert_eq!(r.plis(), 1, "dropped by the gate, as without the experiment");
}

#[test]
fn video51_other_requests_never_wait() {
    let _lab = Lab::new(false, false);
    type Case = (&'static str, bool, fn(&mut Rig));
    let refused_p = |r: &mut Rig| {
        let f = r.enc.p();
        r.s.video.decoder.refuse.lock().unwrap().push(f[0].ts);
        r.send(&f);
    };
    let cases: [Case; 7] = [
        ("queue overflow", false, refused_p),
        ("queue overflow, safe recovery", true, refused_p),
        ("decode error", false, |r| {
            *r.s.video.decoder.latest_result.lock().unwrap() = Some(Err("bad".into()));
            r.pump();
        }),
        ("IDR lost by the decoder", true, |r| {
            let idr = r.submitted()[0];
            *r.s.video.decoder.lost.lock().unwrap() = Some(idr);
            r.pump();
        }),
        ("decoder drain", false, |r| {
            drain::DRAIN_KEYFRAME_REQUEST.store(true, Relaxed);
            r.pump();
        }),
        ("IDR with a hole", false, |r| {
            let mut idr = r.enc.frame(Some((80, 45)), 3);
            idr.remove(2);
            damage_with(r, &idr);
        }),
        ("damage while frozen", true, |r| {
            r.s.video.rtp.wait_for_keyframe();
            damage(r);
        }),
    ];
    for (name, safe_recovery, event) in cases {
        let quality = Profile { safe_recovery, ..Default::default() };
        // Same answer in the same pump with and without the experiment.
        for pli in [false, true] {
            let mut r = playing(quality);
            lab51::force(true, false, pli);
            event(&mut r);
            assert_eq!(r.plis(), 1, "{name}, pli={pli}");
            assert_eq!(counts()[4], 0, "{name}: nothing was held");
        }
        // With a damage request waiting, both leave as one.
        let mut r = playing(quality);
        damage(&mut r);
        assert_eq!(r.plis(), 0);
        if name == "damage while frozen" {
            continue; // that request is the one already waiting
        }
        event(&mut r);
        assert_eq!(r.plis(), 1, "{name}: takes the waiting one along");
        r.quiet(ms(120));
        assert_eq!(r.plis(), 1, "{name}: and it does not ask twice");
    }
}

#[test]
fn video51_start_and_refused_idr_never_wait() {
    let _lab = Lab::new(false, false);
    // Damage before any IDR got in.
    let mut r = Rig::new(safe());
    lab51::force(true, false, true);
    damage(&mut r);
    assert_eq!(r.plis(), 1);
    assert_eq!(counts()[4], 0);
    // No video at all: the start-up watchdog asks at 500 ms, as ever.
    let mut r = Rig::new(Profile::default());
    lab51::force(true, false, true);
    r.quiet(ms(530));
    assert_eq!(r.plis(), 1);
    // An IDR the queue refuses: the gate's holdoff counts from it, not from us.
    let mut sent = Vec::new();
    for pli in [false, true] {
        let mut r = playing(safe());
        lab51::force(true, false, pli);
        r.idr_refused();
        let refused = Instant::now();
        assert_eq!(counts()[4], 0);
        r.quiet(ms(310));
        assert_eq!(r.plis(), 1);
        sent.push(r.s.peer.plis[0] - refused);
    }
    assert!(sent[0].abs_diff(sent[1]) < ms(8), "{sent:?}");
}

#[test]
fn video51_switching_off_releases_the_request() {
    let _lab = Lab::new(false, false);
    let mut r = playing(Profile::default());
    damage(&mut r);
    assert_eq!(r.plis(), 0);
    lab51::force(false, false, false);
    r.pump();
    assert_eq!(r.plis(), 1);
}

/// Deferring moves requests and nothing else: same units, same order, same NACKs.
#[test]
fn video51_deferring_does_not_touch_the_stream() {
    let _lab = Lab::new(false, false);
    let budget = &crate::media_stage::assembler::ADAPTIVE_BUDGET_US;
    let kept = budget.load(Relaxed);
    let mut moved = 0;
    for seed in 1..=400 {
        let run = |pli| {
            budget.store(kept, Relaxed);
            lab51::force(true, false, pli);
            trail(seed, true)
        };
        let (off, on) = (run(false), run(true));
        assert!(off.same_stream(&on), "seed {seed}");
        moved += usize::from(off.asks != on.asks);
    }
    budget.store(kept, Relaxed);
    println!("400 schedules, {moved} with a request moved");
    assert!(moved > 50, "{moved}");
}

/// How far past 50 ms the request enters the gate: it leaves in the first pump
/// at or after the deadline, so the excess is the pump's period.
/// One test per period, so they can run as separate processes at the same time.
fn excess(period: u64) {
    let _lab = Lab::new(false, false);
    let mut us: Vec<i64> = (0..60)
        .map(|_| {
            let mut r = playing(Profile::default());
            damage(&mut r);
            r.pump();
            while r.plis() == 0 {
                std::thread::sleep(ms(period));
                r.pump();
            }
            counts()[5] - 50_000
        })
        .collect();
    us.sort_unstable();
    let p = |q: usize| us[(us.len() - 1) * q / 100];
    println!("sleep {period} ms: n=60, excess us p50={} p95={} p99={} max={}", p(50), p(95), p(99), us[59]);
    assert!(us[0] >= 0);
}
#[test]
#[ignore = "measurement, run it by name with --ignored"]
fn video51_excess_01ms() {
    excess(1);
}
#[test]
#[ignore = "measurement, run it by name with --ignored"]
fn video51_excess_04ms() {
    excess(4);
}
#[test]
#[ignore = "measurement, run it by name with --ignored"]
fn video51_excess_16ms() {
    excess(16);
}

// ---- cost ------------------------------------------------------------------------
/// Cost of one packet through `receive` + `flush_expired` + `poll_damage_ask`, in
/// blocks of 64 packets (one is close to the clock's resolution). Modes alternate.
#[test]
#[ignore = "measurement, run it by name with --ignored"]
fn video51_cost() {
    let _lab = Lab::new(false, false);
    past(ms(11_000));
    let modes = [("off", false, false), ("observe", true, false), ("observe+pli", true, true)];
    let mut cost: [Vec<u64>; 3] = Default::default();
    const BLOCK: usize = 64;
    for round in 0..60 {
        for i in 0..3 {
            let mode = (round + i) % 3;
            lab51::force(modes[mode].1, false, modes[mode].2);
            let mut f = Feed::new();
            // 10 packets of 1200 bytes per frame, 1 % lost: 6 Mbps at 60 fps.
            let mut rng = Rng(7);
            let packets: Vec<(u64, rtp::Packet)> = (0..640u64)
                .flat_map(|n| {
                    let idr = (n % 300 == 0).then_some((80, 45));
                    let mut frame = f.enc.frame(idr, 10);
                    frame.iter_mut().for_each(|p| p.payload.resize(1_200, 0xAA));
                    frame.into_iter().enumerate().map(move |(k, p)| (n * 16_667 + k as u64 * 100, p))
                })
                .filter(|_| rng.below(100) != 0)
                .map(|(at, p)| (2_000 + at, p.packet()))
                .collect();
            let mut blocks = packets.into_iter().peekable();
            while blocks.peek().is_some() {
                let block: Vec<_> = blocks.by_ref().take(BLOCK).collect();
                if block.len() < BLOCK {
                    break;
                }
                let start = Instant::now();
                for (at, p) in block {
                    f.rtp.socket_stamp = Some(at);
                    f.rtp.receive(&f.worker, p, &mut f.kf);
                    let mut stats = Default::default();
                    f.rtp.flush_expired(&f.worker, &mut f.kf, &mut stats, at);
                    f.rtp.poll_damage_ask(&mut f.kf, start);
                }
                cost[mode].push(start.elapsed().as_nanos() as u64 / BLOCK as u64);
                f.worker.log.lock().unwrap().clear();
                f.kf = false;
            }
        }
    }
    for ((name, ..), mut ns) in modes.into_iter().zip(cost) {
        ns.sort_unstable();
        let p = |q: usize| ns[(ns.len() - 1) * q / 100];
        println!("{name}: n={} blocks, ns/packet p50={} p95={} p99={}", ns.len(), p(50), p(95), p(99));
    }
}
