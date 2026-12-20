//! Lab-only recovery trace. No strings, blocking locks or file writes per frame.
//! Relative microseconds across every thread. The CSV is produced only at
//! session teardown. RTP timestamps use the video stream's 90 kHz clock.
//!
//! Two modes share one file format and one RAM budget:
//! - history: the first 90 s or 8192 events, as always.
//! - episodes (`lab51::enabled()`): a ring of segments. Trouble freezes the
//!   segments around it, so a later incident cannot run out of room, and the
//!   newest seconds are always kept. Rare marks have a ring of their own.
#[cfg(test)]
#[path = "../identity.rs"]
mod identity;
#[cfg(not(test))]
use crate::identity;
use std::io::{self, Write};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering::*},
};
use std::time::Instant;

// Declared here so `rustc --test src/pipeline/recovery.rs` runs their tests.
#[path = "idr_orphans.rs"]
pub(crate) mod idr_orphans;
#[path = "idr_wait.rs"]
pub(crate) mod idr_wait;
#[path = "recover51.rs"]
pub(crate) mod recover51;
#[path = "repair.rs"]
pub(crate) mod repair;
#[path = "lab51.rs"]
pub(crate) mod lab51;
#[path = "stream51.rs"]
pub(crate) mod stream51;
#[cfg(test)]
#[path = "downlink_lab.rs"]
mod downlink_lab;

const LIMIT: usize = 8192;
const WINDOW_US: u64 = 90_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd)]
#[repr(u8)]
pub(crate) enum Kind {
    IdArrival,
    IdQueued,
    Rejected,
    IdRejected,
    Held,
    Cooldown,
    PliQueued,
    PliFailed,
    /// The PLI above was asked for by `idr_wait`, not by a packet. Value: the
    /// `recover51::Cause` of a request that trial had kept, 0 = neither.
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

    // From here on, only recorded in episode mode.
    /// A PLI left through the socket. Value: datagram bytes.
    PliSent,
    /// The decode thread took an access unit. Value: us since it was queued.
    Dequeued,
    /// Access units still queued behind it, when there are 2 or more.
    Backlog,
    /// The decode thread paused on purpose. Value: measured us.
    Wait,
    /// Direct route: on screen. Value: us since that picture was queued.
    Shown,
    /// Direct route: on screen, but its origin is unknown. Value: 0.
    ShownNoAge,
    /// SDL route: handed to the shell, not on screen yet. Value: as `Shown`,
    /// 0 = unknown origin.
    Published,
    /// SDL route: the shell took the picture. Value: us since `Published`.
    SdlShown,
    /// First picture at or after an IDR. Rtp: the IDR. Value: us since queued.
    IdShown,
    /// No picture for `GAP_US` while the gap still lasts. Value: us so far.
    GapOpen,
    /// The same gap at a later metrics sample. Value: us so far.
    GapHeld,
    /// The picture came back. Value: us the gap lasted.
    GapClosed,
    /// The session ended without a picture for this long. Value: us.
    GapAtEnd,
    /// The shell's routes. Value: 1 = state at the start, 0 = a change.
    RouteToSdl,
    RouteToDirect,
    MenuEnter,
    MenuExit,
    /// Simulated downlink limit. Value: kbps imposed / removed.
    LimitOn,
    LimitOff,
}
impl Kind {
    /// Rare, and needed to read everything else: kept apart from the ring.
    fn is_mark(self) -> bool {
        self >= Kind::GapOpen && self != Kind::GapHeld
    }
    /// How much an episode around this event is worth, in ms of missing
    /// picture. 0 = not a trigger.
    fn severity(self, value: u32) -> u32 {
        use Kind::*;
        match self {
            LimitOff => u32::MAX,
            GapOpen | GapHeld | GapClosed => value / 1000,
            RouteToSdl | RouteToDirect | MenuEnter | MenuExit => (GAP_US / 1000) as u32,
            Rejected | IdRejected | IdLost | DecodeError | RepairOpen => 1,
            _ => 0,
        }
    }
}

/// 48-bit time, so that the marks and the episode ring fit in what 8192 events
/// of 24 bytes used to take.
#[derive(Clone, Copy)]
struct Event {
    us_low: u32,
    rtp: u32,
    value: u32,
    us_high: u16,
    kind: Kind,
}
impl Event {
    fn new(us: u64, kind: Kind, rtp: u32, value: u32) -> Self {
        Self { us_low: us as u32, rtp, value, us_high: (us >> 32) as u16, kind }
    }
    fn us(&self) -> u64 {
        u64::from(self.us_high) << 32 | u64::from(self.us_low)
    }
}

/// A picture missing for this long is a gap (same as `present_gap_250ms`).
const GAP_US: u64 = 250_000;
/// Everything the trace may hold, bookkeeping included.
const BUDGET: usize = 24 * LIMIT;
const _: () = assert!(Ring::ROWS * size_of::<Event>() + size_of::<Ring>() <= BUDGET);
const SEGMENT: usize = 128;
const SEGMENTS: usize = 91;
const MARKS: usize = 512;
/// Full segments kept from before a trigger, and time kept after the last one.
const PREROLL: u32 = 3;
const POST_US: u64 = 1_000_000;
/// An episode ends here at the latest; the newest segments still follow it.
const EPISODE_SEGMENTS: u16 = 16;
/// Segments episodes may hold together. The other 24 are the recent tail.
const FROZEN: usize = SEGMENTS - 24;
/// The last episodes stay whatever happened before. Older ones are ranked by
/// their longest gap.
const LAST_KEPT: usize = 4;
const NONE: u8 = u8::MAX;

#[derive(Clone, Copy)]
struct Segment {
    /// Order of use, 0 = never.
    seq: u32,
    len: u16,
    /// Slot of the episode that froze it.
    episode: u8,
}
#[derive(Clone, Copy, Default)]
struct Episode {
    /// 0 = free slot.
    id: u32,
    severity: u32,
    segments: u16,
    cut: bool,
}
struct Ring {
    segments: [Segment; SEGMENTS],
    /// Every episode holds a segment or is about to take one.
    episodes: [Episode; FROZEN + 1],
    current: usize,
    /// Slot of the episode being recorded.
    active: u8,
    /// The episode of the gap still open is full. Its start is what matters:
    /// nothing more is frozen until a picture returns.
    full_gap: bool,
    post_until: u64,
    episode_count: u32,
    evicted: u32,
    /// Marks written so far; the newest `MARKS` are kept.
    marks: usize,
    /// Events overwritten.
    trimmed: u32,
}
impl Ring {
    const ROWS: usize = SEGMENTS * SEGMENT + MARKS;

    fn new() -> Box<Self> {
        let mut segments = [Segment { seq: 0, len: 0, episode: NONE }; SEGMENTS];
        segments[0].seq = 1;
        Box::new(Self {
            segments,
            episodes: [Episode::default(); FROZEN + 1],
            current: 0,
            active: NONE,
            full_gap: false,
            post_until: 0,
            episode_count: 0,
            evicted: 0,
            marks: 0,
            trimmed: 0,
        })
    }

    fn lose(&mut self, events: usize) {
        self.trimmed += events as u32;
        lab51::add(lab51::Key::TraceTrimmed, events as u64);
    }

    fn push(&mut self, rows: &mut [Event], us: u64, event: Event) {
        let severity = event.kind.severity(event.value);
        let in_gap = GAP.load(Relaxed) != 0;
        self.full_gap &= in_gap;
        if severity > 0 && !self.full_gap {
            self.trigger(severity, us);
        } else if self.active != NONE && us > self.post_until && !in_gap {
            self.active = NONE;
        }
        if event.kind.is_mark() {
            if self.marks >= MARKS {
                self.lose(1);
            }
            rows[SEGMENTS * SEGMENT + self.marks % MARKS] = event;
            self.marks += 1;
            return;
        }
        if usize::from(self.segments[self.current].len) == SEGMENT {
            self.advance();
        }
        let segment = &mut self.segments[self.current];
        rows[self.current * SEGMENT + usize::from(segment.len)] = event;
        segment.len += 1;
    }

    /// Moves to the oldest segment that no episode holds.
    fn advance(&mut self) {
        if self.active != NONE {
            let episode = &mut self.episodes[usize::from(self.active)];
            if episode.segments >= EPISODE_SEGMENTS {
                episode.cut = true;
                self.active = NONE;
                self.full_gap = GAP.load(Relaxed) != 0;
            } else {
                episode.segments += 1;
            }
        }
        self.make_room();
        let seq = self.segments[self.current].seq + 1;
        let oldest = (0..SEGMENTS)
            .filter(|i| *i != self.current && self.segments[*i].episode == NONE)
            .min_by_key(|i| self.segments[*i].seq)
            .expect("the tail is never frozen");
        self.lose(usize::from(self.segments[oldest].len));
        self.segments[oldest] = Segment { seq, len: 0, episode: self.active };
        self.current = oldest;
    }

    fn trigger(&mut self, severity: u32, us: u64) {
        self.post_until = us + POST_US;
        if self.active == NONE {
            let owner = self.segments[self.current].episode;
            if owner != NONE && self.episodes[usize::from(owner)].segments < EPISODE_SEGMENTS {
                // Still in the last segment of the previous one: the same trouble.
                self.active = owner;
            } else {
                self.open();
            }
        }
        let episode = &mut self.episodes[usize::from(self.active)];
        episode.severity = episode.severity.max(severity);
    }

    fn open(&mut self) {
        let slot = self.episodes.iter().position(|e| e.id == 0);
        let slot = slot.expect("more slots than frozen segments");
        self.episode_count += 1;
        self.episodes[slot] = Episode { id: self.episode_count, ..Default::default() };
        self.active = slot as u8;
        if self.segments[self.current].episode != NONE {
            // The previous episode is full: do not write into its segment.
            return self.advance();
        }
        let since = self.segments[self.current].seq.saturating_sub(PREROLL).max(1);
        for segment in &mut self.segments {
            if segment.episode == NONE && segment.seq >= since {
                segment.episode = slot as u8;
                self.episodes[slot].segments += 1;
            }
        }
        self.make_room();
    }

    /// Gives up the least severe episode until the recent tail is whole again.
    fn make_room(&mut self) {
        let held = |e: &[Episode]| e.iter().map(|e| usize::from(e.segments)).sum::<usize>();
        while held(&self.episodes) > FROZEN {
            let recent = self.episode_count.saturating_sub(LAST_KEPT as u32);
            let (slot, _) = (self.episodes.iter().enumerate())
                .filter(|(slot, e)| e.id != 0 && *slot != usize::from(self.active))
                .min_by_key(|(_, e)| if e.id > recent { (1, 0, e.id) } else { (0, e.severity, e.id) })
                .expect("one episode alone fits");
            for segment in &mut self.segments {
                if usize::from(segment.episode) == slot {
                    segment.episode = NONE;
                }
            }
            self.episodes[slot] = Episode::default();
            self.evicted += 1;
        }
    }

    /// For the export: segments in order of use and without holes at the start
    /// of `rows`, marks from the oldest. In place, so that closing a session
    /// takes no memory either. Returns how many events precede the marks.
    fn settle(&mut self, rows: &mut [Event]) -> usize {
        let (events, marks) = rows.split_at_mut(SEGMENTS * SEGMENT);
        let mut end = 0;
        for i in 0..SEGMENTS {
            let next = (i..SEGMENTS).min_by_key(|n| self.segments[*n].seq).unwrap_or(i);
            if next != i {
                self.segments.swap(i, next);
                let (left, right) = events.split_at_mut(next * SEGMENT);
                left[i * SEGMENT..][..SEGMENT].swap_with_slice(&mut right[..SEGMENT]);
            }
            let len = usize::from(self.segments[i].len);
            events.copy_within(i * SEGMENT..i * SEGMENT + len, end);
            end += len;
        }
        if self.marks > MARKS {
            marks.rotate_left(self.marks % MARKS);
        }
        // Racing threads and parked marks are only a little out of order.
        sort_nearly_sorted(&mut events[..end]);
        sort_nearly_sorted(&mut marks[..self.marks.min(MARKS)]);
        end
    }
}

/// Insertion sort: stable and without memory.
fn sort_nearly_sorted(events: &mut [Event]) {
    for i in 1..events.len() {
        let event = events[i];
        let mut at = i;
        while at > 0 && events[at - 1].us() > event.us() {
            events[at] = events[at - 1];
            at -= 1;
        }
        events[at] = event;
    }
}

struct Trace {
    /// Time zero on `repair::clock_us`; negative if it is older than that clock.
    zero: i64,
    rows: Vec<Event>,
    /// None = history mode.
    ring: Option<Box<Ring>>,
    /// The session runs the `recover51` trial.
    recover51: bool,
}
impl Trace {
    fn new(epoch: Instant, episodes: bool) -> Self {
        let now = Instant::now();
        let age = now.saturating_duration_since(epoch).as_micros() as i64;
        Self {
            zero: repair::clock_us(now) as i64 - age,
            rows: if episodes {
                vec![Event::new(0, Kind::Held, 0, 0); Ring::ROWS]
            } else {
                Vec::with_capacity(LIMIT)
            },
            ring: episodes.then(Ring::new),
            recover51: lab51::recover(),
        }
    }

    /// End of the footer: proof that the trial ran, and its totals for the whole
    /// session, also past the end of the history. Nothing without the trial.
    fn recover51(&self) -> String {
        if !self.recover51 {
            return String::new();
        }
        let (kept, sent) = lab51::reasks();
        format!(" recover51=1 reask_kept={kept} reask_sent={sent}")
    }

    /// `clock`: from `repair::clock_us`.
    fn record(&mut self, clock: u64, kind: Kind, rtp: u32, value: u32) {
        let us = (clock as i64 - self.zero).max(0) as u64;
        let event = Event::new(us, kind, rtp, value);
        match &mut self.ring {
            Some(ring) => ring.push(&mut self.rows, us, event),
            None if us >= WINDOW_US || self.rows.len() >= LIMIT => MODE.store(OFF, Release),
            None => self.rows.push(event),
        }
    }

    fn record_parked(&mut self) {
        if !PARKED_ANY.swap(false, Acquire) {
            return;
        }
        for (kind, slot) in MARK_KINDS.into_iter().zip(&PARKED) {
            if slot.at.load(Acquire) > CLAIMED {
                let value = slot.value.load(Relaxed);
                let at = slot.at.swap(0, AcqRel);
                // Not one that a thread left behind from the session before.
                if at as i64 >= self.zero {
                    self.record(at, kind, 0, value);
                }
            }
        }
    }
}

const OFF: u8 = 0;
const HISTORY_MODE: u8 = 1;
const EPISODES: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(OFF);
static MISSED: AtomicU32 = AtomicU32::new(0);
static HISTORY: Mutex<Option<Trace>> = Mutex::new(None);

/// Marks that found the trace busy wait here, with their own time, for the
/// next event of any thread. One per kind: a second one is counted as missed.
struct Parked {
    /// 0 = free, `CLAIMED` = being written, otherwise the mark's clock.
    at: AtomicU64,
    value: AtomicU32,
}
const CLAIMED: u64 = 1;
const MARK_KINDS: [Kind; 9] = [
    Kind::GapOpen, Kind::GapClosed, Kind::GapAtEnd, Kind::RouteToSdl, Kind::RouteToDirect,
    Kind::MenuEnter, Kind::MenuExit, Kind::LimitOn, Kind::LimitOff,
];
static PARKED: [Parked; MARK_KINDS.len()] =
    [const { Parked { at: AtomicU64::new(0), value: AtomicU32::new(0) } }; MARK_KINDS.len()];
static PARKED_ANY: AtomicBool = AtomicBool::new(false);

/// Last picture on either route, 0 = none yet in this session.
static LAST_PICTURE: AtomicU64 = AtomicU64::new(0);
/// Start of the gap already reported, 0 = none.
static GAP: AtomicU64 = AtomicU64::new(0);
/// The shell's last reported state, 0 = none yet in this session.
static SCREEN: AtomicU8 = AtomicU8::new(0);
/// Decoded IDR whose picture is awaited: by the decode thread, then, on the
/// SDL route, by the shell. The time is written last and claimed first.
static IDR: Parked = Parked { at: AtomicU64::new(0), value: AtomicU32::new(0) };
static IDR_PUBLISHED: Parked = Parked { at: AtomicU64::new(0), value: AtomicU32::new(0) };
/// When `IDR_PUBLISHED` was handed over. Pictures published before are older.
static IDR_HANDED: AtomicU64 = AtomicU64::new(0);

/// `start_at` with the present as time zero.
#[allow(dead_code)]
pub(crate) fn start(enabled: bool) {
    start_at(enabled, Instant::now());
}

/// `epoch`: time zero of the `us` column. `lab51::start` comes first: it
/// decides between the history and the episodes.
pub(crate) fn start_at(enabled: bool, epoch: Instant) {
    MODE.store(OFF, Release);
    let mut guard = HISTORY.lock().unwrap_or_else(|e| e.into_inner());
    let episodes = enabled && lab51::enabled();
    // Free the previous one before taking memory for the next.
    *guard = None;
    *guard = enabled.then(|| Trace::new(epoch, episodes));
    MISSED.store(0, Relaxed);
    for slot in PARKED.iter().chain([&IDR, &IDR_PUBLISHED]) {
        slot.at.store(0, Relaxed);
    }
    PARKED_ANY.store(false, Relaxed);
    LAST_PICTURE.store(0, Relaxed);
    GAP.store(0, Relaxed);
    SCREEN.store(0, Relaxed);
    let mode = match (enabled, episodes) {
        (false, _) => OFF,
        (true, false) => HISTORY_MODE,
        (true, true) => EPISODES,
    };
    MODE.store(mode, Release);
}

/// Episode mode: the only one that takes the events added with it.
#[inline]
pub(crate) fn episodes() -> bool {
    MODE.load(Acquire) == EPISODES
}

#[inline]
pub(crate) fn note(kind: Kind, rtp: u32, value: u32) {
    let mode = MODE.load(Acquire);
    if mode == OFF || (mode == HISTORY_MODE && kind >= Kind::PliSent) {
        return;
    }
    note_at(repair::clock_us(Instant::now()), kind, rtp, value);
}

fn note_at(clock: u64, kind: Kind, rtp: u32, value: u32) {
    let Ok(mut guard) = HISTORY.try_lock() else {
        if !kind.is_mark() || !park(clock, kind, value) {
            MISSED.fetch_add(1, Relaxed);
            lab51::add(lab51::Key::TraceMissed, 1);
        }
        return;
    };
    let Some(trace) = guard.as_mut() else { return };
    trace.record_parked();
    trace.record(clock, kind, rtp, value);
}

fn park(clock: u64, kind: Kind, value: u32) -> bool {
    let Some(i) = MARK_KINDS.iter().position(|k| *k == kind) else { return false };
    let slot = &PARKED[i];
    if slot.at.compare_exchange(0, CLAIMED, Acquire, Relaxed).is_err() {
        return false;
    }
    slot.value.store(value, Relaxed);
    slot.at.store(clock.max(CLAIMED + 1), Release);
    PARKED_ANY.store(true, Release);
    true
}

fn clamp(us: u64) -> u32 {
    us.min(u64::from(u32::MAX)) as u32
}

/// Reports a gap once, as soon as anybody looks.
fn check_gap(now: u64) {
    let last = LAST_PICTURE.load(Relaxed);
    if last == 0 || now.saturating_sub(last) < GAP_US {
        return;
    }
    if GAP.compare_exchange(0, last, AcqRel, Relaxed).is_err() {
        return;
    }
    if LAST_PICTURE.load(Acquire) == last {
        note_at(now, Kind::GapOpen, 0, clamp(now - last));
    } else {
        // It came back in between: leave nothing open behind it.
        let _ = GAP.compare_exchange(last, 0, AcqRel, Relaxed);
    }
}

/// From the metrics sample and the close of the session: `us` without a
/// picture so far, 0 before the first one.
pub(crate) fn observe_gap(us: u64) {
    if us < GAP_US || !episodes() {
        return;
    }
    observe_gap_at(repair::clock_us(Instant::now()), us);
}

fn observe_gap_at(now: u64, us: u64) {
    if now.saturating_sub(LAST_PICTURE.load(Relaxed)) < GAP_US {
        return; // It came back in between.
    }
    let start = now.saturating_sub(us).max(1);
    let newly = GAP.compare_exchange(0, start, AcqRel, Relaxed).is_ok();
    note_at(now, if newly { Kind::GapOpen } else { Kind::GapHeld }, 0, clamp(us));
}

/// A picture reached the screen, on either route.
pub(crate) fn presented() {
    if episodes() {
        presented_at(repair::clock_us(Instant::now()));
    }
}

fn presented_at(now: u64) {
    let last = LAST_PICTURE.swap(now, AcqRel);
    GAP.store(0, Release);
    if last != 0 && now.saturating_sub(last) >= GAP_US {
        note_at(now, Kind::GapClosed, 0, clamp(now - last));
    }
}

/// From the shell, once per loop: what is on screen, None without a stream.
/// Records only changes, and notices a gap that nothing else would report.
pub(crate) fn screen(state: Option<(bool, bool)>) {
    if episodes() {
        screen_at(repair::clock_us(Instant::now()), state);
    }
}

fn screen_at(now: u64, state: Option<(bool, bool)>) {
    let Some((direct, menu)) = state else {
        SCREEN.store(0, Relaxed);
        return;
    };
    const DIRECT: u8 = 2;
    const MENU: u8 = 4;
    let new = 1 | if direct { DIRECT } else { 0 } | if menu { MENU } else { 0 };
    let old = SCREEN.swap(new, Relaxed);
    let first = old == 0;
    for (bit, (on, on_key), (off, off_key)) in [
        (MENU, (Kind::MenuEnter, lab51::Key::MenuEnter), (Kind::MenuExit, lab51::Key::MenuExit)),
        (
            DIRECT,
            (Kind::RouteToDirect, lab51::Key::RouteToDirect),
            (Kind::RouteToSdl, lab51::Key::RouteToSdl),
        ),
    ] {
        if first || (old ^ new) & bit != 0 {
            let (kind, key) = if new & bit != 0 { (on, on_key) } else { (off, off_key) };
            note_at(now, kind, 0, u32::from(first));
            if !first {
                lab51::add(key, 1);
            }
        }
    }
    check_gap(now);
}

/// The simulated downlink limit in force, on every poll of its thread. Keeps
/// the last one in `before` and records only the changes.
pub(crate) fn limited(before: &mut u32, kbps: u32) {
    if kbps != *before {
        let (kind, value) = if kbps == 0 { (Kind::LimitOff, *before) } else { (Kind::LimitOn, kbps) };
        *before = kbps;
        note(kind, 0, value);
    }
}

/// The decode thread took an access unit, with `behind` more in the queue.
pub(crate) fn dequeued(rtp: u32, queued: Instant, behind: usize) {
    if !episodes() {
        return;
    }
    let now = Instant::now();
    let clock = repair::clock_us(now);
    let waited = now.saturating_duration_since(queued).as_micros() as u64;
    note_at(clock, Kind::Dequeued, rtp, clamp(waited));
    if behind >= 2 {
        note_at(clock, Kind::Backlog, rtp, behind as u32);
    }
}

/// The decode thread paused by choice, measured.
pub(crate) fn waited(rtp: u32, us: u64) {
    if us > 0 && episodes() {
        lab51::max(lab51::Key::WorkerWaitMaxUs, us);
        note(Kind::Wait, rtp, clamp(us));
    }
}

/// The decoder took an IDR; its picture may come out later.
pub(crate) fn idr_decoded(rtp: u32, queued: Instant) {
    if episodes() {
        IDR.value.store(rtp, Relaxed);
        IDR.at.store(repair::clock_us(queued), Release);
    }
}

/// The decode thread put a picture on screen (`direct`) or handed it to the
/// shell. `rtp`: the access unit just decoded. `origin`: when the one this
/// picture belongs to was queued.
pub(crate) fn picture(rtp: u32, origin: Option<Instant>, at: Instant, direct: bool) {
    if !episodes() {
        return;
    }
    let clock = repair::clock_us(at);
    let Some(origin) = origin.map(repair::clock_us) else {
        return note_at(clock, if direct { Kind::ShownNoAge } else { Kind::Published }, rtp, 0);
    };
    let age = clamp(clock.saturating_sub(origin));
    if direct {
        lab51::add(lab51::Key::AgeValid, 1);
    }
    note_at(clock, if direct { Kind::Shown } else { Kind::Published }, rtp, age);
    let idr = IDR.at.load(Acquire);
    if idr == 0 || origin < idr {
        return;
    }
    IDR.at.store(0, Relaxed);
    let idr_rtp = IDR.value.load(Relaxed);
    if direct {
        note_at(clock, Kind::IdShown, idr_rtp, clamp(clock.saturating_sub(idr)));
    } else {
        IDR_PUBLISHED.value.store(idr_rtp, Relaxed);
        IDR_HANDED.store(clock, Relaxed);
        IDR_PUBLISHED.at.store(idr, Release);
    }
}

/// The shell took the picture published at `published` for the SDL route.
pub(crate) fn sdl_shown(published: Instant) {
    if !episodes() {
        return;
    }
    let (clock, published) = (repair::clock_us(Instant::now()), repair::clock_us(published));
    note_at(clock, Kind::SdlShown, 0, clamp(clock.saturating_sub(published)));
    let idr = IDR_PUBLISHED.at.load(Acquire);
    if idr != 0
        && published >= IDR_HANDED.load(Relaxed)
        && IDR_PUBLISHED.at.compare_exchange(idr, 0, AcqRel, Relaxed).is_ok()
    {
        let rtp = IDR_PUBLISHED.value.load(Relaxed);
        note_at(clock, Kind::IdShown, rtp, clamp(clock.saturating_sub(idr)));
    }
}

fn export(mut out: impl Write, trace: &mut Trace, missed: u32) -> io::Result<()> {
    writeln!(out, "us,event,rtp,value")?;
    let line = |out: &mut dyn Write, e: &Event| {
        writeln!(out, "{},{:?},{},{}", e.us(), e.kind, e.rtp, e.value)
    };
    let Some(ring) = &mut trace.ring else {
        for e in &trace.rows {
            line(&mut out, e)?;
        }
        let full = trace.rows.len() == LIMIT;
        writeln!(out, "// missed={missed} full={full} window_us={WINDOW_US}{}", trace.recover51())?;
        return out.flush();
    };
    let end = ring.settle(&mut trace.rows);
    let events = &trace.rows[..end];
    let marks = &trace.rows[SEGMENTS * SEGMENT..][..ring.marks.min(MARKS)];
    // Both are in order. At the same instant, the mark goes first.
    let mut rest = marks;
    for e in events {
        while let Some((mark, more)) = rest.split_first()
            && mark.us() <= e.us()
        {
            line(&mut out, mark)?;
            rest = more;
        }
        line(&mut out, e)?;
    }
    for mark in rest {
        line(&mut out, mark)?;
    }
    // One line, the first fields as always. No commas: they would split it.
    write!(
        out,
        "// missed={missed} full={} window_us=0 trace51=1 trimmed={} episodes={} evicted={} marks={}",
        ring.trimmed > 0, ring.trimmed, ring.episode_count, ring.evicted, ring.marks
    )?;
    let mut last = 0;
    while let Some((slot, e)) = (ring.episodes.iter().enumerate())
        .filter(|(_, e)| e.id > last)
        .min_by_key(|(_, e)| e.id)
    {
        last = e.id;
        let (mut from, mut to, mut start) = (u64::MAX, 0, 0);
        for segment in &ring.segments {
            let rows = &events[start..][..usize::from(segment.len)];
            start += rows.len();
            if usize::from(segment.episode) == slot {
                from = rows.first().map_or(from, |e| from.min(e.us()));
                to = rows.last().map_or(to, |e| to.max(e.us()));
            }
        }
        if from > to {
            continue;
        }
        write!(out, " ep{last}={from}-{to}:")?;
        match e.severity {
            u32::MAX => write!(out, "limit")?,
            ms => write!(out, "{ms}")?,
        }
        write!(out, ":{}", if e.cut { "cut" } else { "whole" })?;
    }
    writeln!(out, "{}", trace.recover51())?;
    out.flush()
}

/// Closes the trace: marks still parked, and a freeze that never ended.
fn finish(now: u64) -> Option<(Trace, u32)> {
    let episodes = MODE.swap(OFF, AcqRel) == EPISODES;
    let mut trace = HISTORY.lock().unwrap_or_else(|e| e.into_inner()).take()?;
    if episodes {
        trace.record_parked();
        let last = LAST_PICTURE.load(Relaxed);
        if last != 0 && now.saturating_sub(last) >= GAP_US {
            trace.record(now, Kind::GapAtEnd, 0, clamp(now - last));
        }
    }
    Some((trace, MISSED.load(Relaxed)))
}
pub(crate) fn flush() {
    stream51::flush();
    let Some((mut trace, missed)) = finish(repair::clock_us(Instant::now())) else {
        return;
    };
    let path = identity::data_path!("/recovery.csv");
    if let Err(e) =
        std::fs::File::create(path).and_then(|f| export(io::BufWriter::new(f), &mut trace, missed))
    {
        eprintln!("Recovery trace: {e}");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trace_is_optional_bounded_and_nonblocking() {
        let _lock = session(false);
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
        assert_eq!(MODE.load(Acquire), OFF);
        let mut trace = HISTORY.lock().unwrap().take().unwrap();
        assert_eq!(trace.rows.len(), LIMIT);
        let mut buf = Vec::new();
        export(&mut buf, &mut trace, 1).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("IdQueued,4294967295,4"));
        assert!(s.contains("Rejected,450,6"));
        assert!(s.contains("missed=1 full=true"));
        start(true);
        assert!(HISTORY.lock().unwrap().as_ref().unwrap().rows.is_empty());
        start(false);
    }

    const S: u64 = 1_000_000;
    /// One picture every 60th of a second.
    const FRAME: u64 = 16_667;

    fn session(observe: bool) -> std::sync::MutexGuard<'static, ()> {
        let guard = lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        lab51::force(observe, false, false);
        guard
    }

    /// A session on a virtual clock that also keeps every event, unbounded.
    struct Session {
        zero: u64,
        all: Vec<(u64, Kind, u32)>,
        held: usize,
    }
    impl Session {
        fn new() -> Self {
            start_at(true, Instant::now());
            // The trace's own zero: rounding may put it 1 us from the epoch.
            let zero = HISTORY.lock().unwrap().as_ref().unwrap().zero as u64;
            Self { zero, all: Vec::new(), held: 0 }
        }
        fn note(&mut self, us: u64, kind: Kind, value: u32) {
            self.all.push((us, kind, value));
            note_at(self.zero + us, kind, 0, value);
            self.check();
        }
        fn frame(&mut self, us: u64) {
            self.note(us, Kind::Dequeued, 300);
            self.note(us + 1, Kind::Decoded, 2300);
            self.note(us + 2, Kind::Shown, 3000);
            presented_at(self.zero + us + 2);
            self.note(us + 3, Kind::Wait, 2500);
        }
        fn play(&mut self, from: u64, to: u64) {
            for us in (from..to).step_by(FRAME as usize) {
                self.frame(us);
            }
        }
        fn rejects(&mut self, from: u64, to: u64, n: u64) {
            for i in 0..n {
                self.note(from + (to - from) * i / n, Kind::Rejected, 6);
            }
        }
        /// What must hold after every single event.
        fn check(&mut self) {
            let guard = HISTORY.lock().unwrap();
            let ring = guard.as_ref().unwrap().ring.as_ref().unwrap();
            // Segments per episode slot, in one pass: this runs on every event.
            let (mut counts, mut held) = ([0_usize; SEGMENTS], 0);
            for segment in &ring.segments {
                if segment.episode != NONE {
                    counts[usize::from(segment.episode)] += 1;
                    held += 1;
                }
            }
            for (slot, e) in ring.episodes.iter().enumerate() {
                let held = counts[slot];
                assert_eq!(held, usize::from(e.segments));
                assert!(e.segments <= EPISODE_SEGMENTS && (e.id != 0 || held == 0));
            }
            assert!(held <= FROZEN);
            self.held = self.held.max(held);
        }
        fn close(self, us: u64) -> Saved {
            let (mut trace, missed) = finish(self.zero + us).unwrap();
            let mut csv = Vec::new();
            export(&mut csv, &mut trace, missed).unwrap();
            Saved { trace, csv: String::from_utf8(csv).unwrap(), all: self.all }
        }
    }
    struct Saved {
        trace: Trace,
        csv: String,
        all: Vec<(u64, Kind, u32)>,
    }
    impl Saved {
        fn rows(&self) -> Vec<(u64, String, u32)> {
            (self.csv.lines().skip(1).filter(|l| !l.starts_with("//")))
                .map(|l| {
                    let f: Vec<_> = l.split(',').collect();
                    assert_eq!(f.len(), 4);
                    (f[0].parse().unwrap(), f[1].to_owned(), f[3].parse().unwrap())
                })
                .collect()
        }
        fn footer(&self) -> &str {
            let last = self.csv.lines().last().unwrap();
            assert!(last.starts_with("// missed=") && !last.contains(','), "{last}");
            assert_eq!(self.csv.matches("//").count(), 1);
            last
        }
        fn of(&self, kind: Kind) -> Vec<(u64, u32)> {
            let name = format!("{kind:?}");
            self.rows().iter().filter(|r| r.1 == name).map(|r| (r.0, r.2)).collect()
        }
        /// Every event given in `from..to` came out, and nothing else did.
        fn whole(&self, from: u64, to: u64) {
            let given = self.all.iter().filter(|e| (from..to).contains(&e.0));
            let given: Vec<_> = given.map(|e| (e.0, format!("{:?}", e.1), e.2)).collect();
            let saved = self.rows().into_iter().filter(|r| (from..to).contains(&r.0));
            let saved: Vec<_> = saved.filter(|r| !["Gap", "Route", "Menu"].iter().any(|p| r.1.starts_with(p))).collect();
            assert!(!given.is_empty());
            assert!(given == saved, "{from}..{to}: {} of {}", saved.len(), given.len());
        }
        fn trimmed(&self) -> u32 {
            self.trace.ring.as_ref().unwrap().trimmed
        }
    }

    #[test]
    fn episodes_use_no_more_memory_than_the_history_did() {
        let _lock = session(true);
        // 8192 events of { u64, Kind, u32, u32 }: what 8fd249a reserved.
        #[allow(dead_code)]
        struct Before {
            us: u64,
            kind: Kind,
            rtp: u32,
            value: u32,
        }
        let before = LIMIT * size_of::<Before>();
        assert_eq!(before, 196_608);
        let used = |t: &Trace| {
            t.rows.capacity() * size_of::<Event>() + t.ring.as_ref().map_or(0, |_| size_of::<Ring>())
        };
        let mut session = Session::new();
        let at_start = used(HISTORY.lock().unwrap().as_ref().unwrap());
        assert!(at_start <= before, "{at_start}");
        session.play(0, 30 * S);
        let saved = session.close(30 * S);
        assert_eq!(used(&saved.trace), at_start);
        lab51::force(false, false, false);
        start(true);
        let history = used(&finish(0).unwrap().0);
        println!("bytes: before={before} episodes={at_start} history={history}");
        assert!(history <= before);
    }

    /// Balance on auto.13: a noisy minute under the limit, then the pause of
    /// 1109 ms with 45 refusals, 27 s after it was lifted.
    #[test]
    fn the_pause_at_147_s_is_whole_after_a_noisy_start() {
        let _lock = session(true);
        let mut s = Session::new();
        s.play(0, 60 * S);
        s.note(60 * S, Kind::LimitOn, 3500);
        for i in 0..20 {
            let at = 60 * S + i * 3 * S;
            s.play(at + 1, at + 2 * S);
            s.rejects(at + 2 * S, at + 2 * S + 400_000, 30);
            s.play(at + 2_500_000, at + 3 * S);
        }
        s.note(120 * S, Kind::LimitOff, 3500);
        s.play(120 * S + 1, 146_500_000);
        let direct = Some((true, false));
        screen_at(s.zero + 146_600_000, direct);
        screen_at(s.zero + 147_000_000, Some((false, true)));
        // Nobody else reports while it lasts: the shell notices on its own.
        screen_at(s.zero + 146_500_000 + 300_000, Some((false, true)));
        s.note(147_100_000, Kind::PliQueued, 0);
        observe_gap_at(s.zero + 147_500_000, 1_010_000);
        s.play(147_600_000, 148_000_000);
        s.rejects(148 * S, 149 * S, 45);
        s.play(149 * S, 180 * S);
        let saved = s.close(180 * S);

        saved.whole(144_900_000, 150 * S); // preroll, pause, refusals, recovery
        saved.whole(118_500_000, 121 * S); // the limit being lifted
        saved.whole(170 * S, 180 * S); // the recent tail
        assert_eq!(saved.of(Kind::LimitOn), [(60 * S, 3500)]);
        assert_eq!(saved.of(Kind::LimitOff), [(120 * S, 3500)]);
        assert_eq!(saved.of(Kind::MenuEnter), [(147 * S, 0)]);
        assert_eq!(saved.of(Kind::RouteToSdl), [(147 * S, 0)]);
        assert_eq!(saved.of(Kind::RouteToDirect), [(146_600_000, 1)]);
        let closed = saved.of(Kind::GapClosed);
        assert!(closed.iter().any(|(us, lasted)| {
            (147_600_000..147_600_010).contains(us) && (1_100_000..1_120_000).contains(lasted)
        }), "{closed:?}");
        assert!(saved.footer().contains("full=true"));
        println!("{}", saved.footer());
    }

    #[test]
    fn repeated_incidents_never_exhaust_it() {
        let _lock = session(true);
        let mut s = Session::new();
        // Ten minutes, a gap every 4 s. The one at 147 s is the longest.
        let gap = |i: u64| if i == 36 { 1_500_000 } else { 260_000 + i * 1_000 };
        let start = |i: u64| 3 * S + i * 4 * S;
        s.play(0, start(0));
        for i in 0..150 {
            let back = start(i) + gap(i);
            s.rejects(start(i) + 1, back, 10);
            s.play(back, start(i + 1));
        }
        let end = start(150);
        let held = s.held;
        let saved = s.close(end);
        assert!(held > FROZEN / 2, "{held}");
        for i in [36, 146, 147, 148, 149] {
            saved.whole(start(i) - S, start(i) + gap(i) + 900_000);
        }
        // All of the others at least left their mark.
        assert_eq!(saved.of(Kind::GapClosed).len(), 150);
        assert!(saved.trace.ring.as_ref().unwrap().evicted > 100);
    }

    #[test]
    fn a_picture_that_never_returns_is_kept_open() {
        let _lock = session(true);
        let mut s = Session::new();
        s.play(0, 147 * S);
        s.note(147 * S, Kind::PliQueued, 0);
        // Ten minutes of refusals at 60 per second, sampled every second.
        for second in 147..747 {
            s.rejects(second * S + 1, (second + 1) * S, 60);
            observe_gap_at(s.zero + (second + 1) * S, (second - 146) * S);
        }
        let saved = s.close(747 * S);
        let open = saved.of(Kind::GapOpen);
        assert_eq!(open.len(), 1);
        assert_eq!(open[0], (148 * S, S as u32));
        assert!(saved.of(Kind::GapClosed).is_empty());
        let end = saved.of(Kind::GapAtEnd);
        assert!(end.len() == 1 && end[0].0 == 747 * S && end[0].1.abs_diff(600_000_000) < 20_000);
        assert!(saved.of(Kind::GapHeld).last().unwrap().0 == 747 * S);
        saved.whole(145_500_000, 150 * S);
        saved.whole(735 * S, 747 * S);
    }

    #[test]
    fn every_event_is_saved_or_counted() {
        let _lock = session(true);
        let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = move |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % n
        };
        const KINDS: [Kind; 9] = [
            Kind::Decoded, Kind::Shown, Kind::Wait, Kind::Dequeued, Kind::Rejected,
            Kind::MenuEnter, Kind::LimitOff, Kind::DecodeError, Kind::GapHeld,
        ];
        for _ in 0..20 {
            let mut s = Session::new();
            let mut us = 0;
            for _ in 0..random(40_000) {
                us += random(20_000);
                let pick = if random(400) == 0 { 4 + random(5) } else { random(4) };
                s.note(us, KINDS[pick as usize], random(3_000_000) as u32);
            }
            let saved = s.close(us);
            let rows = saved.rows();
            assert_eq!(rows.len() + saved.trimmed() as usize, saved.all.len());
            assert!(rows.is_sorted_by_key(|r| r.0));
            assert!(saved.trimmed() == 0 || rows.len() > 24 * SEGMENT - SEGMENT);
        }
        assert_eq!(MISSED.load(Relaxed), 0);
    }

    #[test]
    fn threads_never_wait_and_losses_are_exact() {
        let _lock = session(true);
        start(true);
        const EACH: u32 = 20_000;
        std::thread::scope(|s| {
            for t in 0..4_u32 {
                s.spawn(move || (0..EACH).for_each(|i| note(Kind::Decoded, t, i)));
            }
        });
        let (mut trace, missed) = finish(0).unwrap();
        let ring = trace.ring.as_mut().unwrap();
        let end = ring.settle(&mut trace.rows);
        assert_eq!(end as u32 + ring.trimmed + missed, 4 * EACH);
        println!("4 threads x {EACH}: missed={missed}");
        let window = lab51::take();
        let count = |name| window.columns().iter().find(|c| c.0 == name).unwrap().1;
        assert_eq!(count("trace_missed"), i64::from(missed));
        assert_eq!(count("trace_trimmed"), i64::from(ring.trimmed));
        // Each thread's own events stay in order.
        let mut last = [None; 4];
        for e in &trace.rows[..end] {
            assert!(last[e.rtp as usize] < Some(e.value));
            last[e.rtp as usize] = Some(e.value);
        }
    }

    #[test]
    fn marks_survive_a_busy_trace_with_their_own_time() {
        let _lock = session(true);
        let s = Session::new();
        let (zero, at) = (s.zero, |us: u64| s.zero + us);
        screen_at(at(S), Some((true, false)));
        {
            let _busy = HISTORY.lock().unwrap();
            screen_at(at(2 * S), Some((false, true)));
            note_at(at(2 * S + 1), Kind::LimitOff, 0, 3500);
            note_at(at(2 * S + 2), Kind::Decoded, 0, 0); // lost
            note_at(at(2 * S + 3), Kind::LimitOff, 0, 1); // its place is taken
        }
        assert_eq!(MISSED.load(Relaxed), 2);
        note_at(zero + 3 * S, Kind::Decoded, 0, 7);
        let saved = s.close(3 * S);
        assert_eq!(saved.of(Kind::RouteToSdl), [(2 * S, 0)]);
        assert_eq!(saved.of(Kind::MenuEnter), [(2 * S, 0)]);
        assert_eq!(saved.of(Kind::LimitOff), [(2 * S + 1, 3500)]);
        assert_eq!(saved.of(Kind::Decoded), [(3 * S, 7)]);
    }

    #[test]
    fn screen_records_changes_and_restarts_with_the_stream() {
        let _lock = session(true);
        let s = Session::new();
        let count = || {
            let w = lab51::take();
            ["route_to_sdl", "route_to_direct", "menu_enter", "menu_exit"]
                .map(|n| w.columns().iter().find(|c| c.0 == n).unwrap().1)
        };
        for (us, state) in [
            (1, None), (2, Some((false, false))), (3, Some((true, false))), (4, Some((true, false))),
            (5, Some((false, true))), (6, Some((false, false))), (7, Some((true, false))),
            (8, None), (9, Some((false, false))),
        ] {
            screen_at(s.zero + us, state);
        }
        // States at the start of a stream are not changes.
        assert_eq!(count(), [1, 2, 1, 1]);
        let saved = s.close(10);
        assert_eq!(saved.of(Kind::RouteToSdl), [(2, 1), (5, 0), (9, 1)]);
        assert_eq!(saved.of(Kind::RouteToDirect), [(3, 0), (7, 0)]);
        assert_eq!(saved.of(Kind::MenuExit), [(2, 1), (6, 0), (9, 1)]);
    }

    #[test]
    fn the_limit_is_marked_when_it_starts_and_when_it_is_lifted() {
        for (kbps, marks) in [(3500, 2), (0, 0)] {
            let _lock = session(true);
            start(true);
            let link = downlink_lab::Downlink::<()>::new(kbps);
            let mut before = 0;
            for ms in 0..180_000 {
                limited(&mut before, link.active_kbps(ms * 1000));
            }
            let (mut trace, missed) = finish(0).unwrap();
            let mut csv = Vec::new();
            export(&mut csv, &mut trace, missed).unwrap();
            let csv = String::from_utf8(csv).unwrap();
            let rows: Vec<_> = csv.lines().skip(1).filter(|l| !l.starts_with("//")).collect();
            assert_eq!(rows.len(), marks);
            if marks > 0 {
                assert!(rows[0].ends_with(",LimitOn,0,3500") && rows[1].ends_with(",LimitOff,0,3500"));
            }
        }
    }

    #[test]
    fn an_idr_is_shown_once_on_the_route_that_showed_it() {
        let _lock = session(true);
        let epoch = Instant::now();
        start_at(true, epoch);
        let at = |ms| epoch + std::time::Duration::from_millis(ms);
        idr_decoded(77, at(10));
        picture(77, Some(at(5)), at(12), true); // the decoder still held an older one
        picture(78, Some(at(10)), at(20), true);
        picture(79, Some(at(15)), at(30), true);
        picture(80, None, at(31), true);
        idr_decoded(90, at(40));
        picture(90, Some(at(40)), at(44), false);
        sdl_shown(at(43)); // published before it
        sdl_shown(at(45));
        sdl_shown(at(46));
        let (mut trace, missed) = finish(0).unwrap();
        let mut csv = Vec::new();
        export(&mut csv, &mut trace, missed).unwrap();
        let csv = String::from_utf8(csv).unwrap();
        assert_eq!(csv.matches(",IdShown,").count(), 2, "{csv}");
        assert!(csv.contains(",IdShown,77,10000\n"), "{csv}");
        assert!(csv.contains(",IdShown,90,"), "{csv}");
        assert!(csv.contains(",ShownNoAge,80,0\n"), "{csv}");
        assert_eq!(csv.matches(",SdlShown,").count(), 3);
        let window = lab51::take();
        assert!(window.columns().contains(&("age_valid", 3)));
    }

    #[test]
    fn without_the_marker_it_is_the_same_history_as_before() {
        let _lock = session(false);
        let epoch = Instant::now() - std::time::Duration::from_secs(5);
        start_at(true, epoch);
        // None of the events and callers added with the episodes.
        note(Kind::PliSent, 0, 0);
        note(Kind::LimitOff, 0, 3500);
        screen(Some((true, false)));
        dequeued(1, epoch, 5);
        waited(1, 9);
        idr_decoded(1, epoch);
        picture(1, Some(epoch), Instant::now(), true);
        sdl_shown(epoch);
        presented();
        observe_gap(10 * S);
        note(Kind::IdQueued, 3, 4);
        let first = HISTORY.lock().unwrap().as_ref().unwrap().rows[0].us();
        assert!((5 * S..6 * S).contains(&first), "the caller's time zero: {first}");
        // It still ends at 90 s.
        let zero = HISTORY.lock().unwrap().as_ref().unwrap().zero;
        note_at((zero + 90_000_000) as u64, Kind::Decoded, 0, 0);
        assert_eq!(MODE.load(Relaxed), OFF);
        let (mut trace, missed) = finish(0).unwrap();
        let mut csv = Vec::new();
        export(&mut csv, &mut trace, missed).unwrap();
        assert_eq!(
            String::from_utf8(csv).unwrap(),
            format!("us,event,rtp,value\n{first},IdQueued,3,4\n// missed=0 full=false window_us=90000000\n")
        );
    }
}
