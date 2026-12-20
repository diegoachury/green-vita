//! Append-only CSV logging of the once-per-second metrics snapshot, so a
//! streaming session can be analysed offline.
//!
//! This version buffers rows in RAM and flushes once at session end,
//! avoiding filesystem I/O during the hot path.
//!
//! CSV is written to the application data directory, metrics.csv at session teardown.
//! The three sessions before it stay next to it as metrics.1.csv (the previous
//! one), metrics.2.csv and metrics.3.csv. A session without rows changes nothing.
//! During the session, zero touches ux0:.

#[cfg(test)]
#[path = "../../identity.rs"]
mod identity;
#[cfg(not(test))]
use crate::identity;
use super::metrics::{MetricsSnapshot, drain_metrics, reset_session_metrics};
use crate::pipeline::recovery::lab51;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Extra per-tick values that live on the video receiver rather than in METRICS.
#[derive(Default)]
pub(crate) struct RowExtras {
    pub(crate) auto_valid: u64,
    pub(crate) auto_active: u64,
    pub(crate) idr_admission: bool,
    pub(crate) input_priority: bool,
    pub(crate) lab: crate::pipeline::xhome::Experiments,
    pub(crate) repair: crate::pipeline::recovery::repair::Window,
    pub(crate) rec: crate::pipeline::recording::Window,
    pub(crate) present_open_gap_us: u64,
    pub(crate) cap_advice_kbps: u32,
    pub(crate) auto_observe: u64,
    pub(crate) stamp_matched: u64,
    pub(crate) stamp_missed: u64,
    pub(crate) stamp_frames: u64,
    pub(crate) process_delay_max_us: u64,
    pub(crate) twcc_enabled: u64,
    pub(crate) twcc_errors: u64,
    pub(crate) lab_profile_kbps: u64,
    pub(crate) lab_limit_kbps: u64,
    pub(crate) lab_elapsed_ms: u64,
    pub(crate) lab_offered_kbps: u64,
    pub(crate) lab_discarded: u64,
    pub(crate) lab_queue_max_us: u64,
    pub(crate) requested_cap: u32,
    pub(crate) auto_next_cap: u32,
    pub(crate) auto_pressure: bool,
    pub(crate) auto_local: bool,
    pub(crate) src_fps: u64,
    pub(crate) enc_width: u32,
    pub(crate) enc_height: u32,
    pub(crate) waiting_keyframe: bool,
    pub(crate) drops: u64,
    pub(crate) decode_errors: u64,
    /// xHome quality preset: 0 legacy/custom or another service, 1 Default,
    /// 2 Balance, 3 Extreme.
    pub(crate) xhome_preset: u8,
    /// Received and sent rates of this sample.
    pub(crate) rx_kbps: u64,
    pub(crate) tx_kbps: u64,
    pub(crate) twcc_interval_ms: u64,
    /// Length of this sample.
    pub(crate) sample_ms: u64,
    /// greenvita-51 switches and counters of this sample.
    pub(crate) lab51: lab51::Window,
}

const MAX_ROWS: usize = 20_000;

const DIR: &str = identity::data_path!("");
/// The kept sessions, newest first.
const SLOTS: [&str; 4] = ["metrics.csv", "metrics.1.csv", "metrics.2.csv", "metrics.3.csv"];
/// The session being written. It takes a slot's name only once complete.
const TEMP: &str = "metrics.tmp";
/// The oldest session while a rotation runs, so a rollback can restore it.
const RETIRED: &str = "metrics.old";

/// The file operations a flush needs, so the tests can make each one fail.
trait Storage {
    /// Creates a file that does not exist yet.
    fn create(&self, path: &Path) -> io::Result<Box<dyn Write>>;
    /// Callers never name an existing `to`: on the Vita that rename fails.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    fn remove(&self, path: &Path) -> io::Result<()>;
    fn exists(&self, path: &Path) -> io::Result<bool>;
}

struct Disk;

impl Storage for Disk {
    fn create(&self, path: &Path) -> io::Result<Box<dyn Write>> {
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        Ok(Box::new(file))
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }
    fn exists(&self, path: &Path) -> io::Result<bool> {
        path.try_exists()
    }
}

fn remove_if_present(disk: &impl Storage, path: &Path) -> io::Result<()> {
    if disk.exists(path)? { disk.remove(path) } else { Ok(()) }
}

/// Moves the complete temporary file to metrics.csv and every older session
/// one slot down. Each rename goes to a free name. If one fails, the ones
/// already done are undone, newest first, so metrics.csv is again the last
/// good session.
fn publish(disk: &impl Storage, dir: &Path) -> io::Result<()> {
    let slots = SLOTS.map(|name| dir.join(name));
    let oldest = &slots[SLOTS.len() - 1];
    let retired = dir.join(RETIRED);
    // Left by a rotation that was cut short (power loss): it is still the
    // oldest session if its slot is free, otherwise it was on its way out.
    if disk.exists(&retired)? {
        if disk.exists(oldest)? {
            disk.remove(&retired)?;
        } else {
            disk.rename(&retired, oldest)?;
        }
    }

    // Sessions only move down to the first free slot; the oldest one leaves
    // only when every slot is taken.
    let mut free = SLOTS.len();
    for (i, slot) in slots.iter().enumerate() {
        if !disk.exists(slot)? {
            free = i;
            break;
        }
    }
    let mut moves: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(SLOTS.len() + 1);
    if free == SLOTS.len() {
        free -= 1;
        moves.push((oldest.clone(), retired.clone()));
    }
    for i in (0..free).rev() {
        moves.push((slots[i].clone(), slots[i + 1].clone()));
    }
    moves.push((dir.join(TEMP), slots[0].clone()));

    for (done, (from, to)) in moves.iter().enumerate() {
        if let Err(error) = disk.rename(from, to) {
            for (from, to) in moves[..done].iter().rev() {
                // Stop at the first failure: going on would need a taken name.
                // Every session still exists, at most one slot further down.
                if let Err(undo) = disk.rename(to, from) {
                    return Err(io::Error::new(
                        error.kind(),
                        format!("publish: {error}; rollback: {undo}"),
                    ));
                }
            }
            return Err(error);
        }
    }
    // The new session is in place; a leftover here is handled next time.
    let _ = remove_if_present(disk, &retired);
    Ok(())
}

/// RAM-buffered CSV log for a streaming session.
/// Rows are accumulated at 1 Hz from status() and flushed once at session end.
#[derive(Debug)]
pub(crate) struct MetricsCsvLog {
    /// Protected buffer of formatted CSV rows (no file I/O during session).
    rows: Arc<Mutex<Vec<String>>>,
    /// Counter for rows that were dropped due to capacity limit.
    dropped_rows: usize,
    /// Session start time, for timestamp computation.
    pub(super) started_at: std::time::Instant,
}

impl MetricsCsvLog {
    /// Creates a new RAM-buffered log.
    pub(crate) fn new() -> Self {
        Self {
            rows: Arc::new(Mutex::new(Vec::new())),
            dropped_rows: 0,
            started_at: std::time::Instant::now(),
        }
    }

    /// Write a metrics snapshot as a CSV row into the RAM buffer.
    /// Returns `true` if row was added, `false` if buffer was full and row was dropped.
    pub(crate) fn write_row(&mut self, snapshot: &MetricsSnapshot, extras: &super::metrics_log::RowExtras) -> bool {
        let mut buffer = self.rows.lock().unwrap_or_else(|_| panic!("metrics_csv_log row mutex poisoned"));
        if buffer.len() >= MAX_ROWS {
            self.dropped_rows += 1;
            return false;
        }
        let row = row(self.started_at.elapsed(), snapshot, extras);
        buffer.push(row);
        true
    }

    /// Write the session to the application data directory, metrics.csv, keeping the
    /// three before it. Must be called once at session end (from RtcWorker::drop).
    /// On failure the earlier sessions stay and this one is lost.
    pub(crate) fn flush(&self) {
        let dir = Path::new(DIR);
        if self.rows.lock().unwrap_or_else(PoisonError::into_inner).is_empty() {
            return;
        }
        // An unusable directory shows up as the error of creating the file.
        let _ = std::fs::create_dir_all(dir);
        match self.flush_to(&Disk, dir) {
            Ok(rows) => eprintln!("Metrics CSV flushed: {rows} rows + {} dropped", self.dropped_rows),
            Err(e) => eprintln!("Metrics CSV not saved, earlier sessions kept: {e}"),
        }
    }

    /// Writes the temporary file and publishes it; returns the rows written.
    /// No existing CSV is touched before the temporary file is complete, and
    /// the temporary file never outlives a failure (unless removing it fails).
    fn flush_to(&self, disk: &impl Storage, dir: &Path) -> io::Result<usize> {
        let rows = self.rows.lock().unwrap_or_else(PoisonError::into_inner);
        if rows.is_empty() {
            return Ok(0);
        }
        let temp = dir.join(TEMP);
        // Removed rather than truncated: the Vita may keep the old tail.
        remove_if_present(disk, &temp)?;
        let file = disk.create(&temp)?;
        // write_session closes the file, which the Vita needs before a rename
        // or a removal.
        let result = self.write_session(file, &rows).and_then(|()| publish(disk, dir));
        if result.is_err() {
            let _ = remove_if_present(disk, &temp);
        }
        result.map(|()| rows.len())
    }

    /// Header, rows and footer, one line at a time. No fsync: Vita newlib
    /// does not guarantee it.
    fn write_session(&self, file: Box<dyn Write>, rows: &[String]) -> io::Result<()> {
        let mut out = BufWriter::new(file);
        writeln!(out, "{}", header())?;
        for row in rows {
            writeln!(out, "{row}")?;
        }
        writeln!(
            out,
            "// session_duration_s={}, total_rows={}, dropped_rows={}",
            self.started_at.elapsed().as_secs(),
            rows.len(),
            self.dropped_rows
        )?;
        out.flush()
    }
}

/// CSV columns up to 0.5.50. Their names and places never change.
const BASE_COLUMNS: usize = 187;
/// Number of CSV columns: the greenvita-51 ones come last.
pub(crate) const COLUMNS: usize = BASE_COLUMNS + lab51::COLUMNS;

/// The CSV columns of one row, name next to value: the header, the row
/// writer and the tests all come from this one list, so names and values
/// cannot drift apart. Add a metric's column here (scripts read by name).
/// `elapsed` is the monotonic time since the session started: t_s and
/// session_elapsed_ms are the same reading in seconds and milliseconds.
fn columns(elapsed: Duration, s: &MetricsSnapshot, x: &RowExtras) -> [(&'static str, i64); BASE_COLUMNS] {
    [
        ("t_s", elapsed.as_secs() as i64),
        ("rtp_assembly_sum_us", s.rtp_assembly_sum_us as i64),
        ("rtp_assembly_count", s.rtp_assembly_count as i64),
        ("rtp_assembly_max_us", s.rtp_assembly_max_us as i64),
        ("decode_us", s.decode_us as i64),
        ("pipeline_age_us", s.pipeline_age_us as i64),
        ("decoded", s.decoded as i64),
        ("skipped", s.skipped as i64),
        ("presented", s.presented as i64),
        ("replaced", s.replaced as i64),
        ("queue_full", s.queue_full as i64),
        ("resyncs", s.resyncs as i64),
        ("resets", s.resets as i64),
        ("hw_buffered", s.hw_buffered as i64),
        ("pipeline_age_max_us", s.pipeline_age_max_us as i64),
        ("stream_lag_us", s.stream_lag_us as i64),
        ("stream_lag_max_us", s.stream_lag_max_us as i64),
        ("rtp_gaps", s.rtp_gaps as i64),
        ("rtp_invalid", s.rtp_invalid as i64),
        ("twcc_sent", s.twcc_sent as i64),
        ("rtp_ext_any", s.rtp_ext_any as i64),
        ("video_bandwidth_kbps", s.video_bandwidth_kbps as i64),
        ("display_pickup_us", s.display_pickup_us as i64),
        ("display_pickup_max_us", s.display_pickup_max_us as i64),
        ("stream_slip_us", s.stream_slip_us as i64),
        ("stream_slip_max_us", s.stream_slip_max_us as i64),
        ("audio_queue_ms", s.audio_queue_ms as i64),
        ("src_fps", x.src_fps as i64),
        ("enc_width", u64::from(x.enc_width) as i64),
        ("enc_height", u64::from(x.enc_height) as i64),
        ("waiting_keyframe", u64::from(x.waiting_keyframe) as i64),
        ("drops", x.drops as i64),
        ("decode_errors", x.decode_errors as i64),
        ("q_us", s.q_us as i64),
        ("q_us_max", s.q_us_max as i64),
        ("q_slope_mpm", s.q_slope_mpm as i64),
        ("sh_hold_saved", s.sh_hold_saved as i64),
        ("au_submitted", s.au_submitted as i64),
        ("au_no_startcode", s.au_no_startcode as i64),
        ("au_idr_submitted", s.au_idr_submitted as i64),
        ("late_after_resolve", s.late_after_resolve as i64),
        ("dam_markerless", s.dam_markerless as i64),
        ("dam_first_slice", s.dam_first_slice as i64),
        ("dam_holes", s.dam_holes as i64),
        ("rtp_ext_twcc", s.rtp_ext_twcc as i64),
        ("rtcp_rtpfb_any", s.rtcp_rtpfb_any as i64),
        ("rtcp_sr_count", s.rtcp_sr_count as i64),
        ("rtcp_sr_raw", s.rtcp_sr_raw as i64),
        ("rtcp_nack_sent", s.rtcp_nack_sent as i64),
        ("rtx_packets_received", s.rtx_packets_received as i64),
        ("rtx_crate_seen", s.rtx_crate_seen as i64),
        ("capture_to_arrival_us", s.capture_to_arrival_us as i64),
        ("capture_to_arrival_max_us", s.capture_to_arrival_max_us as i64),
        ("twcc_delay_med_us", s.twcc_delay_med_us as i64),
        ("twcc_delay_max_us", s.twcc_delay_max_us as i64),
        ("sr_anc_lus", s.sr_anchor_local_us as i64),
        ("sr_anc_wall", s.sr_anchor_local_wall_us as i64),
        ("grace_held", s.grace_held as i64),
        ("grace_filled", s.grace_filled as i64),
        ("grace_expired", s.grace_expired as i64),
        ("probe_rtt_ms_x10", s.probe_rtt_ms_x10 as i64),
        ("probe_dl_mbps_x10", s.probe_dl_mbps_x10 as i64),
        ("probe_suggest_kbps", s.probe_suggest_kbps as i64),
        ("jb_boost", s.jb_boost as i64),
        ("jb_depth", s.jb_depth as i64),
        ("jb_absorbed", s.jb_absorbed as i64),
        ("pli_idr_ms_last", s.pli_idr_ms_last as i64),
        ("pli_idr_ms_max", s.pli_idr_ms_max as i64),
        ("ui_loop_us", s.ui_loop_us as i64),
        ("ui_work_us", s.ui_work_us as i64),
        ("rx_drain_max", s.rx_drain_max as i64),
        ("rtc_cpu_us", s.rtc_cpu_us as i64),
        ("idr_bytes", s.idr_bytes as i64),
        ("kf_req", s.kf_req as i64),
        ("clk_arm_mhz", s.clk_arm_mhz as i64),
        ("clk_bus_mhz", s.clk_bus_mhz as i64),
        ("rcvbuf_def_bytes", s.rcvbuf_def_bytes as i64),
        ("rx_gap_max_us", s.rx_gap_max_us as i64),
        ("au_scratch", s.au_scratch as i64),
        ("input_sent", s.input_sent as i64),
        ("input_priority", i64::from(x.input_priority)),
        ("input_wait_max_us", s.input_wait_max_us as i64),
        ("input_changes", s.input_changes as i64),
        ("input_merged", s.input_merged as i64),
        ("input_wait_over_16ms", s.input_wait_over_16ms as i64),
        ("input_service_gap_max_us", s.input_service_gap_max_us as i64),
        ("rx_batch_max_us", s.rx_batch_max_us as i64),
        ("rx_batch_max_packets", s.rx_batch_max_packets as i64),
        ("rx_batch_yields", s.rx_batch_yields as i64),
        ("probe_ms", s.probe_ms as i64),
        ("dec_lag", s.dec_lag),
        ("dec_drains", s.dec_drains as i64),
        ("dec_call_max_us", s.dec_call_max_us as i64),
        ("dec_lock_max_us", s.dec_lock_max_us as i64),
        ("dec_loop_max_us", s.dec_loop_max_us as i64),
        ("rtx_lat_n", s.rtx_lat_n as i64),
        ("rtx_lat_late", s.rtx_lat_late as i64),
        ("rtx_lat_max_us", s.rtx_lat_max_us as i64),
        ("au_superseded", s.au_superseded as i64),
        ("overflow_freezes", s.overflow_freezes as i64),
        ("kf_urgent", s.kf_urgent as i64),
        ("repair_budget_us", s.repair_budget_us as i64),
        ("early_nacks", s.early_nacks as i64),
        ("shown_age_us", s.shown_age_us as i64),
        ("shown_age_max_us", s.shown_age_max_us as i64),
        ("hud_blit_max_us", s.hud_blit_max_us as i64),
        ("hud_build_max_us", s.hud_build_max_us as i64),
        ("auto_valid", x.auto_valid as i64),
        ("auto_active", x.auto_active as i64),
        ("auto_observe", x.auto_observe as i64),
        ("stamp_matched", x.stamp_matched as i64),
        ("stamp_missed", x.stamp_missed as i64),
        ("stamp_frames", x.stamp_frames as i64),
        ("process_delay_max_us", x.process_delay_max_us as i64),
        ("twcc_enabled", x.twcc_enabled as i64),
        ("twcc_errors", x.twcc_errors as i64),
        ("lab_profile_kbps", x.lab_profile_kbps as i64),
        ("lab_limit_kbps", x.lab_limit_kbps as i64),
        ("lab_elapsed_ms", x.lab_elapsed_ms as i64),
        ("lab_offered_kbps", x.lab_offered_kbps as i64),
        ("lab_discarded", x.lab_discarded as i64),
        ("lab_queue_max_us", x.lab_queue_max_us as i64),
        ("idr_admission", i64::from(x.idr_admission)),
        ("present_gap_max_us", s.present_gap_max_us as i64),
        ("present_gap_100ms", s.present_gap_100ms as i64),
        ("safe_recovery", i64::from(x.lab.safe_recovery)),
        ("arrival_deadlines", i64::from(x.lab.arrival_deadlines)),
        ("input_edges", i64::from(x.lab.input_edges)),
        ("cap_advice", i64::from(x.lab.cap_advice)),
        ("input_edges_kept", s.input_edges_kept as i64),
        ("input_edges_lost", s.input_edges_lost as i64),
        ("send_flush_max_us", s.send_flush_max_us as i64),
        ("media_pass_max_us", s.media_pass_max_us as i64),
        ("au_wait_max_us", s.au_wait_max_us as i64),
        ("au_wait_n", s.au_wait_n as i64),
        ("au_wait_over_16ms", s.au_wait_over_16ms as i64),
        ("au_orphaned", s.au_orphaned as i64),
        ("pli_queued", s.pli_queued as i64),
        ("pli_failed", s.pli_failed as i64),
        ("pli_sent", s.pli_sent as i64),
        ("pli_retry", s.pli_retry as i64),
        ("present_gap_250ms", s.present_gap_250ms as i64),
        ("present_open_gap_us", x.present_open_gap_us as i64),
        ("repair_n_damage", i64::from(x.repair.opened[0])),
        ("repair_n_queue", i64::from(x.repair.opened[1])),
        ("repair_n_decoder", i64::from(x.repair.opened[2])),
        ("repair_n_start", i64::from(x.repair.opened[3])),
        ("repair_idr_ms_damage", i64::from(x.repair.idr_ms_max[0])),
        ("repair_idr_ms_queue", i64::from(x.repair.idr_ms_max[1])),
        ("repair_idr_ms_decoder", i64::from(x.repair.idr_ms_max[2])),
        ("repair_idr_ms_start", i64::from(x.repair.idr_ms_max[3])),
        ("repair_shown_ms_damage", i64::from(x.repair.shown_ms_max[0])),
        ("repair_shown_ms_queue", i64::from(x.repair.shown_ms_max[1])),
        ("repair_shown_ms_decoder", i64::from(x.repair.shown_ms_max[2])),
        ("repair_shown_ms_start", i64::from(x.repair.shown_ms_max[3])),
        ("repair_superseded", i64::from(x.repair.superseded)),
        ("repair_open_mask", i64::from(x.repair.open_mask)),
        ("repair_open_ms", i64::from(x.repair.open_ms)),
        ("repair_unshown_ms", i64::from(x.repair.unshown_ms)),
        ("rec_refused_bytes", x.rec.refused_bytes as i64),
        ("rec_refused_packets", x.rec.refused_packets as i64),
        ("rec_peak_bytes", x.rec.peak_bytes as i64),
        ("rec_peak_packets", x.rec.peak_packets as i64),
        ("rec_wait_max_us", x.rec.wait_max_us as i64),
        ("rec_write_max_us", x.rec.write_max_us as i64),
        ("rec_write_slow", x.rec.write_slow as i64),
        ("rec_skipped", x.rec.skipped as i64),
        ("rec_gap_max_ms", x.rec.gap_max_ms as i64),
        ("rec_replayed", x.rec.replayed as i64),
        ("rec_cut_tail", x.rec.cuts[0] as i64),
        ("rec_cut_start", x.rec.cuts[1] as i64),
        ("rec_cut_holes", x.rec.cuts[2] as i64),
        ("rec_cut_discarded", x.rec.cuts[3] as i64),
        ("rec_seq_gap", x.rec.cuts[4] as i64),
        ("rec_idr_back", x.rec.idr_back as i64),
        ("rec_idr_wait_max_ms", x.rec.idr_wait_max_ms as i64),
        ("cap_advice_kbps", i64::from(x.cap_advice_kbps)),
        ("requested_cap_kbps", x.requested_cap as i64),
        ("auto_next_cap_kbps", x.auto_next_cap as i64),
        ("auto_pressure", i64::from(x.auto_pressure)),
        ("auto_local", i64::from(x.auto_local)),
        // 0 legacy/custom or another service, 1 Default, 2 Balance, 3 Extreme.
        ("xhome_preset", i64::from(x.xhome_preset)),
        ("session_elapsed_ms", elapsed.as_millis() as i64),
        ("rx_kbps", x.rx_kbps as i64),
        ("tx_kbps", x.tx_kbps as i64),
        ("twcc_interval_ms", x.twcc_interval_ms as i64),
        ("sample_ms", x.sample_ms as i64),
    ]
}

/// The CSV header line.
pub(crate) fn header() -> String {
    columns(Duration::ZERO, &MetricsSnapshot::default(), &RowExtras::default())
        .iter()
        .chain(&lab51::Window::default().columns())
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(",")
}

fn row(elapsed: Duration, snapshot: &MetricsSnapshot, extras: &RowExtras) -> String {
    columns(elapsed, snapshot, extras)
        .iter()
        .chain(&extras.lab51.columns())
        .map(|(_, value)| value.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn header_and_row_have_the_same_columns() {
        let header = header();
        let row = row(Duration::ZERO, &MetricsSnapshot::default(), &RowExtras::default());
        assert_eq!(header.split(',').count(), COLUMNS);
        assert_eq!(row.split(',').count(), COLUMNS);
        assert!(header.starts_with("t_s,"));
        assert!(header[..header.find(",observe51,").unwrap()].ends_with(",requested_cap_kbps,auto_next_cap_kbps,auto_pressure,auto_local,xhome_preset,session_elapsed_ms,rx_kbps,tx_kbps,twcc_interval_ms,sample_ms"));
        // The 181 columns from before these six keep their places.
        assert_eq!(header.split(',').position(|name| name == "auto_local"), Some(180));
    }

    #[test]
    fn added_columns_line_up_by_name_and_default_to_zero() {
        let extras = RowExtras {
            xhome_preset: 3,
            rx_kbps: 11_001,
            tx_kbps: 202,
            twcc_interval_ms: 53,
            sample_ms: 1_004,
            ..RowExtras::default()
        };
        let header = header();
        let value = |row: &str, name: &str| -> String {
            let at = header.split(',').position(|n| n == name).unwrap();
            row.split(',').nth(at).unwrap().to_string()
        };
        let set = row(Duration::from_millis(61_987), &MetricsSnapshot::default(), &extras);
        let unset = row(Duration::ZERO, &MetricsSnapshot::default(), &RowExtras::default());
        assert_eq!(value(&set, "t_s"), "61");
        for (name, expected) in [
            ("xhome_preset", "3"),
            ("session_elapsed_ms", "61987"),
            ("rx_kbps", "11001"),
            ("tx_kbps", "202"),
            ("twcc_interval_ms", "53"),
            ("sample_ms", "1004"),
        ] {
            assert_eq!(value(&set, name), expected, "{name}");
            assert_eq!(value(&unset, name), "0", "{name}");
        }
    }

    /// A directory of its own per test, removed at the end.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("metrics-log-{}-{test}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).unwrap()
        }
        fn put(&self, name: &str, content: &str) {
            std::fs::write(self.0.join(name), content).unwrap();
        }
        /// Every file with its content, by name.
        fn files(&self) -> Vec<(String, String)> {
            let mut files: Vec<_> = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .map(|name| (name.clone(), self.read(&name)))
                .collect();
            files.sort();
            files
        }
        fn names(&self) -> Vec<String> {
            self.files().into_iter().map(|(name, _)| name).collect()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Real files under the Vita's rules (no rename onto an existing name),
    /// with failures on demand.
    #[derive(Default)]
    struct TestDisk {
        /// Bytes the file accepts before its writes fail.
        capacity: Option<usize>,
        fail_flush: bool,
        /// Renames that fail, counted from 0.
        fail_renames: Vec<usize>,
        renames: std::cell::Cell<usize>,
    }

    struct TestFile {
        file: Box<dyn Write>,
        left: Option<usize>,
        fail_flush: bool,
    }

    impl Write for TestFile {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let Some(left) = self.left else { return self.file.write(buf) };
            if left == 0 {
                return Err(io::Error::other("disk full"));
            }
            let n = self.file.write(&buf[..buf.len().min(left)])?;
            self.left = Some(left - n);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            if self.fail_flush {
                return Err(io::Error::other("flush failed"));
            }
            self.file.flush()
        }
    }

    impl Storage for TestDisk {
        fn create(&self, path: &Path) -> io::Result<Box<dyn Write>> {
            Ok(Box::new(TestFile {
                file: Disk.create(path)?,
                left: self.capacity,
                fail_flush: self.fail_flush,
            }))
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            let n = self.renames.replace(self.renames.get() + 1);
            if self.fail_renames.contains(&n) {
                return Err(io::Error::other(format!("rename {n} failed")));
            }
            if Disk.exists(to)? {
                return Err(io::ErrorKind::AlreadyExists.into());
            }
            Disk.rename(from, to)
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            Disk.remove(path)
        }
        fn exists(&self, path: &Path) -> io::Result<bool> {
            Disk.exists(path)
        }
    }

    fn session(rows: &[&str]) -> MetricsCsvLog {
        let log = MetricsCsvLog::new();
        log.rows.lock().unwrap().extend(rows.iter().map(|row| row.to_string()));
        log
    }

    /// Four slots holding s3 (newest) to s0 (oldest).
    fn full(test: &str) -> TestDir {
        let dir = TestDir::new(test);
        for (i, slot) in SLOTS.iter().enumerate() {
            dir.put(slot, &format!("s{}", 3 - i));
        }
        dir
    }

    #[test]
    fn saved_file_has_header_rows_and_footer() {
        let dir = TestDir::new("format");
        let mut log = MetricsCsvLog::new();
        let extras = RowExtras { xhome_preset: 2, ..RowExtras::default() };
        assert!(log.write_row(&MetricsSnapshot::default(), &extras));
        assert!(log.write_row(&MetricsSnapshot::default(), &extras));
        log.dropped_rows = 4;
        assert_eq!(log.flush_to(&TestDisk::default(), &dir.0).unwrap(), 2);
        assert_eq!(dir.names(), ["metrics.csv"]);
        let text = dir.read("metrics.csv");
        assert!(text.ends_with(", total_rows=2, dropped_rows=4\n"), "{text}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], header());
        for line in &lines[1..3] {
            let fields: Vec<&str> = line.split(',').collect();
            assert_eq!(fields.len(), COLUMNS);
            assert_eq!(fields[181], "2");
            let ms: u64 = fields[182].parse().unwrap();
            assert_eq!(fields[0], (ms / 1000).to_string());
        }
        assert!(lines[3].starts_with("// session_duration_s="));
    }

    #[test]
    fn six_sessions_leave_the_last_four_in_order() {
        let dir = TestDir::new("order");
        for n in 0..6 {
            session(&[&format!("session{n}")]).flush_to(&TestDisk::default(), &dir.0).unwrap();
        }
        let mut names = SLOTS.map(String::from);
        names.sort();
        assert_eq!(dir.names(), names);
        for (slot, n) in SLOTS.iter().zip([5, 4, 3, 2]) {
            assert_eq!(dir.read(slot).lines().nth(1), Some(format!("session{n}").as_str()), "{slot}");
        }
    }

    #[test]
    fn empty_session_changes_nothing() {
        let dir = full("empty");
        let before = dir.files();
        let disk = TestDisk::default();
        assert_eq!(session(&[]).flush_to(&disk, &dir.0).unwrap(), 0);
        assert_eq!(dir.files(), before);
        assert_eq!(disk.renames.get(), 0);
    }

    #[test]
    fn failed_write_keeps_every_session() {
        let dir = full("write");
        let before = dir.files();
        // More than BufWriter holds, so the failure comes from a row.
        let long = "1".repeat(20_000);
        let disk = TestDisk { capacity: Some(9_000), ..TestDisk::default() };
        let error = session(&[&long, &long]).flush_to(&disk, &dir.0).unwrap_err();
        assert_eq!(error.to_string(), "disk full");
        assert_eq!(dir.files(), before);
        assert_eq!(disk.renames.get(), 0);
    }

    #[test]
    fn failed_flush_keeps_every_session() {
        let dir = full("flush");
        let before = dir.files();
        // The buffered tail does not fit, then the file's own flush fails.
        for disk in [
            TestDisk { capacity: Some(10), ..TestDisk::default() },
            TestDisk { fail_flush: true, ..TestDisk::default() },
        ] {
            assert!(session(&["new"]).flush_to(&disk, &dir.0).is_err());
            assert_eq!(dir.files(), before);
            assert_eq!(disk.renames.get(), 0);
        }
    }

    #[test]
    fn failed_publication_rolls_back_at_every_step() {
        let dir = full("publish");
        let before = dir.files();
        // Retire the oldest, three moves down, then the new session.
        for n in 0..5 {
            let disk = TestDisk { fail_renames: vec![n], ..TestDisk::default() };
            let error = session(&["new"]).flush_to(&disk, &dir.0).unwrap_err();
            assert_eq!(error.to_string(), format!("rename {n} failed"));
            assert_eq!(dir.files(), before, "rename {n}");
        }
        session(&["new"]).flush_to(&TestDisk::default(), &dir.0).unwrap();
        assert_eq!(dir.read("metrics.1.csv"), "s3");
        assert_eq!(dir.read("metrics.3.csv"), "s1");
    }

    #[test]
    fn failed_rollback_loses_no_session_and_the_next_flush_recovers() {
        let dir = full("rollback");
        // Publishing fails, and so does the first step back.
        let disk = TestDisk { fail_renames: vec![4, 5], ..TestDisk::default() };
        let error = session(&["lost"]).flush_to(&disk, &dir.0).unwrap_err().to_string();
        assert!(error.contains("rename 4 failed") && error.contains("rename 5 failed"), "{error}");
        assert_eq!(dir.read("metrics.1.csv"), "s3");
        assert_eq!(dir.read("metrics.2.csv"), "s2");
        assert_eq!(dir.read("metrics.3.csv"), "s1");
        assert_eq!(dir.read(RETIRED), "s0");
        assert!(!dir.names().contains(&TEMP.to_string()));

        session(&["new"]).flush_to(&TestDisk::default(), &dir.0).unwrap();
        assert_eq!(dir.read("metrics.csv").lines().nth(1), Some("new"));
        assert_eq!(dir.read("metrics.1.csv"), "s3");
        assert_eq!(dir.read("metrics.3.csv"), "s1");
        assert_eq!(dir.names().len(), SLOTS.len());
    }

    #[test]
    fn leftovers_of_a_cut_rotation_are_resolved() {
        // Power was lost right after the oldest session was retired.
        let dir = TestDir::new("leftovers");
        for (name, content) in [("metrics.csv", "s3"), ("metrics.1.csv", "s2"), ("metrics.2.csv", "s1")] {
            dir.put(name, content);
        }
        dir.put(RETIRED, "s0");
        dir.put(TEMP, &"partial".repeat(10_000));
        // The restore is rename 0; failing the next one shows s0 back in its slot.
        let disk = TestDisk { fail_renames: vec![1], ..TestDisk::default() };
        assert!(session(&["new"]).flush_to(&disk, &dir.0).is_err());
        assert_eq!(dir.files(), full("leftovers-expected").files());

        session(&["new"]).flush_to(&TestDisk::default(), &dir.0).unwrap();
        assert!(!dir.read("metrics.csv").contains("partial"));
        assert_eq!(dir.read("metrics.1.csv"), "s3");
        assert_eq!(dir.names().len(), SLOTS.len());
    }

    #[test]
    fn column_names_are_unique() {
        let header = header();
        let mut names: Vec<&str> = header.split(',').collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), COLUMNS);
    }

    #[test]
    fn negative_values_keep_their_sign() {
        let snapshot = MetricsSnapshot {
            q_us: -1000,
            ..MetricsSnapshot::default()
        };
        let row = row(Duration::ZERO, &snapshot, &RowExtras::default());
        assert!(row.contains("-1000"), "row: {row}");
    }

    #[test]
    fn drained_row_carries_nonzero_q_us_for_delayed_stream() {
        let _lock = super::super::metrics::TEST_METRICS.lock().unwrap();
        // 7b gate test: a synthetic delayed stream must surface a non-zero
        // q_us through the production publish path (METRICS stores) and the
        // drain into a real CSV row. At runtime media.rs status() performs
        // the q_us store and rtp.rs the q_us_max fetch_max at push time.
        use crate::pipeline::clock::queue_delay::{PacketInput, QueueDelayEstimator};
        use crate::streaming::video::metrics::METRICS;
        use std::sync::atomic::Ordering;

        reset_session_metrics();

        let mut estimator = QueueDelayEstimator::new();
        // Flat phase: inter-arrival == inter-send ⇒ q ≈ 0.
        for i in 0..50 {
            let send_us = i as u64 * 20_000;
            estimator
                .push(PacketInput { send_us, arrival_us: send_us })
                .unwrap();
        }
        // Step: 100 ms standing delay ⇒ q rises to ~100_000 µs.
        for i in 0..50 {
            let send_us = 50 as u64 * 20_000 + i as u64 * 20_000;
            estimator
                .push(PacketInput {
                    send_us,
                    arrival_us: send_us + 100_000,
                })
                .unwrap();
        }
        let q = estimator.q_us();
        assert!(
            q > 80_000,
            "synthetic 100 ms delay should yield q > 80 ms, got {q}"
        );

        // Mirror the production stores (media.rs drain site / rtp.rs push site).
        METRICS.q_us.store(q, Ordering::Relaxed);
        METRICS.q_us_max.fetch_max(q.max(0) as u64, Ordering::Relaxed);

        let snapshot = drain_metrics();
        assert_eq!(snapshot.q_us, q, "drained q_us must carry the estimate");
        assert!(
            snapshot.q_us_max >= q as u64,
            "drained q_us_max must carry the peak"
        );

        let row = row(Duration::ZERO, &snapshot, &RowExtras::default());
        let header = header();
        let header: Vec<&str> = header.split(',').collect();
        let fields: Vec<&str> = row.split(',').collect();
        let idx = header
            .iter()
            .position(|h| *h == "q_us")
            .expect("q_us column in header");
        assert_ne!(
            fields[idx], "0",
            "CSV q_us must be non-zero for a delayed stream, row: {row}"
        );
        reset_session_metrics();
    }
}