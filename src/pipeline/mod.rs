/// `pipeline` — pure, host-testable components of the refactored video pipeline
/// (see RENDERING-PIPELINE-ARCHITECTURE-PROPOSITION.md §12).
///
/// Stages land incrementally; `#[allow(dead_code)]` on the crate-root module is
/// removed as wiring completes.
///
/// Clock model (§4, §16.3): RTP-timestamp gradient + abs-send-time with a
/// FIXED 64-second-wrap parser (24-bit 6.18 fixed-point SECONDS). No SR/RR
/// based clock — the console sends no RTCP at all.
///
/// Telemetry is first-class and allocation-free: fixed-size per-frame records
/// in a single-producer single-consumer lock-free ring.

pub mod arrivals;
pub mod auto_balancer;
pub mod dashboard;
pub mod downlink_lab;
pub mod xhome;
pub(crate) use xhome::next_cap;
pub mod clock;
pub mod decode;
pub(crate) mod keyframe;
pub mod media;
pub(crate) mod media_clock;
pub mod mkv;
pub mod recording;
pub(crate) mod recovery;
pub(crate) mod startup;
pub mod telemetry;