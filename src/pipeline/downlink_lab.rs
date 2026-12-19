//! Lab-only downlink bottleneck: a FIFO that releases datagrams the way a slow
//! link would, so the console's reaction to congestion feedback can be tested
//! on a home LAN. Pure state: no clock, no I/O, never blocks or sleeps.
//!
//! Timeline, in µs since the first video datagram: free for 60 s, limited for
//! 60 s, free again. While limited, packets leave one after another at
//! `kbps` with no burst allowance, and those that would spend more than
//! 200 ms in the queue are dropped on arrival (tail drop).
//!
//! The exit instant is fixed when a packet is accepted, so a late `pop` does
//! not change it. Use that instant as the packet's arrival time, otherwise the
//! feedback sent to the console would describe the real LAN.

use std::collections::VecDeque;

const LIMIT_START_US: u64 = 60_000_000;
const LIMIT_END_US: u64 = 120_000_000;
const MAX_QUEUE_US: u64 = 200_000;
/// Memory bounds, in every phase. 200 ms at 20 Mbps is about 0.5 MB, so they
/// are only reached when the caller stops calling `pop`.
const MAX_PACKETS: usize = 2_048;
const MAX_BYTES: usize = 2 * 1024 * 1024;

struct Queued<T> {
    exit_us: u64,
    bytes: usize,
    packet: T,
}

pub struct Downlink<T> {
    kbps: u32,
    queue: VecDeque<Queued<T>>,
    queued_bytes: usize,
    /// Newest time seen by `push`; an older one is treated as this one.
    now_us: u64,
    /// When the link finishes the last accepted packet.
    link_free_us: u64,
    /// Fraction of a µs owed by the link, in 1/`kbps` µs. Keeps the long-run
    /// rate exact.
    carry: u64,
}

impl<T> Downlink<T> {
    /// `kbps` applies during the limited phase; 0 disables the limiter.
    pub fn new(kbps: u32) -> Self {
        Self {
            kbps,
            queue: VecDeque::new(),
            queued_bytes: 0,
            now_us: 0,
            link_free_us: 0,
            carry: 0,
        }
    }

    /// The limit in force at `now_us`; 0 = no limit.
    pub fn active_kbps(&self, now_us: u64) -> u32 {
        if (LIMIT_START_US..LIMIT_END_US).contains(&now_us) {
            self.kbps
        } else {
            0
        }
    }

    /// Queues one datagram. Returns false if it was dropped.
    pub fn push(&mut self, now_us: u64, bytes: usize, packet: T) -> bool {
        self.now_us = self.now_us.max(now_us);
        let now_us = self.now_us;
        let queued_bytes = self.queued_bytes.saturating_add(bytes);
        if self.queue.len() >= MAX_PACKETS || queued_bytes > MAX_BYTES {
            return false;
        }

        let busy = self.link_free_us > now_us;
        let start_us = self.link_free_us.max(now_us);
        let (exit_us, carry) = self.transmit(start_us, bytes, if busy { self.carry } else { 0 });
        // An idle link always takes the packet, even if it is slower than that.
        if busy && exit_us - now_us > MAX_QUEUE_US {
            return false;
        }

        self.link_free_us = exit_us;
        self.carry = carry;
        self.queued_bytes = queued_bytes;
        self.queue.push_back(Queued {
            exit_us,
            bytes,
            packet,
        });
        true
    }

    /// The next datagram that has left the link by `now_us`, with its exit
    /// instant. Call it until it returns `None`.
    pub fn pop(&mut self, now_us: u64) -> Option<(u64, T)> {
        if self.queue.front()?.exit_us > now_us {
            return None;
        }
        let Queued {
            exit_us,
            bytes,
            packet,
        } = self.queue.pop_front()?;
        self.queued_bytes -= bytes;
        Some((exit_us, packet))
    }

    /// Exit instant and new carry for a packet that starts at `start_us`.
    fn transmit(&self, start_us: u64, bytes: usize, carry: u64) -> (u64, u64) {
        let kbps = u64::from(self.active_kbps(start_us));
        if kbps == 0 {
            return (start_us, 0);
        }
        // bytes * 8 bits / (kbps * 1000 bits/s) = bytes * 8000 / kbps µs.
        let owed = (bytes as u64).saturating_mul(8_000).saturating_add(carry);
        let exit_us = start_us.saturating_add(owed / kbps);
        if exit_us >= LIMIT_END_US {
            // The limit ends mid-packet: the rest goes out at once.
            (LIMIT_END_US, 0)
        } else {
            (exit_us, owed % kbps)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000;

    fn drain<T>(link: &mut Downlink<T>, now_us: u64) -> Vec<(u64, T)> {
        std::iter::from_fn(|| link.pop(now_us)).collect()
    }

    /// Offers `offered_kbps` of 1200-byte packets in `from..to`, polling every
    /// millisecond. Returns (arrival, exit) per delivered packet, and drops.
    fn run(
        link: &mut Downlink<u64>,
        offered_kbps: u64,
        from: u64,
        to: u64,
    ) -> (Vec<(u64, u64)>, u32) {
        let gap_us = 1_200 * 8_000 / offered_kbps;
        let (mut out, mut drops, mut next) = (Vec::new(), 0, from);
        for now in (from..to + S).step_by(1_000) {
            while next <= now && next < to {
                drops += u32::from(!link.push(next, 1_200, next));
                next += gap_us;
            }
            out.extend(
                drain(link, now)
                    .into_iter()
                    .map(|(exit, arrival)| (arrival, exit)),
            );
        }
        assert!(link.queue.is_empty());
        (out, drops)
    }

    #[test]
    fn limit_is_active_only_in_the_middle_minute() {
        let link = Downlink::<()>::new(2_500);
        for (now, expected) in [
            (0, 0),
            (60 * S - 1, 0),
            (60 * S, 2_500),
            (120 * S - 1, 2_500),
            (120 * S, 0),
            (u64::MAX, 0),
        ] {
            assert_eq!(link.active_kbps(now), expected, "at {now}");
        }
        assert_eq!(Downlink::<()>::new(0).active_kbps(90 * S), 0);
    }

    #[test]
    fn free_phases_and_disabled_limiter_are_transparent() {
        for (kbps, from, to) in [
            (500, 0, 60 * S),
            (500, 120 * S, 150 * S),
            (0, 50 * S, 130 * S),
        ] {
            let (out, drops) = run(&mut Downlink::new(kbps), 20_000, from, to);
            assert_eq!(drops, 0);
            assert!(out.iter().all(|(arrival, exit)| arrival == exit));
        }
    }

    #[test]
    fn saturated_rate_matches_the_limit() {
        // 2_300 and 777 do not divide evenly: the carry must absorb it.
        for kbps in [500_u32, 777, 1_500, 2_300, 2_500, 3_500] {
            let (out, drops) = run(&mut Downlink::new(kbps), 8_000, 60 * S, 120 * S);
            assert!(drops > 0);
            let inside = out.iter().filter(|(_, exit)| *exit < 120 * S).count() as u64;
            let expected = u64::from(kbps) * 1_000 * 60 / 8 / 1_200;
            assert!(
                inside.abs_diff(expected) <= 1,
                "{kbps}: {inside} vs {expected}"
            );
        }
    }

    #[test]
    fn below_the_limit_only_adds_serialization_time() {
        let (out, drops) = run(&mut Downlink::new(2_500), 2_000, 60 * S, 119 * S);
        assert_eq!(drops, 0);
        // 1200 B at 2500 kbps = 3840 µs.
        assert!(out.iter().all(|(arrival, exit)| exit - arrival == 3_840));
    }

    #[test]
    fn fractions_of_a_microsecond_carry_over() {
        let mut link = Downlink::new(3_000);
        for i in 0..6 {
            assert!(link.push(60 * S, 1, i)); // 2.67 µs each
        }
        let exits: Vec<u64> = drain(&mut link, 61 * S)
            .iter()
            .map(|(t, _)| t - 60 * S)
            .collect();
        assert_eq!(exits, [2, 5, 8, 10, 13, 16]);
    }

    #[test]
    fn queue_holds_exactly_200_ms_and_recovers() {
        // 1250 B at 1000 kbps = 10 ms each: twenty fit, the next does not.
        let mut link = Downlink::new(1_000);
        let accepted: Vec<bool> = (0..22).map(|i| link.push(70 * S, 1_250, i)).collect();
        assert_eq!(accepted.iter().filter(|a| **a).count(), 20);
        assert!(accepted[..20].iter().all(|a| *a));
        // A drop takes no link time: one slot opens after one transmission.
        assert!(!link.push(70 * S + 9_999, 1_250, 98));
        assert!(link.push(70 * S + 10_000, 1_250, 99));
        let out = drain(&mut link, 71 * S);
        assert_eq!(out.last(), Some(&(70 * S + 210_000, 99)));
        assert_eq!(out.len(), 21);
    }

    #[test]
    fn idle_link_accepts_a_packet_slower_than_the_queue() {
        let mut link = Downlink::new(10);
        assert!(link.push(60 * S, 1_200, 'a')); // 960 ms
        assert!(!link.push(60 * S, 1_200, 'b'));
        assert_eq!(link.pop(60 * S + 959_999), None);
        assert_eq!(link.pop(60 * S + 960_000), Some((60 * S + 960_000, 'a')));
    }

    #[test]
    fn limit_start_affects_only_later_packets() {
        let mut link = Downlink::new(1_000);
        assert!(link.push(60 * S - 1, 1_250, 1));
        assert!(link.push(60 * S, 1_250, 2));
        assert_eq!(
            drain(&mut link, 61 * S),
            [(60 * S - 1, 1), (60 * S + 10_000, 2)]
        );
    }

    #[test]
    fn backlog_leaves_in_order_when_the_limit_ends() {
        let mut link = Downlink::new(1_000);
        let start = 120 * S - 25_000;
        for i in 0..5 {
            assert!(link.push(start, 1_250, i));
        }
        // Arrives after the end but before anybody polled.
        assert!(link.push(120 * S + 7, 1_250, 5));
        assert_eq!(
            drain(&mut link, 120 * S - 1),
            [(start + 10_000, 0), (start + 20_000, 1)]
        );
        assert_eq!(
            drain(&mut link, 121 * S),
            [(120 * S, 2), (120 * S, 3), (120 * S, 4), (120 * S + 7, 5)]
        );
    }

    #[test]
    fn late_pop_keeps_the_scheduled_exit() {
        let mut link = Downlink::new(1_000);
        link.push(60 * S, 1_250, ());
        assert_eq!(link.pop(60 * S + 9_999), None);
        assert_eq!(link.pop(90 * S), Some((60 * S + 10_000, ())));
        assert_eq!(link.pop(90 * S), None);
    }

    #[test]
    fn memory_is_bounded_and_released() {
        for (bytes, fits) in [(1, MAX_PACKETS), (64 * 1024, MAX_BYTES / (64 * 1024))] {
            let mut link = Downlink::new(0);
            for round in 0..3 {
                let accepted = (0..MAX_PACKETS + 10)
                    .filter(|_| link.push(round, bytes, ()))
                    .count();
                assert_eq!(accepted, fits);
                assert_eq!(drain(&mut link, round).len(), fits);
                assert_eq!(link.queued_bytes, 0);
            }
        }
    }

    #[test]
    fn extreme_inputs_are_safe() {
        let mut link = Downlink::new(1);
        assert!(!link.push(60 * S, usize::MAX, 0));
        assert!(link.push(60 * S, 0, 1));
        assert!(link.push(60 * S, MAX_BYTES / 2, 2)); // cut short by the end of the limit
        assert!(link.push(u64::MAX, 1_200, 3));
        assert!(link.push(0, 1_200, 4)); // time going backwards
        assert_eq!(
            drain(&mut link, u64::MAX),
            [(60 * S, 1), (120 * S, 2), (u64::MAX, 3), (u64::MAX, 4)]
        );
    }

    #[test]
    fn random_traffic_keeps_every_invariant() {
        let mut rng = 0x9E37_79B9_7F4A_7C15_u64;
        let mut random = move |n: u64| {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng % n
        };
        for kbps in [300_u32, 1_500, 2_500, 7_001] {
            let mut link = Downlink::new(kbps);
            let (mut now, mut accepted, mut out) = (55 * S, Vec::new(), Vec::new());
            while now < 125 * S {
                now += random(3_000);
                let bytes = 40 + random(1_400) as usize;
                let item = (accepted.len(), now, bytes);
                if link.push(now, bytes, item) {
                    accepted.push(item);
                }
                if random(4) == 0 {
                    out.extend(drain(&mut link, now));
                }
            }
            out.extend(drain(&mut link, now + S));

            // Nothing lost, duplicated or reordered after being accepted.
            assert_eq!(
                out.iter().map(|(_, item)| *item).collect::<Vec<_>>(),
                accepted
            );
            let mut previous = 0;
            for (exit, (_, arrival, bytes)) in &out {
                assert!(*exit >= previous && exit >= arrival);
                let alone_us = *bytes as u64 * 8_000 / u64::from(kbps);
                assert!(exit - arrival <= MAX_QUEUE_US.max(alone_us));
                // Each packet gets its full transmission time (±1 µs rounding).
                if *arrival >= LIMIT_START_US && *exit < LIMIT_END_US {
                    assert!(exit - previous.max(*arrival) >= alone_us);
                }
                previous = *exit;
            }
        }
    }
}
