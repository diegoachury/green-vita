//! Standalone tests for the recording path, independent of VitaSDK.
#![allow(dead_code)]
#[path="../src/pipeline/dashboard.rs"]
mod dashboard;
mod pipeline { pub(crate) use crate::dashboard; }
#[path = "../src/pipeline/mkv.rs"]
mod mkv;
#[path = "../src/pipeline/recording.rs"]
mod recording;

#[path = "../src/identity.rs"]
mod identity;
