//! greenvita-51: the production audio path on a host, end to end. Real here:
//! AudioRtp with its loss tracker, the rtc-media reorder buffer, the decode
//! worker, AudioRenderer, the lab51 markers and libopus. Simulated: the network,
//! the clock, the recorder's end of the feed, and SDL, which takes 1024 samples
//! at a time. The sound is synthetic; nothing is played, sent or kept.
//!
//! Needs rtc-media, rtc-rtp and bytes as rlibs and a static libopus. Run it from
//! an empty folder: it writes the markers there. Without arguments it runs the
//! cases of AudioRenderer alone and compares the two reorder buffers. With
//! `seconds seeds network` (0 to 16) it plays that network and prints CSV. Panics
//! if a check fails. AUDIO_OTHER_WINDOW=1, for a copy of the sources where the
//! variant waits less than 80 ms, reports the packets it loses instead. tools/audio_rtp_tests.rs has the cases that need no library.
#![allow(dead_code, unused_imports, clashing_extern_declarations)]
extern crate self as anyhow;
extern crate self as rtc;
extern crate self as sdl2;

use bytes::Bytes;
use recovery::{lab51, stream51::{self, Count}};
pub use rtc_rtp as rtp;
use rtc_rtp::Packet;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[path = "../src/pipeline/recovery.rs"]
mod recovery;
#[path = "../src/streaming/audio.rs"]
mod player;
/// What rtp.rs gives its audio module. `same_limits` checks the two numbers.
#[path = "../src/api/streaming/rtc"]
mod receiver {
    use rtc::rtp::codec::opus::OpusPacket;
    use rtc_media::io::sample_builder::SampleBuilder;
    const MAX_PENDING_AUDIO_PACKETS: usize = 32;
    const AUDIO_MAX_LATE_PACKETS: u16 = 32;
    #[path = "audio_rtp.rs"]
    mod audio_rtp;
    pub(super) use audio_rtp::AudioRtp;
}
mod pipeline {
    pub(crate) use crate::recovery;
    pub(crate) mod recording {
        /// Keeps what would reach the file.
        #[derive(Clone, Default)]
        pub(crate) struct Feed(pub std::rc::Rc<std::cell::RefCell<Vec<(u32, Vec<u8>)>>>);
        impl Feed {
            pub(crate) fn audio(&self, ts: u32, data: &[u8]) {
                self.0.borrow_mut().push((ts, data.to_vec()));
            }
        }
    }
}
mod streaming {
    pub(crate) mod video {
        pub(crate) mod metrics {
            pub(crate) struct Metrics {
                pub audio_queue_ms: std::sync::atomic::AtomicU64,
            }
            pub(crate) static METRICS: Metrics =
                Metrics { audio_queue_ms: std::sync::atomic::AtomicU64::new(0) };
        }
    }
}
/// For anyhow, and the reorder buffer of the other host tests: `same_buffer`.
#[path = "rtc_host_stubs.rs"]
pub mod stubs;
pub use stubs::{Context, Error, Result};

// ---- SDL ---------------------------------------------------------------------------
#[derive(Default)]
struct Device {
    queue: VecDeque<i16>,
    playing: bool,
    /// Everything queued, in order, when the test asks for it.
    heard: Option<Vec<i16>>,
    /// Calls to `queue_audio`: one per packet decoded.
    calls: usize,
    cleared: u64,
}
thread_local!(static DEVICE: RefCell<Device> = RefCell::default());
impl Device {
    fn callback(&mut self) {
        if self.playing {
            let n = self.queue.len().min(2_048);
            self.queue.drain(..n);
        }
    }
}
pub struct AudioSubsystem;
impl AudioSubsystem {
    pub fn open_queue(&self, _: Option<&str>, _: &audio::AudioSpecDesired) -> Result<audio::AudioQueue<i16>, String> {
        Ok(audio::AudioQueue(Default::default()))
    }
}
pub mod audio {
    use super::DEVICE;
    pub struct AudioSpecDesired {
        pub freq: Option<i32>,
        pub channels: Option<u8>,
        pub samples: Option<u16>,
    }
    pub struct AudioSpec {
        pub freq: i32,
        pub channels: u8,
    }
    pub struct AudioQueue<T>(pub std::marker::PhantomData<T>);
    impl AudioQueue<i16> {
        pub fn spec(&self) -> AudioSpec {
            AudioSpec { freq: 48_000, channels: 2 }
        }
        pub fn size(&self) -> u32 {
            DEVICE.with_borrow(|d| d.queue.len() as u32 * 2)
        }
        pub fn queue_audio(&self, samples: &[i16]) -> Result<(), String> {
            DEVICE.with_borrow_mut(|d| {
                d.queue.extend(samples);
                d.calls += 1;
                if let Some(heard) = &mut d.heard {
                    heard.extend(samples);
                }
            });
            Ok(())
        }
        pub fn clear(&self) {
            DEVICE.with_borrow_mut(|d| d.cleared += std::mem::take(&mut d.queue).len() as u64);
        }
        pub fn pause(&self) {
            DEVICE.with_borrow_mut(|d| d.playing = false);
        }
        pub fn resume(&self) {
            DEVICE.with_borrow_mut(|d| d.playing = true);
        }
    }
}

// ---- libopus, called directly: the reference -------------------------------------------
enum Opaque {}
unsafe extern "C" {
    fn opus_encoder_create(rate: i32, channels: i32, application: i32, error: *mut i32) -> *mut Opaque;
    fn opus_encode(e: *mut Opaque, pcm: *const i16, samples: i32, out: *mut u8, room: i32) -> i32;
    fn opus_encoder_destroy(e: *mut Opaque);
    #[link_name = "opus_decoder_create"]
    fn decoder_create(rate: i32, channels: i32, error: *mut i32) -> *mut Opaque;
    #[link_name = "opus_decode"]
    fn decode(d: *mut Opaque, data: *const u8, len: i32, pcm: *mut i16, samples: i32, fec: i32) -> i32;
    #[link_name = "opus_decoder_destroy"]
    fn decoder_destroy(d: *mut Opaque);
    fn opus_get_version_string() -> *const std::ffi::c_char;
}
const BLOCK: usize = 960;

fn encode(packets: usize) -> Vec<Bytes> {
    encode_blocks(packets, BLOCK)
}
fn encode_blocks(packets: usize, block: usize) -> Vec<Bytes> {
    let mut error = 0;
    // SAFETY: one encoder, used and destroyed here, with buffers of the sizes given.
    unsafe {
        let e = opus_encoder_create(48_000, 2, 2049, &mut error);
        assert_eq!(error, 0);
        let mut noise = 1u32;
        let out = (0..packets).map(|p| {
            let pcm: Vec<i16> = (0..block).flat_map(|i| {
                let t = (p * block + i) as f64 / 48_000.;
                let note = 220. * (1. + (t * 2.).floor() % 5. / 4.);
                let tone = (t * note * std::f64::consts::TAU).sin() * (0.6 + 0.4 * (t * 7.).sin());
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = f64::from(noise >> 16) / 65_536. - 0.5;
                [(tone * 9_000. + hiss * 900.) as i16, (tone * 7_000. - hiss * 900.) as i16]
            }).collect();
            let mut buf = [0u8; 1_500];
            let n = opus_encode(e, pcm.as_ptr(), block as i32, buf.as_mut_ptr(), 1_500);
            assert!(n > 2);
            Bytes::copy_from_slice(&buf[..n as usize])
        }).collect();
        opus_encoder_destroy(e);
        out
    }
}

/// What libopus says for these packets; None is a lost block.
struct Reference {
    pcm: Vec<i16>,
    decode_ns: Vec<u64>,
    conceal_ns: Vec<u64>,
}
fn reference<'a>(packets: impl Iterator<Item = Option<&'a [u8]>>) -> Reference {
    let mut out = Reference { pcm: vec![], decode_ns: vec![], conceal_ns: vec![] };
    let mut error = 0;
    let mut pcm = [0i16; 5_760 * 2];
    // SAFETY: one decoder, used and destroyed here; pcm holds the longest packet.
    unsafe {
        let d = decoder_create(48_000, 2, &mut error);
        assert_eq!(error, 0);
        for packet in packets {
            let t = Instant::now();
            let n = match packet {
                Some(p) => decode(d, p.as_ptr(), p.len() as i32, pcm.as_mut_ptr(), 5_760, 0),
                None => decode(d, std::ptr::null(), 0, pcm.as_mut_ptr(), BLOCK as i32, 0),
            };
            let ns = t.elapsed().as_nanos() as u64;
            if packet.is_some() { out.decode_ns.push(ns) } else { out.conceal_ns.push(ns) }
            assert_eq!(n, BLOCK as i32);
            out.pcm.extend(&pcm[..BLOCK * 2]);
        }
        decoder_destroy(d);
    }
    out
}

// ---- the trial -------------------------------------------------------------------------
#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Control,
    Observe,
    Plc,
    /// `audio51.on` alone, without `observe51.on`.
    Fill,
}
fn select(mode: Mode) {
    let dir = std::path::Path::new("ux0:data/greenvita-lab");
    std::fs::create_dir_all(dir).unwrap();
    for (name, on) in [("observe51.on", matches!(mode, Mode::Observe | Mode::Plc)), ("plc51.on", mode == Mode::Plc), ("audio51.on", mode == Mode::Fill)] {
        let _ = std::fs::remove_file(dir.join(name));
        if on {
            std::fs::write(dir.join(name), "").unwrap();
        }
    }
    lab51::start(true, true);
    stream51::start(true);
    assert_eq!((lab51::enabled(), lab51::plc(), lab51::audio()),
        (matches!(mode, Mode::Observe | Mode::Plc), mode == Mode::Plc, mode == Mode::Fill));
}

struct Random(u32);
impl Random {
    fn below(&mut self, n: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (self.0 >> 8) % n
    }
}
#[derive(Clone, Copy)]
struct Network {
    name: &'static str,
    /// Starts of a loss, per thousand packets.
    loss: u32,
    burst: u32,
    /// Extra delay of each packet, up to this, in ms. Over 20 it reorders.
    jitter: u32,
    /// Per thousand packets, those held back `late_ms` more.
    late: u32,
    late_ms: u64,
}
/// (arrival in us, index), in order of arrival.
fn journey(net: Network, seed: u32, packets: usize) -> (Vec<(u64, usize)>, usize) {
    let (mut random, mut missing, mut lost) = (Random(seed * 7_919), 0, 0);
    let mut out = vec![];
    for i in 0..packets {
        let mut delay = u64::from(random.below(net.jitter * 1_000 + 1));
        if net.late > 0 && i >= 50 && i + 50 < packets && random.below(1_000) < net.late {
            delay += net.late_ms * 1_000;
        }
        if missing == 0 && i >= 50 && i + 50 < packets && random.below(1_000) < net.loss {
            missing = net.burst;
        }
        if missing > 0 {
            missing -= 1;
            lost += 1;
        } else {
            out.push((i as u64 * 20_000 + delay, i));
        }
    }
    out.sort();
    (out, lost)
}

/// Jobs the worker has finished, and those the player has taken back.
fn decoded() -> usize {
    stream51::get(Count::AudioDecoded) as usize
}
fn taken() -> usize {
    DEVICE.with_borrow(|d| d.calls) + stream51::get(Count::AudioFillUnused) as usize
}
/// The decoder is a real thread: let it do its work before time moves on. The
/// player is not called, so it cannot ask for more. The worker stops at 8 blocks
/// that nobody has taken.
fn settle(sent: usize) {
    let jobs = sent + stream51::get(Count::AudioFillAsked) as usize;
    let patience = Instant::now() + Duration::from_secs(10);
    while decoded() < jobs.min(taken() + 8) {
        assert!(Instant::now() < patience, "the decode worker stopped answering");
        std::thread::yield_now();
    }
}

#[derive(Default)]
struct Outcome {
    delivered: Vec<Bytes>,
    heard: Vec<i16>,
    /// Length and hash of `heard`, which is let go once libopus has agreed.
    sound: (usize, u64),
    recorded: Vec<(u32, Vec<u8>)>,
    counts: BTreeMap<&'static str, i64>,
    depth_ms: Vec<u64>,
    fill_ms: u64,
    owed_max_ms: u64,
    /// Median depth of the last tenth, in order of time: `depth_ms` gets sorted.
    final_ms: u64,
    empties: u32,
    silence_us: u64,
    clears: u32,
    receive_ns: Vec<u64>,
    held_us: u64,
}
const FIRST_SEQ: u16 = 65_300;
const FIRST_TS: u32 = u32::MAX - 100_000;

fn play(mode: Mode, sound: &[Bytes], arrivals: &[(u64, usize)]) -> Outcome {
    select(mode);
    DEVICE.with_borrow_mut(|d| *d = Device { heard: Some(vec![]), ..Default::default() });
    let mut out = Outcome::default();
    let mut rtp = receiver::AudioRtp::new(48_000, 111);
    let mut renderer = player::AudioRenderer::new(&AudioSubsystem).unwrap();
    let mut batch: Vec<Bytes> = vec![];
    let mut came: HashMap<u32, u64> = HashMap::new();
    let mut arrivals = arrivals.iter().peekable();
    let (mut callback, mut begun, mut queued) = (0u64, false, 0);
    let end = sound.len() as u64 * 20_000;
    // The app takes audio once per picture.
    for frame in 0..end * 60 / 1_000_000 {
        let now = frame * 1_000_000 / 60;
        while callback <= now {
            DEVICE.with_borrow_mut(|d| {
                if begun && (!d.playing || d.queue.is_empty()) {
                    out.silence_us += 21_333;
                }
                d.callback();
            });
            callback += 21_333;
        }
        while let Some(&&(at, i)) = arrivals.peek().filter(|(at, _)| *at <= now) {
            arrivals.next();
            let mut packet = Packet::default();
            packet.header.payload_type = 111;
            packet.header.ssrc = 5;
            packet.header.sequence_number = FIRST_SEQ.wrapping_add(i as u16);
            packet.header.timestamp = FIRST_TS.wrapping_add(i as u32 * 960);
            packet.payload = sound[i].clone();
            let t = Instant::now();
            let before = rtp.recording.0.borrow().len();
            rtp.receive(packet, &mut batch);
            out.receive_ns.push(t.elapsed().as_nanos() as u64);
            came.insert(FIRST_TS.wrapping_add(i as u32 * 960), at);
            for (ts, _) in &rtp.recording.0.borrow()[before..] {
                out.held_us = out.held_us.max(at - came[ts]);
            }
        }
        out.depth_ms.push(DEVICE.with_borrow(|d| d.queue.len() as u64 / 96));
        let packets = std::mem::take(&mut batch);
        out.delivered.extend(packets.iter().cloned());
        let sent = packets.iter().filter(|p| !p.is_empty()).count();
        let was_playing = DEVICE.with_borrow(|d| d.playing);
        let cleared = DEVICE.with_borrow(|d| d.cleared);
        let dry = DEVICE.with_borrow(|d| d.queue.is_empty());
        renderer.submit_packets(packets);
        // Once per picture, as in the app: what is decoded now is taken in the next.
        queued += sent;
        settle(queued);
        out.empties += u32::from(was_playing && dry);
        out.clears += u32::from(DEVICE.with_borrow(|d| d.cleared) > cleared);
        begun |= DEVICE.with_borrow(|d| d.playing);
    }
    while taken() < decoded() {
        out.empties += u32::from(DEVICE.with_borrow(|d| d.playing && d.queue.is_empty()));
        renderer.submit_packets(vec![]);
        settle(queued);
    }
    out.final_ms = pct(&mut out.depth_ms[out.depth_ms.len() * 9 / 10..].to_vec(), 50);
    out.heard = DEVICE.with_borrow_mut(|d| d.heard.take().unwrap());
    out.recorded = rtp.recording.0.take();
    assert_eq!(stream51::get(Count::AudioEmpty), u64::from(out.empties));
    out.fill_ms = stream51::get(Count::AudioFillMs);
    out.owed_max_ms = stream51::get(Count::AudioOwedMaxMs);
    out.counts = lab51::take().columns().into_iter().collect();
    out
}
fn pct(values: &mut [u64], p: usize) -> u64 {
    values.sort_unstable();
    values.get((values.len() * p).div_ceil(100).saturating_sub(1)).copied().unwrap_or(0)
}

/// rtp.rs declares the same numbers this file repeats.
fn same_limits() {
    let source = include_str!("../src/api/streaming/rtc/rtp.rs");
    for line in ["const MAX_PENDING_AUDIO_PACKETS: usize = 32;", "const AUDIO_MAX_LATE_PACKETS: u16 = 32;"] {
        assert!(source.contains(line), "{line}");
    }
}

/// The copy in rtc_host_stubs.rs against the original, packet by packet, under
/// everything a network does: loss, disorder, duplicates, silence, restarts.
fn same_buffer() {
    use rtc_media::io::sample_builder::SampleBuilder as Real;
    use stubs::io::sample_builder::SampleBuilder as Copy;
    let (mut released, mut dropped) = (0, 0);
    for seed in 1..=400 {
        let mut random = Random(seed);
        let delay = Duration::from_millis(80);
        let mut real = Real::new(32, rtp::codec::opus::OpusPacket, 48_000).with_max_time_delay(delay);
        let mut copy = Copy::new(32, (), 48_000).with_max_time_delay(delay);
        let (mut seq, mut ts) = (random.below(65_536) as u16, random.below(u32::MAX >> 8) << 8);
        for _ in 0..600 {
            match random.below(200) {
                0 => seq = seq.wrapping_add(random.below(50) as u16),
                1 => ts = ts.wrapping_add(random.below(40) * 960),
                2 if seed % 8 == 0 => (seq, ts) = (seq.wrapping_add(random.below(1_200) as u16).wrapping_sub(600), random.below(1 << 20)),
                _ => {}
            }
            let back = if random.below(8) == 0 { random.below(12) } else { 0 };
            let body: &[u8] = if random.below(60) == 0 { &[] } else { &[0xfc, 1, 2, 3] };
            (seq, ts) = (seq.wrapping_add(1), ts.wrapping_add(960));
            if random.below(100) < 6 {
                continue;
            }
            let (s, t) = (seq.wrapping_sub(back as u16), ts.wrapping_sub(back * 960));
            let mut a = Packet::default();
            (a.header.sequence_number, a.header.timestamp, a.payload) = (s, t, Bytes::copy_from_slice(body));
            let mut b = stubs::rtp::Packet::default();
            (b.header.sequence_number, b.header.timestamp, b.payload) = (s, t, stubs::Bytes::copy_from_slice(body));
            real.push(a);
            copy.push(b);
            loop {
                let (a, b) = (real.pop(), copy.pop());
                let view = a.as_ref().map(|a| (a.packet_timestamp, &a.data[..], a.prev_dropped_packets));
                assert_eq!(view, b.as_ref().map(|b| (b.packet_timestamp, &b.data[..], b.prev_dropped_packets)), "seed {seed}");
                let Some(a) = a else { break };
                released += 1;
                dropped += u32::from(a.prev_dropped_packets);
            }
        }
    }
    eprintln!("same_buffer: {released} packets released, {dropped} dropped, no difference");
    // A sender that restarts its sequence makes the original walk the whole gap.
    for jump in [100, 1_000, 10_000, 30_000u16] {
        let mut real = Real::new(32, rtp::codec::opus::OpusPacket, 48_000).with_max_time_delay(Duration::from_millis(80));
        let mut slowest = 0;
        for i in 0..40u16 {
            let mut p = Packet::default();
            p.header.sequence_number = if i < 20 { i } else { i + jump };
            (p.header.timestamp, p.payload) = (u32::from(i) * 960, Bytes::from_static(&[0xfc, 1, 2, 3]));
            let t = Instant::now();
            real.push(p);
            while real.pop().is_some() {}
            slowest = slowest.max(t.elapsed().as_micros());
        }
        eprintln!("original, sequence jump of {jump}: slowest packet {slowest} us");
    }
}

/// AudioRenderer alone, with its worker: limits, invalid input, local losses.
fn renderer_cases() {
    let sound = encode(80);
    let short = encode_blocks(40, BLOCK / 2);
    let gone = Bytes::new;
    let count = |name: &str, columns: &[(&'static str, i64)]| columns.iter().find(|c| c.0 == name).unwrap().1;
    // Submits each batch, waits for `calls` blocks of PCM, returns ms queued and counters.
    let run = |mode: Mode, batches: Vec<(Vec<Bytes>, usize)>| {
        select(mode);
        DEVICE.with_borrow_mut(|d| *d = Device { heard: Some(vec![]), ..Default::default() });
        let mut renderer = player::AudioRenderer::new(&AudioSubsystem).unwrap();
        let mut calls = 0;
        for (batch, expected) in batches {
            calls += expected;
            renderer.submit_packets(batch);
            let patience = Instant::now() + Duration::from_secs(5);
            while DEVICE.with_borrow(|d| d.calls) < calls {
                assert!(Instant::now() < patience, "{:?} of {calls}", DEVICE.with_borrow(|d| d.calls));
                renderer.submit_packets(vec![]);
            }
        }
        (DEVICE.with_borrow(|d| d.heard.as_ref().unwrap().len() / 96), lab51::take().columns())
    };
    let (a, b, c) = (sound[0].clone(), sound[1].clone(), sound[2].clone());

    // Three blocks, never more, and none without sound before them.
    let many = |n: usize| [vec![a.clone()], vec![gone(); n], vec![b.clone()]].concat();
    for (n, ms) in [(0, 0), (1, 20), (3, 60), (10, 60)] {
        let (heard, counts) = run(Mode::Plc, vec![(many(n), 2)]);
        assert_eq!((heard, count("audio_plc_ms", &counts)), (40 + ms, ms as i64), "{n} blocks");
        let blocks = [vec![Some(&a[..])], vec![None; ms / 20], vec![Some(&b[..])]].concat();
        let heard = DEVICE.with_borrow(|d| d.heard.clone().unwrap());
        assert!(reference(blocks.into_iter()).pcm == heard, "{n} blocks: not what libopus says");
    }
    let (heard, counts) = run(Mode::Plc, vec![(vec![gone(), a.clone(), gone()], 1), (vec![b.clone()], 1)]);
    assert_eq!((heard, count("audio_plc_ms", &counts)), (40, 0));
    // Off, an empty packet is nothing. Before, libopus made 120 ms out of it.
    for mode in [Mode::Control, Mode::Observe] {
        assert_eq!(run(mode, vec![(many(3), 2)]).0, 40);
    }
    // The block is as long as the packet after the loss, whatever came before.
    let (heard, counts) = run(Mode::Plc, vec![(vec![a.clone(), gone(), short[5].clone()], 2)]);
    assert_eq!((heard, count("audio_plc_ms", &counts)), (40, 10));
    // An invalid packet makes no sound, with its loss or without, and blocks nothing.
    let bad = Bytes::from_static(&[0xff, 0xff, 0xff]);
    let (heard, counts) = run(Mode::Plc, vec![(vec![a.clone(), gone(), bad, gone(), b.clone(), c.clone()], 3)]);
    assert_eq!((heard, count("audio_plc_ms", &counts)), (80, 20));
    if std::env::var_os("AUDIO_SELECTIVE").is_some() {
        // A copy of the sources that lets one lost block of 20 ms, alone, reach
        // 140 ms. Two, or one that is longer, stay at 120.
        let (forty, sixty) = (encode_blocks(3, 1_920), encode_blocks(3, 2_880));
        for (waiting, marks, next, ms) in
            [(5, 1, &sound[5], 20), (5, 2, &sound[5], 0), (5, 3, &sound[5], 0), (6, 1, &sound[6], 0), (3, 1, &forty[1], 0), (3, 1, &sixty[1], 0)]
        {
            let after = [vec![gone(); marks], vec![next.clone()]].concat();
            let (_, counts) = run(Mode::Plc, vec![(sound[..waiting].to_vec(), waiting), (after, 1)]);
            assert_eq!(count("audio_plc_ms", &counts), ms, "{waiting} waiting, {marks} lost");
        }
        eprintln!("renderer_cases: ok, selective limit");
        return;
    }
    // Concealment yields to the sound already waiting, here 100 ms, and to the
    // sound that comes behind it in the same batch.
    let (heard, counts) = run(Mode::Plc, vec![(sound[..5].to_vec(), 5), (vec![gone(), sound[5].clone()], 1)]);
    assert_eq!((heard, count("audio_plc_ms", &counts)), (120, 0));
    let batch = [&[gone(), gone(), gone()][..], &sound[1..6]].concat();
    let (heard, counts) = run(Mode::Plc, vec![(vec![a.clone()], 1), (batch, 5)]);
    assert_eq!((heard, count("audio_plc_ms", &counts)), (120, 0));
    let batch = [&[gone(), gone(), gone()][..], &sound[1..4]].concat();
    let (heard, counts) = run(Mode::Plc, vec![(vec![a.clone()], 1), (batch, 3)]);
    assert_eq!((heard, count("audio_plc_ms", &counts)), (120, 40));
    // 280 ms at once: the queue is dropped once, as without the experiment.
    for mode in [Mode::Observe, Mode::Plc] {
        let (heard, counts) = run(mode, vec![(sound[..14].to_vec(), 14)]);
        assert_eq!((heard, count("audio_clear", &counts)), (280, 1));
    }
    // More than its channel takes: every packet is played or counted, and the
    // markers push none out.
    for marks in [0, 1] {
        select(Mode::Plc);
        DEVICE.with_borrow_mut(|d| *d = Device::default());
        let mut renderer = player::AudioRenderer::new(&AudioSubsystem).unwrap();
        renderer.submit_packets(sound.iter().flat_map(|p| [vec![gone(); marks], vec![p.clone()]].concat()).collect());
        std::thread::sleep(Duration::from_millis(30));
        for _ in 0..20 {
            renderer.submit_packets(vec![]);
            std::thread::sleep(Duration::from_millis(2));
        }
        let (played, counts) = (DEVICE.with_borrow(|d| d.calls) as i64, lab51::take().columns());
        assert!(played >= 32 && count("audio_local_drop", &counts) > 0);
        assert_eq!(played + count("audio_local_drop", &counts), sound.len() as i64);
    }
    fill_cases(&sound);
    eprintln!("renderer_cases: ok");
}

/// `audio51` on AudioRenderer alone. Each step: ms the device plays first, what
/// arrives in that picture, and the ms made up and owed once it was taken.
fn fill_cases(sound: &[Bytes]) {
    let forty = encode_blocks(12, 1_920);
    let gone = Bytes::new;
    let some = |from: usize, n: usize| sound[from..from + n].to_vec();
    let run = |name: &str, steps: Vec<(usize, Vec<Bytes>, u64)>| {
        select(Mode::Fill);
        DEVICE.with_borrow_mut(|d| *d = Device { heard: Some(vec![]), ..Default::default() });
        let mut renderer = player::AudioRenderer::new(&AudioSubsystem).unwrap();
        let (mut sent, mut real) = (0, vec![]);
        for (n, (played, packets, fill)) in steps.into_iter().enumerate() {
            DEVICE.with_borrow_mut(|d| if d.playing { let n = d.queue.len().min(played * 96); d.queue.drain(..n); });
            real.extend(packets.iter().filter(|p| !p.is_empty()).cloned());
            sent = real.len();
            renderer.submit_packets(packets);
            settle(sent);
            assert_eq!(stream51::get(Count::AudioFillMs), fill, "{name}, step {n}");
        }
        (real, DEVICE.with_borrow(|d| d.heard.clone().unwrap()), stream51::get(Count::AudioOwedMaxMs), stream51::get(Count::AudioEmpty))
    };
    // 80 ms play, 45 pass: two blocks come and then the packets, only late. The
    // filling continues the sound, and the sound goes on as if it had not been there.
    let steps = vec![(0, some(0, 4), 0), (0, vec![], 0), (45, vec![], 0), (5, vec![], 20), (20, vec![], 20), (5, vec![], 40), (5, some(4, 4), 40), (0, vec![], 40)];
    let (real, heard, owed, empty) = run("late", steps);
    assert_eq!((owed, empty), (40, 0));
    let r = reference(real.iter().map(|p| Some(&p[..])));
    let split = 4 * BLOCK * 2;
    let made_up = reference(real[..4].iter().map(|p| Some(&p[..])).chain([None, None]));
    assert!(heard[..split] == r.pcm[..split], "before");
    assert!(heard[split..split + 2 * BLOCK * 2] == made_up.pcm[split..], "the filling is not what libopus says");
    assert!(heard[split + 2 * BLOCK * 2..] == r.pcm[split..], "the decoder was disturbed");
    // Three in a row and no more; then it runs dry once and owes nothing.
    let mut steps = vec![(0, some(0, 4), 0), (0, vec![], 0), (45, vec![], 0)];
    steps.extend([20, 40, 40, 60, 60].map(|ms| (17, vec![], ms)));
    steps.extend([(40, vec![], 60), (17, some(4, 4), 60), (17, vec![], 60), (45, vec![], 60), (5, vec![], 80)]);
    let (_, _, owed, empty) = run("cut", steps);
    assert_eq!((owed, empty), (60, 1));
    // Nothing on time, one loss certain: it pays for one block and allows another.
    let steps = vec![
        (0, some(0, 4), 0), (0, vec![], 0), (45, vec![], 0), (5, vec![], 20), (20, vec![], 20), (5, vec![], 40),
        (0, some(4, 1), 40), (15, vec![], 40), (30, vec![], 40), (5, some(5, 1), 60), (0, vec![], 60), (45, vec![], 60), (2, vec![], 60),
        (0, vec![gone(), gone(), sound[6].clone()], 60), (0, vec![], 60), (15, vec![], 80), (5, vec![], 100),
    ];
    let (_, _, owed, empty) = run("debt", steps);
    assert_eq!((owed, empty), (60, 0));
    // Blocks of 40 ms: 40 owed, and after real sound 40 more would pass the limit.
    let steps = vec![
        (0, forty[..2].to_vec(), 0), (0, vec![], 0), (45, vec![], 0), (5, vec![], 40), (0, forty[2..3].to_vec(), 40),
        (0, vec![], 40), (75, vec![], 40), (5, vec![], 40), (5, vec![], 40),
    ];
    let (_, _, owed, empty) = run("40 ms", steps);
    assert_eq!((owed, empty), (40, 0));
    eprintln!("fill_cases: ok");
}

fn main() {
    same_limits();
    let args: Vec<usize> = std::env::args().skip(1).map(|a| a.parse().expect("seconds seeds network")).collect();
    let [seconds, seeds, only] = args[..] else {
        renderer_cases();
        return same_buffer();
    };
    let seeds = seeds as u32;
    let sound = encode(seconds * 50);
    let sizes: Vec<u64> = sound.iter().map(|p| p.len() as u64).collect();
    // SAFETY: a static string.
    let version = unsafe { std::ffi::CStr::from_ptr(opus_get_version_string()) };
    eprintln!("{version:?}; {} packets, p50/p99 {} / {} bytes; AudioRtp {} bytes, AudioRenderer {} bytes",
        sound.len(), pct(&mut sizes.clone(), 50), pct(&mut sizes.clone(), 99),
        size_of::<receiver::AudioRtp>(), size_of::<player::AudioRenderer>());
    let n = |name, loss, burst, jitter| Network { name, loss, burst, jitter, late: 0, late_ms: 300 };
    let networks = [
        n("0%", 0, 1, 0), n("0% desorden", 0, 1, 45), n("1%", 10, 1, 10), n("3%", 30, 1, 10), n("5%", 50, 1, 10),
        n("2 seguidos", 10, 2, 10), n("5 seguidos", 10, 5, 10), n("12 seguidos", 2, 12, 10), n("3% desorden", 30, 1, 45),
        Network { late: 10, ..n("1% tardios", 10, 1, 10) },
        // Nothing lost: one packet in fifty arrives after 3, 4, 5 or 6 later ones.
        Network { late: 20, late_ms: 70, ..n("tras 3", 0, 1, 0) },
        Network { late: 20, late_ms: 90, ..n("tras 4", 0, 1, 0) },
        Network { late: 20, late_ms: 110, ..n("tras 5", 0, 1, 0) },
        Network { late: 20, late_ms: 130, ..n("tras 6", 0, 1, 0) },
        n("desorden 90", 0, 1, 90), n("desorden 110", 0, 1, 110), n("desorden 130", 0, 1, 130),
    ];
    println!("red,semilla,modo,perdidos,detectados,ambiguos,tarde,plc_ms,vaciados,silencio_ms,borrados,cola_p50,cola_p95,cola_p99,recv_p50_ns,recv_p95_ns,recv_p99_ns,retencion_max_ms,rec,rec_de_menos,rec_de_mas,relleno_ms,deuda_max_ms,cola_final_p50");
    let other_window = std::env::var_os("AUDIO_OTHER_WINDOW").is_some();
    let (mut decode_ns, mut conceal_ns) = (vec![], vec![]);
    for net in networks.into_iter().skip(only).take(1) {
        for seed in 1..=seeds {
            let (arrivals, lost) = journey(net, seed, sound.len());
            // The order rotates with the seed. Only the cost of `receive` depends
            // on it; the rest runs on the virtual clock.
            let mut modes = [Mode::Control, Mode::Observe, Mode::Plc, Mode::Fill];
            play(modes[seed as usize % 4], &sound[..500.min(sound.len())], &arrivals[..400.min(arrivals.len())]);
            let mut played: Vec<(Mode, Outcome)> = vec![];
            let mut rows = vec![];
            modes.rotate_left(seed as usize % 4);
            for mode in modes {
                let mut o = play(mode, &sound, &arrivals);
                let c = |name: &str| o.counts[name];
                let mut row = format!("{},{seed},{mode:?},{lost},{},{},{},{},{},{},{},{},{},{},{},{},{}", net.name,
                    c("audio_lost"), c("audio_ambiguous"), c("audio_late"), c("audio_plc_ms"), o.empties,
                    o.silence_us / 1_000, o.clears, pct(&mut o.depth_ms, 50), pct(&mut o.depth_ms, 95), pct(&mut o.depth_ms, 99),
                    pct(&mut o.receive_ns, 50), pct(&mut o.receive_ns, 95), pct(&mut o.receive_ns, 99));
                if matches!(mode, Mode::Observe | Mode::Plc) {
                    assert_eq!((c("audio_empty"), c("audio_clear"), c("audio_local_drop")), (o.empties.into(), o.clears.into(), 0));
                    // Every hole in what came out, and nothing else, is a detected loss.
                    let order: Vec<u32> = o.recorded.iter().map(|p| p.0.wrapping_sub(FIRST_TS) / 960).collect();
                    let holes: i64 = order.windows(2).map(|w| i64::from(w[1]) - i64::from(w[0]) - 1).sum();
                    assert_eq!(c("audio_lost"), holes, "{} {seed}", net.name);
                    // A late packet leaves a hole too, unless it belongs before the first
                    // one out: then there was nothing yet to miss it.
                    let before_first = lost as i64 + c("audio_late") - holes;
                    assert!((0..=i64::from(order[0])).contains(&before_first), "{} {seed}: {before_first}", net.name);
                    assert_eq!(c("audio_ambiguous"), 0, "{} {seed}", net.name);
                    assert_eq!(c("audio_lost_ms"), c("audio_lost") * 20);
                }
                let marks = o.delivered.iter().filter(|p| p.is_empty()).count();
                assert!(matches!(mode, Mode::Plc | Mode::Fill) || marks == 0);
                if mode == Mode::Fill {
                    // Take the filling out: what is left is every packet, decoded as if
                    // nothing had been made up, late or lost.
                    let r = reference(o.delivered.iter().filter(|p| !p.is_empty()).map(|p| Some(&p[..])));
                    let mut left = o.heard.chunks(BLOCK * 2);
                    let extra = r.pcm.chunks(BLOCK * 2).map(|real| left.by_ref().take_while(|b| *b != real).count()).sum::<usize>();
                    assert_eq!((extra + left.count()) as u64 * 20, o.fill_ms, "the real sound changed");
                    assert!(o.owed_max_ms <= 60, "{} {seed}: owes {}", net.name, o.owed_max_ms);
                } else if marks == 0 {
                    let r = reference(o.delivered.iter().map(|p| Some(&p[..])));
                    assert!(r.pcm == o.heard, "PCM is not what libopus says");
                    decode_ns.extend(r.decode_ns);
                } else {
                    let r = reference(o.delivered.iter().map(|p| Some(&p[..]).filter(|p| !p.is_empty())));
                    conceal_ns.extend(r.conceal_ns);
                    assert!(c("audio_plc_ms") <= marks as i64 * 20);
                    // With no block held back, libopus agrees on every sample.
                    if c("audio_plc_ms") == marks as i64 * 20 {
                        assert!(r.pcm == o.heard, "concealed PCM is not what libopus says");
                    }
                }
                let mut hash = std::hash::DefaultHasher::new();
                std::hash::Hash::hash(&o.heard, &mut hash);
                o.sound = (o.heard.len(), std::hash::Hasher::finish(&hash));
                o.heard = vec![];
                // How long the packet before a hole, or the last one, was held.
                row += &format!(",{}", o.held_us / 1_000);
                                rows.push((mode, row, format!("{},{},{}", o.fill_ms, o.owed_max_ms, o.final_ms)));
                played.push((mode, o));
            }
            let base = played.remove(played.iter().position(|(mode, _)| *mode == Mode::Control).unwrap()).1;
            for (mode, row, more) in rows {
                let recorded = played.iter().find(|(m, _)| *m == mode).map_or(&base.recorded, |(_, o)| &o.recorded);
                let missing = |a: &[(u32, Vec<u8>)], b: &[(u32, Vec<u8>)]| {
                    let have: std::collections::HashSet<u32> = b.iter().map(|p| p.0).collect();
                    a.iter().filter(|p| !have.contains(&p.0)).count()
                };
                println!("{row},{},{},{},{more}", recorded.len(), missing(&base.recorded, recorded), missing(recorded, &base.recorded));
            }
            for (mode, o) in &played {
                if other_window && *mode == Mode::Plc {
                    continue;
                }
                let real = o.delivered.iter().filter(|p| !p.is_empty());
                assert!(real.eq(base.delivered.iter()), "the packets changed");
                assert!(o.recorded == base.recorded, "the recording changed");
                let made_up = o.counts["audio_plc_ms"] as usize * 96;
                assert!(made_up > 0 || o.fill_ms > 0 || o.sound == base.sound, "the sound changed");
                let made_up = made_up + o.fill_ms as usize * 96;
                assert!(made_up == 0 || *mode == Mode::Fill || *mode == Mode::Plc && o.counts["audio_lost"] > 0);
                assert_eq!(o.sound.0 - base.sound.0, made_up);
            }
        }
    }
    for (name, ns) in [("decodificar", &mut decode_ns), ("ocultar", &mut conceal_ns)] {
        eprintln!("{name} un bloque de 20 ms: n={} p50/p95/p99 {} / {} / {} ns", ns.len(), pct(ns, 50), pct(ns, 95), pct(ns, 99));
    }
    eprintln!("PASS");
}

#[path = "../src/identity.rs"]
mod identity;
