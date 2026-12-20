use crate::streaming::video::{STREAM_HEIGHT, STREAM_WIDTH, VideoDecodeWorker, metrics::METRICS};
use crate::api::streaming::rtc::media::LOCAL_RTCP_SENDER_SSRC;
use crate::api::streaming::rtc::reception_stats::ReceptionStats;
use crate::api::streaming::rtc::twcc::recorder::Recorder;
use crate::pipeline::clock::queue_delay::QueueDelayEstimator;
use crate::pipeline::clock::send_time::SendTimeUnwrapper;
use crate::pipeline::media::assembler::{AccessUnitAssembler, AssemblyOutcome};
use crate::pipeline::recovery::repair::Origin;
use std::sync::LazyLock;
use bytes::Bytes;
use h264_reader::annexb::AnnexBReader;
use h264_reader::nal::sps::SeqParameterSet;
use h264_reader::nal::{Nal, RefNal, UnitType};
use h264_reader::push::NalInterest;
use rtc::rtp::Packet;
use rtc::rtp::codec::opus::OpusPacket;
use rtc_media::io::sample_builder::SampleBuilder;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Instant;

const MAX_PENDING_AUDIO_PACKETS: usize = 32;
const VIDEO_RTP_CLOCK_RATE: u32 = 90_000;
const AUDIO_MAX_LATE_PACKETS: u16 = 32;
const LOW_FPS_DAMAGE_LIMIT: u8 = 8;
const HIGH_FPS_DAMAGE_LIMIT: u8 = 3;

/// 2c (2026-10-30): manual TWCC feedback master switch (A2 method — one
/// lever, flag-gated). Gates BOTH the per-packet record in receive() and
/// the 60 ms send in media::send_twcc; false = 8385cbc behaviour (silent
/// send, offer untouched — the console keeps annotating either way).
/// Shelved 2026-10-31 after the A/B (943227e regressed hard: 17 resyncs /
/// bw med 1195 vs 8385cbc's 1 / 5094; encoding proven valid 2544980 — the
/// console's delay control clamps this 2.4 GHz link). Revisit only with
/// Chrome's cadence numbers (pcap: ~60 ms — matched 2026-11-01) and a reason.
/// 2026-11-01: interval 100→60 ms to match Chrome's measured 14.4 TWCC/s cadence (chrome-dumps/README); bad-link A/B (metrics-b4f27d5-twcc60-*): 3.2× less frame damage, but regressions on good links — default off.
/// Runtime-switchable (settings twcc_feedback → set_manual_twcc): read
/// per packet with Relaxed, applies live mid-stream without reconnecting.
pub(crate) static MANUAL_TWCC: AtomicBool = AtomicBool::new(false);

/// Store the manual-TWCC master switch; set from `Settings::twcc_feedback`
/// (Auto = cloud on, home off) at stream start.
pub(crate) fn set_manual_twcc(enabled: bool) {
    MANUAL_TWCC.store(enabled, Ordering::Relaxed);
}

#[derive(Default)]
pub(crate) struct VideoSampleStats {
    pub dropped: u32,
    pub source_frame_duration_us: Option<u64>,
    pub encoded_resolution: Option<(u32, u32)>,
    pub color: Option<u8>,
    pub nack_requests: Vec<(u16, u16)>,
}

#[path = "audio_rtp.rs"]
mod audio_rtp;
pub(super) use audio_rtp::AudioRtp;

pub(crate) struct VideoRtp {
    pub(super) recording: crate::pipeline::recording::VideoTap,
    // 8b (§6.3): `depacketizer: H264Packet` + `pending: Option<PendingVideoFrame>`
    // deleted — the legacy collector is out of production (test-only oracle).
    next_sequence: Option<u16>,
    last_frame_timestamp: Option<u32>,
    source_frame_duration_us: Option<u64>,
    damage_score: u8,
    stream_too_large: bool,
    waiting_for_keyframe: bool,
    pli_idr_pending_at: Option<std::time::Instant>,
    /// 0.5.24: when the last IDR was submitted (overflow-freeze gate + log).
    last_idr_at: Option<Instant>,
    /// Bounded staleness (2026-12-13): set when an AU is lost unrepaired and
    /// the reference chain is tainted; cleared by the next complete IDR.
    stale_since: Option<Instant>,
    /// Last keyframe ask of the current staleness episode (re-ask pacing).
    stale_last_ask: Option<Instant>,
    stream_clock_anchor: Option<(Instant, u32)>,
    /// Drift instrumentation: (arrival, RTP timestamp) of the newest video
    /// packet seen; used by stream_slip() for the accumulation trend.
    latest_rtp: Option<(Instant, u32)>,
    /// newest_received_ts: RTP timestamp of the newest video packet received;
    /// used by the per-second SR-anchored latency metric computation in media.rs.
    pub(crate) newest_received_ts: Option<u32>,
    /// Drift instrumentation: per-window max of each video-timing (extmap id 7)
    /// stage delta (ms: encode-start, encode-finish, packetization, pacer-exit,
    /// network, network2) plus the sample count.
    vt_max: [u64; 6],
    vt_exit_count: u64,
    total_bytes: u64,
    /// Queue-delay estimator Q from §4.3 (signed µs, never clamped).
    pub(crate) q_estimator: QueueDelayEstimator,
    pub(super) socket_stamp: Option<u64>,
    pub(super) timing: crate::pipeline::xhome::Timing,
    last_stamp_us: u64,
    /// 2b: abs-send-time unwrapping + anchor for a jump-free source switch
    /// (rate from ast, offset from the RTP-ts gradient at first ast sample).
    ast_unwrapper: SendTimeUnwrapper,
    ast_active: bool,
    ast_anchor_us: u64,
    grad_anchor_us: u64,
    /// 2c: manual TWCC recorder (vendored from rtc-interceptor 0.20.0-rc.2,
    /// MIT/Apache-2.0) — fed per annotated packet in receive() behind
    /// MANUAL_TWCC, drained by take_twcc_feedback() on send_twcc's gate.
    pub(crate) twcc_recorder: Recorder,
    /// RR-first probe (31/10): RFC A.3 receiver stats feeding RTCP Receiver
    /// Reports — fed every video packet; console ssrc bound on first packet.
    rr: ReceptionStats,
    /// S5b/A4: NACK side-channel ranges drained from the assembler each
    /// push and flushed by media::send_nack (capped; give-up falls back to
    /// the existing damage/PLI path).
    pending_nacks: Vec<(u16, u16)>,
    /// 0.5.22: NACK send stamps -> NACK-to-repair delay histogram.
    nack_clock: crate::streaming::video::rtx_timing::NackClock,
    /// 8a shadow (§3): the new AccessUnitAssembler fed every packet in
    /// parallel with the legacy path. Never authoritative.
    shadow: AccessUnitAssembler,
    /// Opt-in (xHome Lab): an incident ends when the decode queue takes an
    /// IDR, not when one arrives.
    safe_recovery: bool,
    clock: crate::pipeline::media_clock::MediaClock,
    pub(super) repairs: crate::pipeline::recovery::repair::Episodes,
    /// RTP timestamp of the last IDR the decode queue took.
    admitted_idr: Option<u32>,
    /// IDRs the decode queue took, in this session.
    pub(super) admissions: u32,
    /// A lost unit opened a repair and asked for its IDR. The session takes it
    /// once per pump.
    pub(super) damage_opened: bool,
    /// Packet being processed: its RTP timestamp and socket arrival (RX_CLOCK).
    completing: Option<(u32, u64)>,
    /// greenvita-51 (Lab, off by default): passive diagnosis, and the request of
    /// a damage episode while the opt-in experiment holds it back.
    watch: video_damage::Watch,
    damage_ask: video_damage::DamageAsk,
    /// The decode queue has taken an IDR in this session.
    playing: bool,
}

/// 8b (STAGE8-REDO-SPEC §6.1): a completed AU handed to `finish_au`.
struct ResolvedAu {
    data: Vec<u8>,
    first_sequence: u16,
    marker_sequence: u16,
    timestamp: u32,
    first_packet_at: Instant,
}

impl VideoRtp {

    pub(crate) fn new() -> Self {
        Self {
            // 8b (§6.3): legacy `depacketizer`/`pending` fields deleted.
            recording: Default::default(),
            next_sequence: None,
            last_frame_timestamp: None,
            source_frame_duration_us: None,
            damage_score: 0,
            stream_too_large: false,
            waiting_for_keyframe: false,
            pli_idr_pending_at: None,
            stale_since: None,
            last_idr_at: None,
            stale_last_ask: None,
            stream_clock_anchor: None,
            newest_received_ts: None,
            latest_rtp: None,
            vt_max: [0; 6],
            vt_exit_count: 0,
            total_bytes: 0,
            q_estimator: QueueDelayEstimator::new(),
            socket_stamp: None,
            timing: Default::default(),
            last_stamp_us: 0,
            ast_unwrapper: SendTimeUnwrapper::new(),
            ast_active: false,
            ast_anchor_us: 0,
            grad_anchor_us: 0,
            twcc_recorder: Recorder::new(LOCAL_RTCP_SENDER_SSRC),
            rr: ReceptionStats::new(),
            pending_nacks: Vec::new(),
            nack_clock: Default::default(),
            shadow: AccessUnitAssembler::new(),
            safe_recovery: false,
            clock: Default::default(),
            repairs: crate::pipeline::recovery::repair::Episodes::new(),
            admitted_idr: None,
            admissions: 0,
            damage_opened: false,
            completing: None,
            watch: video_damage::Watch::new(),
            damage_ask: Default::default(),
            playing: false,
        }
    }

    /// Lab experiments of this session. Call before the first packet.
    pub(super) fn configure(&mut self, safe_recovery: bool, arrival_deadlines: bool) {
        self.safe_recovery = safe_recovery;
        self.clock = crate::pipeline::media_clock::MediaClock::new(arrival_deadlines);
    }

    /// The picture is frozen or predicts from a lost reference, and the decode
    /// queue has not taken the IDR that repairs it.
    pub(super) fn recovery_open(&self) -> bool {
        self.waiting_for_keyframe || self.stale_since.is_some()
    }

    /// Times an episode (metrics only).
    pub(super) fn open_repair(&mut self, origin: crate::pipeline::recovery::repair::Origin) {
        use crate::pipeline::recovery::{note, Kind};
        if self.repairs.open(origin, Instant::now()) {
            note(Kind::RepairOpen, 0, origin as u32);
        }
    }

    /// Once per pump, after every other source of requests and before the gate.
    pub(super) fn poll_damage_ask(&mut self, keyframe_requested: &mut bool, now: Instant) {
        let merge = *keyframe_requested || !lab51::defer_pli();
        if self.damage_ask.poll(merge, now) {
            *keyframe_requested = true;
        }
    }

    pub(super) fn waiting_for_keyframe(&self) -> bool {
        self.waiting_for_keyframe
    }

    pub(super) fn wait_for_keyframe(&mut self) {
        self.open_repair(Origin::Decoder);
        self.waiting_for_keyframe = true;
    }

    /// The decode thread could not use an IDR it had taken (safe recovery
    /// only). True when it is still the IDR the stream depends on.
    pub(super) fn idr_lost(&mut self, worker: &VideoDecodeWorker, timestamp: u32) -> bool {
        if !self.safe_recovery || self.admitted_idr != Some(timestamp) {
            return false;
        }
        self.admitted_idr = None;
        // What is queued behind it has no reference.
        worker.begin_resync();
        self.wait_for_keyframe();
        self.pli_idr_pending_at.get_or_insert_with(Instant::now);
        crate::pipeline::recovery::note(crate::pipeline::recovery::Kind::IdLost, timestamp, 0);
        crate::api::streaming::rtc::session::KEYFRAME_URGENT.store(true, Ordering::Relaxed);
        true
    }

    pub(crate) fn receive(
        &mut self,
        worker: &VideoDecodeWorker,
        packet: Packet,
        keyframe_requested: &mut bool,
    ) -> VideoSampleStats {
        let mut stats = VideoSampleStats::default();
        let mut frame_was_damaged = false;
        // Correlate before receive_rtx replaces the outer sequence with OSN.
        // Only video negotiates the TWCC extension on this peer.
        let arrival = self.socket_stamp.take();
        let now_us = RX_CLOCK.elapsed().as_micros() as u64;
        self.timing.record(arrival, now_us);
        self.watch.advance(arrival.unwrap_or(now_us));
        // Looked up once per packet: it takes a lock.
        let is_rtx = crate::api::streaming::rtc::media::is_negotiated_rtx_pt(packet.header.payload_type);
        if !is_rtx {
            self.watch.packet(packet.header.ssrc, packet.header.sequence_number);
        }
        let id = NEG_TWCC_EXT_ID.load(Ordering::Relaxed);
        if id != 0
            && let Some(ext) = packet.header.extensions.iter().find(|ext| ext.id == id)
        {
            METRICS.rtp_ext_twcc.fetch_add(1, Ordering::Relaxed);
            if MANUAL_TWCC.load(Ordering::Relaxed)
                && let Some(seq) = parse_transport_wide_seq(&ext.payload[..])
            {
                self.twcc_recorder.record(packet.header.ssrc, seq, arrival.unwrap_or(now_us) as i64);
            }
        }
        if packet.payload.is_empty() {
            if !is_rtx {
                self.recording.padding(packet.header.sequence_number);
            }
            if self.next_sequence == Some(packet.header.sequence_number) {
                self.next_sequence = Some(packet.header.sequence_number.wrapping_add(1));
            }
            return stats;
        }
        // S5b: RTX (RFC 4588) — negotiated PT, separate SSRC already rewritten
        // to primary by RtxSsrcRewrite. Unwrap the 2-byte original seq and feed
        // ONLY the authority assembler: no census/RR/dump/ring/Q bookkeeping
        // (duplicates must not disturb stream stats — 0.2.5 proven semantics).
        if is_rtx {
            return self.receive_rtx(worker, packet, keyframe_requested, arrival, now_us);
        }
        self.nack_clock.on_packet(
            packet.header.sequence_number,
            SHADOW_CLOCK.elapsed().as_micros() as u64,
            crate::streaming::video::rtx_timing::Answer::Original,
        );
        self.total_bytes += 12 + packet.payload.len() as u64;

        // 2a observability (2026-10-30): count packets carrying at least one
        // PARSED inbound header extension. The rtp_ext_any column previously
        // had no writer at all — a write-never placeholder like twcc_sent.
        // With 690f0c7 negotiating the extmaps this discriminates "console
        // annotates nothing" from "our parse map is broken" (vt_exit_count
        // alone can't: it also requires video-timing payload == 13 bytes).
        if !packet.header.extensions.is_empty() {
            METRICS.rtp_ext_any.fetch_add(1, Ordering::Relaxed);
        }
        let packet_timestamp = packet.header.timestamp;
        // RR-first probe: RFC A.3 reception stats for send_rr (every packet).
        self.rr.on_packet(
            packet.header.ssrc,
            packet.header.sequence_number,
            packet_timestamp,
            SHADOW_CLOCK.elapsed().as_micros() as i64,
        );
        // Track the newest received RTP timestamp for SR-anchored
        // capture-to-arrival latency metrics in media.rs.
        // Advance only to newer timestamps (mirrors the logic in the
        // later match block on self.latest_rtp, but unconditional).
        let prev_newest = self.newest_received_ts;
        self.newest_received_ts = Some(match prev_newest {
            Some(cur) if timestamp_is_newer(packet_timestamp, cur) => packet_timestamp,
            Some(cur) => cur,
            None => packet_timestamp,
        });

        // Feed the packet to the access-unit assembler; every outcome goes
        // through handle_outcome (see `dispatch` for their order).
        let shadow_now = self.packet_time(arrival, now_us, packet_timestamp);
        let late_before = self.shadow.late_after_resolve();
        self.resolve_due(shadow_now, worker, keyframe_requested, &mut stats, &mut frame_was_damaged);
        let direct = self.shadow.push(
            packet.header.sequence_number,
            packet_timestamp,
            packet.header.marker,
            &packet.payload,
            shadow_now,
        );
        self.dispatch(direct, worker, keyframe_requested, &mut stats, &mut frame_was_damaged);
        if let Some(outcome) = self.shadow.flush_due(shadow_now) {
            self.handle_outcome(
                outcome, true, worker, keyframe_requested, &mut stats,
                &mut frame_was_damaged,
            );
        }
        while let Some(outcome) = self.shadow.poll_outcome() {
            self.handle_outcome(
                outcome, false, worker, keyframe_requested, &mut stats,
                &mut frame_was_damaged,
            );
        }
        // S5b: drain any hole report emitted by this push (A4 side-channel).
        let nack_ranges = self.shadow.take_nack_ranges();
        if !nack_ranges.is_empty() {
            self.queue_nacks(nack_ranges);
        }
        self.settle(packet.header.sequence_number);
        // Rule-4 phantom-guard drops (§11) mirrored into METRICS for the
        // 8a-v2 gate report.
        let late_delta = self.shadow.late_after_resolve() - late_before;
        if late_delta > 0 {
            METRICS
                .late_after_resolve
                .fetch_add(late_delta, Ordering::Relaxed);
        }

        // Drift instrumentation (log only, no behaviour change): establish the
        // session media-clock anchor on the first video packet and track the
        // newest-timestamp arrival so stream_slip() can trend arrival-vs-media
        // drift for the latency-accumulation investigation.
        if self.stream_clock_anchor.is_none() {
            self.stream_clock_anchor = Some((Instant::now(), packet_timestamp));
        }
        match self.latest_rtp {
            Some((_, last_ts)) if !timestamp_is_newer(packet_timestamp, last_ts) => {}
            _ => {
                self.latest_rtp = Some((Instant::now(), packet_timestamp));
                // Push queue-delay estimator input per video RTP packet.
                // 2b (2026-10-30): send_us prefers abs-send-time (negotiated
                // since 690f0c7, answer-stored id) — the console's own send
                // clock, the A3 wiring the old comment deferred. Until the
                // first ast sample (or if the console never annotates it)
                // the RTP-ts gradient stays active; at switch-over the ast
                // stream is ANCHORED to the gradient value so Q's delay
                // axis never jumps (rate from ast, offset preserved).
                let grad_us = (packet_timestamp as u64).wrapping_mul(100) / 9;
                let ast_id = NEG_AST_EXT_ID.load(Ordering::Relaxed);
                let send_us = if ast_id != 0
                    && let Some(ext) = packet
                        .header
                        .extensions
                        .iter()
                        .find(|ext| ext.id == ast_id)
                    && ext.payload.len() == 3
                {
                    let raw24 =
                        u32::from_be_bytes([0, ext.payload[0], ext.payload[1], ext.payload[2]]);
                    let unwrapped = self.ast_unwrapper.push(raw24);
                    if !self.ast_active {
                        self.ast_active = true;
                        self.ast_anchor_us = unwrapped;
                        self.grad_anchor_us = grad_us;
                    }
                    self.grad_anchor_us + (unwrapped - self.ast_anchor_us)
                } else {
                    grad_us
                };
                // Processing can lag capture by tens of ms. Never mix the
                // fallback timestamp into the delay gradient.
                if let Some(arrival_us) = arrival.filter(|&t| t >= self.last_stamp_us) {
                    self.last_stamp_us = arrival_us;
                    self.timing.frames += 1;
                    self.q_estimator.push(crate::pipeline::clock::queue_delay::PacketInput {
                        send_us,
                        arrival_us,
                    });
                    METRICS.q_us_max.fetch_max(self.q_estimator.q_us().max(0) as u64, Ordering::Relaxed);
                }
            }
        }

        // 8b (§6.3): legacy force-out abandon (pending.ts guard + abandon
        // arm) deleted — the new assembler owns stale-ts rejection (rule 4 +
        // the in-flight parity drop) and Damaged outcomes mirror the arm's
        // statements in dispatch_new_authority.
        // Video-timing census: parse six 16-bit stage deltas. Since 2a the
        // id is the ANSWER-negotiated value (rtc assigns from registration
        // order; chrome's sessions happened to use 7 — the old hardcoded 7
        // could never match an offer with zero extmaps: vt_exit_count was 0
        // in every pre-2a gate session, i.e. dead telemetry). id 0 = not
        // negotiated yet keeps the census safely off until signaling lands.
        let vt_ext_id = NEG_VT_EXT_ID.load(Ordering::Relaxed);
        if vt_ext_id != 0
            && let Some(ext) = packet.header.extensions.iter().find(|ext| ext.id == vt_ext_id)
            && ext.payload.len() == 13
        {
            for (i, slot) in self.vt_max.iter_mut().enumerate() {
                let d = u16::from_be_bytes([ext.payload[1 + i * 2], ext.payload[2 + i * 2]]) as u64;
                *slot = (*slot).max(d);
            }
            self.vt_exit_count += 1;
        }

        // 8b (§6.3): the legacy insert → assemble → observe → finish_au
        // chain is deleted. Outcomes for this packet were already dispatched
        // through handle_shadow_outcome at the top of receive(); the new
        // authority owns collection, resolution and submission.
        stats
    }

    /// 8b (STAGE8-REDO-SPEC §6.1): the legacy post-assembly body, moved
    /// verbatim. Executes once per Complete AU, in checklist order:
    /// assembly metrics -> slip -> next_sequence -> frame duration +
    /// last_frame_timestamp -> inspect_h264_access_unit -> size gates ->
    /// waiting_for_keyframe gate (+D0b) -> damage decay -> submit_access_unit
    /// (+queue_full handling).
    fn finish_au(
        &mut self,
        au: ResolvedAu,
        worker: &VideoDecodeWorker,
        keyframe_requested: &mut bool,
        mut stats: VideoSampleStats,
        frame_was_damaged: bool,
        recorded: Option<bool>,
    ) -> VideoSampleStats {
        let ResolvedAu {
            data,
            first_sequence,
            marker_sequence,
            ..
        } = au;
        self.update_stream_lag(au.timestamp, au.first_packet_at);
        // AU-level one-way delay on the media clock, relative to the session's
        // first AU (perf plan 2026-11-26): delay = first-packet arrival µs −
        // RTP timestamp/90 kHz. Both timelines tick in real time, so the
        // constant console capture offset cancels; GROWTH in this column is
        // console-encode + network + receive-queue latency accumulation,
        // measured with no clock sync and independent of the decoder (that is
        // `pipeline_age_us`). Absolute capture-to-arrival would need the SR NTP
        // anchor, which the console SRTCP-encrypts (see transport.rs). One-off
        // step after ~13.2 h when the 32-bit RTP timestamp wraps.
        {
            let arrival_us = au
                .first_packet_at
                .duration_since(*SHADOW_CLOCK)
                .as_micros() as i64;
            let media_us = i64::from(au.timestamp) * 100 / 9;
            let delay_raw = arrival_us - media_us;
            let base = match DELAY_BASE_US.compare_exchange(
                i64::MIN,
                delay_raw,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => delay_raw,
                Err(existing) => existing,
            };
            let relative_us = delay_raw - base;
            METRICS
                .capture_to_arrival_us
                .store(relative_us, Ordering::Relaxed);
            METRICS
                .capture_to_arrival_max_us
                .fetch_max(relative_us, Ordering::Relaxed);
        }
        // Record both average and worst-case RTP assembly time for the stream HUD.
        let assembly_us = au.first_packet_at.elapsed().as_micros() as u64;
        crate::streaming::video::metrics::METRICS
            .rtp_assembly_sum_us
            .fetch_add(assembly_us, Ordering::Relaxed);
        crate::streaming::video::metrics::METRICS
            .rtp_assembly_count
            .fetch_add(1, Ordering::Relaxed);
        crate::streaming::video::metrics::METRICS
            .rtp_assembly_max_us
            .fetch_max(assembly_us, Ordering::Relaxed);

        // Drift instrumentation: accumulate slip metric from the latest video packet.
        if let Some(slip) = self.stream_slip() {
            let (slip_us, _wall_us, _media_us) = slip;
            // Current slip (updated every packet; HUD reads this value).
            // Store signed slip directly — no clamp to positive, since signed
            // slip conveys direction (wall vs media time). Cite
            // RENDERING-PIPELINE-ARCHITECTURE-PROPOSITION.md §4.4.
            METRICS.stream_slip_us.store(slip_us, Ordering::Relaxed);
            // Maximum slip observed during the session (max absolute magnitude).
            METRICS.stream_slip_max_us.fetch_max(slip_us.unsigned_abs() as u64, Ordering::Relaxed);
            // One-shot base slope: capture once when wall-time since anchor ≥ 60 s.
            let anchor_age_secs = self.stream_clock_anchor
                .map_or(0.0, |(anchor_at, _)| anchor_at.elapsed().as_secs_f64());
            if METRICS.stream_slip_slope_mpm.load(Ordering::Relaxed) == 0
                && anchor_age_secs >= 60.0
            {
                // Session-fixed base: never re-based for the duration of this session.
                METRICS.stream_slip_slope_mpm.store(slip_us, Ordering::Relaxed);
            } else if METRICS.stream_slip_slope_mpm.load(Ordering::Relaxed) != 0
            {
                // Compute running slope relative to the base captured at ~60 s.
                // slip is µs, slope is reported in ms/min:
                // (delta_us / 1000) ms per elapsed_s seconds, × 60 for a minute.
                let base_slip = METRICS.stream_slip_slope_mpm.load(Ordering::Relaxed);
                let elapsed_s = anchor_age_secs - 60.0; // seconds after the 60s base point
                if elapsed_s > 1.0 {
                    let delta_us = slip_us - base_slip;
                    let slope_mpm = (delta_us as f64 * 60.0) / (1000.0 * elapsed_s);
                    METRICS.stream_slip_slope_mpm.store(slope_mpm.round() as i64, Ordering::Relaxed);
                }
            }
        }

        self.next_sequence = Some(marker_sequence.wrapping_add(1));
        stats.source_frame_duration_us = self.last_frame_timestamp.map(|previous| {
            u64::from(au.timestamp.wrapping_sub(previous)) * 1_000_000
                / u64::from(VIDEO_RTP_CLOCK_RATE)
        });
        if let Some(duration) = stats.source_frame_duration_us {
            self.source_frame_duration_us = Some(
                self.source_frame_duration_us
                    .map(|average| (average * 7 + duration) / 8)
                    .unwrap_or(duration),
            );
        }
        self.last_frame_timestamp = Some(au.timestamp);

        let unit = inspect_h264_access_unit(&data);
        if unit.sps_count > 0 {
            crate::pipeline::recovery::stream51::sps(&data, unit.sps_count, unit.resolution);
        }
        if lab51::defer_pli()
            && self.damage_ask.complete(au.timestamp, unit.has_idr, Instant::now())
        {
            *keyframe_requested = true;
        }
        use crate::pipeline::recovery::{note, Kind};
        if unit.has_idr {
            note(Kind::IdArrival, au.timestamp, data.len() as u32);
        }
        // Capture complete Xbox frames before the device's decode queue.
        let ask = match recorded {
            // Recorded by `dispatch`. Ask only if it still waits for an IDR.
            Some(ask) => ask && self.recording.armed(),
            None => self.recording.video(
                au.timestamp, (first_sequence, marker_sequence), unit.has_idr, unit.resolution, &data,
            ),
        };
        if ask {
            *keyframe_requested = true;
            self.open_repair(Origin::Start);
        }
        if unit.has_idr {
            let pli_wait_ms = self.pli_idr_pending_at.map(|at| at.elapsed().as_millis() as u64);
            if !self.safe_recovery {
                self.end_incident();
            }
            // 0.5.24: the console's IDR spacing decides how long a freeze
            // waiting for one lasts; log it per IDR.
            let now = Instant::now();
            let since_prev = self.last_idr_at.map(|at| now.duration_since(at).as_millis());
            self.last_idr_at = Some(now);
            if let Ok(mut at) = crate::api::streaming::rtc::session::LAST_IDR_AT.lock() {
                *at = Some(now);
            }
            crate::streaming::video::drain::note(|| {
                format!("idr: since_prev_ms={since_prev:?} pli_wait_ms={pli_wait_ms:?}")
            });
        }
        if !unit.has_idr && self.stale_since.is_some() {
            // Still predicting from a tainted reference: re-ask if due.
            self.taint_reference_chain(keyframe_requested);
        }
        stats.encoded_resolution = unit.resolution;
        stats.color = unit.color;
        let sample_too_large = unit
            .resolution
            .is_some_and(|(width, height)| width > STREAM_WIDTH || height > STREAM_HEIGHT);
        if sample_too_large {
            eprintln!(
                "Dropping H264 access unit larger than decoder: {:?} > {}x{}",
                unit.resolution, STREAM_WIDTH, STREAM_HEIGHT
            );
            self.stream_too_large = true;
            self.open_repair(Origin::Decoder);
            if unit.has_idr {
                note(Kind::IdIncompatible, au.timestamp, unit.resolution.map_or(0, |(w, _)| w));
            }
            // Flush queued decoder work once, then wait for a compatible IDR instead of feeding
            // frames that the Vita hardware cannot decode.
            *keyframe_requested = true;
            if !self.waiting_for_keyframe {
                worker.begin_resync();
            }
            self.waiting_for_keyframe = true;
            stats.dropped = stats.dropped.saturating_add(1);
            return stats;
        }
        if self.stream_too_large {
            if unit.resolution.is_none() || !unit.has_idr {
                *keyframe_requested = true;
                self.waiting_for_keyframe = true;
                stats.dropped = stats.dropped.saturating_add(1);
                return stats;
            }
            self.stream_too_large = false;
        }
        if self.waiting_for_keyframe {
            // Later keyframes may contain only IDR; AVCDEC retains SPS/PPS across resyncs.
            if !unit.has_idr {
                *keyframe_requested = true;
                // 0.5.23: the picture is frozen -- re-ask at the normal 300 ms
                // cooldown even during a keyframe storm (that 2 s cooldown
                // made some freezes last 1-2.5 s).
                crate::api::streaming::rtc::session::KEYFRAME_URGENT.store(true, Ordering::Relaxed);
                stats.dropped = stats.dropped.saturating_add(1);
                return stats;
            }
            if !self.safe_recovery {
                self.waiting_for_keyframe = false;
                self.damage_score = 0;
            }
        } else if !frame_was_damaged {
            self.damage_score = self.damage_score.saturating_sub(1);
        }

        // 8a telemetry (§3): submitted-AU counters that would have caught the
        // stage-8 black screen on day one.
        METRICS
            .au_submitted
            .fetch_add(1, Ordering::Relaxed);
        crate::api::streaming::rtc::probe::note_au(data.len(), unit.has_idr, Instant::now());
        if !(data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])) {
            METRICS.au_no_startcode.fetch_add(1, Ordering::Relaxed);
        }
        if unit.has_idr {
            METRICS.au_idr_submitted.fetch_add(1, Ordering::Relaxed);
            // Perf-plan stage 0 probe: keyframe share of the stream's bytes.
            METRICS
                .idr_bytes
                .fetch_add(data.len() as u64, Ordering::Relaxed);
        }
        if let Some((_, at)) = self.completing.filter(|(timestamp, _)| *timestamp == au.timestamp) {
            // Socket arrival of the packet that completed it -> here.
            let wait_us = (RX_CLOCK.elapsed().as_micros() as u64).saturating_sub(at);
            METRICS.au_wait_n.fetch_add(1, Ordering::Relaxed);
            METRICS.au_wait_max_us.fetch_max(wait_us, Ordering::Relaxed);
            if wait_us >= 16_667 {
                METRICS.au_wait_over_16ms.fetch_add(1, Ordering::Relaxed);
            }
        }
        let submitted_at = Instant::now();
        if unit.has_idr {
            self.repairs.submitting(submitted_at);
        }
        // Moved, not copied: the recorder above keeps its own copy.
        let accepted = worker.submit_access_unit(au.timestamp, data, self.source_frame_duration_us, unit.has_idr);
        if !accepted || unit.has_idr {
            let kind = if accepted { Kind::IdQueued } else if unit.has_idr { Kind::IdRejected } else { Kind::Rejected };
            note(kind, au.timestamp, METRICS.jb_depth.load(Ordering::Relaxed) as u32);
        }
        if unit.has_idr && accepted {
            self.repairs.admitted(submitted_at);
            self.admitted_idr = Some(au.timestamp);
            self.admissions = self.admissions.wrapping_add(1);
            self.playing = true;
            self.damage_ask.repaired(au.timestamp);
            if self.safe_recovery {
                self.end_incident();
                if std::mem::take(&mut self.waiting_for_keyframe) {
                    self.damage_score = 0;
                }
            }
        } else if unit.has_idr {
            self.repairs.refused();
        }
        if !accepted {
            stats.dropped = stats.dropped.saturating_add(1);
            self.open_repair(Origin::Queue);
            if self.safe_recovery && unit.has_idr {
                self.on_idr_refused(keyframe_requested);
            } else {
                self.on_decode_queue_overflow(worker, keyframe_requested);
            }
        }
        stats
    }

    /// The reference chain is whole again: close the staleness episode and
    /// report how long its keyframe took.
    fn end_incident(&mut self) {
        if let Some(pending_at) = self.pli_idr_pending_at.take() {
            let elapsed_ms = pending_at.elapsed().as_millis() as u64;
            METRICS.pli_idr_ms_last.store(elapsed_ms, Ordering::Relaxed);
            METRICS.pli_idr_ms_max.fetch_max(elapsed_ms, Ordering::Relaxed);
        }
        self.stale_since = None;
        self.stale_last_ask = None;
    }

    /// Safe recovery: the queue refused an IDR. The frames behind it predict
    /// from it, so hold them back until another IDR gets in. Frames already
    /// queued are older and still decode. Its arrival restarted the gate's
    /// holdoff and voided a held request, so this always asks again.
    fn on_idr_refused(&mut self, keyframe_requested: &mut bool) {
        if !std::mem::replace(&mut self.waiting_for_keyframe, true) {
            METRICS.overflow_freezes.fetch_add(1, Ordering::Relaxed);
        }
        self.pli_idr_pending_at.get_or_insert_with(Instant::now);
        crate::api::streaming::rtc::session::KEYFRAME_URGENT.store(true, Ordering::Relaxed);
        *keyframe_requested = true;
    }

    /// Deadline clock (SHADOW_CLOCK µs) for a packet about to enter the
    /// assembler, and the arrival that `au_wait_*` measures from.
    fn packet_time(&mut self, arrival: Option<u64>, now_us: u64, timestamp: u32) -> u64 {
        self.completing = arrival.map(|at| (timestamp, at));
        let media = self.clock.packet(arrival, now_us);
        if self.clock.enabled() { shadow_us(media) } else { SHADOW_CLOCK.elapsed().as_micros() as u64 }
    }

    /// Arrival deadlines: act on each one that fell before `until`, at its own
    /// time, before the packet received at `until` is added.
    fn resolve_due(
        &mut self,
        until: u64,
        worker: &VideoDecodeWorker,
        keyframe_requested: &mut bool,
        stats: &mut VideoSampleStats,
        frame_was_damaged: &mut bool,
    ) {
        if !self.clock.enabled() {
            return;
        }
        while let Some(due) = self.shadow.next_due(until) {
            if let Some(outcome) = self.shadow.flush_due(due) {
                self.handle_outcome(outcome, true, worker, keyframe_requested, stats, frame_was_damaged);
            }
            while let Some(outcome) = self.shadow.poll_outcome() {
                self.handle_outcome(outcome, false, worker, keyframe_requested, stats, frame_was_damaged);
            }
        }
    }

    /// End of one packet. With arrival deadlines a hole can be reported while
    /// its packet is next in the FIFO: do not ask for what has arrived.
    fn settle(&mut self, sequence: u16) {
        self.completing = None;
        if !self.clock.enabled() || self.pending_nacks.is_empty() {
            return;
        }
        let mut left = Vec::with_capacity(self.pending_nacks.len() + 1);
        for (start, end) in self.pending_nacks.drain(..) {
            if sequence.wrapping_sub(start) > end.wrapping_sub(start) {
                left.push((start, end));
                continue;
            }
            if sequence != start {
                left.push((start, sequence.wrapping_sub(1)));
            }
            if sequence != end {
                left.push((sequence.wrapping_add(1), end));
            }
        }
        self.pending_nacks = left;
    }

    /// A decode-queue overflow dropped an AU: the reference chain is broken
    /// either way. 0.5.23: freeze on the last good picture until the IDR
    /// (typically 30-200 ms) instead of decoding blocky frames, flushing the
    /// stale backlog now. 0.5.24/0.5.25: only when the console will answer
    /// fast -- a request within ~190 ms of an IDR is answered ~1.08 s late,
    /// so until the holdoff conceal (decode through) instead; that request
    /// is held until the holdoff (session.rs). Either way the request skips
    /// the 2 s storm cooldown.
    fn on_decode_queue_overflow(&mut self, worker: &VideoDecodeWorker, keyframe_requested: &mut bool) {
        let idr_ago_ms = self
            .last_idr_at
            .map_or(u128::MAX, |at| at.elapsed().as_millis());
        let freeze = idr_ago_ms >= crate::api::streaming::rtc::session::KEYFRAME_AFTER_IDR_HOLDOFF_MS;
        if !self.waiting_for_keyframe {
            crate::streaming::video::drain::note(|| {
                format!(
                    "overflow: {} (last idr {}ms ago)",
                    if freeze { "freeze until idr" } else { "conceal" },
                    if idr_ago_ms == u128::MAX { -1 } else { idr_ago_ms as i64 }
                )
            });
        }
        crate::api::streaming::rtc::session::KEYFRAME_URGENT.store(true, Ordering::Relaxed);
        if !freeze {
            self.taint_reference_chain(keyframe_requested);
            return;
        }
        if !self.waiting_for_keyframe {
            worker.begin_resync();
            self.waiting_for_keyframe = true;
            if self.pli_idr_pending_at.is_none() {
                self.pli_idr_pending_at = Some(Instant::now());
            }
            METRICS.overflow_freezes.fetch_add(1, Ordering::Relaxed);
        }
        *keyframe_requested = true;
    }

    /// Bounded staleness (2026-12-13): an AU was lost unrepaired, so every
    /// following P-frame predicts from a wrong reference until the next IDR.
    /// Opens an episode with one immediate keyframe request; while it lasts,
    /// further calls (damage or `finish_au`) re-ask only every
    /// STALE_REREQUEST_MS. The PLI->IDR probe is reused to time the episode.
    fn taint_reference_chain(&mut self, keyframe_requested: &mut bool) {
        let now = Instant::now();
        if self.stale_since.is_none() {
            self.stale_since = Some(now);
            self.stale_last_ask = Some(now);
            if self.pli_idr_pending_at.is_none() {
                self.pli_idr_pending_at = Some(now);
            }
            *keyframe_requested = true;
        } else if self.stale_last_ask.is_none_or(|at| {
            now.duration_since(at) >= std::time::Duration::from_millis(STALE_REREQUEST_MS)
        }) {
            self.stale_last_ask = Some(now);
            *keyframe_requested = true;
        }
    }

    /// Outcomes of one `push`, in the order the decoder has always had them:
    /// the queue, then `direct`. That is not the order of the stream. `direct`
    /// left the same queue first, and a repaired frame jumps ahead of the loss
    /// before it. The recorder needs the real one, or it would keep a frame whose
    /// reference is lost, so it sees the batch first, sorted by RTP timestamp.
    fn dispatch(
        &mut self,
        direct: Option<AssemblyOutcome>,
        worker: &VideoDecodeWorker,
        keyframe_requested: &mut bool,
        stats: &mut VideoSampleStats,
        frame_was_damaged: &mut bool,
    ) {
        let (direct, first) = match (direct, self.shadow.poll_outcome()) {
            // Several at once, and the recorder cares.
            (Some(direct), Some(first)) if self.recording.listening() => (direct, first),
            (direct, mut next) => {
                while let Some(outcome) = next {
                    self.handle_outcome(outcome, false, worker, keyframe_requested, stats, frame_was_damaged);
                    next = self.shadow.poll_outcome();
                }
                if let Some(outcome) = direct {
                    self.handle_outcome(outcome, false, worker, keyframe_requested, stats, frame_was_damaged);
                }
                return;
            }
        };
        let timestamp = |outcome: &AssemblyOutcome| match outcome {
            AssemblyOutcome::Complete(desc) | AssemblyOutcome::Damaged(desc) => desc.rtp_ts,
            AssemblyOutcome::Discarded { rtp_ts, .. } => *rtp_ts,
        };
        let base = timestamp(&direct);
        let mut batch = vec![first];
        batch.extend(std::iter::from_fn(|| self.shadow.poll_outcome()));
        batch.push(direct);
        // Stable: of two with one timestamp, the first out of the assembler.
        let mut order: Vec<usize> = (0..batch.len()).collect();
        order.rotate_right(1);
        order.sort_by_key(|&i| timestamp(&batch[i]).wrapping_sub(base) as i32);
        let mut asks = vec![false; batch.len()];
        for i in order {
            asks[i] = self.record(&batch[i]);
        }
        for (outcome, ask) in batch.into_iter().zip(asks) {
            self.handle_recorded(
                outcome, Some(ask), false, worker, keyframe_requested, stats, frame_was_damaged,
            );
        }
    }

    /// Shows one outcome to the recorder only. True if it asks for an IDR.
    fn record(&mut self, outcome: &AssemblyOutcome) -> bool {
        use crate::pipeline::recording::Cut;
        match outcome {
            AssemblyOutcome::Complete(desc) => {
                let unit = inspect_h264_access_unit(&desc.data);
                return self.recording.video(
                    desc.rtp_ts, (desc.first_seq, desc.last_seq), unit.has_idr, unit.resolution, &desc.data,
                );
            }
            AssemblyOutcome::Damaged(desc) => {
                let cause = if desc.holes > 0 {
                    Cut::Holes
                } else if !desc.had_first_slice {
                    Cut::Start
                } else {
                    Cut::Tail
                };
                self.recording.damaged(desc.rtp_ts, Some((desc.first_seq, desc.last_seq)), cause);
            }
            AssemblyOutcome::Discarded { rtp_ts, .. } => {
                self.recording.damaged(*rtp_ts, None, Cut::Discarded);
            }
        }
        false
    }

    /// One assembler outcome -> decode submission or damage handling.
    /// - `Complete` → `finish_au` (§6.1 checklist order unchanged). The AU's
    ///   first-packet Instant is reconstructed from the descriptor's
    ///   `first_arrival_us` on the same SHADOW_CLOCK timeline `arrival_us`
    ///   was recorded on, so `rtp_assembly_*` keeps its meaning.
    /// - `Damaged` → mirrors the legacy ABANDON arm statements:
    ///   `next_sequence = marker_seq + 1` iff a marker was seen (legacy:
    ///   `marker_sequence().map(+1)` — the flag packet is the AU's highest
    ///   seq, RTP marker semantics), `keyframe_requested`, `record_damage`,
    ///   `frame_was_damaged = true`, `stats.dropped`.
    /// - `Discarded` → mirrors the legacy INVALID arm: `next_sequence = None`,
    ///   `keyframe_requested`, `record_damage`, `stats.dropped` — and
    ///   deliberately does NOT set `frame_was_damaged` (the legacy asymmetry).
    /// The legacy `depacketizer` reset has no counterpart by design: the
    /// collector and its H264Packet state are deleted in §6.3, so no
    /// cross-frame depacketize state exists to reset.
    fn handle_outcome(
        &mut self,
        outcome: AssemblyOutcome,
        via_hold: bool,
        worker: &VideoDecodeWorker,
        keyframe_requested: &mut bool,
        stats: &mut VideoSampleStats,
        frame_was_damaged: &mut bool,
    ) {
        self.handle_recorded(
            outcome, None, via_hold, worker, keyframe_requested, stats, frame_was_damaged,
        );
    }

    /// `recorded`: what `record` answered, if the recorder has seen it already.
    fn handle_recorded(
        &mut self,
        outcome: AssemblyOutcome,
        recorded: Option<bool>,
        via_hold: bool,
        worker: &VideoDecodeWorker,
        keyframe_requested: &mut bool,
        stats: &mut VideoSampleStats,
        frame_was_damaged: &mut bool,
    ) {
        // A complete unit is recorded by `finish_au`, which inspects it anyway.
        if recorded.is_none() && !matches!(outcome, AssemblyOutcome::Complete(_)) {
            self.record(&outcome);
        }
        if via_hold && matches!(outcome, AssemblyOutcome::Complete(_)) {
            METRICS.sh_hold_saved.fetch_add(1, Ordering::Relaxed);
        }
        self.watch.resolved(watched(&outcome, self.playing));
        match outcome {
            AssemblyOutcome::Complete(desc) => {
                let au = ResolvedAu {
                    data: desc.data,
                    first_sequence: desc.first_seq,
                    marker_sequence: desc.last_seq,
                    timestamp: desc.rtp_ts,
                    first_packet_at: *SHADOW_CLOCK
                        + std::time::Duration::from_micros(desc.first_arrival_us),
                };
                let taken = std::mem::take(stats);
                *stats = self.finish_au(
                    au,
                    worker,
                    keyframe_requested,
                    taken,
                    *frame_was_damaged,
                    recorded,
                );
            }
            AssemblyOutcome::Damaged(desc) => {
                // Legacy abandon arm statements (observe_legacy record and
                // depacketizer reset excepted — see fn doc).
                self.next_sequence = desc
                    .marker_seen
                    .then(|| desc.last_seq.wrapping_add(1));
                // 2026-12-13: every unrepaired AU taints the chain; ask for a
                // keyframe once per episode instead of waiting for the
                // damage_score threshold or the 30 s console IDR.
                self.open_repair(Origin::Damage);
                // Only the request that opens an episode may wait, and only if
                // nothing else needs an IDR already.
                let opening = self.playing && !self.recovery_open();
                let mut ask = false;
                self.taint_reference_chain(&mut ask);
                if lab51::defer_pli() {
                    if desc.is_idr {
                        ask |= self.damage_ask.release(Instant::now());
                    } else if ask && opening && self.damage_ask.hold(desc.rtp_ts, Instant::now()) {
                        ask = false;
                    }
                }
                *keyframe_requested |= ask;
                self.damage_opened |= ask && opening;
                self.record_damage(worker);
                if self.safe_recovery && desc.is_idr {
                    // The frames behind it predict from this lost IDR.
                    self.waiting_for_keyframe = true;
                    crate::api::streaming::rtc::session::KEYFRAME_URGENT.store(true, Ordering::Relaxed);
                }
                *frame_was_damaged = true;
                stats.dropped = stats.dropped.saturating_add(1);
                // §11.4 re-gate counters: Damaged clause splits (multi-clause
                // outcomes count each clause, mirroring the bucket-1 histogram).
                if !desc.marker_seen {
                    METRICS.dam_markerless.fetch_add(1, Ordering::Relaxed);
                }
                if !desc.had_first_slice {
                    METRICS.dam_first_slice.fetch_add(1, Ordering::Relaxed);
                }
                if desc.holes > 0 {
                    METRICS.dam_holes.fetch_add(1, Ordering::Relaxed);
                }
            }
            AssemblyOutcome::Discarded { .. } => {
                // Legacy Invalid arm statements; frame_was_damaged untouched.
                self.next_sequence = None;
                *keyframe_requested = true;
                // Discarded AU = lost AU for the reference chain; open (or
                // continue) a staleness episode so it is timed and re-asked
                // until an IDR arrives.
                self.open_repair(Origin::Damage);
                self.damage_opened |= self.playing && !self.recovery_open();
                self.taint_reference_chain(keyframe_requested);
                self.record_damage(worker);
                stats.dropped = stats.dropped.saturating_add(1);
            }
        }
    }

    fn record_damage(&mut self, worker: &VideoDecodeWorker) {
        if self.waiting_for_keyframe {
            return;
        }

        self.damage_score = self.damage_score.saturating_add(1);
        let source_fps = self
            .source_frame_duration_us
            .filter(|duration| *duration > 0)
            .map(|duration| 1_000_000 / duration)
            .unwrap_or(30);
        let damage_limit = if source_fps <= 30 {
            LOW_FPS_DAMAGE_LIMIT
        } else if source_fps >= 60 {
            HIGH_FPS_DAMAGE_LIMIT
        } else {
            LOW_FPS_DAMAGE_LIMIT
                - (((source_fps - 30) * u64::from(LOW_FPS_DAMAGE_LIMIT - HIGH_FPS_DAMAGE_LIMIT)
                    + 29)
                    / 30) as u8
        };
        if self.damage_score < damage_limit {
            return;
        }

        worker.begin_resync();
        self.waiting_for_keyframe = true;
        self.damage_score = 0;
    }
    
    /// 8b (§6.4): the idle-time flush hook — `flush_due` goes LIVE only here
    /// (§6.4). receive() flushes on packet arrival; this covers pump ticks
    /// where no fresh video arrives: a markerless AU past the ~40 ms
    /// backstop resolves as Damaged → the abandon-arm mirror runs
    /// (next_sequence/keyframe/record_damage), and queued outcomes drain
    /// through the same authority dispatch. `frame_was_damaged` is local —
    /// no Complete follows within this hook, so the damage-decay flag has
    /// no consumer here (legacy's force-out body was already a no-op stub).
    pub(crate) fn flush_expired(
        &mut self,
        worker: &VideoDecodeWorker,
        keyframe_requested: &mut bool,
        stats: &mut VideoSampleStats,
        seen_us: u64,
    ) {
        let mut frame_was_damaged = false;
        self.watch.advance(seen_us);
        let now = if self.clock.enabled() {
            // Datagrams still in the FIFO may hold the repair: stop the clock at
            // the last one read. `seen_us` is "now" when the FIFO is empty.
            let now = shadow_us(self.clock.idle(seen_us, RX_CLOCK.elapsed().as_micros() as u64));
            self.resolve_due(now, worker, keyframe_requested, stats, &mut frame_was_damaged);
            let ranges = self.shadow.take_nack_ranges();
            if !ranges.is_empty() {
                self.queue_nacks(ranges);
            }
            now
        } else {
            SHADOW_CLOCK.elapsed().as_micros() as u64
        };
        if let Some(outcome) = self.shadow.flush_due(now) {
            self.handle_outcome(
                outcome, true, worker, keyframe_requested, stats,
                &mut frame_was_damaged,
            );
        }
        while let Some(outcome) = self.shadow.poll_outcome() {
            self.handle_outcome(
                outcome, false, worker, keyframe_requested, stats,
                &mut frame_was_damaged,
            );
        }
    }
    pub(crate) fn reset_lag_anchor(&mut self) { self.stream_clock_anchor = None; }
    /// Update the stream lag metric by computing the slip between the RTP timestamp
    /// schedule and actual arrival time, relative to the stream clock anchor.
    fn update_stream_lag(&mut self, au_timestamp: u32, au_first_packet_at: Instant) {
        let (anchor_at, anchor_timestamp) = *self
            .stream_clock_anchor
            .get_or_insert((au_first_packet_at, au_timestamp));
        let lag_us = schedule_slip_us(
            anchor_at,
            anchor_timestamp,
            au_first_packet_at,
            au_timestamp,
        );
        crate::streaming::video::metrics::METRICS
            .stream_lag_us
            .store(lag_us, Ordering::Relaxed);
        crate::streaming::video::metrics::METRICS
            .stream_lag_max_us
            .fetch_max(lag_us, Ordering::Relaxed);
    }
    /// Drift instrumentation: (slip_us, wall_us, media_us).  slip = wall time
    /// since the session anchor minus media time (RTP clock at 90 kHz) advanced
    /// since the anchor.  A flat slope means arrivals keep pace with the media
    /// timeline; a growing slope means they increasingly fall behind.
    /// Units are microseconds throughout — the CSV columns are `*_us`.
    pub(crate) fn stream_slip(&self) -> Option<(i64, i64, i64)> {
        let (anchor_at, anchor_ts) = self.stream_clock_anchor?;
        let (arrival_at, arrival_ts) = self.latest_rtp?;
        let wall_us = arrival_at.duration_since(anchor_at).as_micros() as i64;
        // 90 kHz ticks -> µs is ticks/90 ms -> ticks * 1000/90000 µs = *100/9.
        let media_us = (arrival_ts.wrapping_sub(anchor_ts) as i64) * 100 / 9;
        Some((wall_us - media_us, wall_us, media_us))
    }
    pub(crate) fn total_bytes(&self) -> u64 { self.total_bytes }
    /// 2c (2026-10-30): drain the manual TWCC recorder — returns feedback for
    /// packets recorded since the previous call (the vendored Recorder
    /// advances its walk cursor, keeps the arrival map; empty vec = nothing
    /// new, safe at any cadence). sender_ssrc/media_ssrc/fb_pkt_count are
    /// set inside the vendored build (recorder.rs Feedback::new).
    pub(crate) fn take_twcc_feedback(&mut self) -> Vec<Box<dyn rtcp::Packet>> {
        self.twcc_recorder.build_feedback_packet()
    }

    /// RR-first probe (31/10): this interval's reception-report block —
    /// None until the first video packet has been seen.
    pub(crate) fn take_reception_report(
        &mut self,
    ) -> Option<rtcp::reception_report::ReceptionReport> {
        self.rr.build_report()
    }

    /// S5b: unwrap an RTX retransmission (RFC 4588) and feed the authority
    /// assembler ONLY. KEEP THE BLOCK IN SYNC with `receive()`'s authority
    /// section: RTX must not touch census/RR/dump/ring/Q/slip (a duplicate
    /// must not disturb stream stats). Outcome handling is identical so a
    /// hole-filling RTX completes the AU through the normal rule-2/flush
    /// paths (the marker hold window is up to 12 ms — LAN RTT fits).
    fn receive_rtx(
        &mut self,
        worker: &VideoDecodeWorker,
        packet: Packet,
        keyframe_requested: &mut bool,
        arrival: Option<u64>,
        now_us: u64,
    ) -> VideoSampleStats {
        let mut stats = VideoSampleStats::default();
        let mut frame_was_damaged = false;
        METRICS.rtx_packets_received.fetch_add(1, Ordering::Relaxed);
        if let [high, low, ..] = packet.payload[..] {
            // Also of a packet that carried only padding.
            self.watch.repair(u16::from_be_bytes([high, low]));
        }
        if packet.payload.len() < 3 {
            // RTX must carry the 2-byte OSN + at least 1 payload byte.
            METRICS.rtp_invalid.fetch_add(1, Ordering::Relaxed);
            return stats;
        }
        let original_seq = u16::from_be_bytes([packet.payload[0], packet.payload[1]]);
        self.nack_clock.on_packet(
            original_seq,
            SHADOW_CLOCK.elapsed().as_micros() as u64,
            crate::streaming::video::rtx_timing::Answer::Rtx,
        );
        let mut unwrapped = packet;
        unwrapped.header.sequence_number = original_seq;
        unwrapped.payload = Bytes::copy_from_slice(&unwrapped.payload[2..]);
        let packet_timestamp = unwrapped.header.timestamp;
        let shadow_now = self.packet_time(arrival, now_us, packet_timestamp);
        self.resolve_due(shadow_now, worker, keyframe_requested, &mut stats, &mut frame_was_damaged);
        // --- authority block: keep in sync with receive() ---
        let direct = self.shadow.push(
            unwrapped.header.sequence_number,
            packet_timestamp,
            unwrapped.header.marker,
            &unwrapped.payload,
            shadow_now,
        );
        self.dispatch(direct, worker, keyframe_requested, &mut stats, &mut frame_was_damaged);
        if let Some(outcome) = self.shadow.flush_due(shadow_now) {
            self.handle_outcome(
                outcome, true, worker, keyframe_requested, &mut stats,
                &mut frame_was_damaged,
            );
        }
        while let Some(outcome) = self.shadow.poll_outcome() {
            self.handle_outcome(
                outcome, false, worker, keyframe_requested, &mut stats,
                &mut frame_was_damaged,
            );
        }
        // --- end authority block ---
        // Pull any hole report surfaced during this RTX push (late_after_resolve
        // deltas stay primary-attributed — see receive()'s snapshot windows).
        let ranges = self.shadow.take_nack_ranges();
        if !ranges.is_empty() {
            self.queue_nacks(ranges);
        }
        self.settle(original_seq);
        stats
    }

    /// S5b/A4 budget: cap pending NACK seqs (drop oldest ranges on overflow —
    /// give-up falls back to the existing damage/PLI path).
    fn queue_nacks(&mut self, ranges: Vec<(u16, u16)>) {
        for range in ranges {
            self.pending_nacks.push(range);
        }
        loop {
            let total: u64 = self
                .pending_nacks
                .iter()
                .map(|(s, e)| u32::from(e.wrapping_sub(*s)).wrapping_add(1) as u64)
                .sum();
            if total <= 64 || self.pending_nacks.is_empty() {
                break;
            }
            self.pending_nacks.remove(0);
        }
    }

    /// S5b: drain for media::send_nack.
    pub(crate) fn take_pending_nacks(&mut self) -> Vec<(u16, u16)> {
        let ranges = std::mem::take(&mut self.pending_nacks);
        if !ranges.is_empty() {
            self.nack_clock
                .on_nacked(&ranges, SHADOW_CLOCK.elapsed().as_micros() as u64);
        }
        ranges
    }
}

/// What the passive diagnosis sees of an outcome.
fn watched(outcome: &AssemblyOutcome, playing: bool) -> video_damage::Unit {
    let (ts, first, last, damaged) = match outcome {
        AssemblyOutcome::Complete(desc) => (desc.rtp_ts, Some(desc.first_seq), Some(desc.last_seq), false),
        AssemblyOutcome::Damaged(desc) => (
            desc.rtp_ts,
            desc.had_first_slice.then_some(desc.first_seq),
            desc.marker_seen.then_some(desc.last_seq),
            true,
        ),
        AssemblyOutcome::Discarded { rtp_ts, .. } => (*rtp_ts, None, None, true),
    };
    video_damage::Unit { ts, first, last, damaged, playing }
}

pub(crate) fn color_matrix_label(code: u8) -> String {
    match code {
        0 => "GBR".to_owned(),
        1 => "BT.709".to_owned(),
        2 => "Unspec".to_owned(),
        5 => "BT.470BG".to_owned(),
        6 => "BT.601".to_owned(),
        7 => "BT.601".to_owned(),
        9 => "BT.2020".to_owned(),
        10 => "BT.2020".to_owned(),
        _ => format!("m{}", code),
    }
}

// 2c: TwccReport (the never-built manual-TWCC carrier struct) and
// take_twcc_report's always-None stub were deleted when the vendored
// Recorder path landed — take_twcc_feedback() hands back ready-to-send
// rtcp::Packet boxes instead of field bundles.

/// Negotiated inbound extension ids from the ANSWER (2a). 0 = not negotiated
/// — our pre-2a offer carried no extmaps at all, and extract_extmap_id's
/// unwrap_or(0) used to mask exactly that as "id 0". Set once per session in
/// worker::exchange_sdp after signaling.
static NEG_TWCC_EXT_ID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static NEG_AST_EXT_ID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Bounded staleness (2026-12-13, PIPELINE-REDESIGN-2026-12-13.md §2.1).
/// The console sends an IDR on its own only every 30 s (measured), so an AU
/// lost unrepaired left LowLatency artefacts on screen for a median 14 s (max
/// 29 s): isolated damage never reached the `damage_score` threshold. Every
/// unrepaired loss (damaged, discarded or queue-rejected AU) now opens a
/// staleness episode (`taint_reference_chain`): one keyframe request at
/// once, re-asked every STALE_REREQUEST_MS until a complete IDR closes it.
/// The session's 300 ms cooldown and storm throttle still apply.
/// `pli_idr_ms_*` measures episodes.
/// Re-ask interval while an episode lasts. Measured PLI -> IDR: median 835 ms
/// on a bad link, usually well under 1 s on a normal one.
const STALE_REREQUEST_MS: u64 = 1000;
static NEG_VT_EXT_ID: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 2a: store the answer-negotiated TWCC extension id (this was an empty stub
/// that discarded the value — the "tw:0 despite negotiated extmap" mystery
/// was really "never negotiated, then masked"). Consumed by 2c's tracker;
/// rtc's TwccReceiver derives its own copy from StreamInfo.
pub(crate) fn set_negotiated_twcc_ext_id(id: u8) {
    NEG_TWCC_EXT_ID.store(id, Ordering::Relaxed);
}

/// 2a: abs-send-time id — consumed by 2b (Q estimator send-time source).
pub(crate) fn set_negotiated_ast_ext_id(id: u8) {
    NEG_AST_EXT_ID.store(id, Ordering::Relaxed);
}

/// 2a: video-timing id — consumed by the vt census in `receive()`.
pub(crate) fn set_negotiated_vt_ext_id(id: u8) {
    NEG_VT_EXT_ID.store(id, Ordering::Relaxed);
}

/// 2c: transport-wide sequence number from a one-byte-header extension
/// payload — 2 bytes big-endian (draft-holmer-rmcat-transport-wide-cc-01).
/// Verified against rtc-rtp's reference parser: transport_cc_extension/mod.rs
/// has TRANSPORT_CC_EXTENSION_SIZE = 2 and unmarshals `seq = (b0 << 8) | b1`,
/// accepting any buffer with remaining >= 2 (trailing zero padding ignored).
fn parse_transport_wide_seq(payload: &[u8]) -> Option<u16> {
    let [b0, b1, ..] = payload else {
        return None;
    };
    Some(u16::from_be_bytes([*b0, *b1]))
}


fn timestamp_is_newer(candidate: u32, reference: u32) -> bool {
    let distance = candidate.wrapping_sub(reference);
    distance != 0 && distance < (1 << 31)
}

/// Expected-vs-actual arrival slip for one access unit, in microseconds.
/// `expected` is how long the RTP timestamps say should have elapsed since the
/// anchor; `actual` is how long really elapsed.  Never negative.
fn schedule_slip_us(
    anchor_at: Instant,
    anchor_timestamp: u32,
    au_at: Instant,
    au_timestamp: u32,
) -> u64 {
    let expected_us = u64::from(au_timestamp.wrapping_sub(anchor_timestamp))
        .saturating_mul(1_000_000)
        / u64::from(VIDEO_RTP_CLOCK_RATE);
    let actual_us = au_at.saturating_duration_since(anchor_at).as_micros() as u64;
    actual_us.saturating_sub(expected_us)
}

struct AccessUnitInfo {
    has_idr: bool,
    sps_count: u32,
    resolution: Option<(u32, u32)>,
    color: Option<u8>,
}

fn inspect_h264_access_unit(data: &[u8]) -> AccessUnitInfo {
    let mut info = AccessUnitInfo {
        has_idr: false,
        sps_count: 0,
        resolution: None,
        color: None,
    };
    let mut reader = AnnexBReader::accumulate(|nal: RefNal<'_>| {
        let Ok(header) = nal.header() else {
            return NalInterest::Ignore;
        };
        match header.nal_unit_type() {
            UnitType::SliceLayerWithoutPartitioningIdr => {
                info.has_idr = true;
                NalInterest::Ignore
            }
            UnitType::SeqParameterSet => {
                if nal.is_complete() {
                    info.sps_count += 1;
                    if let Ok(sps) = SeqParameterSet::from_bits(nal.rbsp_bits()) {
                        info.resolution = sps.pixel_dimensions().ok();
                        // Per H.264: if SPS parsed, extract color from VUI;
                        // if VUI/video_signal_type/colour_description absent,
                        // matrix_coefficients defaults to Unspecified (2).
                        let color = sps.vui_parameters
                            .as_ref()
                            .and_then(|v| v.video_signal_type.as_ref())
                            .and_then(|v| v.colour_description.as_ref())
                            .map(|c| c.matrix_coefficients)
                            .unwrap_or(2);
                        info.color = Some(color);
                    }
                }
                NalInterest::Buffer
            }
            _ => NalInterest::Ignore,
        }
    });
    reader.push(data);
    reader.reset();
    info
}

// ---------------------------------------------------------------------------
// 8a shadow (STAGE8-REDO-SPEC §3): outcome pairing between the legacy authority
// and the new AccessUnitAssembler. Records are keyed by RTP timestamp and
// paired whenever both sides have produced one; verdicts feed METRICS counters.
// The comparator never touches pending, worker, keyframe_requested or stats.
// ---------------------------------------------------------------------------

/// Monotonic µs clock for the shadow assembler's 12 ms hold window. Same epoch
/// as RX_CLOCK: started on its own at the first packet *processed*, it would put
/// every packet already waiting at time 0.
static SHADOW_CLOCK: LazyLock<Instant> = LazyLock::new(|| *RX_CLOCK);

/// Baseline for `capture_to_arrival_us` (AU-level one-way delay): the
/// (arrival − media-time) value of the session's first completed AU, in µs on
/// SHADOW_CLOCK. `i64::MIN` = not yet set. Relative values make growth
/// readable without clock sync (see `finish_au`).
static DELAY_BASE_US: AtomicI64 = AtomicI64::new(i64::MIN);

// ---------------------------------------------------------------------------
/// Single monotonic timeline for UDP capture and the TWCC fallback.
pub(crate) static RX_CLOCK: LazyLock<Instant> = LazyLock::new(Instant::now);

/// RX_CLOCK µs -> SHADOW_CLOCK µs.
pub(super) fn shadow_us(rx_us: u64) -> u64 {
    (*RX_CLOCK + std::time::Duration::from_micros(rx_us))
        .saturating_duration_since(*SHADOW_CLOCK)
        .as_micros() as u64
}

use crate::pipeline::recovery::lab51;
// Declared here so every host harness of this file gets it too.
#[path = "video_damage.rs"]
mod video_damage;

#[cfg(test)]
#[path = "rtp_tests.rs"]
mod rtp_tests;
