//! Optional bench of the `recover51` trial, macOS only, off in the suite:
//!
//!   CARGO_PKG_VERSION=host rustc --edition=2024 -O --cfg recover51_bench \
//!     --test tools/rtc_host_test.rs -o /tmp/recover51-bench
//!   /tmp/recover51-bench --ignored --nocapture --test-threads=1 recover51_bench 2>/dev/null
//!   (SEEDS=400 by default; ONLY=Storm for one scenario, so that several processes
//!   can share the work; CSV=/path to keep one line per run; with ONLY and SEED=7,
//!   the times of every PLI, admitted IDR and dropped request of that seed)
//!
//! Real: the session pump, RTP assembly, repair windows, the keyframe gate, the
//! retries and the decode queue's contract. Modelled: the network, the Xbox and
//! the decoder, which takes every unit that a scenario does not refuse. Each seed
//! runs twice, control and trial, with the same frames, losses, pauses and
//! answer times, on a virtual clock: the same seed always gives the same numbers.
//!
//! What it can prove is the LOCAL wait: from the first request that the gate
//! dropped to the next PLI. The visible gap also depends on how the Xbox answers,
//! which is an assumption here, so it is reported for three kinds of answer.
use super::*;
use crate::recovery::{self, lab51};

const MS: u64 = 1_000;
const FRAME_US: u64 = 16_667;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Event {
    Clean,
    /// Consecutive frames lose a packet until the picture freezes, then the
    /// stream pauses several times.
    DamageAndPauses,
    /// The same without pauses: packets never stop asking.
    DamageOnly,
    /// The freeze is followed by 2.5 s of silence: nothing is dropped in it.
    Silence,
    /// Like `DamageAndPauses`; the first IDR that answers loses a packet.
    IdrLost,
    /// Like `DamageAndPauses`; the queue refuses the first IDR that answers.
    IdrRefused,
    /// Three answered freezes, then one lost unit that does not freeze.
    OpeningInStorm,
    /// Nine such incidents in a row at random distances, with pauses.
    Storm,
}
use Event::*;

/// How the Xbox answers a PLI that reaches it. Assumptions, not measurements.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Answering {
    /// 60-180 ms, every PLI gets there.
    Prompt,
    /// The same, but one PLI in two is lost on the way.
    LossyUplink,
    /// 500-1100 ms.
    Slow,
}
use Answering::*;

fn draw(seed: u64, salt: u64, n: u64) -> u64 {
    let mut rng = Rng((seed ^ salt.wrapping_mul(0xD6E8_FEB8_6659_FD93)).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    rng.below(1 << 20);
    rng.below(n)
}

#[derive(Default, Clone, Debug)]
struct Run {
    /// Intervals without a new picture longer than 100 ms (µs).
    gaps: Vec<u64>,
    /// Time with the repair open, per episode (µs).
    repairs: Vec<u64>,
    /// From the first dropped request worth keeping to the next PLI (µs).
    local: Vec<u64>,
    /// From the PLI that the Xbox answered to the IDR admitted (µs).
    answers: Vec<u64>,
    /// When each one left or got in (µs).
    plis: Vec<u64>,
    idrs: Vec<u64>,
    kept: u32,
    sent: u32,
    /// The repair was still open at the end.
    open: bool,
    min_spacing: u64,
}

struct Plan {
    /// (start, end) µs: nothing arrives, then everything does.
    pauses: Vec<(u64, u64)>,
    /// Frames that lose a packet, and frames that the queue refuses.
    holed: Vec<u64>,
    refused: Vec<u64>,
    frames: u64,
}

fn plan(event: Event, seed: u64) -> Plan {
    let at = |ms: u64| ms * MS / FRAME_US;
    let start = 600 + draw(seed, 1, 100);
    let mut p = Plan { pauses: vec![], holed: vec![], refused: vec![], frames: at(6_000) };
    let pauses = |p: &mut Plan, from: u64, salt: u64| {
        let mut t = from;
        for i in 0..4 {
            let long = 120 + draw(seed, salt + 2 * i, 260);
            p.pauses.push((t * MS, (t + long) * MS));
            t += long + 20 + draw(seed, salt + 2 * i + 1, 130);
        }
    };
    match event {
        Clean => {}
        DamageOnly => p.holed.extend(at(start)..at(start) + 4),
        DamageAndPauses | IdrLost | IdrRefused => {
            p.holed.extend(at(start)..at(start) + 4);
            pauses(&mut p, start + 130 + draw(seed, 2, 160), 10);
        }
        Silence => {
            p.refused.push(at(start));
            // After the refused frame, before the next one.
            let from = at(start) * FRAME_US + 25 * MS;
            p.pauses.push((from, from + 2_500 * MS));
        }
        OpeningInStorm => {
            let mut t = start;
            for i in 0..3 {
                p.refused.push(at(t));
                t += 600 + draw(seed, 30 + i, 300);
            }
            p.holed.push(at(t + 100 + draw(seed, 40, 700)));
            p.frames = at(8_000);
        }
        Storm => {
            let mut t = start;
            for i in 0..9 {
                if draw(seed, 50 + i, 2) == 0 {
                    p.refused.push(at(t));
                } else {
                    p.holed.extend(at(t)..at(t) + 1 + draw(seed, 70 + i, 4));
                }
                if draw(seed, 90 + i, 2) == 0 {
                    let from = t + 100 + draw(seed, 110 + i, 150);
                    p.pauses.push((from * MS, (from + 100 + draw(seed, 130 + i, 250)) * MS));
                }
                t += 450 + draw(seed, 150 + i, 900);
            }
            p.frames = at(t + 5_000);
        }
    }
    p
}

fn run(event: Event, answering: Answering, seed: u64, on: bool) -> Run {
    let _clock = virtual_clock::Stopped::new();
    let budget = &crate::media_stage::assembler::ADAPTIVE_BUDGET_US;
    let parked = budget.load(Relaxed);
    let mut r = Rig::new(safe());
    lab51::force(false, false, false);
    lab51::force_recover(on);
    let plan = plan(event, seed);
    let t0 = Instant::now();
    recovery::start_at(true, t0);
    let us = |at: Instant| at.saturating_duration_since(t0).as_micros() as u64;

    let mut out = Run { min_spacing: u64::MAX, ..Default::default() };
    let mut wire: std::collections::VecDeque<(u64, Vec<u8>)> = Default::default();
    // The console: one IDR per answer; a PLI that comes before it left is the
    // same answer.
    let mut answer: Option<(u64, u64)> = None;
    let (mut asked_by, mut seen_plis, mut answered) = (HashMap::new(), 0usize, false);
    let (mut next_frame, mut seen_units) = (0u64, 0usize);
    let (mut last_picture, mut opened) = (None::<u64>, None::<u64>);
    let (mut admissions, mut in_repair) = (0u32, (u64::MAX, 0u64));
    let mut tick = 0u64;
    let end = plan.frames * FRAME_US + 300 * MS;
    loop {
        // Frames leave every 16.667 ms and take 20 ms plus the pause in force.
        while next_frame < plan.frames && next_frame * FRAME_US <= us(Instant::now()) {
            let left = next_frame * FRAME_US;
            let reply = answer.filter(|(at, _)| *at <= left);
            let idr = next_frame == 0 || reply.is_some();
            let mut f = r.enc.frame(idr.then_some((80, 45)), if idr { 10 } else { 4 });
            if let Some((_, pli)) = reply {
                asked_by.insert(f[0].ts, pli);
                answer = None;
            }
            let first_answer = reply.is_some() && !answered;
            answered |= first_answer;
            if plan.refused.contains(&next_frame) && !idr || event == IdrRefused && first_answer {
                r.s.video.decoder.refuse.lock().unwrap().push(f[0].ts);
            }
            if plan.holed.contains(&next_frame) && !idr || event == IdrLost && first_answer {
                f.remove(1);
            }
            for (i, p) in f.iter().enumerate() {
                let mut at = left + 20 * MS + i as u64 * 150 + draw(seed, 1_000 + next_frame, 2_000);
                for (from, to) in &plan.pauses {
                    if (*from..*to).contains(&at) {
                        at = *to;
                    }
                }
                let at = wire.back().map_or(at, |(last, _)| at.max(*last));
                wire.push_back((at, p.datagram()));
            }
            next_frame += 1;
        }
        // To the next packet or the next turn of the worker loop, 1 ms away.
        let now = us(Instant::now());
        let next = wire.front().map_or(u64::MAX, |(at, _)| *at).min(tick);
        virtual_clock::advance(Duration::from_micros(next.saturating_sub(now)));
        let now = us(Instant::now());
        if now >= tick {
            tick = now + MS;
        }
        while wire.front().is_some_and(|(at, _)| *at <= now) {
            let (_, data) = wire.pop_front().unwrap();
            (r.push)(&data, Instant::now());
        }
        r.pump();

        for at in &r.s.peer.plis[seen_plis..] {
            let at = us(*at);
            // By repair and by order in it, so that one more PLI in a repair does
            // not change the luck of the next ones.
            let repair = out.repairs.len() as u64;
            in_repair = if in_repair.0 == repair { (repair, in_repair.1 + 1) } else { (repair, 0) };
            let n = repair * 100 + in_repair.1;
            seen_plis += 1;
            let arrives = answering != LossyUplink || draw(seed, 5_000 + n, 2) == 0;
            let delay = match answering {
                Slow => 500 + draw(seed, 6_000 + n, 600),
                _ => 60 + draw(seed, 6_000 + n, 120),
            };
            if arrives && answer.is_none() {
                answer = Some((at + delay * MS, at));
            }
        }
        {
            let log = r.s.video.decoder.log.lock().unwrap();
            for unit in log[seen_units..].iter().filter(|u| u.accepted) {
                let at = us(unit.at);
                if let Some(last) = last_picture.replace(at)
                    && at - last >= 100 * MS
                {
                    out.gaps.push(at - last);
                }
                if unit.idr {
                    out.idrs.push(at);
                    if let Some(pli) = asked_by.get(&unit.ts) {
                        out.answers.push(at - pli);
                    }
                }
            }
            seen_units = log.len();
        }
        if r.s.video.rtp.admissions != admissions {
            admissions = r.s.video.rtp.admissions;
            if let Some(from) = opened.take() {
                out.repairs.push(now - from);
            }
        }
        if r.open() {
            opened.get_or_insert(now);
        }
        if now >= end {
            break;
        }
    }
    out.plis = r.s.peer.plis.iter().map(|at| us(*at)).collect();
    out.open = r.open();
    (out.kept, out.sent) = lab51::reasks();
    out.min_spacing = out.plis.windows(2).map(|w| w[1] - w[0]).min().unwrap_or(u64::MAX);
    out.local = local_waits();
    lab51::force(false, false, false);
    budget.store(parked, Relaxed);
    out
}

/// From the production trace, in the control as in the trial: from a request that
/// the gate dropped (an urgent one, or the one that opens a repair) to the next
/// PLI. An IDR that gets in first ends the wait without a sample.
fn local_waits() -> Vec<u64> {
    let path = "ux0:data/greenvita-lab/recovery.csv";
    std::fs::create_dir_all("ux0:data/greenvita-lab").unwrap();
    recovery::flush();
    let csv = std::fs::read_to_string(path).unwrap();
    let footer = csv.lines().last().unwrap();
    assert!(footer.contains("missed=0 full=false"), "{footer}");
    let (mut waits, mut dropped, mut opened, mut playing) = (vec![], None, None, false);
    for line in csv.lines().skip(1).filter(|l| !l.starts_with("//")) {
        let v: Vec<_> = line.split(',').collect();
        let (us, value): (u64, u32) = (v[0].parse().unwrap(), v[3].parse().unwrap());
        match v[1] {
            "RepairOpen" if value == 0 => opened = Some(us),
            "Cooldown" if playing && (value == 1 || opened == Some(us)) => {
                dropped.get_or_insert(us);
            }
            "PliQueued" => waits.extend(dropped.take().map(|from| us - from)),
            "IdQueued" => (dropped, playing) = (None, true),
            _ => {}
        }
    }
    waits
}

fn pct(samples: &[u64], p: usize) -> f64 {
    let mut s = samples.to_vec();
    s.sort_unstable();
    if s.is_empty() { f64::NAN } else { s[(s.len() * p).div_ceil(100).max(1) - 1] as f64 / 1_000. }
}

#[test]
#[ignore = "optional bench"]
fn recover51_bench_runs() {
    let _lock = lab51::TEST_LOCK.lock().unwrap();
    let seeds: u64 = std::env::var("SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(400);
    let mut csv = std::env::var("CSV").ok().map(|path| std::io::BufWriter::new(std::fs::File::create(path).unwrap()));
    if let Some(csv) = &mut csv {
        use std::io::Write;
        writeln!(csv, "event,answering,seed,recover51,gap_max_us,gap_sum_us,repair_sum_us,local_first_us,local_sum_us,plis,idrs,kept,sent,open").unwrap();
    }
    println!("{seeds} seeds. ms as p50/p95/p99, control > trial. worse: runs whose frozen time grew by more than 5 ms");
    for event in [Clean, DamageOnly, DamageAndPauses, Silence, IdrLost, IdrRefused, OpeningInStorm, Storm] {
        if std::env::var("ONLY").is_ok_and(|only| only != format!("{event:?}")) {
            continue;
        }
        for answering in [Prompt, LossyUplink, Slow] {
            if let Some(seed) = std::env::var("SEED").ok().and_then(|n| n.parse().ok()) {
                for on in [false, true] {
                    let r = run(event, answering, seed, on);
                    let ms = |v: &[u64]| v.iter().map(|us| us / MS).collect::<Vec<_>>();
                    println!("{event:?} / {answering:?} {seed} {on}: PLI {:?} IDR {:?} gaps {:?} waits {:?}", ms(&r.plis), ms(&r.idrs), ms(&r.gaps), ms(&r.local));
                }
                continue;
            }
            let runs: [Vec<Run>; 2] = [false, true].map(|on| (1..=seeds).map(|seed| run(event, answering, seed, on)).collect());
            for (arm, runs) in runs.iter().enumerate() {
                for (i, r) in runs.iter().enumerate() {
                    assert!(r.min_spacing >= 300 * MS, "{event:?} {answering:?} {i}: the cooldown stands");
                    assert!(arm == 1 || (r.kept, r.sent) == (0, 0));
                    assert!(r.sent <= r.kept);
                    if let Some(csv) = &mut csv {
                        use std::io::Write;
                        let sum = |v: &[u64]| v.iter().sum::<u64>();
                        writeln!(
                            csv, "{event:?},{answering:?},{},{arm},{},{},{},{},{},{},{},{},{},{}", i + 1,
                            r.gaps.iter().max().unwrap_or(&0), sum(&r.gaps), sum(&r.repairs),
                            r.local.first().unwrap_or(&0), sum(&r.local), r.plis.len(), r.idrs.len(), r.kept, r.sent, u8::from(r.open),
                        ).unwrap();
                    }
                }
            }
            let all = |arm: usize, f: &dyn Fn(&Run) -> Vec<u64>| runs[arm].iter().flat_map(f).collect::<Vec<_>>();
            let show = |name: &str, f: &dyn Fn(&Run) -> Vec<u64>| {
                let (a, b) = (all(0, f), all(1, f));
                if a.is_empty() && b.is_empty() {
                    return;
                }
                let q = |v: &[u64]| format!("{:.0}/{:.0}/{:.0} n={}", pct(v, 50), pct(v, 95), pct(v, 99), v.len());
                println!("    {name:<8} {} > {}", q(&a), q(&b));
            };
            let total = |arm: usize, f: &dyn Fn(&Run) -> u64| runs[arm].iter().map(f).sum::<u64>();
            let frozen = |r: &Run| r.gaps.iter().sum::<u64>() as i64;
            let change: Vec<i64> = runs[0].iter().zip(&runs[1]).map(|(a, b)| frozen(b) - frozen(a)).collect();
            println!("{event:?} / {answering:?}");
            show("local", &|r| r.local.clone());
            // The pooled waits of each arm are not the same incidents. These are:
            // the first dropped request of each run that has one in both.
            let pairs: Vec<(u64, u64)> = (runs[0].iter().zip(&runs[1]))
                .filter_map(|(a, b)| Some((*a.local.first()?, *b.local.first()?)))
                .collect();
            if !pairs.is_empty() {
                let (a, b): (Vec<_>, Vec<_>) = pairs.iter().copied().unzip();
                let mean = |v: &[u64]| v.iter().sum::<u64>() as f64 / v.len() as f64 / 1_000.;
                println!(
                    "    first wait, paired: {:.0}/{:.0}/{:.0} > {:.0}/{:.0}/{:.0}, mean {:.1} > {:.1} ({:+.1} %), longer in {} of {}",
                    pct(&a, 50), pct(&a, 95), pct(&a, 99), pct(&b, 50), pct(&b, 95), pct(&b, 99),
                    mean(&a), mean(&b), (mean(&b) / mean(&a) - 1.) * 100.,
                    pairs.iter().filter(|(a, b)| b > &(a + MS)).count(), pairs.len(),
                );
            }
            show("answer", &|r| r.answers.clone());
            show("gap max", &|r| r.gaps.iter().max().copied().into_iter().collect());
            show("repair", &|r| r.repairs.clone());
            println!(
                "    frozen {} > {} ms, better {} worse {} (worst {:+.0} ms) | PLI {} > {} | IDR {} > {} | kept {} sent {} | open at end {} > {}",
                total(0, &|r| frozen(r) as u64) / MS, total(1, &|r| frozen(r) as u64) / MS,
                change.iter().filter(|c| **c < -5_000).count(), change.iter().filter(|c| **c > 5_000).count(),
                *change.iter().max().unwrap() as f64 / 1_000.,
                total(0, &|r| r.plis.len() as u64), total(1, &|r| r.plis.len() as u64),
                total(0, &|r| r.idrs.len() as u64), total(1, &|r| r.idrs.len() as u64),
                total(1, &|r| r.kept.into()), total(1, &|r| r.sent.into()),
                total(0, &|r| r.open.into()), total(1, &|r| r.open.into()),
            );
        }
    }
}

/// The same seed, the same run: otherwise the pairs mean nothing.
#[test]
fn recover51_bench_is_repeatable() {
    let _lock = lab51::TEST_LOCK.lock().unwrap();
    for event in [DamageAndPauses, Storm] {
        for on in [false, true] {
            let [a, b] = [0; 2].map(|_| format!("{:?}", run(event, LossyUplink, 7, on)));
            assert_eq!(a, b);
        }
    }
}
