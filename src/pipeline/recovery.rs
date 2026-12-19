//! Lab-only recovery trace. No strings, blocking locks or file writes per frame.
//! Relative microseconds across the RTC and decode threads. The CSV is produced
//! only at session teardown. RTP timestamps use the video stream's 90 kHz clock.
use std::io::{self, Write};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering::*},
};
use std::time::Instant;

// Declared here so `rustc --test src/pipeline/recovery.rs` runs their tests.
#[path = "idr_orphans.rs"]
pub(crate) mod idr_orphans;
#[path = "idr_wait.rs"]
pub(crate) mod idr_wait;
#[path = "repair.rs"]
pub(crate) mod repair;

const LIMIT: usize = 8192;
const WINDOW_US: u64 = 90_000_000;
#[derive(Clone, Copy, Debug)]
pub(crate) enum Kind {
    IdArrival,
    IdQueued,
    Rejected,
    IdRejected,
    Held,
    Cooldown,
    PliQueued,
    PliFailed,
    /// The PLI above was asked for by `idr_wait`, not by a packet.
    PliRetry,
    /// An IDR larger than the decoder accepts. Value: its width.
    IdIncompatible,
    /// An admitted IDR the decoder never took (error or no target).
    IdLost,
    /// First sign of an episode. Value: `repair::Origin`.
    RepairOpen,
    Decoded,
    IdDecoded,
    DecodeError,
}
struct Event {
    us: u64,
    kind: Kind,
    rtp: u32,
    value: u32,
}
struct Trace {
    start: Instant,
    rows: Vec<Event>,
}
static ACTIVE: AtomicBool = AtomicBool::new(false);
static MISSED: AtomicU32 = AtomicU32::new(0);
static HISTORY: Mutex<Option<Trace>> = Mutex::new(None);

pub(crate) fn start(enabled: bool) {
    ACTIVE.store(false, Release);
    let mut guard = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    *guard = enabled.then(|| Trace {
        start: Instant::now(),
        rows: Vec::with_capacity(LIMIT),
    });
    MISSED.store(0, Relaxed);
    ACTIVE.store(enabled, Release);
}

pub(crate) fn note(kind: Kind, rtp: u32, value: u32) {
    if !ACTIVE.load(Acquire) {
        return;
    }
    let now = Instant::now();
    let Ok(mut guard) = HISTORY.try_lock() else {
        MISSED.fetch_add(1, Relaxed);
        return;
    };
    let Some(trace) = guard.as_mut() else { return };
    let us = now.saturating_duration_since(trace.start).as_micros() as u64;
    if us >= WINDOW_US || trace.rows.len() >= LIMIT {
        ACTIVE.store(false, Release);
        return;
    }
    trace.rows.push(Event {
        us,
        kind,
        rtp,
        value,
    });
}

fn export(mut out: impl Write, trace: Trace, missed: u32) -> io::Result<()> {
    writeln!(out, "us,event,rtp,value")?;
    for e in &trace.rows {
        writeln!(out, "{},{:?},{},{}", e.us, e.kind, e.rtp, e.value)?;
    }
    writeln!(
        out,
        "// missed={missed} full={} window_us={WINDOW_US}",
        trace.rows.len() == LIMIT
    )?;
    out.flush()
}
pub(crate) fn flush() {
    ACTIVE.store(false, Release);
    let Some(trace) = HISTORY.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let missed = MISSED.load(Relaxed);
    let path = "ux0:data/greenvita-lab/recovery.csv";
    if let Err(e) =
        std::fs::File::create(path).and_then(|f| export(io::BufWriter::new(f), trace, missed))
    {
        eprintln!("Recovery trace: {e}");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_is_optional_bounded_and_nonblocking() {
        start(false);
        note(Kind::Held, 0, 0);
        assert!(HISTORY.lock().unwrap().is_none());
        start(true);
        {
            let _lock = HISTORY.lock().unwrap();
            note(Kind::IdArrival, 1, 0);
        }
        assert_eq!(MISSED.load(Relaxed), 1);
        note(Kind::IdQueued, u32::MAX, 4);
        note(Kind::Rejected, 450, 6);
        for i in 2..=LIMIT {
            note(Kind::Decoded, i as u32, 11000);
        }
        assert!(!ACTIVE.load(Acquire));
        let trace = HISTORY.lock().unwrap().take().unwrap();
        assert_eq!(trace.rows.len(), LIMIT);
        let mut buf = Vec::new();
        export(&mut buf, trace, 1).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("IdQueued,4294967295,4"));
        assert!(s.contains("Rejected,450,6"));
        assert!(s.contains("missed=1 full=true"));
        start(true);
        assert!(HISTORY.lock().unwrap().as_ref().unwrap().rows.is_empty());
        start(false);
    }
}
