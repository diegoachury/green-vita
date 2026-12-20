//! greenvita-51 video diagnosis (Lab, off by default) and one opt-in change.
//!
//! `Watch` only looks. It counts jumps between two access units that no received
//! packet explains, and runs of consecutive damaged units. A jump is always
//! *ambiguous*: lost video, lost padding and a retransmission that never came
//! look the same from here, and a frame the console skipped may leave no jump.
//!
//! `DamageAsk` holds back the keyframe request that opens a damage episode until
//! the first complete unit after it, 50 ms at most. It then enters the same
//! `KeyframeGate` as any other: nothing here sends a PLI or skips a rule.
use crate::pipeline::recovery::lab51::{self, Key};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Sequence numbers remembered, in packets. Several seconds at 5 Mbps.
const WINDOW: u16 = 4096;
/// A longer jump is a restart of the numbering, not a gap.
const LONGEST: u16 = 2048;
/// A unit is judged this long after it was resolved. Reordering and repairs end
/// far earlier: a parked unit waits 45 ms at most.
const SETTLE_US: u64 = 250_000;
/// Units waiting to be judged. Past it the oldest leaves early, without its jump.
const UNITS: usize = 64;
/// A unit this much older than the last one judged is a copy of one already
/// judged (10 s of the 90 kHz clock). Older still: the clock restarted.
const COPIES: u32 = 900_000;

fn newer(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < 1 << 31
}

/// One access unit that left the assembler.
#[derive(Clone, Copy, Debug)]
pub(super) struct Unit {
    pub(super) ts: u32,
    /// Its first and last sequence numbers. `None` = that edge is not known.
    pub(super) first: Option<u16>,
    pub(super) last: Option<u16>,
    pub(super) damaged: bool,
    /// The decode queue had already taken an IDR in this session.
    pub(super) playing: bool,
}

pub(super) struct Watch {
    seen: [u64; WINDOW as usize / 64],
    head: Option<u16>,
    ssrc: u32,
    now_us: u64,
    /// In stream order (the assembler's batches are not), with the time each came.
    units: VecDeque<(Unit, u64)>,
    previous: Option<Unit>,
    run: u64,
}

impl Watch {
    pub(super) fn new() -> Self {
        Self {
            seen: [0; WINDOW as usize / 64],
            head: None,
            ssrc: 0,
            now_us: 0,
            units: VecDeque::new(),
            previous: None,
            run: 0,
        }
    }

    /// A packet of the video stream itself, with or without payload.
    #[inline]
    pub(super) fn packet(&mut self, ssrc: u32, sequence: u16) {
        if !lab51::enabled() {
            return;
        }
        let far = |head: u16| {
            let ahead = sequence.wrapping_sub(head);
            ahead.min(ahead.wrapping_neg()) >= WINDOW
        };
        if self.ssrc != ssrc || self.head.is_some_and(far) {
            // Another numbering: nothing before it can be compared.
            self.head = None;
            self.units.clear();
            self.previous = None;
            self.run = 0;
            self.ssrc = ssrc;
        }
        self.mark(sequence);
    }

    /// The original sequence number of a retransmission.
    #[inline]
    pub(super) fn repair(&mut self, sequence: u16) {
        if !lab51::enabled() {
            return;
        }
        let near = |head: u16| {
            let ahead = sequence.wrapping_sub(head);
            ahead.min(ahead.wrapping_neg()) < WINDOW
        };
        if self.head.is_some_and(near) {
            self.mark(sequence);
        }
    }

    fn mark(&mut self, sequence: u16) {
        match self.head {
            None => {
                self.seen.fill(0);
                self.head = Some(sequence);
            }
            Some(head) => {
                let ahead = sequence.wrapping_sub(head);
                if ahead != 0 && ahead < 0x8000 {
                    for n in 1..=ahead {
                        let (word, bit) = slot(head.wrapping_add(n));
                        self.seen[word] &= !bit;
                    }
                    self.head = Some(sequence);
                }
            }
        }
        let (word, bit) = slot(sequence);
        self.seen[word] |= bit;
    }

    /// Socket time (RX_CLOCK µs) up to which everything has been read.
    #[inline]
    pub(super) fn advance(&mut self, now_us: u64) {
        if !lab51::enabled() {
            return;
        }
        self.now_us = self.now_us.max(now_us);
        while self.units.front().is_some_and(|(_, at)| at + SETTLE_US <= self.now_us) {
            let (unit, _) = self.units.pop_front().unwrap();
            self.judge(unit, true);
        }
    }

    pub(super) fn resolved(&mut self, unit: Unit) {
        if !lab51::enabled() {
            return;
        }
        // Late copies can resolve a unit again: a parked one that expires does
        // not arm the assembler's guard. The first outcome stands, since it is
        // the one that asked for an IDR or not.
        let judged = |previous: Unit| previous.ts.wrapping_sub(unit.ts) < COPIES;
        if self.previous.is_some_and(judged) || self.units.iter().any(|(u, _)| u.ts == unit.ts) {
            return;
        }
        let after = self.units.iter().rposition(|(u, _)| !newer(u.ts, unit.ts));
        self.units.insert(after.map_or(0, |i| i + 1), (unit, self.now_us));
        if self.units.len() > UNITS {
            let (unit, _) = self.units.pop_front().unwrap();
            self.judge(unit, false);
        }
    }

    fn judge(&mut self, unit: Unit, settled: bool) {
        if settled && self.previous.is_some_and(|previous| self.unexplained(previous, unit)) {
            lab51::add(Key::VideoGapAmbiguous, 1);
        }
        self.previous = Some(unit);
        if !(unit.damaged && unit.playing) {
            self.run = 0;
            return;
        }
        self.run += 1;
        match self.run {
            1 => lab51::add(Key::DamageEpisodes, 1),
            2 => lab51::add(Key::DamageBursts, 1),
            _ => {}
        }
        lab51::max(Key::DamageRunMax, self.run);
    }

    /// Some sequence number between the two units never came in any form.
    fn unexplained(&self, before: Unit, after: Unit) -> bool {
        let (Some(last), Some(first), Some(head)) = (before.last, after.first, self.head) else {
            return false;
        };
        let missing = first.wrapping_sub(last).wrapping_sub(1);
        missing <= LONGEST
            && head.wrapping_sub(last) < WINDOW
            && (1..=missing).any(|n| {
                let (word, bit) = slot(last.wrapping_add(n));
                self.seen[word] & bit == 0
            })
    }
}

fn slot(sequence: u16) -> (usize, u64) {
    let i = sequence % WINDOW;
    (usize::from(i / 64), 1 << (i % 64))
}

/// Longest time a request waits here. The gate may add its own.
pub(super) const HOLD: Duration = Duration::from_millis(50);

struct Held {
    /// Timestamp of the damaged unit.
    ts: u32,
    since: Instant,
    /// It outlived the pump that made it.
    counted: bool,
}

#[derive(Default)]
pub(super) struct DamageAsk {
    held: Option<Held>,
    newest_complete: Option<u32>,
}

impl DamageAsk {
    /// True: the request is kept here. False: a later unit is already complete,
    /// so there is nothing to wait for.
    pub(super) fn hold(&mut self, ts: u32, now: Instant) -> bool {
        if self.newest_complete.is_some_and(|complete| newer(complete, ts)) {
            return false;
        }
        self.held.get_or_insert(Held { ts, since: now, counted: false });
        true
    }

    /// A complete unit. True: ask now. An IDR does not release the request: the
    /// queue decides, and `repaired` or the request a refusal makes end the wait.
    pub(super) fn complete(&mut self, ts: u32, idr: bool, now: Instant) -> bool {
        if self.newest_complete.is_none_or(|complete| newer(ts, complete)) {
            self.newest_complete = Some(ts);
        }
        !idr && self.follows(ts) && self.release(now)
    }

    /// The decode queue took this IDR: a request for damage before it is void.
    pub(super) fn repaired(&mut self, ts: u32) {
        if self.follows(ts) {
            self.held = None;
        }
    }

    fn follows(&self, ts: u32) -> bool {
        self.held.as_ref().is_some_and(|held| newer(ts, held.ts))
    }

    /// Ends the wait. True if there was one.
    pub(super) fn release(&mut self, now: Instant) -> bool {
        let Some(held) = self.held.take() else { return false };
        if held.counted {
            let waited = now.saturating_duration_since(held.since).as_micros() as u64;
            lab51::max(Key::PliDelayMaxUs, waited);
        }
        true
    }

    /// Once per pump, right before the gate. `merge`: something else asks in this
    /// pump, so both leave as one. True: ask now.
    pub(super) fn poll(&mut self, merge: bool, now: Instant) -> bool {
        let Some(held) = &mut self.held else { return false };
        if merge || now.saturating_duration_since(held.since) >= HOLD {
            return self.release(now);
        }
        if !std::mem::replace(&mut held.counted, true) {
            lab51::add(Key::PliDeferred, 1);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The same unit resolved twice, in either order, at once or after it was judged.
    #[test]
    fn video51_the_first_outcome_of_a_unit_stands() {
        let _lock = lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let unit = |ts, damaged| Unit { ts, first: None, last: None, damaged, playing: true };
        for (first, second, episodes) in [(true, false, 1), (false, true, 0), (true, true, 1), (false, false, 0)] {
            lab51::force(true, false, false);
            let mut watch = Watch::new();
            for (ts, damaged) in [(1, first), (2, false), (1, second)] {
                watch.resolved(unit(ts, damaged));
            }
            watch.advance(SETTLE_US);
            // Judged already: the last one and an older one.
            watch.resolved(unit(2, true));
            watch.resolved(unit(1, true));
            watch.advance(2 * SETTLE_US);
            let window = lab51::take();
            let seen = window.columns().iter().find(|(n, _)| *n == "damage_episodes").unwrap().1;
            assert_eq!(seen, episodes, "{first} {second}");
        }
        lab51::force(false, false, false);
    }
}
