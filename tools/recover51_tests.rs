//! greenvita-51 `recover51` trial through the production session pump: a keyframe
//! request that the gate's cooldown drops is offered once more. Synthetic packets
//! on the real clock: a busy computer may be late, never early, so every time is
//! checked as "from the rule to `LATE` ms after it". `--cfg recover51_bench` runs
//! the same tests on a virtual clock and allows 1 ms.
//! The markers, the profile and the exported footer need a Lab build
//! (XHOME_LAB=1); the rest switches the trial on by hand.
use super::*;
use crate::recovery::{self, lab51};
use std::{fs, path::Path, sync::{MutexGuard, PoisonError}};

const LATE: u64 = if cfg!(recover51_bench) { 1 } else { 45 };
/// Same number of PLIs, each on time.
fn on_time(sent: &[u64], expected: &[u64]) -> bool {
    sent.len() == expected.len() && sent.iter().zip(expected).all(|(s, e)| (*e..=e + LATE).contains(s))
}
/// Two runs of the same scenario that must not differ.
fn alike(a: &[u64], b: &[u64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.abs_diff(*b) <= LATE)
}

/// The switches (and, in the bench, the clock) for one test.
struct Lab {
    #[cfg(recover51_bench)]
    _clock: virtual_clock::Stopped,
    _lock: MutexGuard<'static, ()>,
}
impl Lab {
    fn new() -> Self {
        let lock = lab51::TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
        lab51::force(false, false, false);
        Self {
            #[cfg(recover51_bench)]
            _clock: virtual_clock::Stopped::new(),
            _lock: lock,
        }
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        lab51::force(false, false, false);
    }
}

/// 300 ms after the first IDR: the gate would send at once.
fn playing(on: bool) -> Rig {
    let mut r = Rig::new(safe());
    r.idr();
    r.quiet(ms(300));
    lab51::force(false, false, false);
    lab51::force_recover(on);
    r
}
/// The queue refuses a P: the picture freezes and asks, urgently.
fn freeze(r: &mut Rig) {
    let f = r.enc.p();
    r.s.video.decoder.refuse.lock().unwrap().push(f[0].ts);
    r.send(&f);
    assert!(r.open());
}
/// A frozen picture whose first PLI has just left, and when.
fn frozen(on: bool) -> (Rig, Instant) {
    let mut r = playing(on);
    freeze(&mut r);
    let at = r.s.peer.plis[0];
    assert_eq!(r.plis(), 1);
    (r, at)
}
/// A packet never comes. The picture goes on, predicting from a wrong reference.
fn lose(r: &mut Rig) -> Instant {
    let given_up = || metrics::METRICS.dam_holes.load(Relaxed);
    let before = given_up();
    let mut f = r.enc.frame(None, 3);
    f.remove(1);
    r.send(&f);
    while given_up() == before {
        r.quiet(ms(1));
    }
    assert!(r.open() && !r.s.video.rtp.waiting_for_keyframe());
    Instant::now()
}
/// Whole ms from `from` to each PLI after it.
fn since(r: &Rig, from: Instant) -> Vec<u64> {
    r.s.peer.plis.iter().filter(|at| **at > from).map(|at| (*at - from).as_millis() as u64).collect()
}
fn until(r: &mut Rig, from: Instant, at: u64) {
    r.quiet((from + ms(at)).saturating_duration_since(Instant::now()));
}

/// Dropped at 245 ms, and no packet until 415 ms.
#[test]
fn recover51_the_frozen_request_leaves_when_the_cooldown_ends() {
    let _lab = Lab::new();
    for (on, expected) in [(false, 415), (true, 300)] {
        let (mut r, t) = frozen(on);
        until(&mut r, t, 245);
        r.p();
        until(&mut r, t, 415);
        r.p();
        assert!(on_time(&since(&r, t), &[expected]), "on={on}: {:?}", since(&r, t));
        assert_eq!(lab51::reasks(), if on { (1, 1) } else { (0, 0) });
    }
}

/// Three PLIs, each answered, the last one `ago` ms before a packet is lost: the
/// request that opens that repair is not urgent and the storm cooldown drops it.
fn opening_in_a_storm(on: bool, spacing: u64, ago: u64) -> (Rig, Instant, Instant) {
    let mut r = playing(on);
    for n in 1..=3 {
        freeze(&mut r);
        assert_eq!(r.plis(), n);
        r.quiet(ms(30));
        r.idr();
        assert!(!r.open());
        if n < 3 {
            r.quiet(ms(spacing - 30));
        }
    }
    let last = *r.s.peer.plis.last().unwrap();
    until(&mut r, last, ago);
    let lost = lose(&mut r);
    assert_eq!((since(&r, last).len(), lab51::reasks().0), (0, u32::from(on)));
    (r, last, lost)
}

/// The storm cooldown ends 2 s after the last PLI. Without the trial, the next
/// request is the retry, 1 s after the loss.
#[test]
fn recover51_the_opening_request_leaves_when_the_storm_cooldown_ends() {
    let _lab = Lab::new();
    for on in [false, true] {
        let (mut r, last, lost) = opening_in_a_storm(on, 600, 1_400);
        r.play(ms(1_200)); // the picture goes on and nothing in it is urgent
        let sent = since(&r, last);
        let retry = (lost - last).as_millis() as u64 + 1_000;
        assert!(retry > 2_300, "{retry}");
        assert!(on_time(&sent[..1], &[if on { 2_000 } else { retry - 1 }]), "on={on}: {sent:?}");
        assert_eq!(lab51::reasks(), if on { (1, 1) } else { (0, 0) });
    }
}

/// The storm ends sooner if the first of its PLIs turns 4 s old.
#[test]
fn recover51_the_opening_request_leaves_when_the_storm_window_empties() {
    let _lab = Lab::new();
    let mut both = Vec::new();
    for on in [false, true] {
        let (mut r, last, lost) = opening_in_a_storm(on, 1_600, 700);
        r.play(ms(1_100));
        let sent = since(&r, last);
        both.push(sent[0]);
        assert!(last + ms(800) > lost && sent[0] + (last - r.s.peer.plis[0]).as_millis() as u64 >= 3_999);
    }
    assert!(both[1] < 900 && both[0] > 1_600, "{both:?}");
}

/// The plain 300 ms, with no storm.
#[test]
fn recover51_the_opening_request_waits_only_300_ms_without_a_storm() {
    let _lab = Lab::new();
    let mut both = Vec::new();
    for on in [false, true] {
        let (mut r, t) = frozen(on);
        r.idr();
        *session::LAST_IDR_AT.lock().unwrap() = None; // only the cooldown is left
        until(&mut r, t, 150);
        lose(&mut r);
        r.play(ms(1_100));
        both.push(since(&r, t)[0]);
    }
    assert!(on_time(&both[1..], &[300]) && both[0] > 1_100, "{both:?}");
}

/// Damage that does not freeze: only its first request is worth keeping.
#[test]
fn recover51_later_requests_of_hidden_damage_are_not_kept() {
    let _lab = Lab::new();
    let mut both = Vec::new();
    for on in [false, true] {
        let mut r = playing(on);
        let t = lose(&mut r);
        assert_eq!(r.plis(), 1, "it left at once");
        r.quiet(ms(100));
        lose(&mut r);
        session::KEYFRAME_URGENT.store(true, Relaxed);
        r.play(ms(2_200));
        both.push(since(&r, t));
        assert_eq!(lab51::reasks(), (0, 0));
    }
    assert!(alike(&both[0], &both[1]), "{both:?}");
}

/// No IDR admitted yet: the start of the session is not a repair.
#[test]
fn recover51_the_start_is_as_before() {
    let _lab = Lab::new();
    let mut both = Vec::new();
    for on in [false, true] {
        let mut r = Rig::new(safe());
        lab51::force_recover(on);
        let t = Instant::now();
        r.quiet(ms(5));
        r.s.video.rtp.wait_for_keyframe();
        for _ in 0..12 {
            r.p(); // urgent
            r.quiet(ms(130));
        }
        r.idr_refused();
        r.p();
        r.quiet(ms(2_500));
        both.push(since(&r, t));
        assert_eq!(lab51::reasks(), (0, 0));
    }
    assert!(alike(&both[0], &both[1]) && both[0].len() > 5, "{both:?}");
}

#[test]
fn recover51_offers_once_per_episode_and_the_next_one_has_its_own() {
    let _lab = Lab::new();
    let (mut r, t) = frozen(true);
    for at in [200, 250, 290, 400, 500, 550] {
        until(&mut r, t, at);
        r.p();
    }
    // 300 was ours. Dropped again at 400..550 and nobody asks: no second offer.
    until(&mut r, t, 1_250);
    assert!(on_time(&since(&r, t), &[300]) && lab51::reasks() == (1, 1), "{:?}", since(&r, t));
    r.idr();
    assert!(!r.open());
    r.quiet(ms(4_100)); // out of the storm window
    freeze(&mut r);
    let t = *r.s.peer.plis.last().unwrap();
    until(&mut r, t, 200);
    r.p();
    until(&mut r, t, 900);
    assert!(on_time(&since(&r, t), &[300]) && lab51::reasks() == (2, 2), "{:?}", since(&r, t));
}

/// Nothing was dropped, so nothing changes: same PLIs at the same times.
#[test]
fn recover51_silence_is_as_before() {
    let _lab = Lab::new();
    for on in [false, true] {
        let (mut r, t) = frozen(on);
        until(&mut r, t, 2_100);
        let sent = since(&r, t);
        assert!(sent.len() == 2 && on_time(&[sent[0], sent[1] - sent[0]], &[1_000, 1_000]), "{sent:?}");
        assert_eq!(lab51::reasks(), (0, 0));
    }
}

#[test]
fn recover51_an_admitted_idr_cancels_and_a_new_repair_inherits_nothing() {
    let _lab = Lab::new();
    for breaks_again in [false, true] {
        let mut both = Vec::new();
        for on in [false, true] {
            let (mut r, t) = frozen(on);
            until(&mut r, t, 200);
            r.p();
            assert_eq!(lab51::reasks(), (u32::from(on), 0));
            let mut all = r.enc.idr();
            if breaks_again {
                // In the same pump as the IDR: the next frame is refused.
                let p = r.enc.p();
                r.s.video.decoder.refuse.lock().unwrap().push(p[0].ts);
                all.extend(p);
            }
            r.send(&all);
            assert_eq!(r.open(), breaks_again);
            until(&mut r, t, 900);
            assert_eq!(lab51::reasks(), (u32::from(on), 0));
            both.push(since(&r, t));
        }
        // What the new repair asked for waits in the gate for its holdoff.
        let expected: &[u64] = if breaks_again { &[480] } else { &[] };
        assert!(both.iter().all(|sent| on_time(sent, expected)), "{both:?}");
    }
}

/// Neither repairs anything. The gate takes over, as it does without the trial.
#[test]
fn recover51_refused_and_lost_idrs_stay_protected() {
    let _lab = Lab::new();
    for lost in [false, true] {
        for on in [false, true] {
            let (mut r, t) = frozen(on);
            until(&mut r, t, 200);
            r.p();
            if lost {
                let idr = r.idr();
                *r.s.video.decoder.lost.lock().unwrap() = Some(idr);
                r.pump();
            } else {
                r.idr_refused();
            }
            assert!(r.open());
            until(&mut r, t, 1_400);
            assert!(r.open());
            let sent = since(&r, t);
            assert!(on_time(&sent, &[480]) && lab51::reasks().1 == 0, "lost={lost} on={on}: {sent:?}");
        }
    }
    // An IDR that arrives broken is not an arrival: the kept request goes on.
    let (mut r, t) = frozen(true);
    until(&mut r, t, 200);
    r.p();
    let mut broken = r.enc.idr();
    broken.remove(1);
    r.send(&broken);
    until(&mut r, t, 400);
    assert!(r.open());
    assert!(on_time(&since(&r, t), &[300]), "{:?}", since(&r, t));
}

#[test]
fn recover51_disconnecting_cancels() {
    let _lab = Lab::new();
    let (mut r, t) = frozen(true);
    until(&mut r, t, 200);
    r.p();
    for state in [Disconnected, Connected] {
        r.s.peer.events.push_back(RTCPeerConnectionEvent::OnConnectionStateChangeEvent(state));
        r.pump();
    }
    until(&mut r, t, 900);
    assert_eq!((r.plis(), lab51::reasks()), (1, (1, 0)));
}

/// Urgency without a request keeps nothing, and neither does a request that is
/// not urgent and opens nothing.
#[test]
fn recover51_needs_a_request_worth_keeping() {
    let _lab = Lab::new();
    let (mut r, t) = frozen(true);
    until(&mut r, t, 100);
    session::KEYFRAME_URGENT.store(true, Relaxed);
    r.pump();
    // A decode error asks, and is not urgent.
    *r.s.video.decoder.latest_result.lock().unwrap() = Some(Err("bad".into()));
    r.pump();
    until(&mut r, t, 900);
    assert_eq!((r.plis(), lab51::reasks()), (1, (0, 0)));
}

/// Three PLIs in 4 s: a request that is not urgent waits 2 s, and so does ours.
/// Urgency that nobody asked for is raised in two intervals, one of them around
/// the offer. Both avoid the pumps where `idr_wait::Retry` offers (1 s, then every
/// 300 ms): its offers always took such an urgency along, with or without this.
#[test]
fn recover51_the_storm_cooldown_holds_the_offer() {
    let _lab = Lab::new();
    for (on, expected) in [(false, 2_200), (true, 2_000)] {
        let (mut r, _) = frozen(on);
        for n in 2..=3 {
            r.quiet(ms(302));
            r.p();
            assert_eq!(r.plis(), n);
        }
        let t = *r.s.peer.plis.last().unwrap();
        until(&mut r, t, 200);
        r.p();
        assert_eq!(lab51::reasks(), (u32::from(on), 0));
        let urgent = metrics::METRICS.kf_urgent.load(Relaxed);
        for (from, to) in [(400, 900), (1_960, 2_150)] {
            until(&mut r, t, from);
            while t.elapsed() < ms(to) {
                session::KEYFRAME_URGENT.store(true, Relaxed);
                r.quiet(ms(1));
            }
            session::KEYFRAME_URGENT.store(false, Relaxed);
        }
        until(&mut r, t, 2_400);
        let sent = since(&r, t);
        assert!(on_time(&sent, &[expected]), "on={on}: {sent:?}");
        assert_eq!(lab51::reasks(), (u32::from(on), u32::from(on)));
        assert_eq!(metrics::METRICS.kf_urgent.load(Relaxed), urgent, "it did not leave as urgent");
    }
}

/// `write_rtcp` fails: the gate counts it as sent, the trial's total does not.
#[test]
fn recover51_counts_only_what_the_engine_took() {
    let _lab = Lab::new();
    let (mut r, t) = frozen(true);
    until(&mut r, t, 200);
    r.p();
    r.s.peer.refuse_pli = true;
    until(&mut r, t, 1_200);
    assert_eq!((r.plis(), lab51::reasks()), (1, (1, 0)), "and it is spent");
}

/// The three production state machines, ms by ms.
#[test]
fn recover51_respects_every_minimum_and_the_budget_of_eight() {
    use crate::keyframe::{KeyframeGate, Verdict};
    use crate::recovery::{idr_wait::{Answer, LIMIT, Retry}, recover51::{Cause, Reask}};
    let t = Instant::now();
    let mut ours = 0;
    for seed in 1..=60u64 {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
        // Real requests only at the start, then silence.
        let busy = rng.below(3_000);
        let asks: Vec<bool> = (0..busy).map(|i| i == 0 || rng.below(120) == 0).collect();
        let (mut gate, mut retry, mut reask) = (KeyframeGate::new(true), Retry::new(true), Reask::default());
        reask.poll(1, false, true);
        let (mut sent, mut automatic): (Vec<(u64, bool)>, u32) = (vec![], 0);
        for i in 0..25_000u64 {
            let now = t + ms(i);
            let real = asks.get(i as usize).copied().unwrap_or(false);
            let offer = retry.poll(now, true, true);
            let kept = reask.poll(1, true, true).is_some() && retry.can_spend() && gate.cooled(now) && !real && !offer;
            let answer = match gate.poll(now, real || offer || kept, real, Some(u128::from(i) + 400)) {
                Verdict::Idle => Answer::Idle,
                Verdict::Held { .. } => Answer::Held,
                Verdict::Cooldown => Answer::Cooldown,
                Verdict::Send { .. } => Answer::Asked,
            };
            assert!(!kept || answer == Answer::Asked, "offered only when it can leave");
            automatic += u32::from(retry.observe(now, (offer && !real) || kept, answer));
            reask.observe(kept, real.then_some(Cause::Frozen), answer);
            if answer == Answer::Asked {
                sent.push((i, real));
                ours += u32::from(kept);
            }
        }
        assert_eq!(automatic, u32::from(LIMIT), "seed {seed}");
        assert!(sent.windows(2).all(|w| w[1].0 - w[0].0 >= 300));
        for w in sent.windows(4).filter(|w| !w[3].1) {
            assert!(w[3].0 - w[0].0 >= 4_000 || w[3].0 - w[2].0 >= 2_000, "seed {seed}: {sent:?}");
        }
    }
    assert!(ours > 20 && ours <= 60, "at most one per episode: {ours}");
}

/// The trial never touches what the decoder gets.
#[test]
fn recover51_moves_requests_and_nothing_else() {
    let _lab = Lab::new();
    let mut both = Vec::new();
    for on in [false, true] {
        let mut r = Rig::new(safe());
        lab51::force_recover(on);
        for i in 0..400 {
            match i % 40 {
                0 => { r.idr(); }
                17 => freeze(&mut r),
                30 => { r.idr_refused(); }
                _ => { r.p(); }
            }
        }
        let log = r.s.video.decoder.log.lock().unwrap();
        let units: Vec<_> = log.iter().map(|s| (s.ts, s.data.clone(), s.idr, s.accepted)).collect();
        both.push((units, r.s.video.decoder.resyncs.load(Relaxed)));
    }
    assert!(both[0] == both[1]);
}

// ---- markers, profile and the proof in recovery.csv -----------------------------
const LAB: &str = "ux0:data/greenvita-lab";
const FILES: [&str; 4] = ["observe51.on", "plc51.on", "pli51.on", "recover51.on"];
struct Markers;
impl Markers {
    fn set(names: &[&str]) -> Self {
        leave_the_repo();
        fs::create_dir_all(LAB).unwrap();
        for file in FILES {
            let path = Path::new(LAB).join(file);
            let _ = fs::remove_file(&path);
            if names.contains(&file) {
                fs::write(path, []).unwrap();
            }
        }
        Self
    }
}
impl Drop for Markers {
    fn drop(&mut self) {
        for file in FILES {
            let _ = fs::remove_file(Path::new(LAB).join(file));
        }
    }
}
fn named(preset: crate::xhome::Preset, home: bool, lab: bool) -> Profile {
    Profile::select(home, 5000, true, true, 0).with_preset(preset, home, lab)
}

#[test]
fn recover51_the_exported_footer_proves_the_trial() {
    use crate::xhome::Preset::*;
    let _lab = Lab::new();
    let lab = option_env!("XHOME_LAB") == Some("1");
    let (o, c, i, r51) = (FILES[0], FILES[1], FILES[2], FILES[3]);
    let balance = named(Balance, true, true);
    // Profile, markers, trial running.
    let cases: [(Profile, &[&str], bool); 12] = [
        (balance, &[r51], true),
        (balance, &[o, r51], true),
        (balance, &[], false),
        (balance, &[o], false),
        (balance, &[c, r51], false),
        (balance, &[i, r51], false),
        (balance, &[o, c, r51], false),
        (balance, &[o, i, r51], false),
        (named(Default, true, true), &[r51], false),
        (named(Extreme, true, true), &[o, r51], false),
        (named(Balance, false, true), &[r51], false),
        (Profile { input_priority: true, ..balance }, &[r51], false),
    ];
    for (n, (profile, names, on)) in cases.into_iter().enumerate() {
        let on = on && lab;
        let _markers = Markers::set(names);
        let _ = fs::remove_file(Path::new(LAB).join("recovery.csv"));
        let _ = fs::remove_file(Path::new(LAB).join("stream51.txt"));
        let mut r = Rig::new(profile);
        assert_eq!(lab51::recover(), on, "case {n}");
        assert_eq!(lab51::enabled(), lab && profile.observe && names.contains(&o), "case {n}");
        assert!(!lab51::plc() && !lab51::defer_pli(), "case {n}: a mix runs neither");
        r.idr();
        r.quiet(ms(300));
        freeze(&mut r);
        let t = r.s.peer.plis[0];
        until(&mut r, t, 200);
        r.p();
        until(&mut r, t, 400);
        assert_eq!(r.plis(), 1 + usize::from(on), "case {n}");
        // Nothing in the window for the CSV without observation.
        let window = lab51::take();
        assert_eq!(window.columns().len(), 28);
        if !names.contains(&o) || !lab {
            assert!(window == lab51::Window::default());
        }
        recovery::flush();
        // The other report: the trial's own profile in Lab, with or without markers.
        let report = fs::read_to_string(Path::new(LAB).join("stream51.txt"));
        assert_eq!(report.is_ok(), lab && profile.recover_trial(), "case {n}");
        assert!(report.is_err() || report.unwrap().contains(&format!("recover51={}\n", u8::from(on))), "case {n}");
        let Ok(csv) = fs::read_to_string(Path::new(LAB).join("recovery.csv")) else {
            assert!(!lab || !profile.observe, "case {n}");
            continue;
        };
        let footer = csv.lines().last().unwrap();
        assert!(footer.starts_with("// missed=") && !footer.contains(','), "{footer}");
        assert_eq!(footer.contains("trace51=1"), names.contains(&o), "{footer}");
        assert_eq!(footer.ends_with(" recover51=1 reask_kept=1 reask_sent=1"), on, "case {n}: {footer}");
        assert_eq!(footer.contains("recover51"), on, "case {n}: {footer}");
        assert_eq!(csv.lines().filter(|l| l.ends_with(",PliRetry,0,1")).count(), usize::from(on));
        // Offered when the gate would take it, not in every pump until it does.
        assert_eq!(csv.lines().filter(|l| l.contains(",Cooldown,")).count(), 1, "case {n}");
    }
}
