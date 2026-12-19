//! One recording port per playback session. No filesystem access on the RTC thread.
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
pub(crate) use stats::Window;

const DIRECTORY: &str = "ux0:data/greenvita-lab/recordings";
// 60 video + 50 audio packets/s. The old 96 slots stopped recording
// after ~0.87 s of blocked storage even far below the 2 MiB payload cap.
// 384 slots cover ~3 s at 5 Mbps while keeping the byte budget unchanged.
const QUEUE_PACKETS: usize = 384;
const QUEUE_BYTES: usize = 2 * 1024 * 1024;
const MAX_PART: u64 = 1024 * 1024 * 1024;
const ARMED: u8 = 1;
const WRITING: u8 = 2;
const SAVING: u8 = 3;
const SAVED: u8 = 4;
const PAUSED: u8 = 6;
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
    resume: bool,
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
    resumed_at: Mutex<Option<Instant>>,
    tx: Mutex<Option<SyncSender<Packet>>>,
    stats: stats::Stats,
}
#[derive(Clone, Default)]
pub(crate) struct Feed(Arc<Shared>);

impl Feed {
    pub(crate) fn take_stats(&self) -> Window {
        self.0.stats.drain()
    }

    fn offer(&self, track: Track, ts: u32, data: &[u8]) {
        let Ok(mut port) = self.0.tx.try_lock() else {
            return;
        };
        let Some(tx) = port.as_ref() else { return };
        if !matches!(self.0.state.load(Acquire), ARMED | WRITING) {
            return;
        }
        let size = data.len();
        if size <= QUEUE_BYTES && self.0.queued.load(Relaxed) <= QUEUE_BYTES - size {
            let queued = self.0.queued.fetch_add(size, Relaxed) + size;
            // The writer may have taken a packet it has not counted out yet.
            let packets = self.0.stats.reserve().min(QUEUE_PACKETS);
            let video = matches!(track, Track::Video(_));
            let at = Instant::now();
            let sent = tx.try_send(Packet {
                resume: self.0.state.load(Acquire) == ARMED,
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
                    return;
                }
                Err(TrySendError::Full(_)) => self.0.stats.full_packets(),
                Err(TrySendError::Disconnected(_)) => {
                    // The writer thread is gone. It reports its own reason
                    // after this; a full queue is not it.
                    let _ = self.0.failure.compare_exchange(0, IO, AcqRel, Acquire);
                    self.0.state.store(FAILED, Release);
                    port.take();
                    return;
                }
            }
        } else {
            self.0.stats.full_bytes();
        }
        // A partial prediction chain is worse than stopping at the last good packet.
        self.0.failure.store(QUEUE_FULL, Release);
        self.0.state.store(FAILED, Release);
        port.take();
    }

    pub(crate) fn audio(&self, ts: u32, data: &[u8]) {
        if self.0.state.load(Acquire) == WRITING && !data.is_empty() {
            self.offer(Track::Audio, ts, data);
        }
    }
}

#[derive(Default)]
pub(crate) struct VideoTap {
    pub(crate) feed: Feed,
    headers: Headers,
    broken: bool,
    requested_at: Option<Instant>,
}

impl VideoTap {
    pub(crate) fn damaged(&mut self) {
        self.broken = true;
    }
    // While arming, retry via the normal PLI gate at most once every two seconds.
    pub(crate) fn video(
        &mut self,
        ts: u32,
        key: bool,
        size: Option<(u32, u32)>,
        data: &[u8],
    ) -> bool {
        if key || size.is_some() || !self.headers.ready() {
            self.headers.update(data, size);
        }
        let state = self.feed.0.state.load(Acquire);
        if !matches!(state, ARMED | WRITING) {
            return false;
        }
        let request = state == ARMED
            && (self.feed.0.request_idr.swap(false, AcqRel)
                || self
                    .requested_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(2)));
        if request {
            self.requested_at = Some(Instant::now());
        }
        if key && self.headers.ready() {
            self.broken = false;
            self.feed
                .offer(Track::Video(Some(self.headers.clone())), ts, data);
            self.feed
                .0
                .state
                .compare_exchange(ARMED, WRITING, AcqRel, Acquire)
                .ok();
        } else if state == WRITING && !self.broken && !key {
            self.feed.offer(Track::Video(None), ts, data);
        } else {
            if state == WRITING {
                self.feed.0.stats.skipped();
            }
            return request;
        }
        false
    }
}

#[derive(Default)]
pub(crate) struct Recording {
    pub(crate) feed: Feed,
    writer: Option<JoinHandle<()>>,
}
impl Recording {
    pub(crate) fn update_status(&self, status: &str) {
        if let Ok(mut current) = self.feed.0.status.try_lock() {
            current.clear();
            current.push_str(status);
        }
    }
    pub(crate) fn active(&self) -> bool {
        matches!(self.feed.0.state.load(Acquire), ARMED | WRITING | PAUSED)
    }
    pub(crate) fn badge(&self) -> &'static str {
        match self.feed.0.state.load(Acquire) {
            PAUSED => "PAUSE",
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
            ARMED | WRITING | PAUSED => "paused-record-stop",
            SAVING => "paused-record-saving",
            SAVED => "paused-record-saved",
            FAILED => "paused-record-error",
            _ => "paused-record",
        }
    }
    pub(crate) fn pause(&self) {
        let shared = &self.feed.0;
        if shared
            .state
            .compare_exchange(WRITING, PAUSED, AcqRel, Acquire)
            .is_err()
            && shared.state.load(Acquire) == PAUSED
        {
            shared.stats.paused();
            *shared.resumed_at.lock().unwrap() = Some(Instant::now());
            shared.request_idr.store(true, Release);
            let _ = shared
                .state
                .compare_exchange(PAUSED, ARMED, AcqRel, Acquire);
        }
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
        *shared.resumed_at.lock().unwrap() = None;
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
                let result = write_session(&dir, &shared, rx);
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
        let mut tx = self.feed.0.tx.lock().unwrap();
        if self.active() {
            self.feed.0.state.store(SAVING, Release);
        }
        tx.take();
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

pub(crate) fn picture_file() -> io::Result<File> {
    check_space(&Shared::default())?;
    output(Path::new(DIRECTORY), "png")
}
fn output(dir: &Path, ext: &str) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    for n in 0..100 {
        let path = dir.join(format!("greenvita-51-{stamp}-{n:02}.{ext}"));
        match OpenOptions::new().write(true).create_new(true).open(path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            other => return other,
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
        let out = BufWriter::with_capacity(64 * 1024, output(dir, "mkv")?);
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

// A pause can straddle the old deadline. Give the sender a full IDR
// timeout from the last resume, even if no packet has arrived yet.
fn media_wait(shared: &Shared, last_packet: Instant, now: Instant) -> Duration {
    let timeout = Duration::from_secs(12);
    if shared.state.load(Acquire) == PAUSED {
        return timeout;
    }
    let resumed = *shared.resumed_at.lock().unwrap();
    let latest = last_packet.max(resumed.unwrap_or(last_packet));
    timeout.saturating_sub(now.saturating_duration_since(latest))
}

fn write_session(dir: &Path, shared: &Shared, rx: Receiver<Packet>) -> io::Result<()> {
    check_space(shared)?;
    let mut part: Option<Part> = None;
    let mut next_check = Instant::now() + Duration::from_secs(2);
    let mut last_packet = Instant::now();
    let mut wait = Duration::from_secs(12);
    let mut working: Option<Instant> = None;
    loop {
        if let Some(since) = working.take() {
            shared.stats.written(since.elapsed());
        }
        let p = match rx.recv_timeout(wait) {
            Ok(p) => p,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                wait = media_wait(shared, last_packet, Instant::now());
                if wait.is_zero() {
                    break;
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        last_packet = Instant::now();
        wait = Duration::from_secs(12);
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
            } else if p.resume {
                // A resumed recording starts at an independent picture. Remove
                // the paused time from both tracks, preserving packet order.
                let f = part.as_mut().unwrap();
                let next =
                    (f.video.current() + 17).max(f.audio.as_ref().map_or(0, |c| c.current() + 20));
                f.video = Clock::new(p.ts, next, 90000);
                f.at = p.at;
                f.audio = None;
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
        tap.video(0, false, Some((1280, 720)), CONFIG);
        (rec, tap)
    }
    #[test]
    fn pause_does_not_use_up_the_keyframe_deadline() {
        let shared = Shared::default();
        let start = Instant::now();
        let secs = Duration::from_secs;
        shared.state.store(PAUSED, Release);
        assert_eq!(media_wait(&shared, start, start + secs(24)), secs(12));
        *shared.resumed_at.lock().unwrap() = Some(start + secs(35));
        shared.state.store(ARMED, Release);
        assert_eq!(media_wait(&shared, start, start + secs(36)), secs(11));
        assert_eq!(media_wait(&shared, start, start + secs(47)), Duration::ZERO);
        shared.state.store(WRITING, Release);
        assert_eq!(
            media_wait(&shared, start + secs(44), start + secs(47)),
            secs(9)
        );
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
    fn pause_keeps_one_file_and_rearms_at_an_idr() {
        let (rec, mut tap) = pair();
        let (tx, rx) = mpsc::sync_channel(8);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(ARMED, Release);
        tap.video(1, true, None, IDR);
        assert!(rx.try_recv().unwrap().resume);
        rec.pause();
        assert_eq!(rec.badge(), "PAUSE");
        tap.video(2, true, None, IDR);
        rec.feed.audio(3, &[1]);
        assert!(rx.try_recv().is_err());
        rec.pause();
        assert!(tap.video(4, false, None, P));
        tap.video(5, true, None, IDR);
        let key = rx.try_recv().unwrap();
        assert!(key.resume);
        assert_eq!(key.ts, 5);
        assert_eq!(rec.badge(), "REC");
    }
    #[test]
    fn keyframe_and_recovery() {
        let (rec, mut tap) = pair();
        let (tx, rx) = mpsc::sync_channel(8);
        *rec.feed.0.tx.lock().unwrap() = Some(tx);
        rec.feed.0.state.store(ARMED, Release);
        assert!(tap.video(0, false, None, P));
        assert!(!tap.video(1, false, None, P));
        rec.feed.audio(3, &[1, 2]);
        assert!(rx.try_recv().is_err());
        tap.video(2, true, None, IDR);
        assert_eq!(rx.try_recv().unwrap().ts, 2);
        tap.damaged();
        tap.video(3, false, None, P);
        tap.video(4, true, None, IDR);
        tap.video(5, false, None, P);
        assert_eq!(rx.try_recv().unwrap().ts, 4);
        assert_eq!(rx.try_recv().unwrap().ts, 5);
        assert_eq!(rec.badge(), "REC");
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
        tap.video(0, true, Some((1280, 720)), IDR);
        for i in 0..=110 {
            rec.feed.audio(960 * i, &[1, 2]);
        }
        tap.video(198_000, true, Some((1280, 720)), IDR);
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
        tap.video(0, true, None, IDR);
        rec.close();
        assert_eq!(rec.label(), "paused-record-error");
        fs::remove_file(file).unwrap();
        for n in 1..=2 {
            rec.start(dir.clone());
            tap.video(0, true, Some((1280, 720)), IDR);
            rec.feed.audio(1, &[1, 2, 3]);
            tap.video(1500, true, Some((960, 544)), IDR);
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
        tap.video(0, false, None, P);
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
        while !input.is_empty() {
            let ts = u32::from_le_bytes(input[1..5].try_into().unwrap());
            let n = u32::from_le_bytes(input[5..9].try_into().unwrap()) as usize;
            let data = &input[9..9 + n];
            match input[0] {
                0 => rec.feed.audio(ts, data),
                v => {
                    tap.video(ts, v == 2, Some((1280, 720)), data);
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
