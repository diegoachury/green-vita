//! One recording port per playback session. No filesystem access on the RTC thread.
#[cfg(test)]
#[path = "../identity.rs"]
mod identity;
#[cfg(not(test))]
use crate::identity;
use super::mkv::Mkv;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::*},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[path = "recording_stats.rs"]
mod stats;
pub(crate) use stats::{Cut, Window};

const DIRECTORY: &str = identity::data_path!("/recordings");
// 60 video + 50 audio packets/s. The old 96 slots stopped recording
// after ~0.87 s of blocked storage even far below the 2 MiB payload cap.
// 384 slots cover ~3 s at 5 Mbps while keeping the byte budget unchanged.
const QUEUE_PACKETS: usize = 384;
const QUEUE_BYTES: usize = 2 * 1024 * 1024;
/// Sequence numbers of packets without payload kept to explain a gap.
const PADDING: usize = 128;
const MAX_PART: u64 = 1024 * 1024 * 1024;
const ARMED: u8 = 1;
const WRITING: u8 = 2;
const SAVING: u8 = 3;
const SAVED: u8 = 4;
const CLIP_LIMIT: Duration = Duration::from_secs(30);
const FAILED: u8 = 5;
const STORAGE_LOW: u8 = 1;
const STORAGE_QUERY: u8 = 2;
const QUEUE_FULL: u8 = 3;
const WRITER: u8 = 4;
const NO_MEDIA: u8 = 5;
const IO: u8 = 6;

#[derive(Default, Clone, PartialEq, Eq)]
struct Headers {
    sps: Vec<u8>,
    pps: Vec<u8>,
    size: (u32, u32),
}

impl Headers {
    fn ready(&self) -> bool {
        self.sps.len() >= 4 && !self.pps.is_empty() && self.size.0 > 0 && self.size.1 > 0
    }

    // The Xbox can send an IDR without repeating its initial parameter sets.
    fn update(&mut self, mut bytes: &[u8], size: Option<(u32, u32)>) {
        if let Some(dimensions) = size {
            self.size = dimensions;
        }
        while let Some(pos) = bytes.windows(3).position(|x| x == [0, 0, 1]) {
            bytes = &bytes[pos + 3..];
            let Some(&kind) = bytes.first() else { break };
            match kind & 31 {
                1..=5 => break,
                7 | 8 => {
                    let mut n = bytes
                        .windows(3)
                        .position(|x| x == [0, 0, 1])
                        .unwrap_or(bytes.len());
                    while n > 0 && bytes[n - 1] == 0 {
                        n -= 1;
                    }
                    if n > 0 && n <= 4096 {
                        let out = if kind & 31 == 7 {
                            &mut self.sps
                        } else {
                            &mut self.pps
                        };
                        out.clear();
                        out.extend_from_slice(&bytes[..n]);
                    }
                }
                _ => {}
            }
        }
    }
}

enum Track {
    Video(Option<Headers>),
    Audio,
}
struct Packet {
    track: Track,
    ts: u32,
    at: Instant,
    bytes: Vec<u8>,
}
#[derive(Default)]
struct Shared {
    failure: AtomicU8,
    status: Mutex<String>,
    state: AtomicU8,
    queued: AtomicUsize,
    request_idr: AtomicBool,
    tx: Mutex<Option<SyncSender<Packet>>>,
    stats: stats::Stats,
}
#[derive(Clone, Default)]
pub(crate) struct Feed(Arc<Shared>);

impl Feed {
    pub(crate) fn take_stats(&self) -> Window {
        self.0.stats.drain()
    }

    /// True when the queue took it.
    fn offer(&self, track: Track, ts: u32, data: &[u8]) -> bool {
        let Ok(mut port) = self.0.tx.try_lock() else {
            return false;
        };
        let Some(tx) = port.as_ref() else {
            return false;
        };
        if !matches!(self.0.state.load(Acquire), ARMED | WRITING) {
            return false;
        }
        let size = data.len();
        if size <= QUEUE_BYTES && self.0.queued.load(Relaxed) <= QUEUE_BYTES - size {
            let queued = self.0.queued.fetch_add(size, Relaxed) + size;
            // The writer may have taken a packet it has not counted out yet.
            let packets = self.0.stats.reserve().min(QUEUE_PACKETS);
            let video = matches!(track, Track::Video(_));
            let at = Instant::now();
            let sent = tx.try_send(Packet {
                track,
                ts,
                at,
                bytes: data.to_vec(),
            });
            if sent.is_err() {
                self.0.queued.fetch_sub(size, Relaxed);
                self.0.stats.release();
            }
            match sent {
                Ok(()) => {
                    self.0.stats.queued(queued, packets);
                    if video {
                        static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
                        self.0.stats.video(at.saturating_duration_since(*EPOCH));
                    }
                    return true;
                }
                Err(TrySendError::Full(_)) => self.0.stats.full_packets(),
                Err(TrySendError::Disconnected(_)) => {
                    // The writer thread is gone. It reports its own reason
                    // after this; a full queue is not it.
                    let _ = self.0.failure.compare_exchange(0, IO, AcqRel, Acquire);
                    self.0.state.store(FAILED, Release);
                    port.take();
                    return false;
                }
            }
        } else {
            self.0.stats.full_bytes();
        }
        // A partial prediction chain is worse than stopping at the last good packet.
        self.0.failure.store(QUEUE_FULL, Release);
        self.0.state.store(FAILED, Release);
        port.take();
        false
    }

    pub(crate) fn audio(&self, ts: u32, data: &[u8]) {
        if self.0.state.load(Acquire) == WRITING && !data.is_empty() {
            self.offer(Track::Audio, ts, data);
        }
    }
}

/// Which RTP packets an access unit came in.
#[derive(Clone, Copy)]
struct Unit {
    ts: u32,
    first: u16,
    last: u16,
}
impl Unit {
    /// Every packet of `other` belongs to this complete unit. A packet is
    /// identified by its sequence number, so this is not a guess by time.
    fn holds(&self, other: &Unit) -> bool {
        let at = |seq: u16| seq.wrapping_sub(self.first);
        self.ts == other.ts && at(other.first) <= at(other.last) && at(other.last) <= at(self.last)
    }
}

#[derive(Default)]
pub(crate) struct VideoTap {
    pub(crate) feed: Feed,
    headers: Headers,
    /// Last 32 accepted frames. A late retransmission can arrive several
    /// frames later. Only exact RTP timestamp + contained sequence ranges
    /// prove that the recording already has every packet of the copy.
    accepted: std::collections::VecDeque<Unit>,
    /// Packets without payload received after the last frame seen.
    padding: Vec<u16>,
    /// Timestamp of the newest loss no IDR has repaired yet.
    broken: Option<u32>,
    /// When it cut a running recording (metrics only).
    cut_at: Option<Instant>,
    requested_at: Option<Instant>,
}

impl VideoTap {
    fn remember(&mut self, unit: Unit) {
        if self.accepted.len() == 32 {
            self.accepted.pop_front();
        }
        self.accepted.push_back(unit);
    }
    fn recorded(&self, unit: &Unit) -> bool {
        self.accepted.iter().rev().any(|frame| frame.holds(unit))
    }
    /// Frames can reach the queue.
    pub(crate) fn listening(&self) -> bool {
        matches!(self.feed.0.state.load(Acquire), ARMED | WRITING)
    }
    /// A packet of the video stream itself (not RTX) that carries nothing. It uses
    /// up a sequence number and no frame will have it.
    pub(crate) fn padding(&mut self, sequence: u16) {
        if self.listening() {
            if self.padding.len() == PADDING {
                self.padding.remove(0);
            }
            self.padding.push(sequence);
        }
    }
    /// Everything between the last recorded frame and `first` is accounted for.
    fn follows(&self, first: u16) -> bool {
        let Some(taken) = self.accepted.back() else {
            return false;
        };
        let missing = first.wrapping_sub(taken.last).wrapping_sub(1);
        usize::from(missing) <= PADDING
            && (1..=missing).all(|n| self.padding.contains(&taken.last.wrapping_add(n)))
    }
    fn lost(&mut self, ts: u32, cause: Cut) {
        match self.broken {
            None => {
                self.broken = Some(ts);
                if self.feed.0.state.load(Acquire) == WRITING {
                    self.feed.0.stats.cut(cause);
                    self.cut_at = Some(Instant::now());
                }
            }
            Some(lost) if newer(ts, lost) => self.broken = Some(ts),
            Some(_) => {}
        }
    }
    /// Still waiting for its first IDR.
    pub(crate) fn armed(&self) -> bool {
        self.feed.0.state.load(Acquire) == ARMED
    }
    /// An access unit will not arrive complete. What follows may predict from
    /// it, so nothing is recorded until an IDR. `span` is its first and last
    /// sequence number received.
    ///
    /// The one exception is not a loss: the assembler can open a second unit
    /// from a late copy (RTX) of packets of a unit it already delivered whole,
    /// and report that one as damaged. If the frame is in the recording and
    /// every packet of the second unit is one of its packets, nothing is missing.
    pub(crate) fn damaged(&mut self, ts: u32, span: Option<(u16, u16)>, cause: Cut) {
        if let Some((first, last)) = span
            && self.recorded(&Unit { ts, first, last })
        {
            if self.feed.0.state.load(Acquire) == WRITING {
                self.feed.0.stats.replayed();
            }
            return;
        }
        self.lost(ts, cause);
    }
    // While arming, retry via the normal PLI gate at most once every two seconds.
    pub(crate) fn video(
        &mut self,
        ts: u32,
        (first, last): (u16, u16),
        key: bool,
        size: Option<(u32, u32)>,
        data: &[u8],
    ) -> bool {
        if key || size.is_some() || !self.headers.ready() {
            self.headers.update(data, size);
        }
        let state = self.feed.0.state.load(Acquire);
        if !matches!(state, ARMED | WRITING) {
            self.padding.clear();
            return false;
        }
        let unit = Unit { ts, first, last };
        if state == WRITING && self.recorded(&unit) {
            // The same frame, rebuilt whole from copies. Writing it twice would
            // predict it from itself.
            self.feed.0.stats.replayed();
            return false;
        }
        if state == WRITING && !key && self.broken.is_none() && !self.follows(first) {
            // Its reference may be what is missing.
            self.lost(ts, Cut::Gap);
        }
        // Sequence numbers come around: keep none that this frame leaves behind.
        self.padding.retain(|&n| n != last && n.wrapping_sub(last) < 1 << 15);
        let request = state == ARMED
            && (self.feed.0.request_idr.swap(false, AcqRel)
                || self
                    .requested_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(2)));
        if request {
            self.requested_at = Some(Instant::now());
        }
        if key && self.headers.ready() {
            if !self
                .feed
                .offer(Track::Video(Some(self.headers.clone())), ts, data)
            {
                // Nothing may predict from an IDR the file does not have.
                if self.broken.is_none_or(|lost| newer(ts, lost)) {
                    self.broken = Some(ts);
                }
                return false;
            }
            if state == ARMED {
                self.accepted.clear();
                self.cut_at = None;
            }
            self.remember(unit);
            // An IDR repairs what was lost before it, not a newer loss.
            if self.broken.is_some_and(|lost| !newer(lost, ts)) {
                self.broken = None;
            }
            if self.broken.is_none()
                && let Some(at) = self.cut_at.take()
                && state == WRITING
            {
                self.feed.0.stats.idr_back(at.elapsed());
            }
            self.feed
                .0
                .state
                .compare_exchange(ARMED, WRITING, AcqRel, Acquire)
                .ok();
        } else if state == WRITING && self.broken.is_none() && !key {
            if self.feed.offer(Track::Video(None), ts, data) {
                self.remember(unit);
            } else {
                self.broken = Some(ts);
            }
        } else {
            if state == WRITING {
                self.feed.0.stats.skipped();
            }
            return request;
        }
        false
    }
}

/// RTP timestamps wrap.
fn newer(ts: u32, than: u32) -> bool {
    ts != than && ts.wrapping_sub(than) < 1 << 31
}

#[derive(Default)]
pub(crate) struct Recording {
    pub(crate) feed: Feed,
    writer: Option<JoinHandle<()>>,
    started: Option<Instant>,
}
impl Recording {
    pub(crate) fn update_status(&self, status: &str) {
        if let Ok(mut current) = self.feed.0.status.try_lock() {
            current.clear();
            current.push_str(status);
        }
    }
    pub(crate) fn active(&self) -> bool {
        matches!(self.feed.0.state.load(Acquire), ARMED | WRITING)
    }
    pub(crate) fn badge(&self) -> &'static str {
        match self.feed.0.state.load(Acquire) {
            ARMED => "REC ...",
            WRITING => "REC",
            SAVING => "SAVE ...",
            FAILED => match self.feed.0.failure.load(Acquire) {
                STORAGE_LOW => "REC ! <64 MiB",
                STORAGE_QUERY => "REC ! ux0:",
                QUEUE_FULL => "REC ! FIFO",
                WRITER => "REC ! RAM",
                NO_MEDIA => "REC ! IDR",
                _ => "REC ! I/O",
            },
            _ => "",
        }
    }
    pub(crate) fn label(&self) -> &'static str {
        match self.feed.0.state.load(Acquire) {
            ARMED | WRITING => "paused-record-stop",
            SAVING => "paused-record-saving",
            SAVED => "paused-record-saved",
            FAILED => "paused-record-error",
            _ => "paused-record",
        }
    }
    pub(crate) fn seconds_left(&self) -> Option<u64> {
        self.active().then(|| {
            let elapsed = self.started.map_or(0, |at| at.elapsed().as_secs());
            CLIP_LIMIT.as_secs().saturating_sub(elapsed)
        })
    }
    pub(crate) fn saved(&self) -> bool {
        self.feed.0.state.load(Acquire) == SAVED
    }
    pub(crate) fn toggle(&mut self) {
        if self.active() {
            self.stop();
            return;
        }
        if self.writer.as_ref().is_some_and(|w| !w.is_finished()) {
            return;
        }
        self.close();
        self.start(PathBuf::from(DIRECTORY));
    }
    fn start(&mut self, dir: PathBuf) {
        let shared = self.feed.0.clone();
        let (tx, rx) = mpsc::sync_channel(QUEUE_PACKETS);
        let start = Instant::now();
        self.started = Some(start);
        shared.failure.store(0, Relaxed);
        shared.queued.store(0, Relaxed);
        shared.stats.start();
        shared.request_idr.store(true, Release);
        *shared.tx.lock().unwrap() = Some(tx);
        shared.state.store(ARMED, Release);
        let result = thread::Builder::new()
            .name("mkv-writer".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let result = write_session(&dir, &shared, rx, start + CLIP_LIMIT);
                if let Err(err) = &result {
                    let _ = shared.failure.compare_exchange(0, IO, AcqRel, Acquire);
                    eprintln!("Recording stopped: {err}");
                    #[cfg(target_os = "vita")]
                    crate::streaming::video::drain::note(|| format!("recorder stopped: {err}"));
                }
                let mut tx = shared.tx.lock().unwrap();
                tx.take();
                if result.is_err() || shared.state.load(Acquire) == FAILED {
                    shared.state.store(FAILED, Release);
                } else {
                    shared.state.store(SAVED, Release);
                }
            });
        match result {
            Ok(handle) => self.writer = Some(handle),
            Err(_) => {
                self.feed.0.failure.store(WRITER, Release);
                self.feed.0.tx.lock().unwrap().take();
                self.feed.0.state.store(FAILED, Release);
            }
        }
    }
    pub(crate) fn stop(&self) {
        seal(&self.feed.0);
    }
    fn close(&mut self) {
        self.stop();
        if let Some(handle) = self.writer.take() {
            let _ = handle.join();
        }
    }
}
impl Drop for Recording {
    fn drop(&mut self) {
        self.close();
    }
}

fn require_space(shared: &Shared, free: Option<u64>) -> io::Result<()> {
    match free {
        Some(n) if n >= 64 * 1024 * 1024 => Ok(()),
        Some(_) => {
            shared.failure.store(STORAGE_LOW, Release);
            Err(io::Error::other("ux0: below 64 MiB reserve"))
        }
        None => {
            shared.failure.store(STORAGE_QUERY, Release);
            Err(io::Error::other("ux0: cannot query free space"))
        }
    }
}

#[cfg(target_os = "vita")]
fn check_space(shared: &Shared) -> io::Result<()> {
    use vitasdk_sys::{SceIoDevInfo, sceAppMgrGetDevInfo, sceIoDevctl};
    let dev = c"ux0:".as_ptr().cast();
    let mut info: SceIoDevInfo = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        sceIoDevctl(
            dev,
            0x3001,
            std::ptr::null_mut(),
            0,
            std::ptr::addr_of_mut!(info).cast(),
            std::mem::size_of_val(&info) as i32,
        )
    };
    if rc >= 0 && info.max_size > 0 && (0..=info.max_size).contains(&info.free_size) {
        return require_space(shared, Some(info.free_size as u64));
    }
    let (mut total, mut free) = (0u64, 0u64);
    let rc = unsafe { sceAppMgrGetDevInfo(dev, &mut total, &mut free) };
    require_space(
        shared,
        (rc >= 0 && total > 0 && free <= total).then_some(free),
    )
}
#[cfg(not(target_os = "vita"))]
fn check_space(shared: &Shared) -> io::Result<()> {
    require_space(shared, Some(u64::MAX))
}

pub(crate) fn picture_file() -> io::Result<(File, PathBuf)> {
    check_space(&Shared::default())?;
    output(Path::new(DIRECTORY), "png")
}
fn output(dir: &Path, ext: &str) -> io::Result<(File, PathBuf)> {
    fs::create_dir_all(dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for n in 0..100 {
        let path = dir.join(format!("{}-{stamp}-{n:02}.{ext}", identity::NAME));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => return other.map(|file| (file, path)),
        }
    }
    Err(io::Error::other("No free recording name"))
}

struct Clock {
    last: u32,
    ticks: u64,
    offset: u64,
    rate: u64,
}
impl Clock {
    fn new(ts: u32, offset: u64, rate: u64) -> Self {
        Self {
            last: ts,
            ticks: 0,
            offset,
            rate,
        }
    }
    fn current(&self) -> u64 {
        self.offset + self.ticks * 1000 / self.rate
    }
    fn ms(&mut self, ts: u32) -> Option<u64> {
        let step = ts.wrapping_sub(self.last);
        if step > i32::MAX as u32 {
            return None;
        }
        self.last = ts;
        self.ticks += u64::from(step);
        Some(self.offset + self.ticks * 1000 / self.rate)
    }
}

struct Part {
    mux: Mkv<BufWriter<File>>,
    headers: Headers,
    at: Instant,
    video: Clock,
    audio: Option<Clock>,
    size: u64,
    next_subtitle_ms: u64,
}
impl Part {
    fn new(dir: &Path, h: Headers, at: Instant, ts: u32) -> io::Result<Self> {
        let out = BufWriter::with_capacity(64 * 1024, output(dir, "mkv")?.0);
        Ok(Self {
            mux: Mkv::new(out, h.size.0, h.size.1, &h.sps, &h.pps)?,
            headers: h,
            at,
            video: Clock::new(ts, 0, 90_000),
            audio: None,
            size: 0,
            next_subtitle_ms: 0,
        })
    }
    // Either track can advance the grid during a missing picture or audio burst.
    // Emit at most one subtitle per second, even when the second track lags.
    fn indicators(&mut self, ms: u64, shared: &Shared) -> io::Result<()> {
        if ms < self.next_subtitle_ms {
            return Ok(());
        }
        use crate::pipeline::dashboard::{device, values};
        let status = shared.status.lock().unwrap().clone();
        let row = values(&status, device());
        let grid = ms / 1000 * 1000;
        if let Err(e) = self.mux.indicators(grid, 1000, &row.subtitle()) {
            if e.kind() != io::ErrorKind::InvalidInput {
                return Err(e);
            }
        }
        self.next_subtitle_ms = grid + 1000;
        Ok(())
    }
    fn finish(self) -> io::Result<()> {
        let mut file = self.mux.finish()?;
        file.flush()?;
        // Vita newlib does not guarantee fsync support. Close after flushing on Vita.
        #[cfg(not(target_os = "vita"))]
        file.get_ref().sync_all()?;
        Ok(())
    }
}

// Stop even if the UI is suspended or no new media comes in. Packets queued
// before the deadline can still be flushed by the writer, never by RTC.
fn seal(shared: &Shared) {
    let mut tx = shared.tx.lock().unwrap();
    if matches!(shared.state.load(Acquire), ARMED | WRITING) {
        shared.state.store(SAVING, Release);
    }
    tx.take();
}

fn write_session(dir: &Path, shared: &Shared, rx: Receiver<Packet>, deadline: Instant) -> io::Result<()> {
    check_space(shared)?;
    let mut part: Option<Part> = None;
    let mut next_check = Instant::now() + Duration::from_secs(2);
    let mut last_packet = Instant::now();
    let mut working: Option<Instant> = None;
    loop {
        if let Some(since) = working.take() {
            shared.stats.written(since.elapsed());
        }
        let now = Instant::now();
        if now >= deadline {
            seal(shared);
        }
        let wait = deadline.min(last_packet + Duration::from_secs(12)).saturating_duration_since(now);
        let p = match rx.recv_timeout(wait) {
            Ok(p) if p.at < deadline => p,
            Ok(_) => { seal(shared); break; }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if Instant::now() >= deadline {
                    seal(shared);
                }
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        last_packet = Instant::now();
        shared.queued.fetch_sub(p.bytes.len(), Relaxed);
        shared.stats.dequeued(last_packet.saturating_duration_since(p.at));
        working = Some(last_packet);
        if Instant::now() >= next_check {
            check_space(shared)?;
            next_check = Instant::now() + Duration::from_secs(2);
        }
        if let Track::Video(Some(h)) = &p.track {
            if part
                .as_ref()
                .is_some_and(|f| f.headers != *h || f.size >= MAX_PART)
            {
                part.take().unwrap().finish()?;
            }
            if part.is_none() {
                part = Some(Part::new(dir, h.clone(), p.at, p.ts)?);
            }
        }
        let Some(f) = part.as_mut() else { continue };
        f.size += p.bytes.len() as u64 + 32;
        if f.size > MAX_PART + 16 * 1024 * 1024 {
            part.take().unwrap().finish()?;
            return Err(io::Error::other(
                "Recording did not receive a split keyframe",
            ));
        }
        match p.track {
            Track::Video(h) => {
                if let Some(ms) = f.video.ms(p.ts) {
                    // The source clock can advance ahead of wall time during a burst.
                    if ms >= CLIP_LIMIT.as_millis() as u64 {
                        seal(shared);
                        break;
                    }
                    f.mux.video(ms, h.is_some(), &p.bytes)?;
                    f.indicators(ms, shared)?;
                }
            }
            Track::Audio => {
                let clock = f.audio.get_or_insert_with(|| {
                    Clock::new(
                        p.ts,
                        f.video.offset + p.at.saturating_duration_since(f.at).as_millis() as u64,
                        48_000,
                    )
                });
                if let Some(ms) = clock.ms(p.ts) {
                    // The Xbox sends 20 ms Opus packets. Keep their end inside the clip.
                    if ms + 20 > CLIP_LIMIT.as_millis() as u64 {
                        continue;
                    }
                    f.mux.audio(ms, &p.bytes)?;
                    // Use audio only when the picture is stalled. A final
                    // Opus padding packet must not create a trailing subtitle.
                    if ms.saturating_sub(f.video.current()) >= 250 {
                        f.indicators(ms, shared)?;
                    }
                }
            }
        }
    }
    let Some(f) = part else {
        shared
            .failure
            .compare_exchange(0, NO_MEDIA, AcqRel, Acquire)
            .ok();
        return Err(io::Error::other("Missing IDR or AVC configuration"));
    };
    f.finish()?;
    if matches!(shared.state.load(Acquire), ARMED | WRITING) {
        shared.failure.store(NO_MEDIA, Release);
        return Err(io::Error::other("No media for 12 seconds"));
    }
    Ok(())
}

/// Takes the place of the writer thread and reads what the queue got.
#[cfg(test)]
pub(crate) struct Listener(Receiver<Packet>);
#[cfg(test)]
impl Listener {
    /// (timestamp, IDR, bytes) of the frames queued since the last call.
    pub(crate) fn frames(&self) -> Vec<(u32, bool, Vec<u8>)> {
        let video = |p: Packet| match p.track {
            Track::Video(headers) => Some((p.ts, headers.is_some(), p.bytes)),
            Track::Audio => None,
        };
        self.0.try_iter().filter_map(video).collect()
    }
}
#[cfg(test)]
impl Feed {
    /// Arms the recorder without a file. `packets`: size of its queue.
    pub(crate) fn listen(&self, packets: usize) -> Listener {
        let (tx, rx) = mpsc::sync_channel(packets);
        *self.0.tx.lock().unwrap() = Some(tx);
        self.0.state.store(ARMED, Release);
        Listener(rx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const CONFIG: &[u8] = &[0, 0, 0, 1, 0x67, 66, 0xc0, 31, 0, 0, 1, 0x68, 1];
    const IDR: &[u8] = &[0, 0, 0, 1, 0x65, 1];
    const P: &[u8] = &[0, 0, 1, 0x41, 22];
    fn pair() -> (Recording, VideoTap) {
        let rec = Recording::default();
        let mut tap = VideoTap {
            feed: rec.feed.clone(),
            ..Default::default()
        };
        tap.video(0, (0, 0), false, Some((1280, 720)), CONFIG);
        (rec, tap)
    }
    #[test]
    fn silent_stream_closes_at_deadline_even_with_sender_open() {
        let shared = Shared::default();
        let (tx, rx) = mpsc::sync_channel(1);
        *shared.tx.lock().unwrap() = Some(tx);
        shared.state.store(ARMED, Release);
        let before = Instant::now();
        assert!(write_session(&std::env::temp_dir(), &shared, rx, before + Duration::from_millis(30)).is_err());
        assert!(before.elapsed() < Duration::from_secs(2));
        assert!(shared.tx.lock().unwrap().is_none());
        assert_eq!(shared.failure.load(Acquire), NO_MEDIA);
    }
    #[test]
    #[ignore = "30 second real-time clip"]
    fn wall_clock_auto_stop() {
        let dir = std::env::temp_dir().join(format!("gv-realtime-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (mut rec, mut tap) = pair();
        let start = Instant::now();
        rec.start(dir.clone());
        tap.video(0, (0, 0), true, Some((1280, 720)), IDR);
        for i in 1..=330 {
            if !rec.active() { break; }
            thread::sleep(Duration::from_millis(100));
            // Keep audio live but deliberately slower than the wall clock.
            rec.feed.audio(i * 960, &[1, 2]);
        }
        assert!(!rec.active());
        rec.close();
        assert!(rec.saved());
        assert!((30..32).contains(&start.elapsed().as_secs()));
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn space_messages() {
        let rec = Recording::default();
        rec.feed.0.state.store(FAILED, Release);
        let shared = &rec.feed.0;
        assert!(require_space(shared, None).is_err());
        assert_eq!(rec.badge(), "REC ! ux0:");
        assert!(require_space(shared, Some(64 * 1024 * 1024 - 1)).is_err());
        assert_eq!(rec.badge(), "REC ! <64 MiB");
        assert!(require_space(shared, Some(64 * 1024 * 1024)).is_ok());
    }
    #[test]
    fn rollover_and_reordering() {
        let mut clock = Clock::new(u32::MAX - 899, 5, 90_000);
        assert_eq!(clock.ms(0), Some(15));
        assert_eq!(clock.ms(u32::MAX), None);
        assert_eq!(clock.ms(900), Some(25));
    }
    #[test]
    fn source_clock_limit_closes_and_next_recording_is_a_new_file() {
        let dir = std::env::temp_dir().join(format!("gv-limit-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (mut rec, mut tap) = pair();
        rec.start(dir.clone());
        assert_eq!(rec.seconds_left(), Some(30));
        tap.video(0, (1, 1), true, Some((1280, 720)), IDR);
        rec.feed.audio(0, &[1]);
        rec.feed.audio(30 * 48_000, b"afterAudioLimit");
        tap.video(30 * 90_000, (2, 2), false, None, b"afterVideoLimit");
        rec.writer.take().unwrap().join().unwrap();
        assert!(rec.saved());
        assert_eq!(rec.seconds_left(), None);
        let path = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let bytes = fs::read(&path).unwrap();
        assert!(!bytes.windows(5).any(|b| b == b"after"));
        rec.start(dir.clone());
        tap.video(90_000 * 31, (3, 3), true, None, IDR);
        rec.stop();
        rec.close();
        assert!(rec.saved());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        assert_eq!(fs::read(path).unwrap(), bytes);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn keyframe_and_recovery() {
        let (rec, mut tap) = pair();
        let (tx, rx) = mpsc::sync_channel(8);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(ARMED, Release);
        assert!(tap.video(0, (0, 0), false, None, P));
        assert!(!tap.video(1, (0, 0), false, None, P));
        rec.feed.audio(3, &[1, 2]);
        assert!(rx.try_recv().is_err());
        tap.video(2, (0, 0), true, None, IDR);
        assert_eq!(rx.try_recv().unwrap().ts, 2);
        tap.damaged(3, Some((0, 0)), Cut::Tail);
        tap.video(3, (0, 0), false, None, P);
        tap.video(4, (0, 0), true, None, IDR);
        tap.video(5, (1, 1), false, None, P);
        assert_eq!(rx.try_recv().unwrap().ts, 4);
        assert_eq!(rx.try_recv().unwrap().ts, 5);
        assert_eq!(rec.badge(), "REC");
    }
    /// A recorder in REC whose last frame is `ts`, packets 65534..=1.
    fn writing(packets: usize, ts: u32) -> (Recording, VideoTap, Listener) {
        let (rec, mut tap) = pair();
        let port = rec.feed.listen(packets);
        tap.video(ts.wrapping_sub(1500), (65_530, 65_533), true, None, IDR);
        tap.video(ts, (65_534, 1), false, None, P);
        assert_eq!(port.frames().len(), 2);
        (rec, tap, port)
    }
    #[test]
    fn only_packets_of_the_recorded_frame_are_copies() {
        let ts = 7_000;
        for (at, span, copy) in [
            (ts, Some((65_534, 1)), true),
            (ts, Some((65_534, 65_534)), true),
            (ts, Some((65_535, 0)), true),
            (ts, Some((1, 1)), true),
            (ts, Some((65_533, 65_534)), false), // one before the start
            (ts, Some((1, 2)), false),           // one past the end
            (ts, Some((2, 2)), false),
            (ts, Some((1, 65_534)), false), // all the way around
            (ts, None, false),              // discarded: nothing to prove it with
            (ts + 1, Some((65_534, 1)), false),
            (ts - 1500, Some((65_530, 65_533)), true), // previous accepted frame
            (ts - 1500, Some((65_530, 65_534)), false), // extends outside it
        ] {
            let (rec, mut tap, port) = writing(8, ts);
            tap.damaged(at, span, Cut::Tail);
            tap.video(ts + 1500, (2, 3), false, None, P);
            assert_eq!(port.frames().len(), usize::from(copy), "{at} {span:?}");
            let row = rec.feed.take_stats();
            assert_eq!((row.replayed, row.skipped), (u64::from(copy), u64::from(!copy)));
            assert_eq!(row.cuts, [u64::from(!copy), 0, 0, 0, 0]);
        }
    }
    #[test]
    fn delayed_copies_do_not_cut_the_clip_or_append_old_frames() {
        let (rec, mut tap, port) = writing(100, 3000);
        for n in 2..=31u16 {
            tap.video(1500 * (n as u32 + 1), (n, n), false, None, P);
        }
        tap.damaged(1500, Some((65_530, 65_532)), Cut::Start);
        tap.video(3000, (65_534, 1), false, None, P);
        tap.video(49_500, (32, 32), false, None, P);
        assert_eq!(port.frames().len(), 31);
        let row = rec.feed.take_stats();
        assert_eq!((row.replayed, row.skipped, row.cuts), (2, 0, [0; 5]));
        // Once evicted, no longer make any assumption about these packets.
        tap.damaged(1500, Some((65_530, 65_532)), Cut::Start);
        tap.video(51_000, (33, 33), false, None, P);
        assert!(port.frames().is_empty());
    }
    #[test]
    fn a_copy_never_closes_or_hides_a_cut() {
        let (rec, mut tap, port) = writing(8, 3_000);
        tap.damaged(4_500, Some((2, 2)), Cut::Holes);
        tap.damaged(3_000, Some((0, 0)), Cut::Tail);
        tap.damaged(6_000, Some((4, 4)), Cut::Start);
        tap.video(7_500, (6, 7), false, None, P);
        assert!(port.frames().is_empty());
        let row = rec.feed.take_stats();
        assert_eq!((row.cuts, row.replayed), ([0, 0, 1, 0, 0], 1), "the first loss is the cause");
        // An IDR older than the last loss is a picture, not a repair.
        tap.video(5_000, (3, 3), true, None, IDR);
        tap.video(7_500, (6, 7), false, None, P);
        assert_eq!(port.frames().len(), 1);
        assert_eq!(rec.feed.take_stats().idr_back, 0);
        tap.video(9_000, (8, 8), true, None, IDR);
        tap.video(10_500, (9, 9), false, None, P);
        assert_eq!(port.frames().len(), 2);
        assert_eq!(rec.feed.take_stats().idr_back, 1);
    }
    #[test]
    fn losses_compare_across_the_timestamp_wrap() {
        let (_rec, mut tap, port) = writing(8, u32::MAX - 100);
        tap.damaged(1_399, Some((2, 2)), Cut::Tail);
        tap.video(u32::MAX - 50, (2, 2), true, None, IDR); // older than the loss
        tap.video(2_899, (3, 3), false, None, P);
        assert_eq!(port.frames().len(), 1);
        tap.video(4_399, (4, 4), true, None, IDR);
        tap.video(5_899, (5, 5), false, None, P);
        assert_eq!(port.frames().len(), 2);
    }
    #[test]
    fn a_frame_lost_whole_cuts_until_an_idr() {
        let (rec, mut tap, port) = writing(8, 3_000);
        tap.video(4_500, (2, 4), false, None, P);
        assert_eq!(port.frames().len(), 1, "0..=1 then 2");
        tap.video(7_500, (6, 7), false, None, P); // 5 never came
        tap.video(9_000, (8, 8), false, None, P);
        assert!(port.frames().is_empty());
        let row = rec.feed.take_stats();
        assert_eq!((row.cuts, row.skipped), ([0, 0, 0, 0, 1], 2), "its first frame included");
        // An IDR needs nothing before it, nor does the gap in front of it matter.
        tap.video(12_000, (12, 12), true, None, IDR);
        tap.video(13_500, (13, 13), false, None, P);
        assert_eq!(port.frames().len(), 2);
        let row = rec.feed.take_stats();
        assert_eq!((row.cuts, row.idr_back, row.skipped), ([0; 5], 1, 0));
    }
    #[test]
    fn only_padding_that_arrived_explains_a_gap() {
        for (seen, first, whole) in [
            (vec![2, 3], 4, true),
            (vec![3, 2, 2], 4, true),
            (vec![2], 4, false),
            (vec![3, 4], 4, false),
            (vec![65_533, 1], 3, false), // numbers of the frame before
            ((2..130).collect(), 130, true),
            ((2..131).collect(), 131, false), // past the limit
        ] {
            let (rec, mut tap, port) = writing(8, 3_000);
            for n in &seen {
                tap.padding(*n);
            }
            tap.video(4_500, (first, first), false, None, P);
            assert_eq!(port.frames().len(), usize::from(whole), "{seen:?} {first}");
            assert_eq!(rec.feed.take_stats().cuts[4], u64::from(!whole));
        }
        // Across the wrap, and between an IDR and its first frame.
        let (_rec, mut tap, port) = writing(8, 3_000);
        tap.video(4_500, (65_534, 65_534), true, None, IDR);
        for n in [65_535, 0] {
            tap.padding(n);
        }
        tap.video(6_000, (1, 1), false, None, P);
        assert_eq!(port.frames().len(), 2);
    }
    #[test]
    fn old_padding_explains_nothing_one_turn_later() {
        let (_rec, mut tap, port) = writing(8, 3_000);
        tap.padding(2);
        tap.video(4_500, (3, 3), false, None, P);
        assert!(tap.padding.is_empty());
        // The same numbers again, and this time 2 is missing.
        for (ts, n) in [(6_000, 20_003), (7_500, 40_003), (9_000, 60_003), (10_500, 1)] {
            tap.video(ts, (n, n), true, None, IDR);
        }
        assert_eq!(port.frames().len(), 5);
        tap.video(12_000, (3, 3), false, None, P);
        assert!(port.frames().is_empty());
        // Nor does padding that arrived between recordings.
        let (rec, mut tap, port) = writing(8, 3_000);
        rec.feed.0.state.store(SAVING, Release);
        tap.padding(2);
        rec.feed.0.state.store(ARMED, Release);
        tap.video(4_500, (1, 1), true, None, IDR);
        tap.video(6_000, (3, 3), false, None, P);
        assert_eq!(port.frames().len(), 1);
    }
    #[test]
    fn an_idr_the_queue_did_not_take_repairs_nothing() {
        // A loss is open and the port is busy for a moment.
        let (rec, mut tap, port) = writing(8, 3_000);
        tap.damaged(4_500, Some((2, 2)), Cut::Tail);
        let busy = rec.feed.0.tx.lock().unwrap();
        tap.video(6_000, (3, 3), true, None, IDR);
        drop(busy);
        tap.video(7_500, (4, 4), false, None, P);
        assert!(port.frames().is_empty());
        assert_eq!(rec.feed.take_stats().idr_back, 0);
        // No loss: the missing IDR is one.
        let (rec, mut tap, port) = writing(8, 3_000);
        let busy = rec.feed.0.tx.lock().unwrap();
        tap.video(4_500, (2, 2), true, None, IDR);
        drop(busy);
        tap.video(6_000, (3, 3), false, None, P);
        assert!(port.frames().is_empty());
        tap.video(7_500, (4, 4), true, None, IDR);
        tap.video(9_000, (5, 5), false, None, P);
        assert_eq!(port.frames().len(), 2);
        // Arming: it goes on waiting.
        let (rec, mut tap) = pair();
        let port = rec.feed.listen(8);
        let busy = rec.feed.0.tx.lock().unwrap();
        tap.video(1, (1, 1), true, None, IDR);
        drop(busy);
        assert!(tap.armed());
        tap.video(1_501, (2, 2), false, None, P);
        assert!(port.frames().is_empty());
        // A full queue stops the recording, as before.
        let (rec, mut tap, port) = writing(2, 3_000);
        for (ts, n) in [(4_500, 2), (6_000, 3), (7_500, 4)] {
            tap.video(ts, (n, n), true, None, IDR);
        }
        assert_eq!(rec.badge(), "REC ! FIFO");
        tap.video(9_000, (5, 5), false, None, P);
        assert_eq!(port.frames().len(), 2);
    }
    #[test]
    fn stopped_recording_takes_no_more_packets() {
        let (rec, mut tap, port) = writing(8, 3_000);
        tap.damaged(4_500, Some((2, 2)), Cut::Tail);
        rec.stop();
        tap.video(9_000, (8, 8), true, None, IDR);
        tap.video(10_500, (9, 9), false, None, P);
        assert!(!rec.active());
        assert!(port.frames().is_empty());
    }
    #[test]
    fn copies_take_no_room_and_losses_do_not_stop_the_audio() {
        let (rec, mut tap) = pair();
        let (tx, rx) = mpsc::sync_channel(4);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(ARMED, Release);
        tap.video(0, (1, 2), true, None, IDR);
        tap.video(1_500, (3, 4), false, None, P);
        let held = rec.feed.0.queued.load(Relaxed);
        for _ in 0..QUEUE_PACKETS * 2 {
            tap.damaged(1_500, Some((3, 3)), Cut::Tail);
            tap.video(1_500, (3, 4), false, None, P);
        }
        assert_eq!((rec.badge(), rec.feed.0.queued.load(Relaxed)), ("REC", held));
        tap.damaged(3_000, Some((5, 5)), Cut::Tail);
        rec.feed.audio(960, &[1, 2]);
        tap.video(4_500, (7, 8), false, None, P);
        rec.feed.audio(1_920, &[3, 4]);
        let row = rec.feed.take_stats();
        assert_eq!((row.peak_packets, row.refused_packets), (4, 0));
        assert_eq!(row.replayed, QUEUE_PACKETS as u64 * 4);
        // The queue is full now: the limit is where it was.
        rec.feed.audio(2_880, &[5, 6]);
        assert_eq!(rec.badge(), "REC ! FIFO");
        let tracks: Vec<bool> = rx.try_iter().map(|p| matches!(p.track, Track::Audio)).collect();
        assert_eq!(tracks, [false, false, true, true]);
    }
    #[test]
    fn stalled_storage_accepts_three_seconds_at_five_mbps_in_order() {
        let (rec, _) = pair();
        let (tx, rx) = mpsc::sync_channel(QUEUE_PACKETS);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(WRITING, Release);
        for i in 0..330 {
            let (track, size) = if i % 11 < 6 {
                (Track::Video(None), 10_417)
            } else {
                (Track::Audio, 320)
            };
            rec.feed.offer(track, i, &vec![0; size]);
        }
        assert_eq!(rec.badge(), "REC");
        assert!(rec.feed.0.queued.load(Relaxed) < QUEUE_BYTES);
        for i in 0..330 {
            assert_eq!(rx.try_recv().unwrap().ts, i);
        }
    }
    #[test]
    fn missing_video_keeps_indicators_on_the_audio_grid() {
        let dir = std::env::temp_dir().join(format!("gv-audio-grid-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let (mut rec, mut tap) = pair();
        rec.start(dir.clone());
        tap.video(0, (0, 0), true, Some((1280, 720)), IDR);
        for i in 0..=110 {
            rec.feed.audio(960 * i, &[1, 2]);
        }
        tap.video(198_000, (0, 0), true, Some((1280, 720)), IDR);
        rec.close();
        let path = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        let data = fs::read(path).unwrap();
        assert_eq!(data.windows(3).filter(|w| *w == b"FPS").count(), 3);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn saturation_is_told_apart_without_moving_the_limits() {
        // Slots: 384 get in, the next is refused and leaves no trace.
        let (rec, _) = pair();
        let (tx, rx) = mpsc::sync_channel(QUEUE_PACKETS);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(WRITING, Release);
        for i in 0..=QUEUE_PACKETS as u32 {
            rec.feed.offer(Track::Audio, i, &[0; 10]);
        }
        let row = rec.feed.take_stats();
        assert_eq!((row.refused_packets, row.refused_bytes), (1, 0));
        assert_eq!((row.peak_packets, row.peak_bytes), (384, 3_840));
        assert_eq!(rec.feed.0.queued.load(Relaxed), 3_840);
        assert_eq!(rec.badge(), "REC ! FIFO");
        assert_eq!(rx.try_iter().count(), QUEUE_PACKETS);

        // Bytes.
        let (rec, _) = pair();
        let (tx, _rx) = mpsc::sync_channel(QUEUE_PACKETS);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(WRITING, Release);
        for i in 0..3 {
            rec.feed.offer(Track::Video(None), i, &vec![0; QUEUE_BYTES / 2]);
        }
        let row = rec.feed.take_stats();
        assert_eq!((row.refused_packets, row.refused_bytes), (0, 1));
        assert_eq!((row.peak_packets, row.peak_bytes), (2, QUEUE_BYTES as u64));
    }
    #[test]
    fn a_dead_writer_is_not_a_full_queue() {
        let (rec, _) = pair();
        let (tx, rx) = mpsc::sync_channel(QUEUE_PACKETS);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(WRITING, Release);
        drop(rx);
        rec.feed.audio(1, &[0; 10]);
        assert_eq!(rec.badge(), "REC ! I/O");
        assert_eq!(rec.feed.0.queued.load(Relaxed), 0);
        assert_eq!(rec.feed.take_stats(), Window::default());
    }
    #[test]
    fn congestion_stops_recorder() {
        for size in [1, QUEUE_BYTES + 1] {
            let (rec, _) = pair();
            let (tx, _rx) = mpsc::sync_channel(1);
            *rec.feed.0.tx.lock().unwrap() = Some(tx);
            rec.feed.0.state.store(WRITING, Release);
            rec.feed.audio(1, &vec![0; size]);
            assert_eq!(rec.active(), size == 1);
            rec.feed.audio(2, &[7]);
            assert_eq!(rec.badge(), "REC ! FIFO");
        }
    }
    #[test]
    fn failure_and_restart_and_split() {
        let dir = std::env::temp_dir().join(format!(
            "gv-rec-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let (mut rec, mut tap) = pair();
        let file = dir.join("file");
        File::create(&file).unwrap();
        rec.start(file.clone());
        tap.video(0, (0, 0), true, None, IDR);
        rec.close();
        assert_eq!(rec.label(), "paused-record-error");
        fs::remove_file(file).unwrap();
        for n in 1..=2 {
            rec.start(dir.clone());
            tap.video(0, (0, 0), true, Some((1280, 720)), IDR);
            rec.feed.audio(1, &[1, 2, 3]);
            tap.video(1500, (0, 0), true, Some((960, 544)), IDR);
            rec.close();
            assert_eq!(rec.label(), "paused-record-saved");
            assert_eq!(fs::read_dir(&dir).unwrap().count(), n * 2);
        }
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn no_partial_file_without_idr() {
        let (mut rec, mut tap) = pair();
        rec.start(std::env::temp_dir());
        tap.video(0, (0, 0), false, None, P);
        rec.close();
        assert_eq!(rec.label(), "paused-record-error");
    }
    #[test]
    #[ignore = "synthetic input from docs/examples/recording_smoke.py"]
    fn synthetic() {
        let dir = PathBuf::from(std::env::var_os("GV_FIXTURE").unwrap());
        let bytes = fs::read(dir.join("samples.bin")).unwrap();
        let mut rec = Recording::default();
        let mut tap = VideoTap {
            feed: rec.feed.clone(),
            ..Default::default()
        };
        rec.start(dir);
        let mut input = &bytes[..];
        let mut seq = 0u16;
        while !input.is_empty() {
            let ts = u32::from_le_bytes(input[1..5].try_into().unwrap());
            let n = u32::from_le_bytes(input[5..9].try_into().unwrap()) as usize;
            let data = &input[9..9 + n];
            match input[0] {
                0 => rec.feed.audio(ts, data),
                v => {
                    tap.video(ts, (seq, seq), v == 2, Some((1280, 720)), data);
                    seq = seq.wrapping_add(1);
                }
            }
            input = &input[9 + n..];
            // This fixture is fed faster than real time. Let the writer catch up.
            while rec.feed.0.queued.load(Relaxed) > 0 && rec.active() {
                thread::sleep(Duration::from_micros(100));
            }
        }
        rec.close();
        assert_eq!(rec.label(), "paused-record-saved");
    }
}
