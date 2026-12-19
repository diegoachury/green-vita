//! The production RTC receive path on a host: transport FIFO, session pump, RTP
//! assembly, deadlines, keyframe gate and metrics, with stand-ins for the
//! crates and for the hardware decoder.
//!
//! Single thread: the production statics are shared. probe.rs needs a version.
//! CARGO_PKG_VERSION=host rustc --edition=2024 --test tools/rtc_host_test.rs -o /tmp/rtc-host
//! /tmp/rtc-host --test-threads=1
#![allow(dead_code, unused_imports, unused_mut, unused_variables, async_fn_in_trait)]
extern crate self as anyhow;
extern crate self as bytes;
extern crate self as h264_reader;
extern crate self as rtc;
extern crate self as rtc_media;
extern crate self as rtcp;
extern crate self as tokio;

#[path = "rtc_host_stubs.rs"]
pub mod stubs;
pub use stubs::*;

#[path = "../src/pipeline/arrivals.rs"]
mod arrivals;
#[path = "../src/pipeline/auto_balancer.rs"]
mod auto_balancer;
#[path = "../src/pipeline/dashboard.rs"]
mod dashboard;
#[path = "../src/pipeline/downlink_lab.rs"]
mod downlink_lab;
#[path = "../src/pipeline/keyframe.rs"]
mod keyframe;
#[path = "../src/pipeline/media_clock.rs"]
mod media_clock;
#[path = "../src/pipeline/mkv.rs"]
mod mkv;
#[path = "../src/pipeline/recording.rs"]
mod recording;
#[path = "../src/pipeline/recovery.rs"]
mod recovery;
#[path = "../src/pipeline/xhome.rs"]
mod xhome;
#[path = "../src/pipeline/clock/queue_delay.rs"]
mod queue_delay;
#[path = "../src/pipeline/clock/send_time.rs"]
mod send_time;
#[path = "../src/pipeline/media/mod.rs"]
mod media_stage;
#[path = "../src/streaming/input.rs"]
mod input;
#[path = "../src/streaming/video/drain.rs"]
mod drain;
#[path = "../src/streaming/video/metrics.rs"]
mod metrics;
#[path = "../src/streaming/video/metrics_log.rs"]
mod metrics_log;

mod pipeline {
    pub(crate) use crate::media_stage as media;
    pub(crate) use crate::xhome::next_cap;
    pub(crate) use crate::{
        arrivals, auto_balancer, dashboard, downlink_lab, keyframe, media_clock, mkv, recording,
        recovery, xhome,
    };
    pub(crate) mod clock {
        pub(crate) use crate::{queue_delay, send_time};
    }
}
#[path = "../src/streaming/video/rtx_timing.rs"]
mod rtx_timing;
mod shell {
    pub mod power {
        pub fn note_thread_pin(_: &str, _: u32, _: i32, _: bool) {}
    }
}
pub const SCE_KERNEL_CPU_MASK_USER_ALL: u32 = 0;
extern crate self as vitasdk_sys;

mod streaming {
    pub(crate) use crate::input;
    pub(crate) mod video {
        pub(crate) use crate::{drain, metrics, metrics_log, rtx_timing};
        pub(crate) use metrics::video_performance_summary;
        pub(crate) const STREAM_WIDTH: u32 = 1280;
        pub(crate) const STREAM_HEIGHT: u32 = 720;
        pub(crate) const HW_OUTPUT_WIDTH: u32 = 960;
        pub(crate) const HW_OUTPUT_HEIGHT: u32 = 544;
        pub struct DecodedFrame;
        pub struct DirectVideoOutput;
        impl DirectVideoOutput {
            pub fn new(_: u32, _: u32) -> Self {
                Self
            }
        }
        #[derive(Clone, Copy)]
        pub struct DecoderConfig;
        pub(crate) use worker::VideoDecodeWorker;
        /// Records what the RTC thread submits and refuses what a test says.
        pub(crate) mod worker {
            use super::*;
            use std::sync::{Arc, Mutex};
            use std::time::Instant;
            pub(crate) static MICRO_JB_EVENTS: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            pub(crate) struct Submitted {
                pub ts: u32,
                pub data: Vec<u8>,
                pub idr: bool,
                pub accepted: bool,
                pub at: Instant,
            }
            #[derive(Default)]
            pub(crate) struct VideoDecodeWorker {
                pub(crate) latest_result: Arc<Mutex<Option<Result<DecodedFrame, String>>>>,
                pub(crate) result_ready: Arc<crate::sync::Notify>,
                pub(crate) log: Mutex<Vec<Submitted>>,
                pub(crate) refuse: Mutex<Vec<u32>>,
                pub(crate) lost: Mutex<Option<u32>>,
                pub(crate) resyncs: std::sync::atomic::AtomicU32,
            }
            impl VideoDecodeWorker {
                pub(crate) fn spawn(_: DecoderConfig, _: Arc<DirectVideoOutput>) -> anyhow::Result<Self> {
                    Ok(Self::default())
                }
                pub(crate) fn enable_xhome_idr_admission(&mut self) {}
                pub(crate) fn enable_safe_recovery(&self) {}
                pub(crate) fn submit_access_unit(&self, ts: u32, data: Vec<u8>, _: Option<u64>, idr: bool) -> bool {
                    let accepted = !self.refuse.lock().unwrap().contains(&ts);
                    self.log.lock().unwrap().push(Submitted { ts, data, idr, accepted, at: Instant::now() });
                    accepted
                }
                pub(crate) fn begin_resync(&self) {
                    self.resyncs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                pub(crate) fn reset_decoder(&self) {}
                pub(crate) fn take_lost_idr(&self) -> Option<u32> {
                    self.lost.lock().unwrap().take()
                }
            }
        }
    }
}

#[path = "../src/api/streaming/rtc/edges.rs"]
mod edges;
#[path = "../src/api/streaming/rtc/media.rs"]
mod media;
#[path = "../src/api/streaming/rtc/probe.rs"]
mod probe;
#[path = "../src/api/streaming/rtc/reception_stats.rs"]
mod reception_stats;
#[path = "../src/api/streaming/rtc/rtp.rs"]
mod receiver;
#[path = "../src/api/streaming/rtc/service.rs"]
mod service;
#[path = "../src/api/streaming/rtc/session.rs"]
mod session;
#[path = "../src/api/streaming/rtc/transport.rs"]
mod transport;
#[path = "../src/api/streaming/rtc/worker.rs"]
mod worker;
mod twcc {
    pub(crate) use crate::{arrival_time_map, recorder};
}
#[path = "../src/api/streaming/rtc/twcc/arrival_time_map.rs"]
mod arrival_time_map;
#[path = "../src/api/streaming/rtc/twcc/recorder.rs"]
mod recorder;
mod peer {
    pub(crate) use crate::stubs::Peer as FeedbackPeer;
}
mod ice {
    use super::*;
    use std::net::SocketAddr;
    pub fn add_host_candidate(_: &mut Peer, _: u16, _: &str) -> Result<SocketAddr> {
        unreachable!("tests do not bind")
    }
    pub fn add_srflx_candidate(_: &mut Peer, _: SocketAddr, _: SocketAddr, _: &str) -> Result<()> {
        Ok(())
    }
    pub async fn discover_server_reflexive_candidate(
        _: &net::UdpSocket,
        _: SocketAddr,
        _: &str,
    ) -> Result<Option<SocketAddr>> {
        Ok(None)
    }
    pub fn local_candidate(_: &mut Peer, _: String, _: Option<String>) -> Result<()> {
        Ok(())
    }
}
mod api {
    pub(crate) mod streaming {
        pub(crate) use crate::xhome::Profile as VideoQuality;
        pub(crate) mod rtc {
            pub(crate) use crate::receiver as rtp;
            pub(crate) use crate::{media, peer, probe, reception_stats, session, transport, twcc, worker};
        }
    }
}

#[cfg(test)]
#[path = "rtc_session_tests.rs"]
mod rtc_session_tests;
