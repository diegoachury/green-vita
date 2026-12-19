//! How long each repair took, per session and per origin. Counters in RAM only.
//!
//! An episode opens when something needs an IDR. It ends when an IDR is
//! *admitted* to the decode queue: an arrival that is refused ends nothing. The
//! picture is back later, when the first frame whose own access unit was queued
//! at or after that IDR is published. Frames the decoder was still holding are
//! older than the IDR and never count.
//!
//! `Episodes` belongs to the RTC thread. The decode thread only touches three
//! atomics, and only after a repair: otherwise one relaxed load per picture.
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Origin {
    /// An access unit was lost or could not be assembled.
    Damage,
    /// The decode queue refused an access unit.
    Queue,
    /// Decode error, lost or incompatible IDR, or a decoder drain.
    Decoder,
    /// Session start or the recorder waiting for its first IDR.
    Start,
}
pub(crate) const ORIGINS: usize = 4;

static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);

/// Shared time base. Never 0, which means "none" below.
pub(crate) fn clock_us(at: Instant) -> u64 {
    at.saturating_duration_since(*EPOCH).as_micros() as u64 + 1
}

/// Queue time of the IDR whose picture is awaited, 0 = none. Written by the RTC
/// thread, claimed once by the decode thread.
static EXPECTED: AtomicU64 = AtomicU64::new(0);
/// Which expectation was met and when. Only the decode thread writes them, the
/// time first, so a late write for an older IDR cannot pass for a newer one.
static SHOWN_FOR: AtomicU64 = AtomicU64::new(0);
static SHOWN_AT: AtomicU64 = AtomicU64::new(0);

/// A picture was published. `origin` is when its own access unit was queued.
pub(crate) fn published(origin: Instant, at: Instant) {
    let expected = EXPECTED.load(Relaxed);
    if expected == 0 || clock_us(origin) < expected {
        return;
    }
    if EXPECTED
        .compare_exchange(expected, 0, AcqRel, Relaxed)
        .is_ok()
    {
        SHOWN_AT.store(clock_us(at), Relaxed);
        SHOWN_FOR.store(expected, Release);
    }
}

/// One CSV interval. Maxima in ms, for episodes that ended in the interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Window {
    pub(crate) opened: [u32; ORIGINS],
    pub(crate) idr_ms_max: [u32; ORIGINS],
    pub(crate) shown_ms_max: [u32; ORIGINS],
    /// IDRs that replaced a repairing IDR before its picture was published.
    pub(crate) superseded: u32,
    /// Origins still waiting for an admitted IDR, bit = `Origin`.
    pub(crate) open_mask: u32,
    /// Age of the oldest of those. 0 = none.
    pub(crate) open_ms: u32,
    /// Age of the oldest episode with an admitted IDR and no picture yet.
    pub(crate) unshown_ms: u32,
}

#[derive(Default)]
pub(crate) struct Episodes {
    open: [Option<u64>; ORIGINS],
    /// Queue time of the admitted IDR, and when the episodes it ended opened.
    awaiting: Option<(u64, [Option<u64>; ORIGINS])>,
    window: Window,
}

fn ms(from: u64, to: u64) -> u32 {
    (to.saturating_sub(from) / 1000).min(u64::from(u32::MAX)) as u32
}

fn oldest(opened: &[Option<u64>; ORIGINS]) -> Option<u64> {
    opened.iter().flatten().min().copied()
}

impl Episodes {
    pub(crate) fn new() -> Self {
        // Nothing from a previous session may be attributed to this one.
        EXPECTED.store(0, Release);
        LazyLock::force(&EPOCH);
        Self::default()
    }

    /// Repeated calls while the episode lasts keep the first time.
    pub(crate) fn open(&mut self, origin: Origin, now: Instant) -> bool {
        let slot = &mut self.open[origin as usize];
        let newly = slot.is_none();
        if newly {
            *slot = Some(clock_us(now));
            self.window.opened[origin as usize] += 1;
        }
        newly
    }

    /// Call right before submitting an IDR, then `admitted` or `refused`. The
    /// decode thread may publish its picture before the submit call returns.
    pub(crate) fn submitting(&mut self, queued: Instant) {
        self.collect();
        if self.awaiting.is_some() || oldest(&self.open).is_some() {
            EXPECTED.store(clock_us(queued), Release);
        }
    }

    /// The queue refused it: go back to the IDR awaited before, if any.
    pub(crate) fn refused(&mut self) {
        EXPECTED.store(self.awaiting.map_or(0, |(idr, _)| idr), Release);
    }

    /// The queue took it. Same `queued` as `submitting`.
    pub(crate) fn admitted(&mut self, queued: Instant) {
        let idr = clock_us(queued);
        let mut opened = std::mem::take(&mut self.open);
        for (i, at) in opened.iter().enumerate() {
            if let Some(at) = at {
                let max = &mut self.window.idr_ms_max[i];
                *max = (*max).max(ms(*at, idr));
            }
        }
        if let Some((_, before)) = self.awaiting.take() {
            // The earlier IDR never reached the screen: those viewers are still
            // waiting, now for this one.
            self.window.superseded += 1;
            for (slot, at) in opened.iter_mut().zip(before) {
                *slot = match (*slot, at) {
                    (Some(a), Some(b)) => Some(a.min(b)),
                    (a, b) => a.or(b),
                };
            }
        }
        if oldest(&opened).is_some() {
            self.awaiting = Some((idr, opened));
        }
    }

    fn collect(&mut self) {
        let Some((idr, opened)) = self.awaiting else {
            return;
        };
        if SHOWN_FOR.load(Acquire) != idr {
            return;
        }
        let at = SHOWN_AT.load(Relaxed);
        self.awaiting = None;
        for (i, from) in opened.iter().enumerate() {
            if let Some(from) = from {
                let max = &mut self.window.shown_ms_max[i];
                *max = (*max).max(ms(*from, at));
            }
        }
    }

    /// Ends the interval. Open episodes stay open and are reported by age, so the
    /// last row of a session shows what was never repaired.
    pub(crate) fn drain(&mut self, now: Instant) -> Window {
        self.collect();
        let now = clock_us(now);
        let mut row = std::mem::take(&mut self.window);
        for (i, at) in self.open.iter().enumerate() {
            row.open_mask |= u32::from(at.is_some()) << i;
        }
        row.open_ms = oldest(&self.open).map_or(0, |at| ms(at, now).max(1));
        row.unshown_ms = self
            .awaiting
            .and_then(|(_, opened)| oldest(&opened))
            .map_or(0, |at| ms(at, now).max(1));
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;
    static ONE_SESSION: Mutex<()> = Mutex::new(());

    fn admit(e: &mut Episodes, at: Instant) {
        e.submitting(at);
        e.admitted(at);
    }
    fn start() -> (std::sync::MutexGuard<'static, ()>, Episodes, Instant) {
        let guard = ONE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
        let episodes = Episodes::new();
        (guard, episodes, Instant::now() + Duration::from_secs(1))
    }
    fn at(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }
    const QUEUE: usize = Origin::Queue as usize;
    const DAMAGE: usize = Origin::Damage as usize;

    #[test]
    fn times_the_idr_and_the_first_picture_after_it_by_origin() {
        let (_one, mut e, t) = start();
        assert!(e.open(Origin::Damage, t));
        assert!(!e.open(Origin::Damage, at(t, 50)));
        assert!(e.open(Origin::Queue, at(t, 100)));
        admit(&mut e, at(t, 400));
        published(at(t, 400), at(t, 430));
        let row = e.drain(at(t, 1000));
        assert_eq!(row.opened, [1, 1, 0, 0]);
        assert_eq!(row.idr_ms_max, [400, 300, 0, 0]);
        assert_eq!(row.shown_ms_max, [430, 330, 0, 0]);
        assert_eq!((row.open_mask, row.open_ms, row.unshown_ms), (0, 0, 0));
        assert_eq!(e.drain(at(t, 2000)), Window::default());
    }

    #[test]
    fn a_held_picture_is_never_the_repaired_one() {
        let (_one, mut e, t) = start();
        e.open(Origin::Queue, t);
        admit(&mut e, at(t, 200));
        // Queued before the IDR, published after it.
        published(at(t, 199), at(t, 210));
        let row = e.drain(at(t, 220));
        assert_eq!((row.shown_ms_max[QUEUE], row.unshown_ms), (0, 220));
        published(at(t, 216), at(t, 240));
        published(at(t, 232), at(t, 260));
        assert_eq!(e.drain(at(t, 1000)).shown_ms_max[QUEUE], 240);
    }

    #[test]
    fn an_idr_replaced_before_its_picture_keeps_the_wait_running() {
        let (_one, mut e, t) = start();
        e.open(Origin::Damage, t);
        admit(&mut e, at(t, 100));
        e.open(Origin::Queue, at(t, 150));
        admit(&mut e, at(t, 300));
        published(at(t, 100), at(t, 305)); // the replaced IDR, late
        published(at(t, 300), at(t, 320));
        let row = e.drain(at(t, 1000));
        assert_eq!(row.superseded, 1);
        assert_eq!(row.idr_ms_max, [100, 150, 0, 0]);
        assert_eq!(row.shown_ms_max, [320, 170, 0, 0]);
    }

    #[test]
    fn a_refused_idr_ends_nothing_and_a_fast_decoder_is_not_missed() {
        let (_one, mut e, t) = start();
        e.open(Origin::Queue, t);
        e.submitting(at(t, 50));
        e.refused();
        published(at(t, 51), at(t, 52));
        assert_eq!(e.drain(at(t, 100)).open_ms, 100);
        // An earlier awaited IDR is still the expected one after a refusal.
        admit(&mut e, at(t, 200));
        e.open(Origin::Queue, at(t, 210));
        e.submitting(at(t, 220));
        e.refused();
        published(at(t, 200), at(t, 230));
        let row = e.drain(at(t, 300));
        assert_eq!((row.shown_ms_max[QUEUE], row.open_ms), (230, 90));
        // Published between the queue taking it and `admitted`.
        e.submitting(at(t, 400));
        published(at(t, 400), at(t, 405));
        published(at(t, 416), at(t, 421));
        e.admitted(at(t, 400));
        assert_eq!(e.drain(at(t, 500)).shown_ms_max[QUEUE], 195);
    }

    #[test]
    fn routine_idrs_cost_nothing_and_do_not_steal_an_episode() {
        let (_one, mut e, t) = start();
        for i in 0..50 {
            admit(&mut e, at(t, i * 20));
            assert_eq!(EXPECTED.load(Relaxed), 0);
            published(at(t, i * 20), at(t, i * 20 + 5));
        }
        assert_eq!(e.drain(at(t, 1000)), Window::default());
    }

    #[test]
    fn an_unresolved_episode_stays_visible_until_the_session_ends() {
        let (_one, mut e, t) = start();
        e.open(Origin::Decoder, t);
        for s in 1..=5 {
            let row = e.drain(at(t, s * 1000));
            assert_eq!((row.open_mask, row.open_ms), (0b100, s as u32 * 1000));
            assert_eq!(row.idr_ms_max, [0; ORIGINS]);
        }
        // A new session starts with no episode and no expectation.
        admit(&mut e, at(t, 6000));
        assert_ne!(EXPECTED.load(Relaxed), 0);
        let mut next = Episodes::new();
        published(at(t, 6000), at(t, 6010));
        next.open(Origin::Damage, at(t, 7000));
        let row = next.drain(at(t, 7500));
        assert_eq!(row.shown_ms_max, [0; ORIGINS]);
        assert_eq!((row.opened[DAMAGE], row.open_ms), (1, 500));
    }

    #[test]
    fn the_decode_thread_claims_each_idr_once() {
        let (_one, mut e, t) = start();
        for round in 0..200u64 {
            let base = at(t, round * 100);
            e.open(Origin::Queue, base);
            admit(&mut e, at(base, 10));
            std::thread::scope(|s| {
                s.spawn(|| {
                    for i in 0..4 {
                        published(at(base, 10 + i), at(base, 20 + i));
                    }
                });
            });
            assert_eq!(e.drain(at(base, 50)).shown_ms_max[QUEUE], 20);
        }
    }
}
