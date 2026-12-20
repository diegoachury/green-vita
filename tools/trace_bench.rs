//! Cost of the recovery trace on this host. It says nothing about the Vita.
//!
//! rustc --edition=2024 -O --test tools/trace_bench.rs -o /tmp/trace-bench
//! /tmp/trace-bench --ignored --nocapture --test-threads=1 trace_cost
#![allow(dead_code)]
#[path = "../src/pipeline/recovery.rs"]
mod recovery;

use recovery::{Kind, lab51, note};
use std::hint::black_box;
use std::time::{Duration, Instant};

/// Percentiles of the mean time of `batch` calls, in ns. One call is shorter
/// than a clock tick; with `batch` 1 the tick itself is in the result.
fn measure(name: &str, rounds: usize, batch: u32, mut call: impl FnMut(u32)) {
    let mut ns: Vec<f64> = (0..rounds as u32)
        .map(|round| {
            let from = Instant::now();
            for i in 0..batch {
                call(black_box(round.wrapping_mul(batch).wrapping_add(i)));
            }
            from.elapsed().as_nanos() as f64 / f64::from(batch)
        })
        .collect();
    ns.sort_by(f64::total_cmp);
    let p = |q: f64| ns[((q * ns.len() as f64).ceil() as usize).clamp(1, ns.len()) - 1];
    println!("{name},{rounds},{batch},{:.1},{:.1},{:.1},{:.1}", p(0.5), p(0.95), p(0.99), ns[ns.len() - 1]);
}

fn start(trace: bool, observe: bool) {
    lab51::force(observe, false, false);
    recovery::start_at(trace, Instant::now());
}

/// What one picture records on the direct route, with its metrics call.
fn frame(rtp: u32) {
    let at = Instant::now();
    recovery::dequeued(rtp, at, 0);
    note(Kind::Decoded, rtp, 2300);
    recovery::picture(rtp, Some(at), at, true);
    recovery::presented();
    recovery::waited(rtp, 2500);
}

#[test]
#[ignore = "a measurement, not a check"]
fn trace_cost() {
    let _lock = lab51::TEST_LOCK.lock().unwrap();
    println!("case,rounds,batch,p50_ns,p95_ns,p99_ns,max_ns");
    measure("clock_only", 50_000, 64, |_| {
        black_box(Instant::now());
    });
    for (name, trace, observe) in [("off", false, false), ("history", true, false), ("episodes", true, true)] {
        // The history fills up after 8192 events: start again before that.
        let rounds = if name == "history" { 120 } else { 20_000 };
        for repeat in 0..3 {
            start(trace, observe);
            measure(&format!("note_{name}_{repeat}"), rounds, 64, |i| note(Kind::Decoded, i, i));
            start(trace, observe);
            measure(&format!("frame_{name}_{repeat}"), rounds, 64, frame);
        }
        start(trace, observe);
        measure(&format!("screen_{name}"), 20_000, 64, |_| recovery::screen(black_box(Some((true, false)))));
    }
    // The worst single events: every one a trigger, segments and episodes
    // turning over all the time.
    start(true, true);
    measure("trigger_flood_single", 400_000, 1, |i| note(Kind::Rejected, i, 6));
    // Two threads at once. A busy trace is never waited for.
    start(true, true);
    std::thread::scope(|s| {
        let other = s.spawn(|| {
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                frame(1);
            }
        });
        measure("note_episodes_contended", 20_000, 64, |i| note(Kind::IdArrival, i, i));
        other.join().unwrap();
    });
    let window = lab51::take();
    let missed = window.columns().iter().find(|c| c.0 == "trace_missed").unwrap().1;
    println!("contended_missed,{missed}");
    start(false, false);
}

#[path = "../src/identity.rs"]
mod identity;
