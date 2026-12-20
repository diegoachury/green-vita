use crate::Stream;
use crate::api::streaming::PlaybackBackendEvent;
use crate::api::streaming::rtc::worker::{RtcWorker, RtcWorkerEvent};
use crate::api_xbox::streaming::rtc::worker;
use crate::app::error_classify::classify_error;
use crate::jobs::{PollJob, poll_job};
use crate::pipeline::startup::{End, ErrorClass, Poll, Post, Source, Startup};
use crate::streaming::input::{GamepadFrame, PointerEvent};
use crate::streaming::video::{DecodedFrame, DirectVideoOutput};
use anyhow::Result;
use bytes::Bytes;
use rtc::peer_connection::transport::RTCIceCandidateInit;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

// Declared here (not in `mod.rs`) so the std-only policy stays a single file
// that also builds on its own with `rustc --test`.
#[path = "ice_repost.rs"]
mod ice_repost;
use ice_repost::{IceRepost, PostFailure, Verdict};

const STREAM_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);

pub(crate) struct XboxStreamingBackend {
    stream: Stream,
    worker: RtcWorker,
    ice_next_poll_at: Instant,
    remote_ice_candidates: HashSet<String>,
    local_ice: IceRepost<RTCIceCandidateInit>,
    ice_post_job: Option<JoinHandle<Result<()>>>,
    ice_poll_job: Option<JoinHandle<Result<Option<Vec<RTCIceCandidateInit>>>>>,
    keepalive_next_at: Instant,
    keepalive_job: Option<JoinHandle<Result<serde_json::Value>>>,
    /// xHome Lab: start-up summary of this attempt. When it is on, what this
    /// file logs or shows is closed text: no names, addresses or raw errors.
    startup: Startup,
}

impl XboxStreamingBackend {
    pub(crate) fn start(
        stream: Stream,
        request_60fps: bool,
        quality: crate::api::streaming::VideoQuality,
        recording: crate::pipeline::recording::Feed,
    ) -> Result<Self> {
        // Re-publication after a failed POST is limited to home-console sessions.
        let home = ice_repost::is_xhome_session_path(&stream.session_path());
        let local_ice = IceRepost::new(home);
        let startup = Startup::new(home, option_env!("XHOME_LAB") == Some("1"));
        let worker = worker::spawn(
            stream.clone(),
            request_60fps,
            quality,
            recording,
            startup.clone(),
        )?;
        Ok(Self {
            stream,
            worker,
            ice_next_poll_at: Instant::now(),
            remote_ice_candidates: HashSet::new(),
            local_ice,
            ice_post_job: None,
            ice_poll_job: None,
            keepalive_next_at: Instant::now(),
            keepalive_job: None,
            startup,
        })
    }

    /// Neutral message for a peer that ended before the first picture.
    pub(crate) fn closed_screen(&self) -> Option<(&'static str, String)> {
        self.startup.closed_screen()
    }

    #[cfg(test)]
    pub(crate) fn startup_for_test(&self) -> Startup {
        self.startup.clone()
    }

    /// Neutral message for a worker error.
    pub(crate) fn error_screen(&self) -> Option<(&'static str, String)> {
        self.startup.error_screen()
    }

    pub(crate) fn try_recv_event(&mut self) -> Option<PlaybackBackendEvent> {
        loop {
            match self.worker.events_rx.try_recv().ok()? {
                RtcWorkerEvent::LocalCandidates(candidates) => {
                    self.local_ice.push(candidates);
                }
                RtcWorkerEvent::Status { status } => {
                    return Some(PlaybackBackendEvent::Status(status));
                }
                RtcWorkerEvent::VideoResolution(width, height) => {
                    return Some(PlaybackBackendEvent::VideoResolution(width, height));
                }
                RtcWorkerEvent::Closed => return Some(PlaybackBackendEvent::Closed),
                RtcWorkerEvent::Error(message) => {
                    // Investigation: persist the real error on-device (the UI
                    // only surfaces a generic "stream session entered an error
                    // state"), appended so repeated attempts are all kept.
                    use std::io::Write as _;
                    // The raw text may quote the service's answer.
                    let message = self.startup.error_line().unwrap_or(message);
                    // Only persist the sanitized Lab startup classification.
                    if self.startup.enabled()
                        && let Ok(mut file) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(crate::identity::data_path!("/worker-error.log"))
                    {
                        let _ = writeln!(file, "{message}");
                    }
                    return Some(PlaybackBackendEvent::Error(message));
                }
            }
        }
    }

    pub(crate) fn try_recv_audio_packets(&self) -> Option<Vec<Bytes>> {
        self.worker.audio_rx.try_recv().ok()
    }

    pub(crate) fn take_latest_frame(&self) -> Option<(u64, DecodedFrame)> {
        self.worker.latest_frame.lock().ok()?.take()
    }

    pub(crate) fn direct_video_output(&self) -> Arc<DirectVideoOutput> {
        Arc::clone(&self.worker.direct_video_output)
    }

    pub(crate) fn send_gamepad_frame(&self, frame: GamepadFrame) {
        self.worker.send_gamepad_frame(frame);
    }

    pub(crate) fn send_gamepad_pulse(&self, frame: GamepadFrame) {
        self.worker.send_gamepad_pulse(frame);
    }

    pub(crate) fn send_pointer_event(&self, event: PointerEvent) {
        self.worker.send_pointer_event(event);
    }

    pub(crate) async fn maintain(&mut self) -> Option<String> {
        self.post_local_ice().await;
        self.poll_remote_ice().await;
        self.keep_alive().await
    }

    pub(crate) fn description(&self) -> String {
        if self.startup.enabled() {
            return "xHome Lab session".to_owned();
        }
        format!("xCloud session {}", self.stream.session_id)
    }

    pub(crate) async fn stop(mut self) -> Result<()> {
        // No candidate may be published once the session is being deleted.
        self.cancel_ice_post();
        let session_id = self.stream.session_id.clone();
        // Teardown breadcrumb (TODO 16a): the MS API DELETE is the only
        // awaited network call in teardown (bounded 10 s by REQUEST_TIMEOUT);
        // this pair proves it when reading a hang repro log.
        let started = std::time::Instant::now();
        let private = self.startup.enabled();
        if private {
            eprintln!("stream teardown: DELETE session...");
        } else {
            eprintln!("stream teardown: DELETE session {session_id}...");
        }
        let response = match self.stream.stop().await {
            Ok(response) => response,
            Err(error) => {
                let elapsed = started.elapsed().as_millis();
                if private {
                    eprintln!("stream teardown: session DELETE failed after {elapsed} ms");
                    anyhow::bail!("session DELETE failed");
                }
                eprintln!("stream teardown: session DELETE failed after {elapsed} ms: {error:#}");
                return Err(error);
            }
        };
        let elapsed = started.elapsed().as_millis();
        if private {
            eprintln!("stream teardown: session DELETE ok in {elapsed} ms");
        } else {
            eprintln!("stream teardown: session DELETE ok in {elapsed} ms: {response}");
        }
        Ok(())
    }

    async fn post_local_ice(&mut self) {
        if let Some(job) = self.ice_post_job.take() {
            match poll_job(job).await {
                PollJob::Pending(job) => {
                    self.ice_post_job = Some(job);
                    return;
                }
                PollJob::Done(Ok(())) => {
                    self.startup.post_settled(Post::Ok);
                    self.local_ice.on_success();
                }
                PollJob::Done(Err(error)) => {
                    let failure = classify_post_failure(&error);
                    let verdict = self.local_ice.on_failure(failure, Instant::now());
                    let class = error_class(&error);
                    self.startup.post_settled(match verdict {
                        Verdict::Requeued { .. } => Post::Retry(class),
                        Verdict::Dropped { .. } => Post::Dropped(class),
                    });
                    let error = self.loggable(&error);
                    match verdict {
                        Verdict::Requeued { attempt, delay } => eprintln!(
                            "Local ICE candidates never left the device; retry {attempt} in {} ms: {error}",
                            delay.as_millis()
                        ),
                        Verdict::Dropped { count, reason } => eprintln!(
                            "Failed to post local ICE candidates ({count} released, {reason:?}): {error}"
                        ),
                    }
                }
            }
        }

        // The policy keeps the batch until the POST settles; the job gets a copy.
        let Some(batch) = self.local_ice.take_batch(Instant::now()) else {
            return;
        };
        let candidates: Vec<RTCIceCandidateInit> = batch.iter().map(copy_candidate).collect();
        let count = candidates.len();
        self.startup.post_started(count);
        let stream = self.stream.clone();
        self.ice_post_job = Some(tokio::spawn(async move {
            stream.post_ice_candidates(candidates).await?;
            eprintln!("Posted {count} local ICE candidate(s) to xCloud");
            Ok(())
        }));
    }

    /// Stops an in-flight publication. Retries are only ever started from
    /// `maintain`, so with the job aborted nothing can be posted afterwards.
    fn cancel_ice_post(&mut self) {
        if let Some(job) = self.ice_post_job.take() {
            job.abort();
        }
    }

    async fn poll_remote_ice(&mut self) {
        if let Some(job) = self.ice_poll_job.take() {
            match poll_job(job).await {
                PollJob::Pending(job) => self.ice_poll_job = Some(job),
                PollJob::Done(result) => {
                    self.startup.poll_settled(match &result {
                        Ok(Some(candidates)) if !candidates.is_empty() => Poll::Candidates,
                        Ok(_) => Poll::Empty,
                        Err(error) => Poll::Failed(error_class(error)),
                    });
                    let response = result.unwrap_or_else(|error| {
                        let error = self.loggable(&error);
                        eprintln!("Failed to poll remote ICE candidates: {error}");
                        None
                    });
                    for candidate in response.into_iter().flatten() {
                        let key = format!(
                            "{}|{}|{}",
                            candidate.candidate,
                            candidate.sdp_mid.as_deref().unwrap_or(""),
                            candidate.sdp_mline_index.unwrap_or(0)
                        );
                        if self.remote_ice_candidates.insert(key) {
                            self.startup.candidate(Source::Polled, &candidate.candidate);
                            if !self.startup.enabled() {
                                eprintln!("Remote ICE candidate: {}", candidate.candidate);
                            }
                            self.worker.add_remote_candidate(candidate);
                        }
                    }
                }
            }
        }

        if Instant::now() < self.ice_next_poll_at || self.ice_poll_job.is_some() {
            return;
        }

        let stream = self.stream.clone();
        self.ice_next_poll_at = Instant::now() + Duration::from_secs(1);
        let startup = self.startup.clone();
        self.startup.poll_started();
        self.ice_poll_job = Some(tokio::spawn(async move {
            stream.poll_ice_candidates(&startup).await
        }));
    }

    /// The error as logs may show it.
    fn loggable(&self, error: &anyhow::Error) -> String {
        if self.startup.enabled() {
            "details withheld".to_owned()
        } else {
            format!("{error:#}")
        }
    }

    async fn keep_alive(&mut self) -> Option<String> {
        if let Some(job) = self.keepalive_job.take() {
            match poll_job(job).await {
                PollJob::Pending(job) => {
                    self.keepalive_job = Some(job);
                    return None;
                }
                PollJob::Done(Ok(response)) => {
                    if let Some(code) = response.get("code").and_then(serde_json::Value::as_str)
                        && matches!(code, "SessionNotActive" | "SessionNotFound")
                    {
                        self.startup.end(End::ServiceInactive);
                        return Some(code.to_owned());
                    }
                }
                PollJob::Done(Err(error)) => {
                    let error = self.loggable(&error);
                    eprintln!("Failed to send xCloud keepalive: {error}");
                }
            }
        }

        if Instant::now() < self.keepalive_next_at {
            return None;
        }
        self.keepalive_next_at = Instant::now() + STREAM_KEEPALIVE_INTERVAL;

        let stream = self.stream.clone();
        self.keepalive_job = Some(tokio::spawn(async move { stream.send_keepalive().await }));
        None
    }
}

impl Drop for XboxStreamingBackend {
    fn drop(&mut self) {
        self.cancel_ice_post();
    }
}

fn error_class(error: &anyhow::Error) -> ErrorClass {
    ErrorClass::from_key(classify_error(&format!("{error:#}")))
}

/// Only a failure to establish the connection (DNS, TCP or TLS) proves that
/// the POST never left the device. The request timeout, an HTTP status, a
/// body or decode error, the service's error envelope and a cancelled or
/// panicked task all stay ambiguous: the service may hold the candidates.
fn classify_post_failure(error: &anyhow::Error) -> PostFailure {
    let never_connected = error
        .chain()
        .filter_map(|cause| cause.downcast_ref::<reqwest::Error>())
        .any(|cause| cause.is_connect());
    if never_connected {
        PostFailure::NotSent
    } else {
        PostFailure::Ambiguous
    }
}

/// Field-by-field copy, so nothing here depends on the type deriving `Clone`.
fn copy_candidate(candidate: &RTCIceCandidateInit) -> RTCIceCandidateInit {
    RTCIceCandidateInit {
        candidate: candidate.candidate.clone(),
        sdp_mid: candidate.sdp_mid.clone(),
        sdp_mline_index: candidate.sdp_mline_index,
        username_fragment: candidate.username_fragment.clone(),
        url: candidate.url.clone(),
    }
}
