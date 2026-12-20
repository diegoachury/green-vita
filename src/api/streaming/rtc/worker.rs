use super::edges::{Edges, Sent, same_buttons};
use crate::api::streaming::rtc::peer::FeedbackPeer;
use crate::api::streaming::rtc::session::{RtcSession, RtcSessionConfig};
use crate::app::error_classify::classify_error;
use crate::pipeline::startup::{End, ErrorClass, Stage, Startup};
use crate::streaming::input::{GamepadFrame, PointerEvent};
use crate::streaming::video::{DecodedFrame, DirectVideoOutput, HW_OUTPUT_HEIGHT, HW_OUTPUT_WIDTH};
use anyhow::{Context, Result};
use bytes::Bytes;
use rtc::peer_connection::sdp::RTCSessionDescription;
use rtc::peer_connection::state::RTCPeerConnectionState;
use rtc::peer_connection::transport::RTCIceCandidateInit;
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PUMP_SLEEP: Duration = Duration::from_millis(1);

/// 0.5.9: minimum gap between gamepad packets whose BUTTONS are unchanged
/// (stick/trigger-only changes). Since 0.5.6 the pad is sampled every 1 ms and
/// the analog values change on almost every sample, which could send up to
/// ~1000 input packets/s (the browser client sends ~60). Button changes are
/// never delayed; analog-only updates go at most every 4 ms (the pre-0.5.6
/// sampling rate). The slot keeps being refreshed, so the newest state is
/// what goes out once the gap has passed.
const ANALOG_ONLY_MIN_GAP: Duration = Duration::from_millis(4);

/// 2026-12-13: wakes the RTC pump as soon as the UI thread stores a changed
/// gamepad state, instead of at its next PUMP_SLEEP tick (avg ~0.5-1 ms of
/// button-to-send delay). One streaming session at a time, so a process-wide
/// Notify is enough; a stored permit just makes the next wait return at once.
static GAMEPAD_READY: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);
const PUMP_ERROR_SLEEP: Duration = Duration::from_millis(100);
const GAMEPAD_PULSE_DURATION: Duration = Duration::from_millis(100);
const GAMEPAD_REFRESH_INTERVAL: Duration = Duration::from_millis(50);
const MAX_PENDING_COMMANDS: usize = 16;
const MAX_PENDING_EVENTS: usize = 32;
const MAX_PENDING_AUDIO_BATCHES: usize = 16;
const SDP_NEGOTIATION_TIMEOUT: Duration = Duration::from_secs(45);

pub(crate) trait RtcWorkerProvider: Send + 'static {
    type Protocol: super::session::RtcSessionBackend;

    fn create_peer(&self) -> Result<(FeedbackPeer, Self::Protocol)>;
    fn session_config(&self) -> RtcSessionConfig;
    /// Start-up summary of this attempt, the same one as in `session_config`.
    fn startup(&self) -> Startup;
    async fn exchange_sdp(&self, offer: &RTCSessionDescription) -> Result<String>;
}

pub enum RtcWorkerEvent {
    LocalCandidates(Vec<RTCIceCandidateInit>),
    Status { status: String },
    VideoResolution(u32, u32),
    Closed,
    Error(String),
}

enum RtcWorkerCommand {
    AddRemoteCandidate(RTCIceCandidateInit),
    SendPointerEvent(PointerEvent),
    Stop,
}

#[derive(Default)]
struct SampledGamepadFrame {
    frame: GamepadFrame,
    changes: super::service::Changes,
    /// Input-edges experiment: the states `frame` replaced, and `frame`.
    edges: Edges,
}

pub struct RtcWorker {
    logs: super::session_logs::Owner,
    commands_tx: SyncSender<RtcWorkerCommand>,
    pub(crate) events_rx: Receiver<RtcWorkerEvent>,
    pub(crate) audio_rx: Receiver<Vec<Bytes>>,
    pub(crate) latest_frame: Arc<Mutex<Option<(u64, DecodedFrame)>>>,
    latest_gamepad: Arc<Mutex<Option<SampledGamepadFrame>>>,
    gamepad_pulses: Arc<Mutex<VecDeque<GamepadFrame>>>,
    pub(crate) direct_video_output: Arc<DirectVideoOutput>,
    /// Last gamepad state stored, to wake the pump only on a change.
    last_stored_gamepad: Mutex<Option<GamepadFrame>>,
    /// Set by the worker thread once it knows the session's options.
    input_edges: Arc<AtomicBool>,
    startup: Startup,
}

impl RtcWorker {
    pub(crate) fn spawn<P: RtcWorkerProvider>(provider: P) -> Result<Self> {
        let (commands_tx, commands_rx) = sync_channel(MAX_PENDING_COMMANDS);
        let (events_tx, events_rx) = sync_channel(MAX_PENDING_EVENTS);
        let (audio_tx, audio_rx) = sync_channel(MAX_PENDING_AUDIO_BATCHES);
        let latest_frame = Arc::new(Mutex::new(None));
        let worker_latest_frame = Arc::clone(&latest_frame);
        let latest_gamepad = Arc::new(Mutex::new(None));
        let worker_latest_gamepad = Arc::clone(&latest_gamepad);
        let gamepad_pulses = Arc::new(Mutex::new(VecDeque::new()));
        let worker_gamepad_pulses = Arc::clone(&gamepad_pulses);
        let input_edges = Arc::new(AtomicBool::new(false));
        let worker_input_edges = Arc::clone(&input_edges);
        let direct_video_output = Arc::new(DirectVideoOutput::new(HW_OUTPUT_WIDTH, HW_OUTPUT_HEIGHT));
        let worker_direct_video_output = Arc::clone(&direct_video_output);
        let startup = provider.startup();
        let worker_startup = startup.clone();
        let logs = super::session_logs::Owner::claim();

        std::thread::Builder::new()
            .name("green-vita-rtc".to_owned())
            .spawn(move || {
                match catch_unwind(AssertUnwindSafe(|| {
                    run_worker_thread(
                        provider,
                        commands_rx,
                        events_tx.clone(),
                        audio_tx,
                        worker_latest_frame,
                        worker_latest_gamepad,
                        worker_gamepad_pulses,
                        worker_input_edges,
                        worker_direct_video_output,
                        logs,
                    )
                })) {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        let message = format!("{error:#}");
                        // Saved before the app hears of it and tears down.
                        worker_startup.finish_error(
                            End::WorkerError,
                            ErrorClass::from_key(classify_error(&message)),
                        );
                        send_important_event(&events_tx, RtcWorkerEvent::Error(message));
                    }
                    Err(panic) => {
                        worker_startup.finish_error(End::WorkerPanic, ErrorClass::Other);
                        // Keep the real panic message (investigation: the
                        // generic text hid the actual failure cause).
                        let detail = panic
                            .downcast_ref::<&str>()
                            .map(|text| (*text).to_owned())
                            .or_else(|| panic.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "non-string panic payload".to_owned());
                        send_important_event(
                            &events_tx,
                            RtcWorkerEvent::Error(format!(
                                "RTC worker thread panicked: {detail}"
                            )),
                        );
                    }
                }
                logs.finish(crate::streaming::video::metrics::flush_csv_log);
            })
            .context("failed to spawn RTC worker thread")?;

        Ok(Self {
            logs,
            commands_tx,
            events_rx,
            audio_rx,
            latest_frame,
            latest_gamepad,
            gamepad_pulses,
            direct_video_output,
            last_stored_gamepad: Mutex::new(None),
            input_edges,
            startup,
        })
    }

    pub fn add_remote_candidate(&self, candidate: RTCIceCandidateInit) {
        send_lossy(
            &self.commands_tx,
            RtcWorkerCommand::AddRemoteCandidate(candidate),
        );
    }

    pub fn send_gamepad_frame(&self, frame: GamepadFrame) {
        let changed = self
            .last_stored_gamepad
            .lock()
            .map(|mut last| {
                let changed = last.as_ref() != Some(&frame);
                if changed {
                    *last = Some(frame.clone());
                }
                changed
            })
            .unwrap_or(true);
        if let Ok(mut latest) = self.latest_gamepad.lock() {
            let SampledGamepadFrame { mut changes, mut edges, .. } = latest.take().unwrap_or_default();
            if changed {
                changes.note(Instant::now());
            }
            if self.input_edges.load(Ordering::Relaxed) {
                edges.push(frame.clone(), Instant::now());
            }
            *latest = Some(SampledGamepadFrame { frame, changes, edges });
        }
        if changed {
            GAMEPAD_READY.notify_one();
        }
    }

    pub fn send_gamepad_pulse(&self, frame: GamepadFrame) {
        if let Ok(mut pulses) = self.gamepad_pulses.lock() {
            pulses.push_back(frame);
        }
    }

    pub fn send_pointer_event(&self, event: PointerEvent) {
        send_lossy(&self.commands_tx, RtcWorkerCommand::SendPointerEvent(event));
    }
}

impl Drop for RtcWorker {
    fn drop(&mut self) {
        eprintln!("rtc worker: handle dropped, sending Stop (TODO 16a breadcrumb)");
        // Flush the RAM-buffered metrics CSV log to ux0: at session end.
        // This is the ONLY ux0: write path; no filesystem I/O during the session.
        self.logs.finish(crate::streaming::video::metrics::flush_csv_log);
        // The worker saves it: it may still be busy negotiating.
        self.startup.end(End::AppStop);
        send_lossy(&self.commands_tx, RtcWorkerCommand::Stop);
    }
}

fn run_worker_thread<P: RtcWorkerProvider>(
    provider: P,
    commands_rx: Receiver<RtcWorkerCommand>,
    events_tx: SyncSender<RtcWorkerEvent>,
    audio_tx: SyncSender<Vec<Bytes>>,
    latest_frame: Arc<Mutex<Option<(u64, DecodedFrame)>>>,
    latest_gamepad: Arc<Mutex<Option<SampledGamepadFrame>>>,
    gamepad_pulses: Arc<Mutex<VecDeque<GamepadFrame>>>,
    input_edges: Arc<AtomicBool>,
    direct_video_output: Arc<DirectVideoOutput>,
    logs: super::session_logs::Owner,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("failed to build RTC worker runtime")?;

    runtime.block_on(async move {
        let startup = provider.startup();
        startup.stage(Stage::Peer);
        let (peer, backend) = provider.create_peer()?;
        let config = provider.session_config();
        let edges_on = config.quality.input_edges;
        input_edges.store(edges_on, Ordering::Relaxed);
        startup.stage(Stage::Socket);
        let mut session = RtcSession::new(peer, backend, config, direct_video_output, logs).await?;

        startup.stage(Stage::Offer);
        let offer = session.create_offer()?;
        startup.stage(Stage::Exchange);
        let answer_sdp =
            tokio::time::timeout(SDP_NEGOTIATION_TIMEOUT, provider.exchange_sdp(&offer))
                .await
                .context("timed out waiting for RTC SDP answer")??;
        startup.stage(Stage::Answer);
        session.set_remote_answer(answer_sdp)?;
        startup.stage(Stage::Running);
        #[cfg(target_os = "vita")]
        prioritize_rtc_thread();

        send_lossy(
            &events_tx,
            RtcWorkerEvent::Status {
                status: session.status.clone(),
            },
        );

        run_session(
            session,
            commands_rx,
            events_tx,
            audio_tx,
            latest_frame,
            latest_gamepad,
            gamepad_pulses,
            edges_on,
        )
        .await
    })
}

#[cfg(target_os = "vita")]
fn prioritize_rtc_thread() {
    let thread_id = unsafe { vitasdk_sys::sceKernelGetThreadId() };
    let affinity_result = unsafe {
        vitasdk_sys::sceKernelChangeThreadCpuAffinityMask(
            thread_id,
            vitasdk_sys::SCE_KERNEL_CPU_MASK_USER_1 as i32,
        )
    };
    crate::shell::power::note_thread_pin(
        "rtc",
        vitasdk_sys::SCE_KERNEL_CPU_MASK_USER_1,
        affinity_result,
        false,
    );
    if affinity_result < 0 {
        eprintln!("Failed to pin RTC thread to user CPU 1: {affinity_result:#x}");
    }

    let result = unsafe {
        sdl2::sys::SDL_SetThreadPriority(
            sdl2::sys::SDL_ThreadPriority::SDL_THREAD_PRIORITY_TIME_CRITICAL,
        )
    };
    if result < 0 {
        eprintln!("Failed to maximize RTC thread priority: {result}");
    }
}

/// This status reaches the screen: without the raw error in xHome Lab.
pub(super) fn pump_error_status(startup: &Startup, attempt: u32, error: &anyhow::Error) -> String {
    if startup.enabled() {
        format!("WebRTC pump error; retrying ({attempt})")
    } else {
        format!("WebRTC pump error; retrying ({attempt}): {error:#}")
    }
}

async fn run_session<B: super::session::RtcSessionBackend>(
    mut session: RtcSession<B>,
    commands_rx: Receiver<RtcWorkerCommand>,
    events_tx: SyncSender<RtcWorkerEvent>,
    audio_tx: SyncSender<Vec<Bytes>>,
    latest_frame: Arc<Mutex<Option<(u64, DecodedFrame)>>>,
    latest_gamepad: Arc<Mutex<Option<SampledGamepadFrame>>>,
    gamepad_pulses: Arc<Mutex<VecDeque<GamepadFrame>>>,
    edges_on: bool,
) -> Result<()> {
    // Input-edges experiment: states waiting for their own packet.
    let mut edges = Edges::default();
    let mut last_status = session.status.clone();
    let mut last_connection_state = session.connection_state;
    let mut last_server_video_size = session.backend.server_video_size();
    let mut consecutive_pump_errors = 0u32;
    let mut active_gamepad_pulse: Option<(GamepadFrame, Instant)> = None;
    let mut last_gamepad_sent: Option<(GamepadFrame, Instant)> = None;
    let mut last_service = Instant::now();

    loop {
        if !drain_commands(&mut session, &commands_rx) {
            eprintln!("rtc worker: Stop command or channel closed; closing session (TODO 16a breadcrumb)");
            let _ = session.close();
            session.startup.finish(End::AppStop);
            return Ok(());
        }
        let mut pulses = gamepad_pulses
            .lock()
            .map(|mut pulses| pulses.drain(..).collect::<Vec<_>>())
            .unwrap_or_default();
        // 0.5.12 latency probe: an automated Xbox-button press.
        if super::probe::poll_press(Instant::now()) {
            let menu = super::probe::BUTTON.load(std::sync::atomic::Ordering::Relaxed) == 1;
            pulses.push(GamepadFrame {
                nexus: if menu { 0.0 } else { 1.0 },
                menu: if menu { 1.0 } else { 0.0 },
                ..Default::default()
            });
        }
        let pulse_started = !pulses.is_empty();
        for frame in pulses {
            active_gamepad_pulse = Some((frame, Instant::now() + GAMEPAD_PULSE_DURATION));
        }

        let mut latest = latest_gamepad
            .lock()
            .ok()
            .and_then(|mut latest| latest.take());
        {
            use crate::streaming::video::metrics::METRICS;
            use std::sync::atomic::Ordering::Relaxed;
            let now = Instant::now();
            let gap = now.saturating_duration_since(last_service);
            last_service = now;
            METRICS.input_service_gap_max_us.fetch_max(gap.as_micros() as u64, Relaxed);
            if let Some((wait, merged)) = latest.as_ref().and_then(|s| s.changes.measured(now)) {
                METRICS.input_wait_max_us.fetch_max(wait.as_micros() as u64, Relaxed);
                METRICS.input_changes.fetch_add(1 + u64::from(merged), Relaxed);
                METRICS.input_merged.fetch_add(u64::from(merged), Relaxed);
                if wait >= Duration::from_micros(16_667) {
                    METRICS.input_wait_over_16ms.fetch_add(1, Relaxed);
                }
            }
        }
        if edges_on {
            if let Some(sampled) = &mut latest {
                edges.append(&mut sampled.edges);
            }
            if active_gamepad_pulse.is_some() {
                // The pulse owns the pad: as without the experiment, only the
                // newest state counts and nothing older is sent after it.
                if let Some(frame) = edges.take_newest() {
                    latest.get_or_insert_default().frame = frame;
                }
            }
        }
        if let Some((pulse, release_at)) = &active_gamepad_pulse {
            if Instant::now() >= *release_at {
                active_gamepad_pulse = None;
                // A pulse must have a distinct release packet even when normal controller input
                // is temporarily suppressed (for example, until Confirm is released).
                let sampled = latest.unwrap_or_default();
                send_sampled_gamepad_frame(&mut session, sampled, &mut last_gamepad_sent, true);
            } else if pulse_started || latest.is_some() {
                let mut sampled = latest.unwrap_or_default();
                // Guide/Nexus is currently the only pulsed input. Keep it asserted while normal
                // gamepad frames continue to flow instead of immediately overwriting the press.
                sampled.frame.nexus = sampled.frame.nexus.max(pulse.nexus);
                // 0.5.15: the latency probe may pulse Menu instead.
                sampled.frame.menu = sampled.frame.menu.max(pulse.menu);
                send_sampled_gamepad_frame(
                    &mut session,
                    sampled,
                    &mut last_gamepad_sent,
                    pulse_started,
                );
            }
        } else if edges_on {
            let last = last_gamepad_sent.as_ref().map(|(frame, _)| frame.clone());
            edges.send_next(Instant::now(), last.as_ref(), |frame| {
                let sampled = SampledGamepadFrame { frame: frame.clone(), ..Default::default() };
                send_sampled_gamepad_frame(&mut session, sampled, &mut last_gamepad_sent, false)
            });
        } else if let Some(sampled) = latest {
            send_sampled_gamepad_frame(&mut session, sampled, &mut last_gamepad_sent, false);
        }
        if edges.kept + edges.lost > 0 {
            use crate::streaming::video::metrics::METRICS;
            METRICS.input_edges_kept.fetch_add(std::mem::take(&mut edges.kept), Ordering::Relaxed);
            METRICS.input_edges_lost.fetch_add(std::mem::take(&mut edges.lost), Ordering::Relaxed);
        }

        let local_candidates = match session.pump().await {
            Ok(candidates) => {
                if consecutive_pump_errors > 0 {
                    consecutive_pump_errors = 0;
                    session.status = "WebRTC pump recovered".to_owned();
                }
                candidates
            }
            Err(error) => {
                consecutive_pump_errors = consecutive_pump_errors.saturating_add(1);
                session.status =
                    pump_error_status(&session.startup, consecutive_pump_errors, &error);
                eprintln!("{}", session.status);
                send_lossy(
                    &events_tx,
                    RtcWorkerEvent::Status {
                        status: session.status.clone(),
                    },
                );
                tokio::time::sleep(PUMP_ERROR_SLEEP).await;
                continue;
            }
        };
        if !local_candidates.is_empty() {
            send_lossy(
                &events_tx,
                RtcWorkerEvent::LocalCandidates(local_candidates),
            );
        }

        let audio_packets = std::mem::take(&mut session.audio.packets);
        if !audio_packets.is_empty() {
            send_audio(&audio_tx, audio_packets);
        }

        if let Some(frame) = session.video.latest_frame.take() {
            session.startup.image();
            if let Ok(mut latest) = latest_frame.lock() {
                *latest = Some(frame);
            }
        }

        if session.status != last_status || session.connection_state != last_connection_state {
            last_status = session.status.clone();
            last_connection_state = session.connection_state;
            send_lossy(
                &events_tx,
                RtcWorkerEvent::Status {
                    status: last_status.clone(),
                },
            );
        }

        let server_video_size = session.backend.server_video_size();
        if server_video_size != last_server_video_size
            && let Some((width, height)) = server_video_size
        {
            last_server_video_size = server_video_size;
            send_lossy(&events_tx, RtcWorkerEvent::VideoResolution(width, height));
        }

        if matches!(
            session.connection_state,
            RTCPeerConnectionState::Closed | RTCPeerConnectionState::Failed
        ) {
            eprintln!(
                "rtc worker: connection state {:?}, exiting pump loop (idle/screensaver stale-stream handling)",
                session.connection_state
            );
            // Both states reach the app as `Closed`, and neither says who ended
            // it: the summary keeps them apart.
            session.startup.finish(match session.connection_state {
                RTCPeerConnectionState::Failed => End::PeerFailed,
                _ => End::PeerClosed,
            });
            send_important_event(&events_tx, RtcWorkerEvent::Closed);
            return Ok(());
        }

        if session.receive_cut {
            // The RX channel may have more data even if the OS socket
            // is now empty. Inspect controls and resume without sleeping.
            continue;
        }
        tokio::select! {
            readable = session.transport.socket.readable() => {
                readable.context("failed waiting for WebRTC UDP socket")?;
            }
            _ = session.video.decoder.result_ready.notified() => {}
            _ = GAMEPAD_READY.notified() => {}
            _ = tokio::time::sleep(PUMP_SLEEP) => {}
        }
    }
}

fn send_sampled_gamepad_frame<B: super::session::RtcSessionBackend>(
    session: &mut RtcSession<B>,
    sampled: SampledGamepadFrame,
    last_sent: &mut Option<(GamepadFrame, Instant)>,
    force: bool,
) -> Sent {
    let now = Instant::now();
    let unchanged_and_fresh = last_sent.as_ref().is_some_and(|(previous, sent_at)| {
        *previous == sampled.frame && now.duration_since(*sent_at) < GAMEPAD_REFRESH_INTERVAL
    });
    if !force && unchanged_and_fresh {
        return Sent::Fresh;
    }
    let analog_only_too_soon = last_sent.as_ref().is_some_and(|(previous, sent_at)| {
        same_buttons(previous, &sampled.frame) && now.duration_since(*sent_at) < ANALOG_ONLY_MIN_GAP
    });
    if !force && analog_only_too_soon {
        return Sent::NotYet;
    }

    if session
        .backend
        .send_gamepad_frame(&mut session.peer, sampled.frame.clone(), force)
    {
        crate::streaming::video::metrics::METRICS
            .input_sent
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *last_sent = Some((sampled.frame, now));
        Sent::Yes
    } else {
        Sent::NotYet
    }
}

fn drain_commands<B: super::session::RtcSessionBackend>(
    session: &mut RtcSession<B>,
    commands_rx: &Receiver<RtcWorkerCommand>,
) -> bool {
    loop {
        match commands_rx.try_recv() {
            Ok(RtcWorkerCommand::AddRemoteCandidate(candidate)) => {
                let added = session.add_remote_candidate(candidate);
                session.startup.remote_added(added.is_ok());
                if let Err(error) = added {
                    if session.startup.enabled() {
                        eprintln!("Failed to add a remote ICE candidate");
                    } else {
                        eprintln!("Failed to add remote ICE candidate: {error:#}");
                    }
                }
            }
            Ok(RtcWorkerCommand::SendPointerEvent(event)) => {
                session.backend.send_pointer_event(&mut session.peer, event);
            }
            Ok(RtcWorkerCommand::Stop) | Err(TryRecvError::Disconnected) => return false,
            Err(TryRecvError::Empty) => return true,
        }
    }
}

/// Sends without blocking - a full or disconnected channel just drops the value, since every
/// event/command here is either superseded by the next tick or, for `Stop`, best-effort anyway.
fn send_lossy<T>(sender: &SyncSender<T>, value: T) {
    match sender.try_send(value) {
        Ok(()) | Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
    }
}

/// As `send_lossy`, counting what the app was too slow to take.
fn send_audio(sender: &SyncSender<Vec<bytes::Bytes>>, packets: Vec<bytes::Bytes>) {
    use crate::pipeline::recovery::lab51;
    if let Err(TrySendError::Full(lost)) = sender.try_send(packets) {
        let packets = lost.iter().filter(|packet| !packet.is_empty()).count();
        lab51::add(lab51::Key::AudioLocalDrop, packets as u64);
    }
}

/// `Closed`/`Error` must reach the app, but an UNBOUNDED blocking send can
/// wedge this whole worker thread when the app-side pump is suspended in
/// teardown (TODO 16a hang suspect). Retry with backoff for a bounded
/// window, then drop: a wedged-indefinitely worker is worse than a lost
/// terminal event the app is clearly not reading.
fn send_important_event(sender: &SyncSender<RtcWorkerEvent>, mut event: RtcWorkerEvent) {
    for _ in 0..200 {
        match sender.try_send(event) {
            Ok(()) => return,
            Err(TrySendError::Full(returned)) => event = returned,
            Err(TrySendError::Disconnected(_)) => return,
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    eprintln!("rtc worker: events channel still full after 2s; dropping terminal event");
}

/// An app handle without a worker thread: the test sends the events.
#[cfg(test)]
pub(super) fn detached_for_test(startup: Startup) -> (RtcWorker, SyncSender<RtcWorkerEvent>) {
    let (commands_tx, _) = sync_channel(1);
    let (events_tx, events_rx) = sync_channel(8);
    let (_, audio_rx) = sync_channel(1);
    let handle = RtcWorker {
        logs: super::session_logs::Owner::claim(),
        commands_tx,
        events_rx,
        audio_rx,
        latest_frame: Default::default(),
        latest_gamepad: Default::default(),
        gamepad_pulses: Default::default(),
        direct_video_output: Arc::new(DirectVideoOutput::new(960, 544)),
        last_stored_gamepad: Mutex::new(None),
        input_edges: Default::default(),
        startup,
    };
    (handle, events_tx)
}

/// Runs the session loop here while `play` uses the app's handle in another
/// thread; dropping the handle stops the loop.
#[cfg(test)]
pub(super) fn run_for_test<B: super::session::RtcSessionBackend>(
    session: RtcSession<B>,
    input_edges: bool,
    play: impl FnOnce(&RtcWorker) + Send + 'static,
) -> Result<()> {
    let (commands_tx, commands_rx) = sync_channel(8);
    let (events_tx, events_rx) = sync_channel(8);
    let (audio_tx, audio_rx) = sync_channel(8);
    let handle = RtcWorker {
        logs: super::session_logs::Owner::claim(),
        commands_tx,
        events_rx,
        audio_rx,
        latest_frame: Default::default(),
        latest_gamepad: Default::default(),
        gamepad_pulses: Default::default(),
        direct_video_output: Arc::new(DirectVideoOutput::new(960, 544)),
        last_stored_gamepad: Mutex::new(None),
        input_edges: Arc::new(AtomicBool::new(input_edges)),
        startup: session.startup.clone(),
    };
    let (frame, gamepad, pulses) = (
        Arc::clone(&handle.latest_frame),
        Arc::clone(&handle.latest_gamepad),
        Arc::clone(&handle.gamepad_pulses),
    );
    let player = std::thread::spawn(move || play(&handle));
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let result = runtime.block_on(run_session(
        session, commands_rx, events_tx, audio_tx, frame, gamepad, pulses, input_edges,
    ));
    player.join().expect("player thread");
    result
}
