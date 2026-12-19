//! Admission on the RTC thread. Only this producer can append or invalidate.
//! The decoder can remove any FIFO prefix, even during an IDR submission.
use std::cell::Cell;

pub(crate) const BURST_QUEUE_CAPACITY: usize = 12;

#[derive(Clone, Copy, Default)]
enum Window {
    #[default]
    Off,
    SinceIdr(usize),
    AwaitIdr,
}

// Cell keeps the producer single-threaded. No counter shared with the decoder
// needs to be reset while an old generation is being dequeued.
#[derive(Default)]
pub(crate) struct IdrAdmission(Cell<Window>);

impl IdrAdmission {
    pub fn enable(&mut self) {
        // Until the first IDR, count the entire queue.
        self.0.set(Window::SinceIdr(BURST_QUEUE_CAPACITY));
    }

    pub fn enabled(&self) -> bool {
        !matches!(self.0.get(), Window::Off)
    }

    pub fn invalidate(&self) {
        if self.enabled() {
            self.0.set(Window::AwaitIdr);
        }
    }

    pub fn begin_idr(&self, physical: usize) -> bool {
        if !self.enabled() {
            return true; // Baseline keeps its bounded wait for a slot.
        }
        // A lost IDR must not admit its dependents. A free slot stays free
        // until try_send because this thread is the only producer.
        self.invalidate();
        physical < BURST_QUEUE_CAPACITY
    }

    pub fn accepted(&self, is_idr: bool) {
        match self.0.get() {
            Window::Off => {}
            _ if is_idr => self.0.set(Window::SinceIdr(1)),
            Window::SinceIdr(n) => self
                .0
                .set(Window::SinceIdr((n + 1).min(BURST_QUEUE_CAPACITY))),
            Window::AwaitIdr => {}
        }
    }

    pub fn depth(&self, physical: usize) -> Option<usize> {
        match self.0.get() {
            Window::Off => Some(physical),
            // All successful sends since the IDR form the newest FIFO suffix.
            // If any have left, all older entries must have left first.
            Window::SinceIdr(n) => Some(physical.min(n)),
            Window::AwaitIdr => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BURST_QUEUE_CAPACITY as CAP, IdrAdmission};

    #[test]
    fn off_keeps_physical_depth_and_idr_timeout_path() {
        let window = IdrAdmission::default();
        assert!(!window.enabled());
        assert!(window.begin_idr(CAP));
        window.accepted(true);
        window.accepted(false);
        window.invalidate();
        for n in 0..=CAP {
            assert_eq!(window.depth(n), Some(n));
        }
    }

    #[test]
    fn every_fifo_prefix_can_leave_around_invalidation_and_publication() {
        let mut window = IdrAdmission::default();
        window.enable();
        assert_eq!(window.depth(CAP), Some(CAP));
        for observed in 0..CAP {
            for stale_at_send in 0..=observed {
                for sent in 1..=CAP - stale_at_send {
                    assert!(window.begin_idr(observed));
                    window.accepted(true);
                    for _ in 1..sent {
                        window.accepted(false);
                    }
                    // The consumer can even take the IDR before accepted(true).
                    for popped in 0..=stale_at_send + sent {
                        let physical = stale_at_send + sent - popped;
                        let live = sent - popped.saturating_sub(stale_at_send);
                        assert_eq!(window.depth(physical), Some(live));
                    }
                }
            }
        }
    }

    #[test]
    fn failed_idr_or_resync_requires_a_successful_idr() {
        let mut window = IdrAdmission::default();
        window.enable();
        assert!(!window.begin_idr(CAP));
        assert_eq!(window.depth(0), None);
        assert!(window.begin_idr(CAP - 1));
        assert_eq!(window.depth(CAP - 1), None); // No successful send yet.
        window.accepted(true);
        assert_eq!(window.depth(CAP), Some(1));
        for _ in 0..2 {
            window.invalidate();
            assert_eq!(window.depth(0), None);
        }
        assert!(window.begin_idr(6));
        window.accepted(true);
        for _ in 0..1000 {
            window.accepted(false);
        }
        assert_eq!(window.depth(CAP), Some(CAP));
    }
}
