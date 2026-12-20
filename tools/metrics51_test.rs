//! greenvita-51 measurements (T0-T2): the CSV schema, what each value means, and
//! that measuring changes nothing else. Run with --test-threads=1; the cost
//! table is `--ignored --nocapture`, built with -O.
#![allow(dead_code, unused_imports)]
#[path = "../src/pipeline/recovery.rs"]
mod recovery;
#[path = "../src/streaming/video/metrics.rs"]
mod metrics;
#[path = "../src/streaming/video/metrics_log.rs"]
mod metrics_log;
#[path = "../src/pipeline/clock/queue_delay.rs"]
mod queue_delay;
#[path = "../src/pipeline/recording_stats.rs"]
mod recording_stats;
#[path = "../src/pipeline/xhome.rs"]
mod xhome;

mod streaming {
    pub mod video {
        pub(crate) use crate::{metrics, metrics_log};
        pub mod drain {
            pub static SLOW_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            pub fn begin_session() {}
            /// Stands for a memory card that takes its time.
            pub fn flush() {
                let ms = SLOW_MS.load(std::sync::atomic::Ordering::Relaxed);
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
        }
    }
}
mod pipeline {
    pub mod clock {
        pub(crate) use crate::queue_delay;
    }
    pub mod recording {
        pub(crate) use crate::recording_stats::Window;
    }
    pub(crate) use crate::{recovery, xhome};
}

use metrics_log::{MetricsCsvLog, RowExtras};
use recovery::lab51::{self, Key};
use std::path::PathBuf;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

/// The 187 columns of revision 8fd249a, in order.
const BASE: &str = "
    t_s rtp_assembly_sum_us rtp_assembly_count rtp_assembly_max_us decode_us pipeline_age_us decoded
    skipped presented replaced queue_full resyncs resets hw_buffered pipeline_age_max_us stream_lag_us
    stream_lag_max_us rtp_gaps rtp_invalid twcc_sent rtp_ext_any video_bandwidth_kbps display_pickup_us
    display_pickup_max_us stream_slip_us stream_slip_max_us audio_queue_ms src_fps enc_width enc_height
    waiting_keyframe drops decode_errors q_us q_us_max q_slope_mpm sh_hold_saved au_submitted
    au_no_startcode au_idr_submitted late_after_resolve dam_markerless dam_first_slice dam_holes
    rtp_ext_twcc rtcp_rtpfb_any rtcp_sr_count rtcp_sr_raw rtcp_nack_sent rtx_packets_received
    rtx_crate_seen capture_to_arrival_us capture_to_arrival_max_us twcc_delay_med_us twcc_delay_max_us
    sr_anc_lus sr_anc_wall grace_held grace_filled grace_expired probe_rtt_ms_x10 probe_dl_mbps_x10
    probe_suggest_kbps jb_boost jb_depth jb_absorbed pli_idr_ms_last pli_idr_ms_max ui_loop_us
    ui_work_us rx_drain_max rtc_cpu_us idr_bytes kf_req clk_arm_mhz clk_bus_mhz rcvbuf_def_bytes
    rx_gap_max_us au_scratch input_sent input_priority input_wait_max_us input_changes input_merged
    input_wait_over_16ms input_service_gap_max_us rx_batch_max_us rx_batch_max_packets rx_batch_yields
    probe_ms dec_lag dec_drains dec_call_max_us dec_lock_max_us dec_loop_max_us rtx_lat_n rtx_lat_late
    rtx_lat_max_us au_superseded overflow_freezes kf_urgent repair_budget_us early_nacks shown_age_us
    shown_age_max_us hud_blit_max_us hud_build_max_us auto_valid auto_active auto_observe stamp_matched
    stamp_missed stamp_frames process_delay_max_us twcc_enabled twcc_errors lab_profile_kbps
    lab_limit_kbps lab_elapsed_ms lab_offered_kbps lab_discarded lab_queue_max_us idr_admission
    present_gap_max_us present_gap_100ms safe_recovery arrival_deadlines input_edges cap_advice
    input_edges_kept input_edges_lost send_flush_max_us media_pass_max_us au_wait_max_us au_wait_n
    au_wait_over_16ms au_orphaned pli_queued pli_failed pli_sent pli_retry present_gap_250ms
    present_open_gap_us repair_n_damage repair_n_queue repair_n_decoder repair_n_start
    repair_idr_ms_damage repair_idr_ms_queue repair_idr_ms_decoder repair_idr_ms_start
    repair_shown_ms_damage repair_shown_ms_queue repair_shown_ms_decoder repair_shown_ms_start
    repair_superseded repair_open_mask repair_open_ms repair_unshown_ms rec_refused_bytes
    rec_refused_packets rec_peak_bytes rec_peak_packets rec_wait_max_us rec_write_max_us rec_write_slow
    rec_skipped rec_gap_max_ms rec_replayed rec_cut_tail rec_cut_start rec_cut_holes rec_cut_discarded
    rec_seq_gap rec_idr_back rec_idr_wait_max_ms cap_advice_kbps requested_cap_kbps auto_next_cap_kbps
    auto_pressure auto_local xhome_preset session_elapsed_ms rx_kbps tx_kbps twcc_interval_ms sample_ms
";
const ADDED: &str = "
    observe51 plc51 pli51 direct51 menu51
    route_to_sdl route_to_direct menu_enter menu_exit age_valid worker_wait_max_us trace_missed
    trace_trimmed audio_lost audio_late audio_local_drop audio_empty audio_clear audio_lost_ms
    audio_plc_ms audio_hold_max_us audio_ambiguous video_gap_ambiguous damage_episodes
    damage_bursts damage_run_max pli_deferred pli_delay_max_us
";

/// How a reader must take a value: None is "not measured", never zero.
struct Table {
    header: Vec<String>,
    rows: Vec<Vec<i64>>,
}
impl Table {
    fn parse(text: &str) -> Self {
        let mut lines = text.lines().filter(|l| !l.starts_with("//"));
        let split = |l: &str| l.split(',').map(str::to_owned).collect::<Vec<_>>();
        let header = split(lines.next().unwrap());
        let rows = lines.map(|l| split(l).iter().map(|v| v.parse().unwrap()).collect()).collect();
        Self { header, rows }
    }
    fn raw(&self, row: usize, name: &str) -> Option<i64> {
        let at = self.header.iter().position(|n| n == name)?;
        Some(self.rows[row][at])
    }
    fn measured(&self, row: usize, name: &str) -> Option<i64> {
        let value = self.raw(row, name)?;
        let observed = self.raw(row, "observe51") == Some(1);
        match name {
            "observe51" => Some(value),
            "direct51" | "menu51" => (observed && value >= 0).then_some(value),
            // Without the count, a zero age cannot be told from no age.
            "shown_age_us" | "shown_age_max_us" if observed => {
                (self.raw(row, "age_valid")? > 0).then_some(value)
            }
            "shown_age_us" | "shown_age_max_us" => (value > 0).then_some(value),
            _ if ADDED.split_whitespace().any(|n| n == name) => observed.then_some(value),
            _ => Some(value),
        }
    }
    /// Presentations with a valid age over all of them, in per mille.
    fn age_coverage(&self) -> Option<i64> {
        let sum = |name: &str| (0..self.rows.len()).map(|r| self.measured(r, name)).sum::<Option<i64>>();
        let (valid, shown) = (sum("age_valid")?, sum("presented")?);
        (shown > 0).then(|| valid * 1000 / shown)
    }
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    lab51::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// A folder to run in: the production code writes to the relative ux0:data/...
struct Sandbox(PathBuf, PathBuf);
impl Sandbox {
    fn new(test: &str, markers: &[&str]) -> Self {
        let dir = std::env::temp_dir().join(format!("metrics51-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lab = dir.join("ux0:data/greenvita-lab");
        std::fs::create_dir_all(&lab).unwrap();
        for marker in markers {
            std::fs::write(lab.join(marker), "").unwrap();
        }
        let back = std::env::current_dir().unwrap();
        std::env::set_current_dir(&dir).unwrap();
        Self(dir, back)
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join("ux0:data/greenvita-lab").join(name)).unwrap()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.1);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The session start of session.rs, in its order.
fn start(lab: bool) -> Instant {
    lab51::start(lab, false);
    metrics::reset_session_metrics();
    let epoch = metrics::init_csv_log();
    recovery::start_at(lab, epoch);
    epoch
}

/// The per-second step of media.rs.
fn tick(now: Instant) {
    let snapshot = metrics::drain_metrics();
    let lab51 = lab51::take();
    let present_open_gap_us = metrics::present_open_gap_us(now);
    recovery::observe_gap(present_open_gap_us);
    let extras = RowExtras { present_open_gap_us, lab51, ..Default::default() };
    assert!(metrics::METRICS_CSV_LOG.lock().unwrap().as_mut().unwrap().write_row(&snapshot, &extras));
}

/// A picture on screen, and its age when the decoder knows the origin.
fn show(at: Instant, age_us: Option<u64>) {
    metrics::presented(at);
    if let Some(age) = age_us {
        metrics::METRICS.shown_age_us.store(age, Relaxed);
        metrics::METRICS.shown_age_max_us.fetch_max(age, Relaxed);
        lab51::add(Key::AgeValid, 1);
    }
}

#[test]
fn schema_keeps_the_old_columns_and_appends_the_agreed_ones() {
    let header = metrics_log::header();
    let expected: Vec<&str> = BASE.split_whitespace().chain(ADDED.split_whitespace()).collect();
    assert_eq!(header.split(',').collect::<Vec<_>>(), expected);
    assert_eq!((expected.len(), metrics_log::COLUMNS), (215, 215));
    assert_eq!(header.split(',').position(|n| n == "observe51"), Some(187));
}

#[test]
fn every_key_reaches_its_own_column() {
    let _lock = lock();
    use Key::*;
    let keys = [
        RouteToSdl, RouteToDirect, MenuEnter, MenuExit, AgeValid, WorkerWaitMaxUs, TraceMissed,
        TraceTrimmed, AudioLost, AudioLate, AudioLocalDrop, AudioEmpty, AudioClear, AudioLostMs,
        AudioPlcMs, AudioHoldMaxUs, AudioAmbiguous, VideoGapAmbiguous, DamageEpisodes,
        DamageBursts, DamageRunMax, PliDeferred, PliDelayMaxUs,
    ];
    lab51::force(true, false, true);
    lab51::route(true, false);
    for (n, key) in keys.into_iter().enumerate() {
        lab51::add(key, 100 + n as u64);
    }
    let got = lab51::take().columns();
    let expected = [1, 0, 1, 1, 0].into_iter().chain(100..123);
    let names = ADDED.split_whitespace();
    assert!(got.into_iter().eq(names.zip(expected)), "{got:?}");
    lab51::force(false, false, false);
}

#[test]
fn old_and_unobserved_sessions_are_missing_data_not_zeros() {
    let _lock = lock();
    let names: Vec<&str> = BASE.split_whitespace().collect();
    let zeros = vec!["0"; names.len()].join(",");
    let old = Table::parse(&format!("{}\n{zeros}\n// session_duration_s=1\n", names.join(",")));
    assert_eq!((old.measured(0, "audio_lost"), old.raw(0, "audio_lost")), (None, None));
    assert_eq!(old.measured(0, "shown_age_us"), None);
    assert_eq!(old.measured(0, "presented"), Some(0));
    assert_eq!(old.age_coverage(), None);

    let dir = Sandbox::new("unobserved", &[]);
    start(true);
    show(Instant::now(), Some(9_000));
    lab51::add(Key::AudioLost, 4);
    lab51::route(true, true);
    tick(Instant::now());
    metrics::flush_csv_log();
    let new = Table::parse(&dir.read("metrics.csv"));
    for name in ADDED.split_whitespace().skip(1) {
        assert_eq!(new.measured(0, name), None, "{name}");
    }
    assert_eq!((new.raw(0, "observe51"), new.raw(0, "direct51")), (Some(0), Some(-1)));
    // What was measured before stays measured.
    assert_eq!((new.measured(0, "presented"), new.measured(0, "shown_age_us")), (Some(1), Some(9_000)));
    assert_eq!(new.age_coverage(), None);
}

#[test]
fn an_age_is_valid_only_when_a_picture_had_one() {
    let _lock = lock();
    let dir = Sandbox::new("age", &["observe51.on"]);
    start(true);
    lab51::route(true, false);
    for _ in 0..19 {
        show(Instant::now(), Some(15_000));
    }
    tick(Instant::now());
    // The menu hands the screen to SDL: pictures are shown, their age is unknown.
    lab51::add(Key::MenuEnter, 1);
    lab51::add(Key::RouteToSdl, 1);
    lab51::route(false, true);
    show(Instant::now(), None);
    tick(Instant::now());
    metrics::flush_csv_log();
    let t = Table::parse(&dir.read("metrics.csv"));
    assert_eq!((t.measured(0, "shown_age_us"), t.measured(0, "menu51")), (Some(15_000), Some(0)));
    assert_eq!((t.raw(1, "shown_age_us"), t.measured(1, "shown_age_us")), (Some(0), None));
    assert_eq!((t.measured(1, "presented"), t.measured(1, "age_valid")), (Some(1), Some(0)));
    assert_eq!((t.measured(1, "direct51"), t.measured(1, "menu51")), (Some(0), Some(1)));
    assert_eq!(t.age_coverage(), Some(950));
}

/// Rows of one scripted session; times are given, so two runs can be compared.
fn scripted(markers: &[&str], lab: bool) -> Vec<Vec<i64>> {
    let dir = Sandbox::new("neutral", markers);
    let t0 = start(lab);
    for second in 0..6u64 {
        lab51::route(second != 3, second == 3);
        for frame in 0..60 {
            let at = t0 + Duration::from_millis(second * 1000 + frame * 16);
            // A silent second, then pictures without an age.
            if second != 2 {
                show(at, (second != 3).then_some(10_000 + frame));
            }
            lab51::add(Key::AudioLost, 1);
            lab51::max(Key::DamageRunMax, frame);
        }
        tick(t0 + Duration::from_millis(second * 1000 + 990));
    }
    metrics::flush_csv_log();
    let table = Table::parse(&dir.read("metrics.csv"));
    let clock = ["t_s", "session_elapsed_ms"].map(|n| table.header.iter().position(|h| h == n).unwrap());
    table.rows.into_iter().map(|mut row| {
        clock.iter().for_each(|&i| row[i] = 0);
        row
    }).collect()
}

#[test]
fn the_old_columns_are_the_same_with_every_switch() {
    let _lock = lock();
    let (o, c, i) = ("observe51.on", "plc51.on", "pli51.on");
    let ordinary = scripted(&[o, c, i], false);
    assert_eq!(ordinary.len(), 6);
    assert_eq!(ordinary[2][8], 0, "silent second");
    for markers in [vec![], vec![o], vec![o, c], vec![o, i], vec![o, c, i]] {
        let rows = scripted(&markers, true);
        for (row, base) in rows.iter().zip(&ordinary) {
            assert_eq!(row[..187], base[..187], "{markers:?}");
            assert_eq!(row[187], i64::from(!markers.is_empty()), "{markers:?}");
            if markers.is_empty() {
                assert_eq!(row, base);
            }
        }
    }
}

#[test]
fn the_csv_and_the_trace_share_their_time_zero() {
    let _lock = lock();
    for markers in [&[][..], &["observe51.on"]] {
        let dir = Sandbox::new("epoch", markers);
        lab51::start(true, false);
        metrics::reset_session_metrics();
        let epoch = metrics::init_csv_log();
        // Whatever the start does in between must not move the trace.
        std::thread::sleep(Duration::from_millis(300));
        recovery::start_at(true, epoch);
        recovery::note(recovery::Kind::IdArrival, 77, 0);
        tick(Instant::now());
        metrics::flush_csv_log();
        let csv = Table::parse(&dir.read("metrics.csv"));
        let trace = dir.read("recovery.csv");
        let event = trace.lines().find(|l| l.contains("IdArrival,77,")).expect(&trace);
        let trace_ms = event.split(',').next().unwrap().parse::<i64>().unwrap() / 1000;
        let csv_ms = csv.raw(0, "session_elapsed_ms").unwrap();
        assert!(trace_ms >= 300 && (csv_ms - trace_ms).abs() <= 50, "{trace_ms} {csv_ms}");
    }
}

#[test]
fn a_freeze_that_never_ends_is_in_every_row_and_in_the_trace() {
    let _lock = lock();
    let dir = Sandbox::new("freeze", &["observe51.on"]);
    let t0 = start(true);
    show(t0, None);
    for second in 1..=3 {
        tick(t0 + Duration::from_secs(second));
    }
    std::thread::sleep(Duration::from_millis(300));
    metrics::flush_csv_log();
    let t = Table::parse(&dir.read("metrics.csv"));
    for row in 0..3 {
        let gap = t.raw(row, "present_open_gap_us").unwrap();
        assert!((gap - (row as i64 + 1) * 1_000_000).abs() < 1_000, "{gap}");
    }
    assert_eq!((t.raw(2, "present_gap_250ms"), t.raw(2, "presented")), (Some(0), Some(0)));
    let trace = dir.read("recovery.csv");
    assert!(trace.contains(",GapAtEnd,"), "{trace}");
    // The next session does not inherit it.
    let t0 = start(true);
    assert_eq!(metrics::present_open_gap_us(t0 + Duration::from_secs(9)), 0);
    metrics::flush_csv_log();
}

#[test]
fn slow_files_at_the_close_are_not_a_freeze() {
    let _lock = lock();
    let dir = Sandbox::new("slow-close", &["observe51.on"]);
    start(true);
    show(Instant::now(), Some(9_000));
    tick(Instant::now());
    streaming::video::drain::SLOW_MS.store(400, Relaxed);
    metrics::flush_csv_log();
    streaming::video::drain::SLOW_MS.store(0, Relaxed);
    let trace = dir.read("recovery.csv");
    assert!(!trace.contains(",Gap"), "{trace}");
}

/// ns per operation: p50, p95 and p99 of samples of `batch` operations each.
fn cost(name: &str, batch: u32, mut op: impl FnMut()) {
    let mut ns: Vec<f64> = (0..20_000)
        .map(|_| {
            let t = Instant::now();
            (0..batch).for_each(|_| op());
            t.elapsed().as_nanos() as f64 / f64::from(batch)
        })
        .collect();
    ns.sort_by(f64::total_cmp);
    let p = |q: usize| ns[ns.len() * q / 100];
    println!("{name:<28} {:>9.1} {:>9.1} {:>9.1}", p(50), p(95), p(99));
}

#[test]
#[ignore = "cost table"]
fn cost_on_this_host() {
    use std::hint::black_box;
    let _lock = lock();
    println!("{:<28} {:>9} {:>9} {:>9}", "ns per operation", "p50", "p95", "p99");
    for on in [false, true] {
        lab51::force(on, false, false);
        let label = |s: &str| format!("{s} {}", if on { "on" } else { "off" });
        cost(&label("add"), 1000, || lab51::add(black_box(Key::AudioLost), black_box(1)));
        cost(&label("max"), 1000, || lab51::max(black_box(Key::DamageRunMax), black_box(1)));
        cost(&label("route"), 1000, || lab51::route(black_box(true), black_box(false)));
        cost(&label("take"), 100, || { black_box(lab51::take()); });
        recovery::start(on);
        let t0 = Instant::now();
        let mut n = 0u32;
        cost(&label("metrics::presented"), 100, || {
            n = n.wrapping_add(1);
            metrics::presented(black_box(t0 + Duration::from_millis(u64::from(n) * 16)));
        });
        recovery::start(false);
        let mut log = MetricsCsvLog::new();
        let snapshot = metrics::drain_metrics();
        let mut rows = 0;
        cost(&label("CSV row (215 columns)"), 1, || {
            rows += 1;
            if rows % 10_000 == 0 {
                log = MetricsCsvLog::new();
            }
            let extras = RowExtras { lab51: lab51::take(), ..Default::default() };
            black_box(log.write_row(&snapshot, &extras));
        });
    }
    lab51::force(false, false, false);
}

#[path = "../src/identity.rs"]
mod identity;
