//! Host checks for the production metrics paths. Run with --test-threads=1.
#![allow(dead_code, unused_imports)]
#[path = "../src/streaming/video/metrics.rs"]
mod metrics;
#[path = "../src/streaming/video/metrics_log.rs"]
mod metrics_log;
#[path = "../src/pipeline/clock/queue_delay.rs"]
mod queue_delay;
#[path = "../src/pipeline/recording_stats.rs"]
mod recording_stats;
#[path = "../src/pipeline/repair.rs"]
mod repair;
#[path = "../src/pipeline/xhome.rs"]
mod xhome;

mod streaming {
    pub mod video {
        pub(crate) use crate::{metrics, metrics_log};
        pub mod drain {
            pub fn begin_session() {}
            pub fn flush() {}
        }
    }
}
mod pipeline {
    pub mod clock {
        pub(crate) use crate::queue_delay;
    }
    pub mod recovery {
        pub fn flush() {}
        pub(crate) use crate::repair;
    }
    pub mod recording {
        pub(crate) use crate::recording_stats::Window;
    }
    pub(crate) use crate::xhome;
}
