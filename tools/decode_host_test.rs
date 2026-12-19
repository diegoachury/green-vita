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
#[path = "../src/streaming/video/worker.rs"]
mod worker;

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
            true
        }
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
        (0, 0)
    }
}
impl DirectVideoOutput {
    fn lock_decode_target(&self) -> Option<DirectVideoTargetGuard<'_>> {
        let target = VideoTextureTarget { ptr: 0, pitch: 0, capacity: 0 };
        (!self.no_target.load(SeqCst)).then_some(DirectVideoTargetGuard { target, owner: self })
    }
    fn lock_present_target(&self) -> Option<DirectVideoTargetGuard<'_>> {
        self.lock_decode_target()
    }
    fn lock_scratch_target(&self) -> Option<DirectVideoTargetGuard<'_>> {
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
