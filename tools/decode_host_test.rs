//! The production decode thread (queue, generations, pacing, results) with a
//! scripted decoder instead of the hardware one.
//!
//! rustc --edition=2024 --test tools/decode_host_test.rs -o /tmp/decode-host
//! /tmp/decode-host --test-threads=1
#![allow(dead_code, unused_imports, unused_mut, unused_variables)]
extern crate self as anyhow;
extern crate self as crossbeam_channel;
extern crate self as tokio;
extern crate self as vitasdk_sys;

#[path = "rtc_host_stubs.rs"]
pub mod stubs;
pub use stubs::{Context, Error, Result, sync};

#[path = "../src/pipeline/decode/mod.rs"]
mod decode;
#[path = "../src/pipeline/media/mod.rs"]
mod media;
#[path = "../src/streaming/video/rtx_timing.rs"]
mod rtx_timing;
#[path = "../src/pipeline/recovery.rs"]
mod recovery;
#[path = "../src/pipeline/xhome.rs"]
mod xhome;
#[path = "../src/pipeline/recording_stats.rs"]
mod recording_stats;
#[path = "../src/pipeline/clock/queue_delay.rs"]
mod queue_delay;
#[path = "../src/streaming/video/drain.rs"]
mod drain;
#[path = "../src/streaming/video/metrics.rs"]
mod metrics;
#[path = "../src/streaming/video/metrics_log.rs"]
mod metrics_log;
#[path = "../src/streaming/video/sync_present.rs"]
mod sync_present;
#[path = "../src/streaming/video/worker.rs"]
mod worker;
const NUM_DISPLAY_TEXTURES: usize = 4;

mod pipeline {
    pub(crate) use crate::{decode, media, recovery, xhome};
    pub(crate) mod recording {
        pub(crate) use crate::recording_stats::Window;
    }
    pub(crate) mod clock {
        pub(crate) use crate::queue_delay;
    }
}
mod streaming {
    pub(crate) mod video {
        pub(crate) use crate::{drain, metrics, metrics_log, rtx_timing, worker};
    }
}
mod shell {
    pub mod direct_present {
        pub static DECODER_PRESENTS: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        pub fn present_target(_: usize, _: u32, _: u32, _: u32, _: u32, _: u32) -> bool {
            CALLS.lock().unwrap().push("now");
            NOW_WORKS.load(std::sync::atomic::Ordering::SeqCst)
        }
        pub fn present_at_blank(_: usize, _: u32, _: u32, _: u32) -> bool {
            CALLS.lock().unwrap().push("blank");
            BLANK_WORKS.load(std::sync::atomic::Ordering::SeqCst)
        }
        pub static NOW_WORKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        pub static BLANK_WORKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
        pub static CALLS: std::sync::Mutex<Vec<&str>> = std::sync::Mutex::new(Vec::new());
    }
}

// ---- crossbeam_channel ---------------------------------------------------------
pub struct Sender<T>(std::sync::mpsc::SyncSender<T>, std::sync::Arc<AtomicUsize>);
pub struct Receiver<T>(std::sync::mpsc::Receiver<T>, std::sync::Arc<AtomicUsize>);
pub use std::sync::mpsc::TrySendError;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
pub enum SendTimeoutError<T> {
    Timeout(T),
    Disconnected(T),
}
pub struct RecvError;
pub fn bounded<T>(n: usize) -> (Sender<T>, Receiver<T>) {
    let ((tx, rx), len) = (std::sync::mpsc::sync_channel(n), std::sync::Arc::new(AtomicUsize::new(0)));
    (Sender(tx, len.clone()), Receiver(rx, len))
}
pub fn unbounded<T>() -> (Sender<T>, Receiver<T>) {
    bounded(1024)
}
impl<T> Sender<T> {
    pub fn len(&self) -> usize {
        self.1.load(SeqCst)
    }
    pub fn try_send(&self, v: T) -> std::result::Result<(), TrySendError<T>> {
        self.1.fetch_add(1, SeqCst);
        self.0.try_send(v).inspect_err(|_| {
            self.1.fetch_sub(1, SeqCst);
        })
    }
    pub fn send(&self, v: T) -> std::result::Result<(), RecvError> {
        self.try_send(v).map_err(|_| RecvError)
    }
    pub fn send_timeout(&self, v: T, _: Duration) -> std::result::Result<(), SendTimeoutError<T>> {
        self.try_send(v).map_err(|e| match e {
            TrySendError::Full(v) => SendTimeoutError::Timeout(v),
            TrySendError::Disconnected(v) => SendTimeoutError::Disconnected(v),
        })
    }
}
impl<T> Receiver<T> {
    pub fn len(&self) -> usize {
        self.1.load(SeqCst)
    }
    fn poll(&self) -> Option<std::result::Result<T, RecvError>> {
        use std::sync::mpsc::TryRecvError;
        match self.0.try_recv() {
            Ok(v) => {
                self.1.fetch_sub(1, SeqCst);
                Some(Ok(v))
            }
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(RecvError)),
        }
    }
}
pub enum Ready<A, B> {
    First(std::result::Result<A, RecvError>),
    Second(std::result::Result<B, RecvError>),
}
pub fn ready<A, B>(a: &Receiver<A>, b: &Receiver<B>) -> Ready<A, B> {
    loop {
        if let Some(v) = a.poll() {
            return Ready::First(v);
        }
        if let Some(v) = b.poll() {
            return Ready::Second(v);
        }
        std::thread::sleep(Duration::from_micros(100));
    }
}
#[macro_export]
macro_rules! select_biased {
    (recv($a:expr) -> $x:ident => $first:expr, recv($b:expr) -> $y:ident => $second:expr $(,)?) => {
        match $crate::ready(&$a, &$b) {
            $crate::Ready::First($x) => $first,
            $crate::Ready::Second($y) => $second,
        }
    };
}

// ---- decoder and display -------------------------------------------------------
use std::sync::Mutex;
use std::time::{Duration, Instant};
mod hud_overlay {
    pub struct Hud;
    impl Hud {
        pub unsafe fn blit(&self, _: usize, _: u32, _: u32, _: u32) {}
    }
    pub fn current() -> Option<Hud> {
        None
    }
}
#[derive(Clone, Copy)]
pub struct VideoTextureTarget {
    ptr: usize,
    pitch: u32,
    capacity: u32,
}
#[derive(Clone, Copy)]
pub struct DecoderConfig;
pub struct DecodedFrame {
    pub texture_index: usize,
    pub generation: u64,
    pub published_at: Instant,
}
#[derive(Default)]
pub struct Shot;
impl Shot {
    fn state(&self) -> u8 {
        0
    }
    unsafe fn capture(&self, _: usize, _: u32, _: u32, _: u32) {}
}
#[derive(Default)]
pub struct DirectVideoOutput {
    shot: Shot,
    no_target: AtomicBool,
    /// Only the scratch buffer is free.
    busy: AtomicBool,
    marked: AtomicUsize,
    decoder_ready: AtomicBool,
    width: u32,
    height: u32,
}
pub struct DirectVideoTargetGuard<'a> {
    target: VideoTextureTarget,
    owner: &'a DirectVideoOutput,
}
impl DirectVideoTargetGuard<'_> {
    fn publish(self) -> (usize, u64) {
        (0, 0)
    }
    fn mark_presented(self) -> (usize, u64) {
        self.owner.marked.fetch_add(1, SeqCst);
        (0, 0)
    }
}
impl DirectVideoOutput {
    fn lock_decode_target(&self) -> Option<DirectVideoTargetGuard<'_>> {
        if self.busy.load(SeqCst) { None } else { self.lock_scratch_target() }
    }
    fn lock_scratch_target(&self) -> Option<DirectVideoTargetGuard<'_>> {
        let target = VideoTextureTarget { ptr: 0, pitch: 0, capacity: 0 };
        (!self.no_target.load(SeqCst)).then_some(DirectVideoTargetGuard { target, owner: self })
    }
    fn lock_present_target(&self) -> Option<DirectVideoTargetGuard<'_>> {
        self.lock_decode_target()
    }
}
mod decoder {
    use super::*;
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum DecodeStatus {
        Parked,
        Picture,
    }
    pub struct HwVideoDecoder(Option<Instant>);
    impl HwVideoDecoder {
        pub fn new(_: DecoderConfig) -> Result<Self> {
            Ok(Self(None))
        }
        pub fn set_next_origin(&mut self, at: Instant) {
            self.0 = Some(at);
        }
        pub fn last_output_origin(&self) -> Option<Instant> {
            self.0
        }
        pub fn restart_in_place(&mut self) -> Result<()> {
            Ok(())
        }
        /// data: [name, milliseconds the call takes, 1 = fails]
        pub fn decode(&mut self, data: &[u8], _: VideoTextureTarget) -> Result<DecodeStatus> {
            DECODED.lock().unwrap().push(data[0]);
            std::thread::sleep(Duration::from_millis(data[1].into()));
            if data[2] == 1 { Err(std::io::Error::other("bad").into()) } else { Ok(DecodeStatus::Picture) }
        }
    }
}
static DECODED: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn worker(safe: bool, out: &std::sync::Arc<DirectVideoOutput>) -> worker::VideoDecodeWorker {
    DECODED.lock().unwrap().clear();
    metrics::reset_session_metrics();
    let w = worker::VideoDecodeWorker::spawn(DecoderConfig, out.clone()).unwrap();
    if safe {
        w.enable_safe_recovery();
    }
    w
}
fn settle() {
    std::thread::sleep(Duration::from_millis(90));
}
fn decoded() -> String {
    String::from_utf8(DECODED.lock().unwrap().clone()).unwrap()
}

/// IDR `X` fails after 40 ms; `p` and `q` are already queued behind it.
fn lose_an_idr(w: &worker::VideoDecodeWorker) {
    assert!(w.submit_access_unit(10, vec![b'X', 40, 1], Some(16_667), true));
    std::thread::sleep(Duration::from_millis(10));
    assert!(w.submit_access_unit(11, vec![b'p', 0, 0], Some(16_667), false));
    assert!(w.submit_access_unit(12, vec![b'q', 0, 0], Some(16_667), false));
    settle();
}

#[test]
fn frames_behind_a_lost_idr_never_reach_the_decoder() {
    for presents in [false, true] {
        shell::direct_present::DECODER_PRESENTS.store(presents, SeqCst);
        let w = worker(true, &Default::default());
        // The RTC thread has not looked yet, and more frames arrive.
        lose_an_idr(&w);
        assert_eq!(decoded(), "X");
        assert_eq!(metrics::METRICS.au_orphaned.load(SeqCst), 2);
        assert!(w.submit_access_unit(20, vec![b'Y', 0, 0], Some(16_667), true));
        settle();
        assert!(w.submit_access_unit(21, vec![b'r', 0, 0], Some(16_667), false));
        settle();
        assert_eq!(decoded(), "XYr");
        assert_eq!(w.take_lost_idr(), Some(10));
        assert_eq!(w.take_lost_idr(), None);
    }
    shell::direct_present::DECODER_PRESENTS.store(false, SeqCst);
}

#[test]
fn a_newer_generation_is_not_held_back() {
    let w = worker(true, &Default::default());
    lose_an_idr(&w);
    w.begin_resync();
    assert!(w.submit_access_unit(30, vec![b'n', 0, 0], Some(16_667), false));
    settle();
    assert_eq!(decoded(), "Xn");
}

#[test]
fn off_decodes_everything_as_before() {
    let w = worker(false, &Default::default());
    lose_an_idr(&w);
    assert_eq!(decoded(), "Xpq");
    assert_eq!(w.take_lost_idr(), None);
    assert_eq!(metrics::METRICS.au_orphaned.load(SeqCst), 0);
}

#[test]
fn an_idr_without_a_texture_is_reported() {
    let out = std::sync::Arc::new(DirectVideoOutput::default());
    let w = worker(true, &out);
    out.no_target.store(true, SeqCst);
    assert!(w.submit_access_unit(40, vec![b'Z', 0, 0], Some(16_667), true));
    settle();
    out.no_target.store(false, SeqCst);
    assert!(w.submit_access_unit(41, vec![b'p', 0, 0], Some(16_667), false));
    settle();
    assert_eq!(decoded(), "");
    assert_eq!(w.take_lost_idr(), Some(40));
}

// ---- greenvita-51 trace --------------------------------------------------------
/// The trace as rows of (event, rtp, value). Empty when it is off.
fn traced() -> Vec<(String, u32, u32)> {
    // `flush` writes to the relative path ux0:data/greenvita-lab.
    let path = "ux0:data/greenvita-lab/recovery.csv";
    std::fs::create_dir_all("ux0:data/greenvita-lab").unwrap();
    let _ = std::fs::remove_file(path);
    recovery::flush();
    let csv = std::fs::read_to_string(path).unwrap_or_default();
    (csv.lines().skip(1).filter(|l| !l.starts_with("//")))
        .map(|l| {
            let f: Vec<_> = l.split(',').collect();
            (f[1].to_owned(), f[2].parse().unwrap(), f[3].parse().unwrap())
        })
        .collect()
}
fn counter(name: &str) -> i64 {
    let window = recovery::lab51::take();
    window.columns().iter().find(|c| c.0 == name).unwrap().1
}

/// Same deliveries, order and game counters with the trace off, as the history
/// and as episodes: lost IDR, full queue, both routes, no texture, resync.
#[test]
fn the_trace_changes_no_delivery() {
    let _lock = recovery::lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let run = |trace: bool, observe: bool, presents: bool| {
        recovery::lab51::force(observe, false, false);
        shell::direct_present::DECODER_PRESENTS.store(presents, SeqCst);
        recovery::start_at(trace, Instant::now());
        let out = std::sync::Arc::new(DirectVideoOutput::default());
        let w = worker(true, &out);
        lose_an_idr(&w);
        let mut taken = vec![w.submit_access_unit(20, vec![b'Y', 60, 0], Some(16_667), true)];
        std::thread::sleep(Duration::from_millis(10));
        for i in 0..12 {
            taken.push(w.submit_access_unit(21 + i, vec![b'a' + i as u8, 0, 0], Some(16_667), false));
        }
        settle();
        settle();
        w.begin_resync();
        out.no_target.store(true, SeqCst);
        taken.push(w.submit_access_unit(40, vec![b'N', 0, 0], Some(16_667), true));
        settle();
        out.no_target.store(false, SeqCst);
        taken.push(w.submit_access_unit(41, vec![b'E', 0, 1], Some(16_667), true));
        settle();
        let lost = w.take_lost_idr();
        let m = metrics::drain_metrics();
        let counts = [m.decoded, m.skipped, m.queue_full, m.au_orphaned, m.au_superseded, m.resyncs, m.au_scratch];
        (decoded(), taken, lost, counts, traced().len())
    };
    for presents in [true, false] {
        let off = run(false, false, presents);
        let history = run(true, false, presents);
        let episodes = run(true, true, presents);
        assert!(off.1.contains(&false), "the queue did fill up");
        assert_eq!((&off.0, &off.1, &off.2, &off.3), (&history.0, &history.1, &history.2, &history.3));
        assert_eq!((&off.0, &off.1, &off.2, &off.3), (&episodes.0, &episodes.1, &episodes.2, &episodes.3));
        assert!(off.4 == 0 && history.4 > 0 && episodes.4 > history.4);
    }
    recovery::lab51::force(false, false, false);
    shell::direct_present::DECODER_PRESENTS.store(false, SeqCst);
}

#[test]
fn the_trace_follows_an_idr_and_its_queue_on_both_routes() {
    let _lock = recovery::lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for direct in [true, false] {
        recovery::lab51::force(true, false, false);
        shell::direct_present::DECODER_PRESENTS.store(direct, SeqCst);
        recovery::start_at(true, Instant::now());
        let w = worker(true, &Default::default());
        assert!(w.submit_access_unit(10, vec![b'X', 40, 0], Some(16_667), true));
        std::thread::sleep(Duration::from_millis(10));
        for rtp in 11..14 {
            assert!(w.submit_access_unit(rtp, vec![b'p', 0, 0], Some(16_667), false));
        }
        settle();
        if !direct {
            let published = w.latest_result.lock().unwrap().take().unwrap().unwrap().published_at;
            recovery::sdl_shown(published);
        }
        assert_eq!(counter("age_valid"), if direct { 4 } else { 0 });
        let rows = traced();
        let of = |kind: &str| -> Vec<_> {
            rows.iter().filter(|r| r.0 == kind).map(|r| (r.1, r.2)).collect()
        };
        assert_eq!(of("Dequeued").len(), 4);
        // Queued behind a 40 ms call for about 30 ms.
        assert!(of("Dequeued")[1].1 >= 20_000, "{rows:?}");
        assert_eq!(of("Backlog")[0], (11, 2));
        assert_eq!(of("IdDecoded").len(), 1);
        let shown = of("IdShown");
        assert!(shown.len() == 1 && shown[0].0 == 10 && shown[0].1 >= 40_000, "{rows:?}");
        assert!(!of("Wait").is_empty(), "{rows:?}");
        assert_eq!(of("Shown").len(), if direct { 4 } else { 0 });
        assert_eq!(of("SdlShown").len(), usize::from(!direct));
    }
    recovery::lab51::force(false, false, false);
    shell::direct_present::DECODER_PRESENTS.store(false, SeqCst);
}

/// `vsync51` in the decode thread: which call shows a picture, what a failure
/// does, and that no picture is skipped when every buffer is in use.
#[test]
fn vsync51_hands_over_for_the_blank_and_never_skips_a_decode() {
    use recovery::{lab51, stream51::{self, Count}};
    use shell::direct_present::{BLANK_WORKS, CALLS, DECODER_PRESENTS, NOW_WORKS};
    let _lock = lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let run = |trial: bool, presents: bool, blank: bool, now: bool, busy: bool| {
        if trial { lab51::force_trial("vsync51.on") } else { lab51::force(false, false, false) }
        stream51::start(true);
        DECODER_PRESENTS.store(presents, SeqCst);
        BLANK_WORKS.store(blank, SeqCst);
        NOW_WORKS.store(now, SeqCst);
        let out = std::sync::Arc::new(DirectVideoOutput::default());
        out.busy.store(busy, SeqCst);
        let w = worker(true, &out);
        decoded();
        CALLS.lock().unwrap().clear();
        assert!(w.submit_access_unit(1, vec![b'A', 0, 0], Some(16_667), true));
        settle();
        assert!(w.submit_access_unit(2, vec![b'b', 0, 0], Some(16_667), false));
        settle();
        let result = (decoded(), std::mem::take(&mut *CALLS.lock().unwrap()).concat(), out.marked.load(SeqCst));
        let counts = [Count::SyncHanded, Count::SyncFailed, Count::SyncNoBuffer].map(stream51::get);
        (result, counts)
    };
    let case = |d: &str, calls: &str, marked| (d.to_owned(), calls.to_owned(), marked);
    // Off: as always, whatever the new call would say.
    assert_eq!(run(false, true, false, false, false), (case("Ab", "nownow", 2), [0, 0, 0]));
    assert_eq!(run(false, true, true, true, true), (case("", "", 0), [0, 0, 0]));
    assert_eq!(run(true, true, true, true, false), (case("Ab", "blankblank", 2), [2, 0, 0]));
    // It refuses: at once, as without the trial.
    assert_eq!(run(true, true, false, true, false), (case("Ab", "blanknowblanknow", 2), [0, 2, 0]));
    // Both refuse: nothing is noted as on screen, and the decoder goes on.
    assert_eq!(run(true, true, false, false, false), (case("Ab", "blanknowblanknow", 0), [0, 2, 0]));
    // No buffer, with the decoder or the UI presenting: decoded, not shown.
    for presents in [true, false] {
        assert_eq!(run(true, presents, true, true, true), (case("Ab", "", 0), [0, 0, 2]));
    }
    // A menu: the UI presents and this thread calls nothing.
    assert_eq!(run(true, false, true, true, false), (case("Ab", "", 0), [0, 0, 0]));
    stream51::start(false);
    lab51::force(false, false, false);
    (DECODER_PRESENTS.store(false, SeqCst), NOW_WORKS.store(true, SeqCst), BLANK_WORKS.store(true, SeqCst));
}

#[path = "../src/identity.rs"]
mod identity;
