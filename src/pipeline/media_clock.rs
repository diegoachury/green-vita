//! Time base for the assembler's 4 ms / 12 ms / park deadlines (opt-in, Lab).
//!
//! The deadlines used to run on processing time. When the RTC thread falls
//! behind, a repair packet can be waiting in the receive FIFO, received in time,
//! while its deadline expires. Here time advances with *arrivals*: to the stamp
//! of each packet as it is processed, and between packets only as far as the
//! FIFO is known to have been read. An empty FIFO means "until now", so silence
//! still expires deadlines on the normal clock.
//!
//! Monotonic, never ahead of the caller's clock. All values in µs of one clock.
#[derive(Debug, Default)]
pub(crate) struct MediaClock {
    enabled: bool,
    at: u64,
}

impl MediaClock {
    pub(crate) fn new(enabled: bool) -> Self {
        Self { enabled, at: 0 }
    }

    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Time of a packet being processed. Without a usable stamp, time stands
    /// still: nothing expires because of a packet of unknown age.
    pub(crate) fn packet(&mut self, stamp: Option<u64>, now: u64) -> u64 {
        if !self.enabled {
            return now;
        }
        match stamp {
            Some(stamp) if stamp <= now => self.at = self.at.max(stamp),
            _ if self.at == 0 => self.at = now,
            _ => {}
        }
        self.at
    }

    /// Time when no packet is being processed. `seen`: every datagram received
    /// before it has been read (see `RtcTransport::seen`).
    pub(crate) fn idle(&mut self, seen: u64, now: u64) -> u64 {
        if !self.enabled {
            return now;
        }
        self.at = self.at.max(seen.min(now));
        self.at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_is_the_callers_clock() {
        let mut clock = MediaClock::new(false);
        assert_eq!(clock.packet(Some(5), 100), 100);
        assert_eq!(clock.idle(7, 101), 101);
        assert_eq!(clock.packet(None, 90), 90);
    }

    #[test]
    fn follows_arrivals_and_returns_to_now_when_drained() {
        let mut clock = MediaClock::new(true);
        assert_eq!(clock.packet(Some(1_000), 50_000), 1_000);
        assert_eq!(clock.packet(Some(2_000), 60_000), 2_000);
        assert_eq!(clock.idle(2_500, 60_001), 2_500, "partial pass");
        assert_eq!(clock.idle(70_000, 70_000), 70_000, "FIFO empty");
    }

    #[test]
    fn monotonic_and_never_in_the_future() {
        let mut clock = MediaClock::new(true);
        clock.packet(Some(9_000), 10_000);
        assert_eq!(clock.packet(Some(8_000), 10_001), 9_000);
        assert_eq!(clock.idle(1, 10_002), 9_000);
        assert_eq!(clock.packet(Some(99_000), 10_003), 9_000, "bad stamp");
        assert_eq!(clock.idle(99_000, 10_004), 10_004);
    }

    #[test]
    fn missing_stamps_hold_time_until_the_next_known_one() {
        let mut clock = MediaClock::new(true);
        assert_eq!(clock.packet(None, 400), 400, "first packet of a session");
        for now in 500..600 {
            assert_eq!(clock.packet(None, now), 400);
        }
        assert_eq!(clock.packet(Some(450), 601), 450);
    }
}
