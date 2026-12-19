//! Suggests a bitrate cap for the NEXT xHome connection (opt-in, Lab). It never
//! touches the running stream, TWCC or the settings file. The player accepts it
//! in Settings; it is then used once.
//!
//! Evidence is one row per second: packets that piled up before the socket
//! (stamp-based queue delay) together with frames damaged by missing packets.
//! Rows where this device was late are ignored: the same symptoms then have a
//! local cause. Traffic says how much was sent, not how much would fit, and the
//! local network probe is a LAN round trip, so neither is used as a capacity.
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

/// Cap assumed when the player set none.
const DEFAULT_KBPS: u32 = 5_000;
const FLOOR_KBPS: u32 = 500;
const STEP_UP_KBPS: u32 = 500;
const QUEUE_PEAK_US: u64 = 120_000;
/// The RTC thread reached a packet this late, or the receive thread slept.
const LOCAL_BUSY_US: u64 = 50_000;
/// Rows with evidence needed among the last `WINDOW` usable ones.
const HITS: u32 = 5;
const WINDOW: u32 = 10;
/// Clean busy rows before taking part of the suggestion back.
const CLEAN_ROWS: u32 = 120;
const ACTIVE_PERCENT: u64 = 85;
/// Consecutive rows without evidence after which what came before says nothing
/// about the link now.
const STALE_ROWS: u32 = 5;

/// Suggested cap after the last session, 0 = none. RAM only.
static OFFER: AtomicU32 = AtomicU32::new(0);

pub(crate) fn offer() -> Option<u32> {
    Some(OFFER.load(Relaxed)).filter(|kbps| *kbps != 0)
}
pub(crate) fn forget() {
    OFFER.store(0, Relaxed);
}
pub(crate) fn publish(suggested: Option<u32>) {
    OFFER.store(suggested.unwrap_or(0), Relaxed);
}

/// Highest cap this session may suggest, from the cap requested without one.
pub(crate) fn ceiling(requested: u32) -> u32 {
    if requested == 0 { DEFAULT_KBPS } else { requested }
}

/// The cap to request when the player accepted `accepted` kbps (0 = did not).
/// Only ever lowers it.
pub(crate) fn apply(requested: u32, accepted: u32) -> u32 {
    if accepted >= FLOOR_KBPS && accepted < ceiling(requested) {
        accepted
    } else {
        requested
    }
}

/// One usable second.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Row {
    pub(crate) queue_peak_us: u64,
    pub(crate) dam_holes: u64,
    pub(crate) process_delay_us: u64,
    pub(crate) rx_gap_us: u64,
    pub(crate) video_kbps: u64,
    /// The decode queue refused frames, or the picture waited for an IDR.
    pub(crate) troubled: bool,
}

#[derive(Debug)]
pub(crate) struct Advisor {
    ceiling: u32,
    /// Cap requested for this session.
    running: u32,
    next: u32,
    rows: u32,
    clean: u32,
    /// Rows in a row that were invalid or late on this device / had no traffic.
    blind: u32,
    quiet: u32,
    lowered: bool,
}

impl Advisor {
    /// `running` below `ceiling` = this session uses an accepted suggestion.
    pub(crate) fn new(ceiling: u32, running: u32) -> Self {
        let running = if running == 0 { ceiling } else { running.min(ceiling) };
        Self { ceiling, running, next: running, rows: 0, clean: 0, blind: 0, quiet: 0, lowered: false }
    }

    /// `None` = no valid telemetry for this second: proves nothing either way.
    pub(crate) fn observe(&mut self, row: Option<Row>) -> Option<u32> {
        let usable = row.filter(|row| {
            row.process_delay_us < LOCAL_BUSY_US && row.rx_gap_us < LOCAL_BUSY_US
        });
        let Some(row) = usable else {
            self.blind += 1;
            if self.blind >= STALE_ROWS {
                (self.rows, self.clean) = (0, 0);
            }
            return self.suggestion();
        };
        self.blind = 0;
        let queued = row.queue_peak_us >= QUEUE_PEAK_US;
        let hit = queued && row.dam_holes > 0;
        self.rows = ((self.rows << 1) | u32::from(hit)) & ((1 << WINDOW) - 1);
        if hit {
            self.clean = 0;
            if !self.lowered && self.rows.count_ones() >= HITS {
                // Once per session: the next one brings its own evidence.
                self.lowered = true;
                self.next = (self.running * 7 / 10 / 100 * 100).max(FLOOR_KBPS).min(self.running);
            }
        } else if queued || row.dam_holes > 0 || row.troubled {
            self.clean = 0;
        } else if row.video_kbps * 100 >= u64::from(self.running) * ACTIVE_PERCENT {
            self.quiet = 0;
            self.clean += 1;
            if self.clean >= CLEAN_ROWS {
                self.clean = 0;
                self.next = (self.next + STEP_UP_KBPS).min(self.ceiling);
            }
        } else {
            // A quiet screen does not show that more would fit.
            self.quiet += 1;
            if self.quiet >= STALE_ROWS {
                self.clean = 0;
            }
        }
        self.suggestion()
    }

    pub(crate) fn suggestion(&self) -> Option<u32> {
        (self.next < self.ceiling && self.next >= FLOOR_KBPS).then_some(self.next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAD: Row = Row { queue_peak_us: 180_000, dam_holes: 3, process_delay_us: 4_000, rx_gap_us: 2_000, video_kbps: 4_000, troubled: false };
    const BUSY: Row = Row { queue_peak_us: 9_000, dam_holes: 0, process_delay_us: 4_000, rx_gap_us: 2_000, video_kbps: 4_900, troubled: false };

    fn feed(a: &mut Advisor, row: Option<Row>, n: usize) -> Option<u32> {
        (0..n).map(|_| a.observe(row)).last().unwrap()
    }

    #[test]
    fn sustained_pressure_lowers_once_on_a_grid() {
        let mut a = Advisor::new(5000, 5000);
        assert_eq!(feed(&mut a, Some(BAD), 4), None);
        assert_eq!(feed(&mut a, Some(BAD), 1), Some(3500));
        assert_eq!(feed(&mut a, Some(BAD), 500), Some(3500));
    }

    #[test]
    fn isolated_or_partial_symptoms_are_not_enough() {
        let mut a = Advisor::new(5000, 5000);
        for _ in 0..100 {
            // 4 hits in every 10.
            feed(&mut a, Some(BAD), 4);
            assert_eq!(feed(&mut a, Some(BUSY), 6), None);
        }
        let only_queue = Row { dam_holes: 0, ..BAD };
        let only_damage = Row { queue_peak_us: 0, ..BAD };
        assert_eq!(feed(&mut a, Some(only_queue), 100), None);
        assert_eq!(feed(&mut a, Some(only_damage), 100), None);
    }

    #[test]
    fn local_delay_is_not_blamed_on_the_network() {
        let mut a = Advisor::new(5000, 5000);
        assert_eq!(feed(&mut a, Some(Row { process_delay_us: 50_000, ..BAD }), 300), None);
        assert_eq!(feed(&mut a, Some(Row { rx_gap_us: 50_000, ..BAD }), 300), None);
    }

    #[test]
    fn silence_and_invalid_rows_never_raise() {
        let mut a = Advisor::new(5000, 5000);
        feed(&mut a, Some(BAD), 5);
        assert_eq!(feed(&mut a, None, 10_000), Some(3500));
        assert_eq!(feed(&mut a, Some(Row { video_kbps: 200, ..BUSY }), 10_000), Some(3500));
        assert_eq!(feed(&mut a, Some(Row { process_delay_us: 60_000, ..BUSY }), 10_000), Some(3500));
    }

    #[test]
    fn recovers_slowly_up_to_the_manual_cap() {
        let mut a = Advisor::new(4500, 4500);
        assert_eq!(feed(&mut a, Some(BAD), 5), Some(3100));
        assert_eq!(feed(&mut a, Some(BUSY), 119), Some(3100));
        assert_eq!(feed(&mut a, Some(BAD), 1), Some(3100), "starts over");
        assert_eq!(feed(&mut a, Some(BUSY), 120), Some(3600));
        assert_eq!(feed(&mut a, Some(BUSY), 120), Some(4100));
        assert_eq!(feed(&mut a, Some(BUSY), 120), None, "back at the manual cap");
        assert_eq!(feed(&mut a, Some(BUSY), 1_200), None);
    }

    #[test]
    fn evidence_expires_across_a_long_interruption() {
        let local = Row { process_delay_us: 60_000, ..BAD };
        let quiet = Row { video_kbps: 100, ..BUSY };
        for gap in [None, Some(local), Some(quiet)] {
            let mut a = Advisor::new(5000, 5000);
            feed(&mut a, Some(BAD), 4);
            feed(&mut a, gap, 60);
            assert_eq!(feed(&mut a, Some(BAD), 1), None, "4 bad, {gap:?}, 1 bad");
            assert_eq!(feed(&mut a, Some(BAD), 4), Some(3500), "new evidence counts");

            let mut a = Advisor::new(5000, 3500);
            let busy = Row { video_kbps: 3_400, ..BUSY };
            feed(&mut a, Some(busy), 119);
            feed(&mut a, gap, 60);
            assert_eq!(feed(&mut a, Some(busy), 1), Some(3500), "119 clean, {gap:?}, 1 clean");
            assert_eq!(feed(&mut a, Some(busy), 119), Some(4000));
        }
        // A hiccup of a few rows does not.
        let mut a = Advisor::new(5000, 5000);
        feed(&mut a, Some(BAD), 4);
        feed(&mut a, None, 4);
        assert_eq!(feed(&mut a, Some(BAD), 1), Some(3500));
    }

    #[test]
    fn overflow_or_an_idr_wait_never_counts_as_clean() {
        let mut a = Advisor::new(5000, 3500);
        for _ in 0..20 {
            feed(&mut a, Some(BUSY), 119);
            assert_eq!(feed(&mut a, Some(Row { troubled: true, ..BUSY }), 1), Some(3500));
        }
    }

    #[test]
    fn a_lowered_session_keeps_its_cap_until_there_is_evidence() {
        let mut a = Advisor::new(5000, 3500);
        assert_eq!(a.suggestion(), Some(3500));
        assert_eq!(feed(&mut a, None, 50), Some(3500));
        let busy = Row { video_kbps: 3_000, ..BUSY };
        assert_eq!(feed(&mut a, Some(busy), 120), Some(4000));
        let mut a = Advisor::new(5000, 3500);
        assert_eq!(feed(&mut a, Some(BAD), 5), Some(2400));
    }

    #[test]
    fn floors_and_small_manual_caps() {
        let mut a = Advisor::new(600, 600);
        assert_eq!(feed(&mut a, Some(BAD), 5), Some(500));
        for manual in [200, 500] {
            let mut a = Advisor::new(manual, manual);
            assert_eq!(feed(&mut a, Some(BAD), 50), None);
        }
    }

    #[test]
    fn applying_only_lowers_and_needs_consent() {
        for requested in [0, 250, 500, 3500, 5000, 8000] {
            assert_eq!(apply(requested, 0), requested);
            assert_eq!(apply(requested, 20_000), requested);
            assert_eq!(apply(requested, 100), requested);
            assert!(apply(requested, 2500) <= ceiling(requested));
        }
        assert_eq!(apply(0, 3500), 3500);
        assert_eq!(apply(5000, 3500), 3500);
        assert_eq!(apply(3000, 3500), 3000, "a lower manual cap wins");
    }

    #[test]
    fn the_offer_lives_in_ram_until_replaced() {
        publish(Some(3500));
        assert_eq!(offer(), Some(3500));
        publish(None);
        assert_eq!(offer(), None);
        publish(Some(2400));
        forget();
        assert_eq!(offer(), None);
    }
}
