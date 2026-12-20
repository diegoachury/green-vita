//! Optional bench only (`--cfg recover51_bench`), macOS only: a monotonic clock
//! that a run can take over, so that scenarios of the real session are repeatable
//! to the microsecond and independent of the load of the computer. On this system
//! `Instant::now` ends in the C function `clock_gettime`, and the one defined here
//! wins at link time; a test below checks that it did. The ordinary suite uses the
//! real clock and never links this file.
#[cfg(not(target_os = "macos"))]
compile_error!("recover51_bench replaces the clock of macOS only");
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::time::Duration;

/// ns. 0 = the real clock.
static NOW: AtomicU64 = AtomicU64::new(0);
/// How far the tests pushed the clock: it never goes back when they end.
static AHEAD: AtomicU64 = AtomicU64::new(0);

#[repr(C)]
pub struct Timespec {
    sec: i64,
    ns: i64,
}

mod os {
    /// CLOCK_UPTIME_RAW, the one behind `Instant`.
    pub const MONOTONIC: i32 = 8;
    unsafe extern "C" {
        fn clock_gettime_nsec_np(id: u32) -> u64;
    }
    pub fn read(id: i32) -> u64 {
        unsafe { clock_gettime_nsec_np(id as u32) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(id: i32, out: *mut Timespec) -> i32 {
    let ns = match NOW.load(SeqCst) {
        _ if id != os::MONOTONIC => os::read(id),
        0 => os::read(id) + AHEAD.load(SeqCst),
        now => now,
    };
    unsafe { out.write(Timespec { sec: (ns / 1_000_000_000) as i64, ns: (ns % 1_000_000_000) as i64 }) };
    0
}

/// Stops the clock until dropped. Only `advance` moves it.
pub struct Stopped(());
impl Stopped {
    pub fn new() -> Self {
        assert_eq!(NOW.swap(os::read(os::MONOTONIC) + AHEAD.load(SeqCst), SeqCst), 0, "one at a time");
        Self(())
    }
}
impl Drop for Stopped {
    fn drop(&mut self) {
        let end = NOW.swap(0, SeqCst);
        AHEAD.store(end.saturating_sub(os::read(os::MONOTONIC)), SeqCst);
    }
}

/// Lets `time` pass: at once if the clock is stopped, else by sleeping.
pub fn advance(time: Duration) {
    if NOW.load(SeqCst) == 0 {
        std::thread::sleep(time);
    } else {
        NOW.fetch_add(time.as_nanos() as u64, SeqCst);
    }
}

#[cfg(test)]
#[test]
fn stopped_clock_moves_only_by_hand_and_never_back() {
    use std::time::Instant;
    let before = Instant::now();
    let clock = Stopped::new();
    let t = Instant::now();
    assert!(t >= before);
    assert_eq!(Instant::now(), t);
    advance(Duration::from_secs(5));
    assert_eq!(Instant::now() - t, Duration::from_secs(5));
    drop(clock);
    let after = Instant::now();
    assert!(after - t >= Duration::from_secs(5));
    std::thread::sleep(Duration::from_millis(2));
    assert!(Instant::now() - after >= Duration::from_millis(2));
}
