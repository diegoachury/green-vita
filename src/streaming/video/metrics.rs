use std::sync::{Arc, LazyLock, Mutex};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

/// Declares every video metric ONCE and generates from that list: the
/// atomic `VideoMetrics` and its `METRICS` static, the plain
/// `MetricsSnapshot`, `drain_metrics()` and `reset_session_metrics()`.
/// Adding a metric = one line here + its CSV column in metrics_log.rs.
///
/// Kinds:
/// - `counter`: per-second value; drained with swap(init), reset at session start.
/// - `gauge`: last value; drained with load, reset at session start.
/// - `keep`: session/provenance constant; drained with load, never reset.
macro_rules! video_metrics {
    ($(
        $(#[$doc:meta])*
        $kind:ident $name:ident: $atomic:ident => $snap:ty = $init:expr;
    )*) => {
        pub(crate) struct VideoMetrics {
            $($(#[$doc])* pub(crate) $name: $atomic,)*
        }

        pub(crate) static METRICS: VideoMetrics = VideoMetrics {
            $($name: $atomic::new($init),)*
        };

        /// Snapshot of the per-second metrics drained from METRICS at
        /// status() time (one CSV row).
        #[derive(Debug, Clone, Default)]
        pub(crate) struct MetricsSnapshot {
            $($(#[$doc])* pub(crate) $name: $snap,)*
        }

        /// Drain the per-second metrics into a snapshot: counters are
        /// zeroed so the next status() call starts clean.
        pub(crate) fn drain_metrics() -> MetricsSnapshot {
            MetricsSnapshot {
                $($name: video_metrics!(@drain $kind $name $init),)*
            }
        }

        /// Reset counters and gauges at session start so values do not leak
        /// across sessions (`keep` metrics survive).
        pub(crate) fn reset_session_metrics() {
            $(video_metrics!(@reset $kind $name $init);)*
        }
    };
    (@drain counter $name:ident $init:expr) => { METRICS.$name.swap($init, Ordering::Relaxed) };
    (@drain gauge $name:ident $init:expr) => { METRICS.$name.load(Ordering::Relaxed) };
    (@drain keep $name:ident $init:expr) => { METRICS.$name.load(Ordering::Relaxed) };
    (@reset counter $name:ident $init:expr) => { METRICS.$name.store($init, Ordering::Relaxed) };
    (@reset gauge $name:ident $init:expr) => { METRICS.$name.store($init, Ordering::Relaxed) };
    (@reset keep $name:ident $init:expr) => { () };
}

video_metrics! {
    counter rtp_assembly_sum_us: AtomicU64 => u64 = 0;
    counter rtp_assembly_count: AtomicU64 => u64 = 0;
    counter rtp_assembly_max_us: AtomicU64 => u64 = 0;
    counter decode_us: AtomicU64 => u64 = 0;
    counter pipeline_age_us: AtomicU64 => u64 = 0;
    counter decoded: AtomicU64 => u64 = 0;
    counter skipped: AtomicU64 => u64 = 0;
    counter presented: AtomicU64 => u64 = 0;
    gauge last_present_us: AtomicU64 => u64 = 0;
    counter present_gap_max_us: AtomicU64 => u64 = 0;
    counter present_gap_100ms: AtomicU64 => u64 = 0;
    counter present_gap_250ms: AtomicU64 => u64 = 0;
    counter replaced: AtomicU64 => u64 = 0;
    counter queue_full: AtomicU64 => u64 = 0;
    counter resyncs: AtomicU64 => u64 = 0;
    counter rtcp_sr_count: AtomicU64 => u64 = 0;
    counter rtcp_sr_raw: AtomicU64 => u64 = 0;
    counter rtcp_nack_sent: AtomicU64 => u64 = 0;
    counter rtx_packets_received: AtomicU64 => u64 = 0;
    counter rtx_crate_seen: AtomicU64 => u64 = 0;
    /// Absolute latency metrics (Task D)
    /// SR anchor timestamps and per-second derived metrics
    /// Local monotonic time when SR arrived (us since boot)
    keep sr_anchor_local_us: AtomicU64 => u64 = 0;
    /// Client wall clock at SR arrival (us since UNIX epoch)
    keep sr_anchor_local_wall_us: AtomicU64 => u64 = 0;
    /// Per-second absolute latency metrics (microseconds, signed i64)
    /// True end-to-end capture-to-arrival latency (microseconds, signed i64)
    /// Measures console capture queue + transport + assembly; NOT blind to pre-RTP-stamp queue
    counter capture_to_arrival_us: AtomicI64 => i64 = 0;
    counter capture_to_arrival_max_us: AtomicI64 => i64 = 0;
    counter resets: AtomicU64 => u64 = 0;
    counter hw_buffered: AtomicU64 => u64 = 0;
    counter pipeline_age_max_us: AtomicU64 => u64 = 0;
    counter stream_lag_us: AtomicU64 => u64 = 0;
    counter stream_lag_max_us: AtomicU64 => u64 = 0;
    counter stream_slip_us: AtomicI64 => i64 = 0;
    counter stream_slip_max_us: AtomicU64 => u64 = 0;
    counter stream_slip_slope_mpm: AtomicI64 => i64 = 0;
    counter audio_queue_ms: AtomicU64 => u64 = 0;
    counter q_us: AtomicI64 => i64 = 0;
    counter q_us_max: AtomicU64 => u64 = 0;
    counter q_slope_mpm: AtomicI64 => i64 = 0;
    counter rtp_gaps: AtomicU64 => u64 = 0;
    counter rtp_invalid: AtomicU64 => u64 = 0;
    counter twcc_sent: AtomicU64 => u64 = 0;
    counter rtp_ext_any: AtomicU64 => u64 = 0;
    counter video_bandwidth_kbps: AtomicU64 => u64 = 0;
    counter display_pickup_us: AtomicU64 => u64 = 0;
    counter display_pickup_max_us: AtomicU64 => u64 = 0;
    counter twcc_delay_med_us: AtomicU64 => u64 = 0;
    counter twcc_delay_max_us: AtomicU64 => u64 = 0;
    counter sh_hold_saved: AtomicU64 => u64 = 0;
    counter au_submitted: AtomicU64 => u64 = 0;
    counter au_no_startcode: AtomicU64 => u64 = 0;
    counter au_idr_submitted: AtomicU64 => u64 = 0;
    counter late_after_resolve: AtomicU64 => u64 = 0;
    /// §11.4 amendment re-gate: Damaged outcome clause splits (a case may
    /// increment several; mirrors the bucket-1 histogram in 8B-GATE-REPORT §3).
    counter dam_markerless: AtomicU64 => u64 = 0;
    counter dam_first_slice: AtomicU64 => u64 = 0;
    counter dam_holes: AtomicU64 => u64 = 0;
    /// 2c diagnostics:
    /// packets whose negotiated TWCC ext id parsed
    counter rtp_ext_twcc: AtomicU64 => u64 = 0;
    /// any RTCP PT=205 that left the socket
    counter rtcp_rtpfb_any: AtomicU64 => u64 = 0;
    /// Grace hold metrics for damaged-AU grace hold feature:
    counter grace_held: AtomicU64 => u64 = 0;
    /// held AU resolved complete
    counter grace_filled: AtomicU64 => u64 = 0;
    /// held AU resolved damaged
    counter grace_expired: AtomicU64 => u64 = 0;
    /// Cap-advisor provenance (set at stream start, NOT reset mid-session).
    keep probe_rtt_ms_x10: AtomicU64 => u64 = 0;
    keep probe_dl_mbps_x10: AtomicU64 => u64 = 0;
    keep probe_suggest_kbps: AtomicU64 => u64 = 0;
    /// Micro-jb (Step 5): boost/depth are last-value stores, absorbed counts.
    keep jb_boost: AtomicU64 => u64 = 0;
    keep jb_depth: AtomicU64 => u64 = 0;
    counter jb_absorbed: AtomicU64 => u64 = 0;
    /// PLI→IDR latency metrics (Task D): last-value and max-over-session.
    gauge pli_idr_ms_last: AtomicU64 => u64 = 0;
    gauge pli_idr_ms_max: AtomicU64 => u64 = 0;
    /// Perf-plan stage 0 probes (2026-11-24).
    counter ui_loop_us: AtomicU64 => u64 = 0;
    counter ui_work_us: AtomicU64 => u64 = 0;
    counter rx_drain_max: AtomicU64 => u64 = 0;
    counter rtc_cpu_us: AtomicU64 => u64 = 0;
    counter idr_bytes: AtomicU64 => u64 = 0;
    counter kf_req: AtomicU64 => u64 = 0;
    /// Session constants (perf plan 2026-11-24); see MetricsSnapshot.
    keep clk_arm_mhz: AtomicU64 => u64 = 0;
    keep clk_bus_mhz: AtomicU64 => u64 = 0;
    keep rcvbuf_def_bytes: AtomicU64 => u64 = 0;
    /// Pause probes (perf plan 2026-11-25); see MetricsSnapshot.
    counter rx_gap_max_us: AtomicU64 => u64 = 0;
    /// Perf-plan stage 3; see MetricsSnapshot.
    counter au_scratch: AtomicU64 => u64 = 0;
    /// 0.5.9: gamepad input packets actually sent per second.
    counter input_sent: AtomicU64 => u64 = 0;
    counter input_wait_max_us: AtomicU64 => u64 = 0;
    counter input_changes: AtomicU64 => u64 = 0;
    counter input_merged: AtomicU64 => u64 = 0;
    counter input_wait_over_16ms: AtomicU64 => u64 = 0;
    counter input_service_gap_max_us: AtomicU64 => u64 = 0;
    counter rx_batch_max_us: AtomicU64 => u64 = 0;
    counter rx_batch_max_packets: AtomicU64 => u64 = 0;
    counter rx_batch_yields: AtomicU64 => u64 = 0;
    /// Longest `transport.flush().await`, in every pump.
    counter send_flush_max_us: AtomicU64 => u64 = 0;
    /// Longest full media pass. Input-only returns are not passes.
    counter media_pass_max_us: AtomicU64 => u64 = 0;
    /// Socket arrival of the packet that completed a frame -> decode queue.
    counter au_wait_max_us: AtomicU64 => u64 = 0;
    counter au_wait_n: AtomicU64 => u64 = 0;
    counter au_wait_over_16ms: AtomicU64 => u64 = 0;
    /// Safe recovery: frames not decoded because their IDR was lost.
    counter au_orphaned: AtomicU64 => u64 = 0;
    /// PLI handed to the WebRTC engine, refused by it, and sent by the socket.
    counter pli_queued: AtomicU64 => u64 = 0;
    counter pli_failed: AtomicU64 => u64 = 0;
    counter pli_sent: AtomicU64 => u64 = 0;
    /// Of `pli_queued` + `pli_failed`, asked for by the safe-recovery retry.
    counter pli_retry: AtomicU64 => u64 = 0;
    /// Button states sent although a newer sample had replaced them / given up.
    counter input_edges_kept: AtomicU64 => u64 = 0;
    counter input_edges_lost: AtomicU64 => u64 = 0;
    /// 0.5.12: latency probe result (press -> reaction AU complete, ms) that
    /// landed in this second; 0 = none.
    counter probe_ms: AtomicU64 => u64 = 0;
    /// 0.5.16 decoder drain; see MetricsSnapshot.
    gauge dec_lag: AtomicI64 => i64 = -1;
    counter dec_drains: AtomicU64 => u64 = 0;
    /// 0.5.17 decode-loop timing, per-second maxima in us: the decode call,
    /// the wait for the output target lock, one whole loop iteration (AU
    /// received -> ready for the next, including the pause).
    counter dec_call_max_us: AtomicU64 => u64 = 0;
    counter dec_lock_max_us: AtomicU64 => u64 = 0;
    counter dec_loop_max_us: AtomicU64 => u64 = 0;
    /// 0.5.22: RTX packets that answered one of our NACKs (rtx_timing.rs).
    counter rtx_lat_n: AtomicU64 => u64 = 0;
    /// ... of which arrived later than the repair budget after the NACK.
    counter rtx_lat_late: AtomicU64 => u64 = 0;
    /// Slowest NACK-to-RTX delay this second.
    counter rtx_lat_max_us: AtomicU64 => u64 = 0;
    /// 0.5.23: queued AUs skipped undecoded because an IDR arrived behind them.
    counter au_superseded: AtomicU64 => u64 = 0;
    /// 0.5.23: decode-queue overflows turned into freeze-until-IDR.
    counter overflow_freezes: AtomicU64 => u64 = 0;
    /// 0.5.23: keyframe requests sent during a freeze that the storm cooldown would have held back.
    counter kf_urgent: AtomicU64 => u64 = 0;
    /// 0.5.39: AUs whose holes were NACKed before their marker.
    counter early_nacks: AtomicU64 => u64 = 0;
    /// 0.5.30: adaptive repair window's current park budget (gauge).
    gauge repair_budget_us: AtomicU64 => u64 = 0;
    /// 0.5.45: received -> on screen of the shown picture (last value in the second).
    counter shown_age_us: AtomicU64 => u64 = 0;
    /// 0.5.45: max of `shown_age_us` in the second.
    counter shown_age_max_us: AtomicU64 => u64 = 0;
    /// 0.5.47: max time the decoder spent copying the stats HUD into a frame
    /// (after the flip, so not on the frame's path to the screen).
    counter hud_blit_max_us: AtomicU64 => u64 = 0;
    /// 0.5.47: max time the HUD worker thread spent laying out + rasterizing.
    counter hud_build_max_us: AtomicU64 => u64 = 0;
}

/// Count completed gaps at the same two publication sites as presented.
/// The last timestamp survives CSV drains and is cleared at session startup.
pub(crate) fn presented(at: std::time::Instant) {
    presented_us(present_clock_us(at));
    crate::pipeline::recovery::presented();
}

fn present_clock_us(at: std::time::Instant) -> u64 {
    static EPOCH: LazyLock<std::time::Instant> = LazyLock::new(std::time::Instant::now);
    at.saturating_duration_since(*EPOCH).as_micros() as u64 + 1
}

/// Time since the last picture: a gap that has not ended yet is in no other
/// column. 0 before the first picture.
pub(crate) fn present_open_gap_us(now: std::time::Instant) -> u64 {
    open_gap_us(present_clock_us(now))
}

fn open_gap_us(now: u64) -> u64 {
    match METRICS.last_present_us.load(Ordering::Relaxed) {
        0 => 0,
        last => now.saturating_sub(last),
    }
}

fn presented_us(us: u64) {
    let last = METRICS.last_present_us.fetch_max(us, Ordering::Relaxed);
    METRICS.presented.fetch_add(1, Ordering::Relaxed);
    if last != 0 {
        let gap = us.saturating_sub(last);
        METRICS.present_gap_max_us.fetch_max(gap, Ordering::Relaxed);
        if gap >= 100_000 {
            METRICS.present_gap_100ms.fetch_add(1, Ordering::Relaxed);
        }
        if gap >= 250_000 {
            METRICS.present_gap_250ms.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) static METRICS_CSV_LOG: LazyLock<Mutex<Option<crate::streaming::video::metrics_log::MetricsCsvLog>>> =
    LazyLock::new(|| Mutex::new(None));

static VALIDATION_CSV: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn enable_validation_csv(enabled: bool) {
    VALIDATION_CSV.store(enabled, Ordering::Relaxed);
}

pub(crate) fn log_enabled() -> bool {
    crate::identity::DIAGNOSTICS || VALIDATION_CSV.load(Ordering::Relaxed)
}

/// Initialize the RAM-buffered CSV log for a new streaming session.
/// Sets the global static to a freshly opened log (header-on-open semantics).
/// Called once from RtcSession::new so the first CSV rows cannot report
/// the previous session's values.
/// Returns the log's time zero, for the recovery trace to share.
pub(crate) fn init_csv_log() -> std::time::Instant {
    if !log_enabled() { return std::time::Instant::now(); }
    // Flush any previous session's log that never got flushed, then replace with a fresh log.
    if let Some(old) = METRICS_CSV_LOG.lock().unwrap().take() {
        old.flush();
    }
    let log = crate::streaming::video::metrics_log::MetricsCsvLog::new();
    let epoch = log.started_at;
    *METRICS_CSV_LOG.lock().unwrap() = Some(log);
    // 0.5.16: the decoder drain log shares the CSV's session lifetime.
    crate::streaming::video::drain::begin_session();
    epoch
}

pub fn video_performance_summary() -> String {
    // Use load() instead of swap(0) to read current metrics without draining.
    // The actual draining is handled by drain_metrics() in the status() method.
    let rtp_sum = METRICS.rtp_assembly_sum_us.load(Ordering::Relaxed);
    let rtp_count = METRICS.rtp_assembly_count.load(Ordering::Relaxed);
    let rtp_average = rtp_sum.checked_div(rtp_count).unwrap_or(0);
    let rtp_max = METRICS.rtp_assembly_max_us.load(Ordering::Relaxed);
    // Two lines: the HUD label clips long single-line output on the Vita panel.
    let line1 = format!(
        "d/p:{}/{} d/a:{}/{} skip:{} repl:{} q:{} hwb:{} ageMax:{} lag:{} lagMax:{} bw:{} aq:{} slip:{} slipS:{} qS:{} cta:{} ctaMax:{}",
        METRICS.decoded.load(Ordering::Relaxed),
        METRICS.presented.load(Ordering::Relaxed),
        METRICS.decode_us.load(Ordering::Relaxed) / 1000,
        METRICS.pipeline_age_us.load(Ordering::Relaxed) / 1000,
        METRICS.skipped.load(Ordering::Relaxed),
        METRICS.replaced.load(Ordering::Relaxed),
        METRICS.q_us.load(Ordering::Relaxed),
        METRICS.hw_buffered.load(Ordering::Relaxed),
        METRICS.pipeline_age_max_us.load(Ordering::Relaxed),
        METRICS.stream_lag_us.load(Ordering::Relaxed) / 1000,
        METRICS.stream_lag_max_us.load(Ordering::Relaxed) / 1000,
        METRICS.video_bandwidth_kbps.load(Ordering::Relaxed),
        METRICS.audio_queue_ms.load(Ordering::Relaxed),
        METRICS.stream_slip_us.load(Ordering::Relaxed),
        METRICS.stream_slip_slope_mpm.load(Ordering::Relaxed),
        METRICS.q_slope_mpm.load(Ordering::Relaxed),
        METRICS.capture_to_arrival_us.load(Ordering::Relaxed) / 1000,
        METRICS.capture_to_arrival_max_us.load(Ordering::Relaxed) / 1000,
    );
    let line2 = format!(
        "r:{rtp_average}/{rtp_max} rs:{} rst:{} gaps:{} iv:{} tw:{}/{} pick:{} pickMax:{} rxd:{} rcpu:{} ui:{} uw:{} kf:{} idr:{} scr:{} dl:{}",
        METRICS.resyncs.load(Ordering::Relaxed),
        METRICS.resets.load(Ordering::Relaxed),
        METRICS.rtp_gaps.load(Ordering::Relaxed),
        METRICS.rtp_invalid.load(Ordering::Relaxed),
        METRICS.twcc_sent.load(Ordering::Relaxed),
        METRICS.rtp_ext_any.load(Ordering::Relaxed),
        METRICS.display_pickup_us.load(Ordering::Relaxed),
        METRICS.display_pickup_max_us.load(Ordering::Relaxed),
        METRICS.rx_drain_max.load(Ordering::Relaxed),
        METRICS.rtc_cpu_us.load(Ordering::Relaxed) / 1000,
        METRICS.ui_loop_us.load(Ordering::Relaxed) / 1000,
        METRICS.ui_work_us.load(Ordering::Relaxed) / 1000,
        METRICS.kf_req.load(Ordering::Relaxed),
        METRICS.idr_bytes.load(Ordering::Relaxed) / 1024,
        METRICS.au_scratch.load(Ordering::Relaxed),
        METRICS.dec_lag.load(Ordering::Relaxed),
    );
    format!("{line1}\n{line2}")
}

    /// Flush the RAM-buffered metrics CSV log to disk once at session end.
    /// Called from RtcWorker::drop after session teardown; no filesystem I/O during session.
    /// Sets the global log to None after flush so a new session starts clean.
    pub(crate) fn flush_csv_log() {
        if !log_enabled() { return; }
        if crate::pipeline::recovery::lab51::enabled() {
            // A freeze that never ended has no later row, so the trace closes
            // with it. Before the other files: writing them would look like one.
            crate::pipeline::recovery::observe_gap(present_open_gap_us(std::time::Instant::now()));
            crate::pipeline::recovery::flush();
        }
        let mut log = METRICS_CSV_LOG.lock().unwrap();
        if let Some(log) = log.as_ref() {
            log.flush();
        }
        *log = None;
        crate::streaming::video::drain::flush();
        crate::pipeline::recovery::flush();
    }

#[cfg(test)]
pub(super) static TEST_METRICS: Mutex<()> = Mutex::new(());

#[cfg(test)]
#[test]
fn presentation_across_intervals_and_sessions() {
    let _lock = TEST_METRICS.lock().unwrap();
    reset_session_metrics();
    presented_us(5_000_000);
    assert_eq!(drain_metrics().present_gap_max_us, 0);
    presented_us(5_099_999);
    assert_eq!(drain_metrics().present_gap_100ms, 0);
    presented_us(5_199_999);
    presented_us(5_216_000);
    let row = drain_metrics();
    assert_eq!(row.presented, 2);
    assert_eq!(row.present_gap_max_us, 100_000);
    assert_eq!(row.present_gap_100ms, 1);
    assert_eq!(drain_metrics().present_gap_max_us, 0);
    presented_us(5_466_000);
    presented_us(5_715_999);
    let row = drain_metrics();
    assert_eq!((row.present_gap_100ms, row.present_gap_250ms), (2, 1));
    // A freeze that lasts for several rows is visible before it ends.
    assert_eq!(open_gap_us(7_715_999), 2_000_000);
    assert_eq!(drain_metrics().present_gap_250ms, 0);
    reset_session_metrics();
    assert_eq!(open_gap_us(9_000_000), 0);
    presented_us(50_000_000);
    assert_eq!(drain_metrics().present_gap_max_us, 0);
    reset_session_metrics();
}
