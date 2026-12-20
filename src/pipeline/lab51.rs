//! greenvita-51 Lab switches and counters. Off in every ordinary build and
//! session: then each call is one relaxed load.
//!
//! The markers in the application data directory,  are read once, when a session
//! starts, and only their existence counts:
//! - `observe51.on`: the counters below. `plc51.on` and `pli51.on` need it.
//! - `plc51.on`: conceal lost audio. `pli51.on`: defer a PLI after damage.
//! - `recover51.on`: offer again a PLI that the cooldown dropped, see
//!   recover51.rs.
//! - `540p51.on`: ask the console for 960x540, see `PANEL`.
//! - `audio51.on`: make up sound just before playback runs out, see audio.rs.
//! - `vsync51.on`: change the picture at the vertical blank, see sync_present.rs.
//!
//! `recover51.on` and the last three are for Balance only and work without
//! `observe51.on`. With two changes present none runs, so a session never mixes them.
//!
//! Counters never lock and never touch the disk.
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*};

const DIR: &str = super::identity::data_path!("");

const OBSERVE: u8 = 1;
const PLC: u8 = 2;
const PLI: u8 = 4;
const RECOVER: u8 = 8;
const SIZE: u8 = 16;
const AUDIO: u8 = 32;
const VSYNC: u8 = 64;
static FLAGS: AtomicU8 = AtomicU8::new(0);
/// Two or more changes were asked for and none runs.
static CONFLICT: AtomicBool = AtomicBool::new(false);

/// Every change to the stream, with its marker. Only one may run.
const CHANGES: [(&str, u8); 6] = [
    ("plc51.on", PLC), ("pli51.on", PLI), ("recover51.on", RECOVER),
    ("540p51.on", SIZE), ("audio51.on", AUDIO), ("vsync51.on", VSYNC),
];

/// What `540p51.on` asks for: the panel's width at 16:9. The decoder stays ready
/// for 1280x720 and the offer keeps its level, so a console that ignores the
/// request plays as always.
pub(crate) const PANEL: (u32, u32) = (960, 540);

const KNOWN: u8 = 1;
const DIRECT: u8 = 2;
const MENU: u8 = 4;
/// What the shell shows now; 0 until it says so in this session.
static ROUTE: AtomicU8 = AtomicU8::new(0);

/// Every counter once, with its CSV name, in CSV order.
macro_rules! keys {
    ($($key:ident $name:literal,)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Key { $($key,)* }
        const NAMES: &[&str] = &[$($name,)*];
        static COUNTS: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];
    };
}
keys! {
    RouteToSdl "route_to_sdl",
    RouteToDirect "route_to_direct",
    MenuEnter "menu_enter",
    MenuExit "menu_exit",
    // Presentations whose age came from a real arrival time. With 0 here the
    // row's shown_age_us is missing, not zero.
    AgeValid "age_valid",
    WorkerWaitMaxUs "worker_wait_max_us",
    TraceMissed "trace_missed",
    TraceTrimmed "trace_trimmed",
    AudioLost "audio_lost",
    AudioLate "audio_late",
    AudioLocalDrop "audio_local_drop",
    AudioEmpty "audio_empty",
    AudioClear "audio_clear",
    AudioLostMs "audio_lost_ms",
    AudioPlcMs "audio_plc_ms",
    AudioHoldMaxUs "audio_hold_max_us",
    AudioAmbiguous "audio_ambiguous",
    VideoGapAmbiguous "video_gap_ambiguous",
    DamageEpisodes "damage_episodes",
    DamageBursts "damage_bursts",
    DamageRunMax "damage_run_max",
    PliDeferred "pli_deferred",
    PliDelayMaxUs "pli_delay_max_us",
}

/// Totals of the `recover51` trial. Not CSV columns: they end the footer of
/// recovery.csv, with or without `observe51.on`.
static REASK_KEPT: AtomicU32 = AtomicU32::new(0);
/// Taken by the WebRTC engine. It does not prove that the socket sent them.
static REASK_SENT: AtomicU32 = AtomicU32::new(0);

/// CSV columns added after the 187 of 0.5.50.
pub(crate) const COLUMNS: usize = 5 + NAMES.len();

/// Starts a session: clean counters, unknown route, markers read again.
/// `allowed` is the Lab build together with the xHome observation setting.
/// `trial`: the profile is the one the trials may change (Balance, alone).
pub(crate) fn start(allowed: bool, trial: bool) {
    start_in(Path::new(DIR), allowed, trial);
}

fn start_in(dir: &Path, allowed: bool, trial: bool) {
    FLAGS.store(0, Release);
    CONFLICT.store(false, Relaxed);
    REASK_KEPT.store(0, Relaxed);
    REASK_SENT.store(0, Relaxed);
    for count in &COUNTS {
        count.store(0, Relaxed);
    }
    ROUTE.store(0, Relaxed);
    if !allowed {
        return;
    }
    let (flags, conflict) = read(dir, trial);
    if conflict {
        eprintln!("lab51: only one change at a time; all stay off");
    }
    CONFLICT.store(conflict, Relaxed);
    FLAGS.store(flags, Release);
}

/// The switches that the markers ask for, and whether they exclude each other.
fn read(dir: &Path, trial: bool) -> (u8, bool) {
    let on = |name: &str| dir.join(name).try_exists().unwrap_or(false);
    let observe = if on("observe51.on") { OBSERVE } else { 0 };
    let (mut change, mut found) = (0, 0);
    for (name, flag) in CHANGES {
        let balance_only = !matches!(flag, PLC | PLI);
        // Outside Balance these mean nothing, so they exclude nothing.
        if (trial || !balance_only) && on(name) {
            found += 1;
            change = if balance_only || observe != 0 { flag } else { 0 };
        }
    }
    (observe | if found == 1 { change } else { 0 }, found > 1)
}

/// Before the session exists, for the request that creates it: will `540p51`
/// run? `start` decides again for everything that comes after.
pub(crate) fn asks_for_panel(trial: bool) -> bool {
    trial && read(Path::new(DIR), trial).0 & SIZE != 0
}

/// Right after `start`. The request that created the session already decided on
/// `540p51`; the markers may have changed since. If it named 960x540, no other
/// change may join, whatever the markers say now. If it did not, this is not 540p.
pub(crate) fn settle_panel(asked: bool) {
    let flags = FLAGS.load(Relaxed);
    let settled = if asked { flags & OBSERVE | SIZE } else { flags & !SIZE };
    if asked && flags != settled {
        eprintln!("lab51: the markers changed while connecting; only 540p51 runs");
        CONFLICT.store(true, Relaxed);
    }
    FLAGS.store(settled, Release);
}

/// The decoder did not take its low-delay mode, and without it it holds pictures
/// at that size. The other changes stay off.
pub(crate) fn withdraw_panel() {
    FLAGS.fetch_and(!SIZE, Release);
}

/// `vsync51` stops for the rest of the session: the display did not answer.
pub(crate) fn withdraw_vsync() {
    FLAGS.fetch_and(!VSYNC, Release);
}

/// Switches of this session for `stream51.txt`.
pub(crate) fn describe() -> String {
    let flags = FLAGS.load(Relaxed);
    let mut out = format!("observe51={}\n", flags & OBSERVE);
    for (name, flag) in CHANGES {
        out += &format!("{}={}\n", name.trim_end_matches(".on"), u8::from(flags & flag != 0));
    }
    out + &format!("conflict={}\n", u8::from(CONFLICT.load(Relaxed)))
}

#[inline]
fn has(flag: u8) -> bool {
    FLAGS.load(Relaxed) & flag != 0
}
#[inline]
pub(crate) fn enabled() -> bool {
    has(OBSERVE)
}
#[inline]
pub(crate) fn plc() -> bool {
    has(PLC)
}
#[inline]
pub(crate) fn defer_pli() -> bool {
    has(PLI)
}
#[inline]
pub(crate) fn recover() -> bool {
    has(RECOVER)
}
/// The size to ask for on the control channel, None = the usual one.
#[inline]
pub(crate) fn panel() -> Option<(u32, u32)> {
    has(SIZE).then_some(PANEL)
}
#[inline]
pub(crate) fn audio() -> bool {
    has(AUDIO)
}
/// The receiver marks certain losses for the player.
#[inline]
pub(crate) fn marks_losses() -> bool {
    has(PLC | AUDIO)
}
#[inline]
pub(crate) fn vsync() -> bool {
    has(VSYNC)
}

pub(crate) fn reask_kept() {
    REASK_KEPT.fetch_add(1, Relaxed);
}
pub(crate) fn reask_sent() {
    REASK_SENT.fetch_add(1, Relaxed);
}
/// Requests that the `recover51` trial kept and asked for in this session.
pub(crate) fn reasks() -> (u32, u32) {
    (REASK_KEPT.load(Relaxed), REASK_SENT.load(Relaxed))
}

/// Adds to a per-window count.
#[inline]
pub(crate) fn add(key: Key, n: u64) {
    if enabled() {
        COUNTS[key as usize].fetch_add(n, Relaxed);
    }
}

/// Raises a per-window maximum.
#[inline]
pub(crate) fn max(key: Key, value: u64) {
    if enabled() {
        COUNTS[key as usize].fetch_max(value, Relaxed);
    }
}

/// What is on screen now. `direct`: the decoder publishes the picture itself,
/// not SDL. Transitions are counted by the caller, with the `Route*` and
/// `Menu*` keys.
#[inline]
pub(crate) fn route(direct: bool, menu: bool) {
    if enabled() {
        let state = KNOWN | if direct { DIRECT } else { 0 } | if menu { MENU } else { 0 };
        ROUTE.store(state, Relaxed);
    }
}

/// One CSV window. The default is a window that observed nothing.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Window {
    observe: bool,
    plc: bool,
    pli: bool,
    /// None until the shell reports it: written as -1.
    direct: Option<bool>,
    menu: Option<bool>,
    counts: [u64; NAMES.len()],
}

/// Takes the window's counts and leaves them at zero. Called once per CSV row,
/// so every increment lands in exactly one row.
pub(crate) fn take() -> Window {
    let flags = FLAGS.load(Acquire);
    if flags & OBSERVE == 0 {
        return Window::default();
    }
    let route = ROUTE.load(Relaxed);
    let state = |bit: u8| (route & KNOWN != 0).then_some(route & bit != 0);
    Window {
        observe: true,
        plc: flags & PLC != 0,
        pli: flags & PLI != 0,
        direct: state(DIRECT),
        menu: state(MENU),
        counts: std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed)),
    }
}

impl Window {
    /// Name and value of each added column, in CSV order.
    pub(crate) fn columns(&self) -> [(&'static str, i64); COLUMNS] {
        let state = |s: Option<bool>| s.map_or(-1, i64::from);
        std::array::from_fn(|i| match i {
            0 => ("observe51", i64::from(self.observe)),
            1 => ("plc51", i64::from(self.plc)),
            2 => ("pli51", i64::from(self.pli)),
            3 => ("direct51", state(self.direct)),
            4 => ("menu51", state(self.menu)),
            _ => (NAMES[i - 5], self.counts[i - 5] as i64),
        })
    }
}

/// The flags and counters are global: every test that starts a session takes this.
#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Sets the switches without the markers, for tests of the modules that use them.
#[cfg(test)]
pub(crate) fn force(observe: bool, plc: bool, pli: bool) {
    start(false, false);
    let bit = |on: bool, flag: u8| if on { flag } else { 0 };
    FLAGS.store(bit(observe, OBSERVE) | bit(plc, PLC) | bit(pli, PLI), Release);
}

/// Adds or removes the `recover51` trial, keeping the other switches. `start`
/// and `force` remove it, so call this after them and after making a session.
#[cfg(test)]
pub(crate) fn force_recover(on: bool) {
    if on { FLAGS.fetch_or(RECOVER, Release) } else { FLAGS.fetch_and(!RECOVER, Release) };
}

/// Runs one of the new trials alone, for the tests of its module.
#[cfg(test)]
pub(crate) fn force_trial(name: &str) {
    start(false, false);
    FLAGS.store(CHANGES.iter().find(|(n, _)| *n == name).unwrap().1, Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Markers(std::path::PathBuf);
    impl Markers {
        fn new(test: &str, names: &[&str]) -> Self {
            let dir = std::env::temp_dir().join(format!("lab51-{}-{test}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            for name in names {
                std::fs::write(dir.join(name), "").unwrap();
            }
            Self(dir)
        }
    }
    impl Drop for Markers {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn value(window: &Window, name: &str) -> i64 {
        window.columns().iter().find(|(n, _)| *n == name).unwrap().1
    }

    #[test]
    fn markers_decide_and_the_two_changes_exclude_each_other() {
        let _lock = lock();
        let (o, c, i) = ("observe51.on", "plc51.on", "pli51.on");
        for (n, (names, expected)) in [
            (vec![], (false, false, false)),
            (vec![c], (false, false, false)),
            (vec![i], (false, false, false)),
            (vec![c, i], (false, false, false)),
            (vec![o], (true, false, false)),
            (vec![o, c], (true, true, false)),
            (vec![o, i], (true, false, true)),
            (vec![o, c, i], (true, false, false)),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = Markers::new(&format!("markers{n}"), &names);
            // The profile `recover51` may change behaves as any other without it.
            for trial in [false, true] {
                start_in(&dir.0, true, trial);
                assert_eq!((enabled(), plc(), defer_pli(), recover()), (expected.0, expected.1, expected.2, false), "{names:?}");
                // Not Lab, or not an observed xHome session: markers mean nothing.
                start_in(&dir.0, false, trial);
                assert_eq!(FLAGS.load(Relaxed), 0, "{names:?}");
            }
        }
        start_in(Path::new("/nonexistent/lab51"), true, true);
        assert_eq!(FLAGS.load(Relaxed), 0);
    }

    /// Every combination of the four markers, in and out of Balance.
    #[test]
    fn recover51_runs_alone_with_or_without_observation() {
        let _lock = lock();
        let files = ["observe51.on", "plc51.on", "pli51.on", "recover51.on"];
        for mask in 0..16u8 {
            let names: Vec<_> = (0..4).filter(|i| mask & 1 << i != 0).map(|i| files[i]).collect();
            let dir = Markers::new(&format!("recover{mask}"), &names);
            for trial in [false, true] {
                start_in(&dir.0, true, trial);
                let observe = mask & 1;
                let change = match (mask >> 1, trial) {
                    (0b001, _) | (0b101, false) => PLC * observe,
                    (0b010, _) | (0b110, false) => PLI * observe,
                    (0b100, true) => RECOVER,
                    _ => 0,
                };
                assert_eq!(FLAGS.load(Relaxed), observe | change, "{names:?} balance={trial}");
                start_in(&dir.0, false, trial);
                assert_eq!(FLAGS.load(Relaxed), 0, "{names:?} balance={trial}");
            }
        }
        start(false, false);
    }

    /// Every combination of the seven markers, in and out of Balance.
    #[test]
    fn one_change_at_a_time_and_the_new_ones_only_in_balance() {
        let _lock = lock();
        let dir = Markers::new("seven", &[]);
        for mask in 0..128u8 {
            let here = |i: usize| mask >> i & 1 != 0;
            for (i, name) in CHANGES.iter().map(|c| c.0).chain(["observe51.on"]).enumerate() {
                let path = dir.0.join(name);
                if here(i) { std::fs::write(path, "").unwrap() } else { let _ = std::fs::remove_file(path); }
            }
            for trial in [false, true] {
                start_in(&dir.0, true, trial);
                let asked: Vec<usize> = (0..6).filter(|i| here(*i) && (trial || *i < 2)).collect();
                let expected = match asked[..] {
                    [i] if i >= 2 || here(6) => CHANGES[i].1,
                    _ => 0,
                };
                assert_eq!(FLAGS.load(Relaxed), expected | u8::from(here(6)), "{mask:07b} {trial}");
                assert_eq!(CONFLICT.load(Relaxed), asked.len() > 1, "{mask:07b} {trial}");
                assert_eq!(panel(), (expected == SIZE).then_some((960, 540)));
                assert_eq!((audio(), vsync()), (expected == AUDIO, expected == VSYNC));
                // Nothing is left for a session that is not Lab, home or observed.
                start_in(&dir.0, false, trial);
                assert_eq!((FLAGS.load(Relaxed), CONFLICT.load(Relaxed), panel()), (0, false, None));
            }
        }
    }

    /// The marker is changed between the request and the RTC session.
    #[test]
    fn a_session_requested_at_540_never_mixes_with_another_change() {
        let _lock = lock();
        let dir = Markers::new("settled", &[]);
        let sets: [&[&str]; 8] = [
            &[], &["540p51.on"], &["audio51.on"], &["vsync51.on"], &["recover51.on"],
            &["540p51.on", "audio51.on"], &["observe51.on", "plc51.on"], &["observe51.on", "pli51.on"],
        ];
        for names in sets {
            for file in CHANGES.iter().map(|c| c.0).chain(["observe51.on"]) {
                let path = dir.0.join(file);
                if names.contains(&file) { std::fs::write(path, "").unwrap() } else { let _ = std::fs::remove_file(path); }
            }
            let observe = u8::from(names.contains(&"observe51.on"));
            start_in(&dir.0, true, true);
            settle_panel(true);
            assert_eq!(FLAGS.load(Relaxed), SIZE | observe, "{names:?}");
            assert_eq!(CONFLICT.load(Relaxed), names != ["540p51.on"], "{names:?}");
            withdraw_panel();
            assert_eq!(FLAGS.load(Relaxed), observe, "{names:?}: the rest stays off");
            start_in(&dir.0, true, true);
            let before = FLAGS.load(Relaxed);
            settle_panel(false);
            assert_eq!(FLAGS.load(Relaxed), before & !SIZE, "{names:?}");
        }
        start(false, false);
    }

    #[test]
    fn a_withdrawn_request_leaves_the_other_switches() {
        let _lock = lock();
        let dir = Markers::new("withdrawn", &["observe51.on", "540p51.on"]);
        start_in(&dir.0, true, true);
        assert!(panel().is_some() && describe().contains("540p51=1\n"));
        withdraw_panel();
        assert!(panel().is_none() && enabled() && describe().contains("540p51=0\n"));
        start(false, false);
    }

    #[test]
    fn recover51_adds_nothing_to_the_csv_and_starts_clean() {
        let _lock = lock();
        force(false, false, false);
        force_recover(true);
        reask_kept();
        reask_sent();
        assert!(recover() && !enabled());
        assert_eq!((reasks(), take()), ((1, 1), Window::default()));
        force(true, false, false);
        assert_eq!((recover(), reasks()), (false, (0, 0)));
        force(false, false, false);
    }

    #[test]
    fn markers_are_read_only_at_the_start() {
        let _lock = lock();
        let dir = Markers::new("start-only", &["observe51.on"]);
        start_in(&dir.0, true, false);
        std::fs::write(dir.0.join("plc51.on"), "").unwrap();
        std::fs::remove_file(dir.0.join("observe51.on")).unwrap();
        assert!(enabled() && !plc());
        start_in(&dir.0, true, false);
        assert!(!enabled() && !plc());
    }

    #[test]
    fn off_records_nothing() {
        let _lock = lock();
        force(false, false, false);
        add(Key::AudioLost, 3);
        max(Key::PliDelayMaxUs, 9);
        route(true, true);
        assert!(COUNTS.iter().all(|n| n.load(Relaxed) == 0));
        assert_eq!(ROUTE.load(Relaxed), 0);
        assert_eq!(take(), Window::default());
    }

    #[test]
    fn each_window_is_taken_once_and_sessions_start_clean() {
        let _lock = lock();
        force(true, false, false);
        assert_eq!((value(&take(), "direct51"), value(&take(), "menu51")), (-1, -1));
        add(Key::RouteToSdl, 1);
        add(Key::AudioLost, 2);
        add(Key::AudioLost, 3);
        max(Key::DamageRunMax, 4);
        max(Key::DamageRunMax, 2);
        route(false, true);
        let window = take();
        for (name, expected) in [
            ("observe51", 1), ("plc51", 0), ("pli51", 0), ("direct51", 0), ("menu51", 1),
            ("route_to_sdl", 1), ("audio_lost", 5), ("damage_run_max", 4), ("audio_late", 0),
        ] {
            assert_eq!(value(&window, name), expected, "{name}");
        }
        // Counts restart; the state on screen stays.
        let next = take();
        assert_eq!((value(&next, "audio_lost"), value(&next, "damage_run_max")), (0, 0));
        assert_eq!((value(&next, "direct51"), value(&next, "menu51")), (0, 1));
        add(Key::PliDeferred, 7);
        force(true, false, false);
        let fresh = take();
        assert_eq!((value(&fresh, "pli_deferred"), value(&fresh, "menu51")), (0, -1));
        force(false, false, false);
    }

    #[test]
    fn concurrent_increments_land_in_exactly_one_window() {
        let _lock = lock();
        force(true, false, false);
        let mut total = 0;
        std::thread::scope(|s| {
            let workers: Vec<_> = (0..4)
                .map(|_| s.spawn(|| (0..50_000).for_each(|_| add(Key::AgeValid, 1))))
                .collect();
            while !workers.iter().all(|w| w.is_finished()) {
                total += value(&take(), "age_valid");
            }
        });
        total += value(&take(), "age_valid");
        assert_eq!(total, 200_000);
        force(false, false, false);
    }
}
