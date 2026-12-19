//! Offline comparison of decode-queue limits right after a keyframe (IDR).
//!
//!   rustc --edition=2024 -O docs/examples/replay_queue.rs -o /tmp/replay-queue
//!   /tmp/replay-queue                  (run it from the repository root)
//!   rustc --edition=2024 --test docs/examples/replay_queue.rs -o /tmp/rq && /tmp/rq
//!
//! REAL: the admission policy (`scheduler.rs` is compiled in), and the frame
//! timing of the Chrome Wi-Fi capture.
//! COPIED by hand from worker.rs / rtp.rs, so check it if they change: the 6-
//! and 12-frame caps, the IDR flush, the 280 ms freeze rule, the 7/8 average
//! of the frame duration.
//! SIMULATED: which frames are IDRs (the capture does not say), the bursts
//! around them, a constant decode time, and an IDR 120 ms after each freeze.
//! Burst sizes are drawn so that the current limit gives about the split seen
//! on the Vita (37 / 24 / 40 keyframes with 1 / 2 / 3+ hidden rejects). That
//! split is therefore an input, not a result.
//! NOT MODELLED: the console's reaction (extra keyframes asked for after a
//! reject, bitrate), packet loss and repair, the event boost, decoder drains,
//! CPU contention, variable decode time, and what the picture looks like.

#[path = "../../src/pipeline/decode/scheduler.rs"]
#[allow(dead_code)]
mod scheduler;

use scheduler::{Admission, DecodeScheduler, SchedulerMode};
use std::collections::{HashMap, VecDeque};

const MS: u64 = 1_000;
const FRAME_US: u64 = 16_667;
const BASE_CAP: usize = 6; // MAX_PENDING_ACCESS_UNITS
const DEEP_CAP: usize = 12; // BURST_QUEUE_CAPACITY
const FREEZE_AFTER_IDR_US: u64 = 280 * MS; // KEYFRAME_AFTER_IDR_HOLDOFF_MS
const RECOVERY_IDR_US: u64 = 120 * MS;
const WINDOW_US: u64 = 100 * MS;
const REARM_US: u64 = 350 * MS;
const SEEDS: u64 = 20;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    at: u64,
    media_us: u64,
    idr: bool,
}

#[derive(Clone, Copy)]
struct Arm {
    name: &'static str,
    /// Slots added at all times (`burst_queue` = 6).
    always: usize,
    /// Slots added for `WINDOW_US` after an IDR.
    after_idr: usize,
    /// Ignore frames already superseded by an IDR when checking the limit.
    live_only: bool,
}

const ARMS: [Arm; 5] = [
    Arm { name: "6 (today)", always: 0, after_idr: 0, live_only: false },
    Arm { name: "7 for 100 ms", always: 0, after_idr: 1, live_only: false },
    Arm { name: "8 for 100 ms", always: 0, after_idr: 2, live_only: false },
    Arm { name: "12 always", always: 6, after_idr: 0, live_only: false },
    Arm { name: "6, live only", always: 0, after_idr: 0, live_only: true },
];

/// The temporary extension: opens on an IDR, at most once per `REARM_US`.
#[derive(Default)]
struct Window {
    opened: Option<u64>,
}

impl Window {
    fn on_idr(&mut self, now: u64) {
        if self.opened.is_none_or(|at| now - at >= REARM_US) {
            self.opened = Some(now);
        }
    }

    fn is_open(&self, now: u64) -> bool {
        self.opened.is_some_and(|at| now - at < WINDOW_US)
    }
}

#[derive(Clone, Default, Debug, PartialEq)]
struct Report {
    /// (time, time since the last IDR).
    rejects: Vec<(u64, u64)>,
    /// Hidden rejects (no freeze) per IDR arrival time.
    hidden_per_idr: HashMap<u64, usize>,
    freezes: usize,
    lost_in_freeze: usize,
    /// (time since the last IDR when queued, µs until its decode started).
    waits: Vec<(u64, u64)>,
}

struct Queued {
    at: u64,
    generation: u64,
    since_idr: u64,
}

struct Worker {
    queue: VecDeque<Queued>,
    generation: u64,
    free_at: u64,
    decode_us: u64,
}

impl Worker {
    /// Starts every decode due by `now`. Superseded frames cost nothing, but
    /// they keep their slot until the decode in flight ends, as on the device.
    fn advance(&mut self, now: u64, waits: &mut Vec<(u64, u64)>) {
        while let Some(front) = self.queue.front() {
            let start = self.free_at.max(front.at);
            if start > now {
                break;
            }
            if front.generation == self.generation {
                waits.push((front.since_idr, start - front.at));
                self.free_at = start + self.decode_us;
            }
            self.queue.pop_front();
        }
    }

    fn len(&self, live_only: bool) -> usize {
        self.queue.iter().filter(|q| !live_only || q.generation == self.generation).count()
    }
}

fn simulate(frames: &[Frame], decode_us: u64, arm: Arm) -> Report {
    // worker.rs sleeps 5 ms minus the decode time: nothing at these speeds.
    assert!(decode_us >= 5 * MS);
    let scheduler = DecodeScheduler::new(SchedulerMode::Paced);
    let mut worker = Worker { queue: VecDeque::new(), generation: 0, free_at: 0, decode_us };
    let mut window = Window::default();
    let mut report = Report::default();
    let (mut average_us, mut last_media) = (None::<u64>, None::<u64>);
    let mut last_idr = None::<u64>;
    let mut frozen_at = None::<u64>;

    for frame in frames {
        let now = frame.at;
        worker.advance(now, &mut report.waits);
        if let Some(previous) = last_media {
            let duration = frame.media_us - previous;
            average_us = Some(average_us.map_or(duration, |a| (a * 7 + duration) / 8));
        }
        last_media = Some(frame.media_us);

        let recovery = frozen_at.is_some_and(|at| now - at >= RECOVERY_IDR_US);
        if frame.idr || recovery {
            if !worker.queue.is_empty() {
                worker.generation += 1;
            }
            frozen_at = None;
            last_idr = Some(now);
            window.on_idr(now);
            worker.queue.push_back(Queued { at: now, generation: worker.generation, since_idr: 0 });
            continue;
        }
        if frozen_at.is_some() {
            report.lost_in_freeze += 1;
            continue;
        }

        let extra = arm.always + if window.is_open(now) { arm.after_idr } else { 0 };
        let len = worker.len(arm.live_only);
        let since_idr = last_idr.map_or(u64::MAX, |at| now - at);
        if len >= (BASE_CAP + extra).min(DEEP_CAP)
            || scheduler.admit(len, average_us, extra) == Admission::RejectQueueFull
        {
            report.rejects.push((now, since_idr));
            match last_idr {
                Some(idr) if since_idr < FREEZE_AFTER_IDR_US => {
                    *report.hidden_per_idr.entry(idr).or_default() += 1;
                }
                _ => {
                    worker.generation += 1;
                    frozen_at = Some(now);
                    report.freezes += 1;
                }
            }
        } else {
            worker.queue.push_back(Queued { at: now, generation: worker.generation, since_idr });
        }
    }
    worker.advance(u64::MAX, &mut report.waits);
    report
}

/// SplitMix64.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) % n
    }
}

/// 60 fps with up to 4 ms of arrival jitter, for three minutes.
fn steady(rng: &mut Rng) -> Vec<Frame> {
    (0..180 * 60)
        .map(|i| Frame { at: i * FRAME_US + rng.below(4 * MS), media_us: i * FRAME_US, idr: false })
        .collect()
}

/// Labels one frame every 0.6-2 s as IDR. With `bursts`, the link stalls
/// around it: 0-4 earlier frames, the IDR and the next k come out together,
/// 0.3 ms apart. P(k >= n) = 0.63^n gives the split described above.
fn add_idrs(mut frames: Vec<Frame>, rng: &mut Rng, bursts: bool) -> Vec<Frame> {
    let mut i = 0;
    loop {
        i += 36 + rng.below(84) as usize;
        if i + 40 >= frames.len() {
            return frames;
        }
        frames[i].idr = true;
        if !bursts {
            continue;
        }
        let first = i - rng.below(5) as usize;
        let mut last = i;
        while last < i + 20 && rng.below(100) < 63 {
            last += 1;
        }
        let release = frames[last].at;
        let mut previous = 0;
        for (n, frame) in frames[first..].iter_mut().enumerate() {
            if first + n <= last {
                frame.at = release + n as u64 * 300;
            } else if frame.at > previous {
                break;
            } else {
                frame.at = previous;
            }
            previous = frame.at;
        }
    }
}

/// Completion time and RTP timestamp of each frame in the capture.
fn capture() -> Vec<Frame> {
    let raw = std::fs::read("testdata/rtpdump-chrome-wifi-180s.bin").expect("run from the repository root");
    let mut rest = raw.strip_prefix(b"RTPDUMP1").expect("capture header");
    let mut frames: Vec<Frame> = Vec::new();
    let (mut last_ts, mut media_ticks) = (None::<u32>, 0_u64);
    while !rest.is_empty() {
        let at = u64::from_le_bytes(rest[..8].try_into().unwrap());
        let ts = u32::from_le_bytes(rest[10..14].try_into().unwrap());
        let len = u16::from_le_bytes(rest[15..17].try_into().unwrap()) as usize;
        rest = &rest[17 + len..];
        if last_ts == Some(ts) {
            frames.last_mut().unwrap().at = at;
        } else {
            media_ticks += u64::from(last_ts.map_or(0, |last| ts.wrapping_sub(last)));
            last_ts = Some(ts);
            frames.push(Frame { at, media_us: media_ticks * 100 / 9, idr: false });
        }
    }
    frames
}

fn p95_ms(mut values: Vec<u64>) -> f64 {
    values.sort_unstable();
    let rank = (values.len() * 95).div_ceil(100).max(1) - 1;
    values.get(rank).map_or(0.0, |us| *us as f64 / 1e3)
}

/// Median, minimum and maximum over the seeds.
fn spread(mut values: Vec<f64>, decimals: usize) -> String {
    values.sort_by(f64::total_cmp);
    let (low, high) = (values[0], values[values.len() - 1]);
    format!("{:.decimals$} [{low:.decimals$}-{high:.decimals$}]", values[values.len() / 2])
}

fn main() {
    let chrome = capture();
    println!("{SEEDS} seeds, three minutes each. Median [min-max] over the seeds.");
    println!("wait = queued until decode starts, for frames queued up to 100 ms after an IDR");
    let workloads = [("60 fps + bursts", true, false), ("Chrome + bursts", true, true), ("Chrome, no bursts", false, true)];
    for (workload, bursts, real) in workloads {
        let traces: Vec<Vec<Frame>> = (0..SEEDS)
            .map(|seed| {
                let mut rng = Rng(seed);
                let base = if real { chrome.clone() } else { steady(&mut rng) };
                add_idrs(base, &mut rng, bursts)
            })
            .collect();
        for decode_us in [13_300, 15_000] {
            println!("\n## {workload}, decode {:.1} ms", decode_us as f64 / 1e3);
            println!("| limit | rejects | 0-100 ms after IDR | 100-350 ms | freezes | wait p95 ms | wait p95 ms, all frames | IDRs with 1/2/3+ hidden |");
            println!("|---|---|---|---|---|---|---|---|");
            for arm in ARMS {
                let reports: Vec<Report> = traces.iter().map(|t| simulate(t, decode_us, arm)).collect();
                let each = |f: &dyn Fn(&Report) -> f64| reports.iter().map(f).collect::<Vec<_>>();
                let between = |from: u64, to: u64| {
                    spread(each(&|r| r.rejects.iter().filter(|(_, s)| (from..to).contains(s)).count() as f64), 0)
                };
                let mut groups = [0; 3];
                for count in reports.iter().flat_map(|r| r.hidden_per_idr.values()) {
                    groups[(*count).min(3) - 1] += 1;
                }
                let total = groups.iter().sum::<usize>().max(1);
                println!(
                    "| {} | {} | {} | {} | {} | {} | {} | {}% of {total} |",
                    arm.name,
                    spread(each(&|r| r.rejects.len() as f64), 0),
                    between(0, WINDOW_US),
                    between(WINDOW_US, REARM_US),
                    spread(each(&|r| r.freezes as f64), 0),
                    spread(each(&|r| p95_ms(r.waits.iter().filter(|w| w.0 <= WINDOW_US).map(|w| w.1).collect())), 1),
                    spread(each(&|r| p95_ms(r.waits.iter().map(|w| w.1).collect())), 1),
                    groups.map(|g| (g * 100 / total).to_string()).join("/"),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: Arm = ARMS[0];

    /// Enough 60 fps frames to settle the average, an idle gap that does not
    /// disturb it, then `burst` at the same instant (true = IDR).
    fn burst(burst: &[bool]) -> (Vec<Frame>, u64) {
        let mut frames: Vec<Frame> =
            (0..40).map(|i| Frame { at: i * FRAME_US, media_us: i * FRAME_US, idr: i == 0 }).collect();
        let at = 41 * FRAME_US;
        frames.extend(burst.iter().enumerate().map(|(i, idr)| Frame {
            at,
            media_us: (40 + i as u64) * FRAME_US,
            idr: *idr,
        }));
        (frames, at)
    }

    fn rejected(frames: &[Frame], arm: Arm) -> usize {
        simulate(frames, 13_300, arm).rejects.len()
    }

    #[test]
    fn each_extra_slot_saves_one_frame_of_a_simultaneous_burst() {
        let mut shape = vec![true];
        shape.extend([false; 14]);
        let (frames, _) = burst(&shape);
        // The queue takes 6 (IDR included) and the IDR starts at once, which
        // frees one slot for the next arrival: 7 of 15 fit.
        assert_eq!(ARMS[..4].iter().map(|arm| rejected(&frames, *arm)).collect::<Vec<_>>(), [8, 7, 6, 2]);
    }

    #[test]
    fn extension_off_is_identical_to_today() {
        let off = Arm { name: "off", after_idr: 0, ..ARMS[2] };
        for seed in 0..5 {
            let mut rng = Rng(seed);
            let base = steady(&mut rng);
            let frames = add_idrs(base, &mut rng, true);
            for decode_us in [13_300, 15_000] {
                let today = simulate(&frames, decode_us, TODAY);
                assert_eq!(simulate(&frames, decode_us, off), today);
                assert!(!today.rejects.is_empty());
            }
        }
    }

    #[test]
    fn window_lasts_100_ms_and_rearms_after_350() {
        let mut window = Window::default();
        assert!(!window.is_open(0));
        window.on_idr(1_000 * MS);
        assert!(window.is_open(1_000 * MS) && window.is_open(1_100 * MS - 1));
        assert!(!window.is_open(1_100 * MS));
        window.on_idr(1_350 * MS - 1); // too soon: neither opens nor delays it
        assert!(!window.is_open(1_350 * MS - 1));
        window.on_idr(1_350 * MS);
        assert!(window.is_open(1_450 * MS - 1) && !window.is_open(1_450 * MS));
    }

    #[test]
    fn a_second_idr_too_soon_gets_no_extension() {
        let mut shape = vec![true];
        shape.extend([false; 14]);
        for (gap_us, extended) in [(200 * MS, false), (REARM_US, true)] {
            let (mut frames, at) = burst(&[true]);
            let media = frames.last().unwrap().media_us;
            frames.extend(shape.iter().enumerate().map(|(i, idr)| Frame {
                at: at + gap_us,
                media_us: media + (i as u64 + 1) * FRAME_US,
                idr: *idr,
            }));
            let saved = rejected(&frames, TODAY) - rejected(&frames, ARMS[2]);
            assert_eq!(saved, if extended { 2 } else { 0 }, "gap {gap_us}");
        }
    }

    #[test]
    fn superseded_frames_still_take_slots_today() {
        // Five P-frames, an IDR that supersedes them, three more P-frames.
        let (frames, _) = burst(&[false, false, false, false, false, true, false, false, false]);
        // One of the five is being decoded; four stale ones keep their slots.
        assert_eq!(rejected(&frames, TODAY), 2);
        assert_eq!(rejected(&frames, ARMS[4]), 0);
    }

    #[test]
    fn late_overflow_freezes_until_the_next_idr() {
        let (mut frames, at) = burst(&[false; 10]); // the only IDR is 683 ms old
        let media = frames.last().unwrap().media_us;
        frames.extend((1..20).map(|i| Frame { at: at + i * FRAME_US, media_us: media + i * FRAME_US, idr: false }));
        let report = simulate(&frames, 13_300, TODAY);
        assert_eq!((report.freezes, report.rejects.len()), (1, 1));
        assert!(report.hidden_per_idr.is_empty());
        // Two left in the burst plus those before the 120 ms recovery IDR.
        assert_eq!(report.lost_in_freeze, 2 + 7);
    }

    #[test]
    fn every_frame_is_accounted_for() {
        let mut rng = Rng(7);
        let base = steady(&mut rng);
        let frames = add_idrs(base, &mut rng, true);
        assert!(frames.windows(2).all(|w| w[0].at <= w[1].at));
        for arm in ARMS {
            let r = simulate(&frames, 15_000, arm);
            let seen = r.waits.len() + r.rejects.len() + r.lost_in_freeze;
            assert!(seen <= frames.len()); // the rest was superseded by an IDR
            assert!(r.rejects.len() >= r.freezes);
        }
    }
}
