//! Bound uninterrupted receive work in xHome Lab. A packet already inside
//! handle_read always finishes. The time budget is not a hard real-time bound.
use std::time::{Duration, Instant};

const PACKETS: usize = 16;
const BUDGET: Duration = Duration::from_millis(2);

#[derive(Default)]
pub(crate) struct Batch {
    pub(crate) count: usize,
    first: Option<Instant>,
}

impl Batch {
    pub(crate) fn completed(&mut self, started: Instant, finished: Instant) -> Duration {
        self.count += 1;
        finished.saturating_duration_since(*self.first.get_or_insert(started))
    }

    pub(crate) fn boundary(&self, enabled: bool, elapsed: Duration) -> bool {
        enabled && (self.count >= PACKETS || elapsed >= BUDGET)
    }
}

/// Preserve one media/feedback pass per drained burst. Even for a
/// continuously full channel, run the media pass at least once per
/// frame budget (plus the final packet and other non-preemptible work).
#[derive(Default)]
pub(crate) struct Burst(Option<Instant>);

impl Burst {
    pub(crate) fn input_only(&mut self, cut: bool, began: Instant, now: Instant) -> bool {
        if cut
            && now.saturating_duration_since(*self.0.get_or_insert(began))
                < Duration::from_micros(16_667)
        {
            return true;
        }
        self.0 = None;
        false
    }
}

/// Measures time to *inspect* pending input. Keep the oldest unsampled
/// change even when hundreds of newer analog samples replace its value.
#[derive(Default)]
pub(crate) struct Changes {
    first: Option<Instant>,
    count: u32,
}

impl Changes {
    pub(crate) fn note(&mut self, at: Instant) {
        self.first.get_or_insert(at);
        self.count = self.count.saturating_add(1);
    }

    pub(crate) fn measured(&self, now: Instant) -> Option<(Duration, u32)> {
        self.first
            .map(|at| (now.saturating_duration_since(at), self.count - 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn us(t: u64) -> Duration {
        Duration::from_micros(t)
    }

    #[test]
    fn packets_before_time_limit() {
        let t = Instant::now();
        let mut b = Batch::default();
        for i in 1..=16 {
            let elapsed = b.completed(t + us((i - 1) * 50), t + us(i * 50));
            assert_eq!(elapsed, us(i * 50));
            assert_eq!(b.boundary(true, elapsed), i == 16);
            assert!(!b.boundary(false, elapsed));
        }
    }

    #[test]
    fn includes_stalls_and_finishes_expensive_packet() {
        let t = Instant::now();
        let mut b = Batch::default();
        let d = b.completed(t, t + us(1999));
        assert!(!b.boundary(true, d));
        let d = b.completed(t + us(1999), t + us(2000));
        assert!(b.boundary(true, d));
        let mut b = Batch::default();
        let d = b.completed(t, t + us(8000));
        assert!(b.boundary(true, d));
        assert!(!b.boundary(false, d));
        assert_eq!(b.count, 1);
    }

    #[test]
    fn feedback_cannot_be_starved_by_a_continuous_burst() {
        let t = Instant::now();
        let mut burst = Burst::default();
        assert!(burst.input_only(true, t, t + us(2000)));
        assert!(burst.input_only(true, t + us(14000), t + us(16666)));
        assert!(!burst.input_only(true, t + us(16666), t + us(16667)));
        assert!(burst.input_only(true, t + us(17000), t + us(19000)));
        assert!(!burst.input_only(false, t + us(19000), t + us(19001)));
        assert!(!burst.input_only(true, t + us(21000), t + us(40000)));
    }

    #[test]
    fn coalescing_does_not_hide_wait_time() {
        let t = Instant::now();
        let mut changes = Changes::default();
        assert_eq!(changes.measured(t), None);
        changes.note(t);
        assert_eq!(changes.measured(t + us(200)), Some((us(200), 0)));
        changes.note(t + us(15000));
        changes.note(t + us(19000));
        assert_eq!(changes.measured(t + us(20000)), Some((us(20000), 2)));
    }

    #[test]
    fn split_bursts_preserve_fifo_and_service_all_frames() {
        for cost in [10, 125, 360, 2000, 4300] {
            let start = Instant::now();
            let mut seen = Vec::new();
            let mut b = Batch::default();
            for i in 0..2048 {
                let at = start + us(cost * i);
                seen.push(i);
                let elapsed = b.completed(at, at + us(cost));
                assert!(b.count <= PACKETS);
                assert!(elapsed < BUDGET + us(cost));
                if b.boundary(true, elapsed) {
                    b = Batch::default();
                }
            }
            assert!(seen.into_iter().eq(0..2048));
        }
    }
}
