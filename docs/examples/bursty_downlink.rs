//! rustc --edition=2024 -O docs/examples/bursty_downlink.rs -o /tmp/replay-net
//! Open loop. No prediction of the console response, Wi-Fi airtime or FPS.
#[path = "../../src/pipeline/downlink_lab.rs"]
mod downlink_lab;
use downlink_lab::Downlink;

struct ResultRow {
    packets: usize,
    lost: usize,
    p95_us: u64,
}

// 50 datagrams/s for audio and control, 400 bytes each including overhead.
// Video shaped in 60 Hz frames, one 4x keyframe every second. Bunched
// traffic leaves the same payload in a burst at the end of each radio slot.
fn replay(limit: u32, video: u32, slot_ms: u64) -> ResultRow {
    assert!(slot_ms > 0);
    let mut events = Vec::new();
    for second in 61..119 {
        for tick in 0..50 {
            events.push((second * 1_000_000 + tick * 20_000, 400));
        }
        let bytes = video as usize * 125;
        let mut used = 0;
        for frame in 0..60 {
            let target = bytes * (frame + 4) / 63;
            while used < target {
                let n = 1172.min(target - used);
                events.push((second * 1_000_000 + frame as u64 * 1_000_000 / 60, n + 28));
                used += n;
            }
        }
    }
    events.sort_by_key(|e| e.0);
    let mut link = Downlink::<u64>::new(limit);
    let mut delays = Vec::new();
    let mut lost = 0;
    let slot = 1000 * slot_ms;
    for &(sent, size) in &events {
        let now = sent.div_ceil(slot) * slot;
        while let Some((exit, original)) = link.pop(now) {
            delays.push(exit - original);
        }
        if !link.push(now, size, sent) {
            lost += 1;
        }
    }
    while let Some((exit, original)) = link.pop(120_000_000) {
        delays.push(exit - original);
    }
    assert_eq!(delays.len() + lost, events.len());
    delays.sort_unstable();
    ResultRow {
        packets: events.len(),
        lost,
        p95_us: delays[(delays.len() * 95).div_ceil(100) - 1],
    }
}

fn main() {
    println!("limit_kbps,video_kbps,batch_ms,packets,lost,loss_pct,p95_delivered_ms");
    for (limit, lower) in [
        (200, 500),
        (750, 500),
        (1500, 1000),
        (2500, 1800),
        (3500, 2500),
    ] {
        for rate in [5000, lower] {
            for batch in [1, 120] {
                let r = replay(limit, rate, batch);
                println!(
                    "{limit},{rate},{batch},{},{},{:.2},{:.2}",
                    r.packets,
                    r.lost,
                    r.lost as f64 * 100.0 / r.packets as f64,
                    r.p95_us as f64 / 1000.0
                );
            }
        }
    }
}

#[test]
fn capacity_and_bunching_are_separate() {
    let paced = replay(2500, 1800, 1);
    let burst = replay(2500, 1800, 120);
    assert_eq!(paced.packets, burst.packets);
    assert_eq!(paced.lost, 0);
    assert!(burst.p95_us > paced.p95_us);
    assert!(replay(2500, 5000, 1).lost > 0);
    assert!(replay(200, 500, 1).lost > 0);
}
