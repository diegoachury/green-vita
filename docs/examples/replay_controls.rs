//! From the repository root, run rustc --edition=2024 -O docs/examples/replay_controls.rs
//! or add --test for the checks. Only the repository's video arrival times are replayed.
//!
//! An input change can be noticed at the end of receive() or immediately when idle.
//! Each extra return to the pump costs zero here. No sleeps, drops, other pump work,
//! input coalescing, analog rate limit, network return path or display are modeled.
//! These are simulated local opportunities to check input, not measured controller lag.
//! Turns count nonempty drains. Each budget hit requests an immediate next pump
//! even if it finds no packets. Elapsed time runs from zero to the last completion.
#[allow(dead_code)]
#[path = "../../src/api/streaming/rtc/service.rs"]
mod service;
use std::fs;
use std::time::{Duration, Instant};

const COSTS_US: [u64; 5] = [50, 125, 250, 750, 2500];
#[cfg(test)]
const MAX_PACKETS: usize = 16;
#[cfg(test)]
const BUDGET_US: u64 = 2000;

#[derive(Clone, Copy)]
struct Packet {
    at: u64,
    seq: u16,
}

fn video() -> Vec<Packet> {
    let raw = fs::read("testdata/rtpdump-chrome-wifi-180s.bin").expect("run from repository root");
    let mut rest = raw
        .strip_prefix(b"RTPDUMP1")
        .expect("invalid RTPDUMP1 header");
    let mut packets: Vec<Packet> = Vec::new();
    while !rest.is_empty() {
        let h = rest.get(..17).expect("truncated record");
        let at = u64::from_le_bytes(h[..8].try_into().unwrap());
        let seq = u16::from_le_bytes(h[8..10].try_into().unwrap());
        let len = u16::from_le_bytes(h[15..17].try_into().unwrap()) as usize;
        rest = rest.get(17 + len..).expect("truncated payload");
        if let Some(prev) = packets.last() {
            assert!(at >= prev.at);
            assert_eq!(seq, prev.seq.wrapping_add(1));
        }
        packets.push(Packet { at, seq });
    }
    assert_eq!(packets.len(), 45_436);
    assert_eq!(
        (packets[0].at, packets.last().unwrap().at),
        (4782, 179_992_174)
    );
    packets
}

struct Run {
    // RTP sequence and completion time for every packet, including sequence wrap.
    finished: Vec<(u16, u64)>,
    busy_us: Vec<u64>,
    budget_hits: usize,
    max_packet_wait_us: u64,
    elapsed_us: u64,
}

fn replay(packets: &[Packet], cost: u64, sliced: bool) -> Run {
    assert!(cost > 0 && !packets.is_empty());
    let mut finished = Vec::with_capacity(packets.len());
    let mut busy_us = Vec::new();
    let mut budget_hits = 0;
    let mut max_packet_wait_us = 0;
    let origin = Instant::now();
    let mut now = 0;
    while finished.len() < packets.len() {
        let first = finished.len();
        now = now.max(packets[first].at);
        let start = now;
        let mut batch = service::Batch::default();
        // Arrivals during processing (including at completion) can join this drain.
        while let Some(p) = packets.get(finished.len()).filter(|p| p.at <= now) {
            max_packet_wait_us = max_packet_wait_us.max(now - p.at);
            now += cost;
            finished.push((p.seq, now));
            let spent = batch.completed(
                origin + Duration::from_micros(now - cost),
                origin + Duration::from_micros(now),
            );
            if batch.boundary(sliced, spent) {
                budget_hits += 1;
                break;
            }
        }
        busy_us.push(now - start);
        // Start the next turn immediately if a packet is already pending.
    }
    assert_eq!(busy_us.iter().sum::<u64>(), packets.len() as u64 * cost);
    Run {
        finished,
        busy_us,
        budget_hits,
        max_packet_wait_us,
        elapsed_us: now,
    }
}

// Uniform input arrival in virtual time, wait rounded up to microseconds.
// A busy interval of length d contributes one sample each of 1..=d. Idle
// time contributes zeros. Count the tail directly to avoid a polling phase bias.
fn p95(busy_us: &[u64], exposure_us: u64) -> u64 {
    let mut low = 0;
    let mut high = *busy_us.iter().max().unwrap();
    while low < high {
        let mid = low + (high - low) / 2;
        let above: u64 = busy_us.iter().map(|d| d.saturating_sub(mid)).sum();
        if above <= exposure_us / 20 {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

fn compare(name: &str, packets: &[Packet]) {
    for cost in COSTS_US {
        let control = replay(packets, cost, false);
        let sliced = replay(packets, cost, true);
        assert_eq!(control.finished, sliced.finished);
        assert_eq!(control.elapsed_us, sliced.elapsed_us);
        assert_eq!(control.max_packet_wait_us, sliced.max_packet_wait_us);
        let work = packets.len() as u64 * cost;
        for (mode, run) in [("drain", &control), ("16_or_2ms", &sliced)] {
            let turns = run.busy_us.len();
            let extra = turns - control.busy_us.len();
            let max = run.busy_us.iter().max().unwrap();
            let elapsed = run.elapsed_us;
            let all = p95(&run.busy_us, elapsed);
            let busy = p95(&run.busy_us, work);
            println!(
                "{name},{mode},{cost},{},{work},{elapsed},{turns},{extra},{},{all},{busy},{max},{}",
                packets.len(),
                run.budget_hits,
                run.max_packet_wait_us
            );
        }
    }
}

fn main() {
    eprintln!("Simulation only: local input wait due to receive(), zero pump overhead.");
    println!(
        "source,mode,cost_us,packets,work_us,elapsed_us,turns,extra_turns,budget_hits,p95_all_us,p95_busy_us,max_input_wait_us,max_packet_wait_us"
    );
    // Faster than even the cheapest service rate, so the queue never empties.
    let burst: Vec<_> = (0..256)
        .map(|seq| Packet {
            at: u64::from(seq) * 25,
            seq,
        })
        .collect();
    compare("burst", &burst);
    compare("chrome_video", &video());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(times: &[u64], cost: u64, sliced: bool) -> Run {
        let packets: Vec<_> = times
            .iter()
            .enumerate()
            .map(|(i, &at)| Packet { at, seq: i as u16 })
            .collect();
        replay(&packets, cost, sliced)
    }

    #[test]
    fn inclusive_limits_and_indivisible_packets() {
        assert_eq!(run(&[0; 17], 50, true).busy_us, [800, 50]);
        assert_eq!(run(&[0; 9], 250, true).busy_us, [2000, 250]);
        assert_eq!(run(&[0; 4], 750, true).busy_us, [2250, 750]);
        assert_eq!(run(&[0; 2], 2500, true).busy_us, [2500, 2500]);
        assert_eq!(run(&[0; 17], 250, false).busy_us, [4250]);
        assert_eq!(run(&[0; 16], 125, true).budget_hits, 1);
    }

    #[test]
    fn new_arrivals_join_immediate_turns_and_idle_resets_budget() {
        let arrivals = [100, 300, 1600, 1700, 5000, 5400];
        let a = run(&arrivals, 750, false);
        let b = run(&arrivals, 750, true);
        assert_eq!(a.busy_us, [3000, 1500]);
        assert_eq!(b.busy_us, [2250, 750, 1500]);
        assert_eq!(b.max_packet_wait_us, 650);
        assert_eq!(b.budget_hits, 1);
        assert_eq!(a.finished, b.finished);
        assert_eq!(
            b.finished,
            [
                (0, 850),
                (1, 1600),
                (2, 2350),
                (3, 3100),
                (4, 5750),
                (5, 6500)
            ]
        );
    }

    #[test]
    fn weight_by_time_and_count_idle_as_zero() {
        assert_eq!(p95(&[10, 90], 100), 85);
        assert_eq!(p95(&[10, 90], 2000), 0);
        assert_eq!(p95(&[7], 7), 7);
    }

    #[test]
    fn fixture_preserves_fifo_completion_times_and_work() {
        let packets = video();
        for cost in COSTS_US {
            let a = replay(&packets, cost, false);
            let b = replay(&packets, cost, true);
            assert_eq!(a.finished, b.finished);
            assert_eq!(a.elapsed_us, b.elapsed_us);
            let bound = (MAX_PACKETS as u64).min(BUDGET_US.div_ceil(cost)) * cost;
            assert!(b.busy_us.iter().all(|&d| d <= bound));
            assert!(b.busy_us.len() >= a.busy_us.len());
            assert!(p95(&b.busy_us, b.elapsed_us) <= p95(&a.busy_us, a.elapsed_us));
        }
    }
}
