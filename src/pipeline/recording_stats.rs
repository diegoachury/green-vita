//! Why the optional recorder stopped or fell behind. Counters in RAM, read once
//! a second with the metrics row. They change neither the queue nor its limits.
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

/// A packet that took the writer thread longer than this.
const SLOW: Duration = Duration::from_millis(50);

/// Why the recording had to be cut until an IDR. One cause per cut: the damage
/// that opened it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cut {
    /// Only the end is missing: no marker, no hole, start seen.
    Tail,
    /// The start is missing.
    Start,
    /// Packets are missing in between.
    Holes,
    /// Oversize or malformed.
    Discarded,
    /// Sequence numbers before a frame that nothing received explains. A frame
    /// lost whole looks like this: nobody reports it.
    Gap,
}

#[derive(Default)]
pub(crate) struct Stats {
    /// Packets waiting in the queue now.
    packets: AtomicUsize,
    refused_bytes: AtomicU64,
    refused_packets: AtomicU64,
    peak_bytes: AtomicU64,
    peak_packets: AtomicU64,
    wait_max_us: AtomicU64,
    write_max_us: AtomicU64,
    write_slow: AtomicU64,
    skipped: AtomicU64,
    gap_max_ms: AtomicU64,
    replayed: AtomicU64,
    cuts: [AtomicU64; 5],
    idr_back: AtomicU64,
    idr_wait_max_ms: AtomicU64,
    last_video_ms: AtomicU32,
}

/// One CSV interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Window {
    /// Packets refused because the payload budget (2 MiB) was spent.
    pub(crate) refused_bytes: u64,
    /// Packets refused because all 384 slots were taken.
    pub(crate) refused_packets: u64,
    pub(crate) peak_bytes: u64,
    pub(crate) peak_packets: u64,
    /// Longest time a packet waited for the writer thread.
    pub(crate) wait_max_us: u64,
    /// Longest the writer thread took with one packet (mux, card, free space).
    pub(crate) write_max_us: u64,
    pub(crate) write_slow: u64,
    /// Frames left out while waiting for an IDR after damage.
    pub(crate) skipped: u64,
    /// Longest time between two frames that entered the queue.
    pub(crate) gap_max_ms: u64,
    /// Copies of packets of a frame already recorded. They cut nothing.
    pub(crate) replayed: u64,
    /// Cuts opened, by `Cut`.
    pub(crate) cuts: [u64; 5],
    /// Cuts closed by an IDR.
    pub(crate) idr_back: u64,
    /// Longest of those, from the damage to the IDR.
    pub(crate) idr_wait_max_ms: u64,
}

impl Stats {
    /// A new recording: nothing queued, no previous frame.
    pub(crate) fn start(&self) {
        self.packets.store(0, Relaxed);
        self.last_video_ms.store(0, Relaxed);
    }
    /// Before sending, so the writer can never count a packet out first. Returns
    /// the packets queued if this one gets in.
    pub(crate) fn reserve(&self) -> usize {
        self.packets.fetch_add(1, Relaxed) + 1
    }
    /// The queue took the packet: only now is the occupancy real.
    pub(crate) fn queued(&self, bytes: usize, packets: usize) {
        self.peak_packets.fetch_max(packets as u64, Relaxed);
        self.peak_bytes.fetch_max(bytes as u64, Relaxed);
    }
    /// The packet left the queue, or never entered it.
    pub(crate) fn release(&self) {
        self.packets.fetch_sub(1, Relaxed);
    }
    pub(crate) fn full_bytes(&self) {
        self.refused_bytes.fetch_add(1, Relaxed);
    }
    pub(crate) fn full_packets(&self) {
        self.refused_packets.fetch_add(1, Relaxed);
    }
    pub(crate) fn skipped(&self) {
        self.skipped.fetch_add(1, Relaxed);
    }
    pub(crate) fn replayed(&self) {
        self.replayed.fetch_add(1, Relaxed);
    }
    pub(crate) fn cut(&self, cause: Cut) {
        self.cuts[cause as usize].fetch_add(1, Relaxed);
    }
    pub(crate) fn idr_back(&self, waited: Duration) {
        self.idr_back.fetch_add(1, Relaxed);
        self.idr_wait_max_ms.fetch_max(waited.as_millis() as u64, Relaxed);
    }
    /// `since_start`: monotonic time of any fixed origin.
    pub(crate) fn video(&self, since_start: Duration) {
        // 0 = no previous frame.
        let now = (since_start.as_millis() as u32).wrapping_add(1).max(1);
        let last = self.last_video_ms.swap(now, Relaxed);
        if last != 0 {
            self.gap_max_ms.fetch_max(u64::from(now.wrapping_sub(last)), Relaxed);
        }
    }
    /// A pause is not a gap.
    pub(crate) fn paused(&self) {
        self.last_video_ms.store(0, Relaxed);
    }
    pub(crate) fn dequeued(&self, waited: Duration) {
        self.release();
        self.wait_max_us.fetch_max(waited.as_micros() as u64, Relaxed);
    }
    pub(crate) fn written(&self, took: Duration) {
        self.write_max_us.fetch_max(took.as_micros() as u64, Relaxed);
        if took >= SLOW {
            self.write_slow.fetch_add(1, Relaxed);
        }
    }
    pub(crate) fn drain(&self) -> Window {
        let take = |value: &AtomicU64| value.swap(0, Relaxed);
        Window {
            refused_bytes: take(&self.refused_bytes),
            refused_packets: take(&self.refused_packets),
            peak_bytes: take(&self.peak_bytes),
            peak_packets: take(&self.peak_packets),
            wait_max_us: take(&self.wait_max_us),
            write_max_us: take(&self.write_max_us),
            write_slow: take(&self.write_slow),
            skipped: take(&self.skipped),
            gap_max_ms: take(&self.gap_max_ms),
            replayed: take(&self.replayed),
            cuts: std::array::from_fn(|i| take(&self.cuts[i])),
            idr_back: take(&self.idr_back),
            idr_wait_max_ms: take(&self.idr_wait_max_ms),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn gaps_are_exact_and_a_pause_is_not_one() {
        let stats = Stats::default();
        stats.video(ms(0));
        stats.video(ms(1));
        stats.video(ms(102));
        assert_eq!(stats.drain().gap_max_ms, 101);
        stats.paused();
        stats.video(ms(9_000));
        stats.video(ms(9_016));
        assert_eq!(stats.drain().gap_max_ms, 16);
    }

    #[test]
    fn a_refused_packet_is_no_occupancy() {
        let stats = Stats::default();
        for bytes in 1..=384 {
            let packets = stats.reserve();
            stats.queued(bytes, packets);
        }
        stats.reserve();
        stats.full_packets();
        stats.release();
        let row = stats.drain();
        assert_eq!((row.peak_packets, row.peak_bytes, row.refused_packets), (384, 384, 1));
        assert_eq!(stats.reserve(), 385, "the slot was given back");
    }

    #[test]
    fn cuts_by_cause_and_the_wait_for_an_idr() {
        let stats = Stats::default();
        for cause in [Cut::Tail, Cut::Start, Cut::Holes, Cut::Holes, Cut::Discarded, Cut::Gap] {
            stats.cut(cause);
        }
        stats.idr_back(ms(40));
        stats.idr_back(ms(900));
        stats.replayed();
        let row = stats.drain();
        assert_eq!(row.cuts, [1, 1, 2, 1, 1]);
        assert_eq!((row.idr_back, row.idr_wait_max_ms), (2, 900));
        assert_eq!(row.replayed, 1);
        assert_eq!(stats.drain(), Window::default());
    }

    #[test]
    fn slow_writes_and_waits() {
        let stats = Stats::default();
        stats.reserve();
        stats.dequeued(ms(700));
        stats.written(ms(49));
        stats.written(ms(50));
        let row = stats.drain();
        assert_eq!((row.wait_max_us, row.write_max_us, row.write_slow), (700_000, 50_000, 1));
        assert_eq!(stats.drain(), Window::default());
    }
}
