//! greenvita-51 Lab: one small report per home Balance session, in a file of its own,
//! `the application data directory, stream51.txt`. It says which trial ran, what was
//! asked of the console and what the received SPS really declares. The CSV keeps
//! its columns: there `enc_width` and `enc_height` read 1280 and 720 until the
//! first SPS, so only this report tells a real 720p from that initial value.
//!
//! Closed numbers only: no addresses, names, SDP or bytes of the picture. The
//! file is written once, at the end of the session.
use super::{lab51, repair};
use std::fmt::Write as _;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::time::Instant;

const DIR: &str = super::identity::data_path!("");
const FILE: &str = super::identity::data_path!("/stream51.txt");

macro_rules! counts {
    ($($key:ident $name:literal,)*) => {
        /// Session totals of the trials. A name that ends in `max_us` is a maximum.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Count { $($key,)* }
        const NAMES: &[&str] = &[$($name,)*];
        static COUNTS: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
    };
}
counts! {
    // Playback ran out, for how long, and the blocks decoded, filling included: also without a trial, to compare.
    AudioEmpty "audio_empty",
    AudioDecoded "audio_blocks",
    AudioQuietMs "audio_quiet_ms",
    // audio51, see audio.rs: blocks asked for, those that came too late, the sound
    // made up, and the most of it that losses had not paid back.
    AudioFillAsked "audio51_asked",
    AudioFillUnused "audio51_unused",
    AudioFillMs "audio51_fill_ms",
    AudioOwedMaxMs "audio51_owed_max_ms",
    // Pictures that the decoder presented, those that shared a refresh with the one
    // before, and their wait for the next blank: see `estimate`.
    Pictures "present_pictures",
    SameRefreshEst "present_same_refresh_est",
    WaitEstUs "present_wait_est_us",
    WaitEstMaxUs "present_wait_est_max_us",
    // vsync51: handed over for the next blank, decoded unseen for want of a free
    // buffer, calls that failed, and 1 if the trial gave up.
    SyncHanded "vsync51_handed",
    SyncNoBuffer "vsync51_no_buffer",
    SyncFailed "vsync51_failed",
    SyncGaveUp "vsync51_gave_up",
    SyncCallUs "vsync51_call_us",
    SyncCallMaxUs "vsync51_call_max_us",
}

#[inline]
pub(crate) fn add(key: Count, n: u64) {
    if on() {
        COUNTS[key as usize].fetch_add(n, Relaxed);
    }
}
#[inline]
pub(crate) fn max(key: Count, value: u64) {
    if on() {
        COUNTS[key as usize].fetch_max(value, Relaxed);
    }
}

#[inline]
pub(crate) fn get(key: Count) -> u64 {
    COUNTS[key as usize].load(Relaxed)
}

/// One refresh of the panel (59.94 Hz).
const REFRESH_US: u64 = 16_683;
/// When the UI loop last saw the blank counter change, 0 = not yet, and the
/// refresh in which the last picture was presented.
static BLANK_US: AtomicU64 = AtomicU64::new(0);
static LAST_REFRESH: AtomicU64 = AtomicU64::new(0);

/// The UI loop, which polls every 1 ms, has just seen a vertical blank.
pub(crate) fn blank_seen() {
    if on() {
        BLANK_US.store(repair::clock_us(Instant::now()), Relaxed);
    }
}

/// How long something ready at `at` waits for the next blank, in us, and the
/// number of the refresh it falls in. `seen`: when some blank was seen.
fn wait_us(at: u64, seen: u64) -> (u64, u64) {
    // Everything in refreshes since the clock's zero, with the phase of `seen`.
    let at = at + REFRESH_US - seen % REFRESH_US;
    (REFRESH_US - at % REFRESH_US, at / REFRESH_US)
}

/// What a picture presented at `at` costs, or would cost, with `vsync51`: its wait
/// for the blank, and whether the one before it would never be seen. Estimates,
/// kept apart from the ages in the CSV.
pub(crate) fn estimate(at: Instant) {
    let seen = BLANK_US.load(Relaxed);
    if !on() || seen == 0 {
        return;
    }
    let (wait, refresh) = wait_us(repair::clock_us(at), seen);
    add(Count::Pictures, 1);
    add(Count::WaitEstUs, wait);
    max(Count::WaitEstMaxUs, wait);
    if LAST_REFRESH.swap(refresh, Relaxed) == refresh {
        add(Count::SameRefreshEst, 1);
    }
}

/// What one SPS declares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sps {
    /// After cropping.
    size: (u32, u32),
    profile: u8,
    /// The six constraint_set flags, in the high bits as on the wire.
    constraints: u8,
    level: u8,
}

#[derive(Default)]
struct Report {
    trials: String,
    /// `low_delay_mode`, `videodec_config`, and whether the decoder took them.
    decoder: Option<(i32, i32, bool)>,
    /// The session request named 960x540; the control channel did.
    asked: (bool, bool),
    valid: u64,
    invalid: u64,
    ambiguous: u64,
    changes: u64,
    first: Option<Sps>,
    last: Option<Sps>,
}
static REPORT: Mutex<Option<Report>> = Mutex::new(None);
/// There is a report. Without one nothing is counted and no lock is taken.
static ON: AtomicBool = AtomicBool::new(false);

#[inline]
pub(crate) fn on() -> bool {
    ON.load(Relaxed)
}

fn with(f: impl FnOnce(&mut Report)) {
    if !on() {
        return;
    }
    if let Some(report) = REPORT.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        f(report);
    }
}

/// After `lab51::start`, for every session: nothing is left of the one before.
pub(crate) fn start(enabled: bool) {
    ON.store(false, Relaxed);
    for count in COUNTS.iter().chain([&BLANK_US, &LAST_REFRESH]) {
        count.store(0, Relaxed);
    }
    *REPORT.lock().unwrap_or_else(|e| e.into_inner()) =
        enabled.then(|| Report { trials: lab51::describe(), ..Report::default() });
    ON.store(enabled, Release);
}

pub(crate) fn decoder(low_delay: i32, config: i32, accepted: bool) {
    with(|r| r.decoder = Some((low_delay, config, accepted)));
}
pub(crate) fn header_asked(yes: bool) {
    with(|r| r.asked.0 = yes);
}
pub(crate) fn channel_asked(yes: bool) {
    with(|r| r.asked.1 = yes);
}

/// Profile, constraints and level of the only SPS before the picture, also if it
/// comes repeated without a change. None if they differ, if one is cut short, or
/// if the parser counted others after the picture began.
fn only_sps(mut unit: &[u8], parsed: u32) -> Option<[u8; 3]> {
    let (mut only, mut seen): (Option<&[u8]>, u32) = (None, 0);
    while let Some(at) = unit.windows(3).position(|w| w == [0, 0, 1]) {
        unit = &unit[at + 3..];
        match unit.first()? & 31 {
            // Parameter sets come before the picture: do not walk through it.
            1..=5 => break,
            7 => {
                let end = unit.windows(3).position(|w| w == [0, 0, 1]).unwrap_or(unit.len());
                let mut sps = &unit[..end];
                while let [rest @ .., 0] = sps {
                    sps = rest;
                }
                if only.is_some_and(|other| other != sps) {
                    return None;
                }
                (only, seen) = (Some(sps), seen + 1);
            }
            _ => {}
        }
    }
    (seen == parsed).then_some(only?.get(1..4)?.try_into().ok()?)
}

/// A complete access unit with `parsed` SPS in it. `size`: what the H.264 parser
/// read from the last one, None if it refused it. With more than one different
/// SPS the size and the profile could come from different ones: not reported.
pub(crate) fn sps(unit: &[u8], parsed: u32, size: Option<(u32, u32)>) {
    with(|r| {
        let Some(size) = size else {
            r.invalid += 1;
            return;
        };
        let Some([profile, constraints, level]) = only_sps(unit, parsed) else {
            r.ambiguous += 1;
            return;
        };
        let sps = Sps { size, profile, constraints, level };
        r.valid += 1;
        r.changes += u64::from(r.last.is_some_and(|last| last != sps));
        r.first.get_or_insert(sps);
        r.last = Some(sps);
    });
}

fn profile_name(sps: &Sps) -> &'static str {
    match (sps.profile, sps.constraints & 0x40 != 0) {
        (66, true) => "ConstrainedBaseline",
        (66, false) => "Baseline",
        (77, _) => "Main",
        (88, _) => "Extended",
        (100, _) => "High",
        _ => "Other",
    }
}

fn text(report: &Report) -> String {
    let mut out = format!("stream51=1\n{}", report.trials);
    if let Some((low_delay, config, accepted)) = report.decoder {
        let _ = writeln!(out, "low_delay={low_delay}\nvideodec_config={config}\nlow_delay_accepted={}", u8::from(accepted));
    }
    let _ = writeln!(out, "asked540_session={}\nasked540_channel={}", u8::from(report.asked.0), u8::from(report.asked.1));
    let _ = writeln!(out, "sps_valid={}\nsps_invalid={}\nsps_ambiguous={}\nsps_changes={}", report.valid, report.invalid, report.ambiguous, report.changes);
    for (name, sps) in [("first", report.first), ("last", report.last)] {
        // Without an SPS there is no size to tell: not 1280x720, as in the CSV.
        let Some(s) = sps else {
            let _ = writeln!(out, "sps_{name}=none");
            continue;
        };
        let _ = writeln!(
            out, "sps_{name}={}x{} profile={}({}) constraints=0x{:02x} level={}.{}",
            s.size.0, s.size.1, s.profile, profile_name(&s), s.constraints, s.level / 10, s.level % 10
        );
    }
    for (name, count) in NAMES.iter().zip(&COUNTS) {
        let _ = writeln!(out, "{name}={}", count.load(Relaxed));
    }
    out
}

/// Writes and closes the report. Nothing without one.
pub(crate) fn flush() {
    if !ON.swap(false, AcqRel) {
        return;
    }
    let Some(report) = REPORT.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    let _ = std::fs::create_dir_all(DIR);
    if let Err(error) = std::fs::write(FILE, text(&report)) {
        eprintln!("stream51: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(sps: &[u8]) -> Vec<u8> {
        [&[0, 0, 0, 1, 9, 0x10, 0, 0, 0, 1][..], sps, &[0, 0, 0, 1, 0x68, 1, 0, 0, 1, 0x65, 0x88]].concat()
    }
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn now() -> String {
        text(REPORT.lock().unwrap().as_ref().unwrap())
    }

    #[test]
    fn reads_profile_constraints_and_level_of_the_received_sps() {
        let (main, high) = ([0x67, 77, 0x40, 32, 9], [0x67, 100, 0, 32, 9]);
        let two = |a: &[u8], b: &[u8]| unit(&[a, &[0, 0, 0, 1], b].concat());
        assert_eq!(only_sps(&unit(&main), 1), Some([77, 0x40, 32]));
        assert_eq!(only_sps(&two(&main, &main), 2), Some([77, 0x40, 32]), "repeated");
        assert_eq!(only_sps(&two(&main, &high), 2), None, "which one gave the size?");
        assert_eq!(only_sps(&unit(&main), 2), None, "another one after the picture began");
        assert_eq!(only_sps(&[0, 0, 1, 0x67, 100, 4], 1), None, "cut short");
        assert_eq!(only_sps(&[0, 0, 1, 0x65, 0, 0, 1, 0x67, 100, 0, 32], 1), None, "not inside the picture");
        assert_eq!(only_sps(&[], 1), None);
    }

    #[test]
    fn tells_a_real_720p_from_no_sps_and_counts_changes() {
        let _lock = lock();
        lab51::force(false, false, false);
        start(true);
        let none = now();
        assert!(none.contains("sps_valid=0\n") && none.contains("sps_first=none\n") && !none.contains("1280"), "{none}");
        let full = unit(&[0x67, 100, 0, 32, 1]);
        sps(&full, 1, Some((1280, 720)));
        sps(&full, 1, Some((1280, 720)));
        sps(&full, 1, None);
        sps(&unit(&[0x67, 77, 0x40, 32, 1]), 1, Some((960, 540)));
        let seen = now();
        for line in [
            "sps_valid=3", "sps_invalid=1", "sps_changes=1",
            "sps_first=1280x720 profile=100(High) constraints=0x00 level=3.2",
            "sps_last=960x540 profile=77(Main) constraints=0x40 level=3.2",
        ] {
            assert!(seen.lines().any(|l| l == line), "{line}: {seen}");
        }
        // The next session inherits nothing, and a session without Lab reports nothing.
        add(Count::AudioFillMs, 3);
        start(true);
        assert_eq!(now(), none);
        start(false);
        sps(&full, 1, Some((1280, 720)));
        add(Count::AudioEmpty, 1);
        assert!(get(Count::AudioEmpty) == 0 && !on());
        assert!(REPORT.lock().unwrap().is_none());
    }

    #[test]
    fn the_wait_is_never_over_one_refresh_and_counts_shared_ones() {
        for seen in [0, 1, 16_682, 16_683, 5_000_000] {
            for at in (seen..seen + 60_000).step_by(37) {
                let (wait, _) = wait_us(at, seen);
                assert!((1..=REFRESH_US).contains(&wait));
                assert_eq!((at + wait - seen) % REFRESH_US, 0);
            }
        }
        assert_eq!(wait_us(100_000, 100_000).1, wait_us(116_682, 100_000).1);
        assert_eq!(wait_us(100_000, 100_000).1 + 1, wait_us(116_683, 100_000).1);
        let _lock = lock();
        lab51::force(false, false, false);
        start(false);
        blank_seen();
        estimate(Instant::now());
        start(true);
        // Nothing before the first blank of this session, whatever came before.
        estimate(Instant::now());
        assert_eq!((get(Count::Pictures), get(Count::WaitEstUs)), (0, 0));
        blank_seen();
        let at = Instant::now();
        estimate(at);
        estimate(at);
        assert_eq!((get(Count::Pictures), get(Count::SameRefreshEst)), (2, 1));
        assert!(get(Count::WaitEstUs) == 2 * get(Count::WaitEstMaxUs) && get(Count::WaitEstUs) > 0);
        start(true);
        assert_eq!((BLANK_US.load(Relaxed), LAST_REFRESH.load(Relaxed)), (0, 0));
        start(false);
    }

    /// What the trial would cost at 60 pictures a second. Arrival and decoding vary;
    /// the phase between the console and the panel drifts through every value.
    #[test]
    fn the_cost_at_60_fps_in_the_model() {
        let mut random = 1u32;
        let mut below = |n: u64| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            u64::from(random >> 8) % n
        };
        for spread in [0u64, 2_000, 5_000, 8_000, 16_000] {
            let (mut waits, mut same, mut last, mut previous) = (vec![], 0, u64::MAX, 0);
            for i in 0..60_000u64 {
                let at = (i * 16_667 + below(spread + 1)).max(previous + 2_000);
                previous = at;
                // The source at 60.00 and the panel at 59.94 drift by themselves.
                let (wait, refresh) = wait_us(at, 0);
                waits.push(wait);
                same += u64::from(refresh == last);
                last = refresh;
            }
            let n = waits.len();
            let mean = waits.iter().sum::<u64>() / n as u64;
            waits.sort_unstable();
            eprintln!("spread {spread:>6} us: wait mean {mean} p95 {} us, unseen {:.2} of 60 pictures/s", waits[n * 95 / 100], same as f64 * 60. / n as f64);
            assert!((7_000..10_000).contains(&mean));
        }
    }
}
