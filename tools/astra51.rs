//! End-to-end checks of the session switches, CSV and decoder submissions.
//! Use the RTC host harness with --test-threads=1, both with and without
//! XHOME_LAB=1 at compile time. No sockets, media files or real display.
use super::*;
use crate::recovery::lab51::{self, Key};
use std::{fs, path::Path};

const LAB: &str = "ux0:data/greenvita-lab";
const SUFFIX: &str = "observe51,plc51,pli51,direct51,menu51,route_to_sdl,route_to_direct,menu_enter,menu_exit,age_valid,worker_wait_max_us,trace_missed,trace_trimmed,audio_lost,audio_late,audio_local_drop,audio_empty,audio_clear,audio_lost_ms,audio_plc_ms,audio_hold_max_us,audio_ambiguous,video_gap_ambiguous,damage_episodes,damage_bursts,damage_run_max,pli_deferred,pli_delay_max_us";

// Rig always moves to its own temporary host directory. Use only that one.
struct Markers;
impl Markers {
    fn set(bits: u8) -> Self {
        leave_the_repo();
        let dir = Path::new(LAB);
        fs::create_dir_all(dir).unwrap();
        for (i, file) in ["observe51.on", "plc51.on", "pli51.on"].iter().enumerate() {
            let path = dir.join(file);
            if bits & (1 << i) != 0 {
                fs::write(path, []).unwrap();
            } else if path.exists() {
                fs::remove_file(path).unwrap();
            }
        }
        Self
    }
}
impl Drop for Markers {
    fn drop(&mut self) {
        for file in ["observe51.on", "plc51.on", "pli51.on"] {
            let _ = fs::remove_file(Path::new(LAB).join(file));
        }
    }
}

fn observed() -> Profile {
    Profile {
        observe: true,
        ..safe()
    }
}

#[test]
fn session_switches_and_exported_window_agree() {
    let lab = option_env!("XHOME_LAB") == Some("1");
    for (bits, profile) in [
        (1, observed()),
        (3, observed()),
        (5, observed()),
        (7, observed()),
        (6, observed()),
        (3, Profile::default()),
        (0, observed()),
    ] {
        let _markers = Markers::set(bits);
        let mut r = Rig::new(profile);
        let on = lab && profile.observe && bits & 1 != 0;
        let expected = (on, on && bits == 3, on && bits == 5);
        assert_eq!(
            (lab51::enabled(), lab51::plc(), lab51::defer_pli()),
            expected
        );
        // Marker changes are not picked up mid-session.
        drop(_markers);
        lab51::route(false, true);
        lab51::add(Key::AudioLocalDrop, 9);
        lab51::add(Key::AudioLost, 2);
        lab51::max(Key::WorkerWaitMaxUs, 854);
        lab51::max(Key::WorkerWaitMaxUs, 35);
        let now = Instant::now();
        metrics::presented(now);
        let _ = r.s.video.status(now + ms(1100));
        let _ = r.s.video.status(now + ms(2200));
        metrics::flush_csv_log();
        let csv = fs::read_to_string(Path::new(LAB).join("metrics.csv")).unwrap();
        let mut lines = csv.lines().filter(|s| !s.starts_with("//"));
        let names: Vec<_> = lines.next().unwrap().split(',').collect();
        assert_eq!(names.len(), 215);
        assert_eq!(names[187..].join(","), SUFFIX);
        let rows: Vec<_> = lines
            .map(|line| {
                let values: Vec<_> = line.split(',').map(|n| n.parse::<i64>().unwrap()).collect();
                assert_eq!(values.len(), names.len());
                names.iter().copied().zip(values).collect::<HashMap<_, _>>()
            })
            .collect();
        assert_eq!(rows.len(), 2);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["observe51"], i64::from(on));
            assert_eq!(row["plc51"], i64::from(expected.1));
            assert_eq!(row["pli51"], i64::from(expected.2));
            assert_eq!(row["direct51"], if on { 0 } else { -1 });
            assert_eq!(row["menu51"], if on { 1 } else { -1 });
            let first = i64::from(i == 0 && on);
            assert_eq!(row["audio_local_drop"], 9 * first);
            assert_eq!(row["audio_lost"], 2 * first);
            assert_eq!(row["worker_wait_max_us"], 854 * first);
            assert_eq!(row["age_valid"], 0);
            assert_eq!(row["present_gap_250ms"], 0);
            assert!(row["present_open_gap_us"] >= 1_099_999);
        }
    }
}

// For deterministic comparisons check actual bytes, IDR status, admission,
// order and resync count. No assertion on scheduler timing.
#[derive(Clone, Debug, PartialEq)]
struct Decisions(Vec<(u32, Vec<u8>, bool, bool)>, u32);

fn drive(on: bool, frames: usize, timings: &mut Vec<u128>) -> Decisions {
    let _markers = Markers::set(u8::from(on));
    let mut r = Rig::new(observed());
    assert_eq!(
        lab51::enabled(),
        on && option_env!("XHOME_LAB") == Some("1")
    );
    for i in 0..frames {
        let started = Instant::now();
        match i % 120 {
            0 | 64 => {
                r.idr();
            }
            60 => {
                r.idr_refused();
            }
            _ => {
                r.p();
            }
        }
        timings.push(started.elapsed().as_nanos());
    }
    let submitted =
        r.s.video
            .decoder
            .log
            .lock()
            .unwrap()
            .iter()
            .map(|s| (s.ts, s.data.clone(), s.idr, s.accepted))
            .collect();
    let decisions = Decisions(submitted, r.s.video.decoder.resyncs.load(Relaxed));
    metrics::flush_csv_log();
    decisions
}

#[test]
fn same_admissions_with_observation_and_refused_idrs() {
    let a = drive(false, 720, &mut Vec::new());
    let b = drive(true, 720, &mut Vec::new());
    assert_eq!(a.0.iter().filter(|s| !s.3).count(), 6);
    assert_eq!(a.0.len(), 720 - 6 * 3);
    assert_eq!(a, b);
}

#[test]
#[ignore = "manual, optimized host only"]
fn compare_receive_cost() {
    assert_eq!(option_env!("XHOME_LAB"), Some("1"));
    let mut ns = [Vec::new(), Vec::new()];
    for on in [false, true] {
        drive(on, 240, &mut Vec::new());
    }
    let mut reference = None;
    for on in [false, true, true, false, true, false, false, true] {
        let run = drive(on, 3600, &mut ns[on as usize]);
        assert_eq!(reference.get_or_insert_with(|| run.clone()), &run);
    }
    for (on, samples) in ns.iter_mut().enumerate() {
        samples.sort_unstable();
        let pct = |p: usize| samples[(samples.len() * p).div_ceil(100) - 1];
        println!(
            "observe51={on} n={} ns/frame p50={} p95={} p99={}",
            samples.len(),
            pct(50),
            pct(95),
            pct(99)
        );
    }
}
