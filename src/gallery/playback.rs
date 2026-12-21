//! One timeline for video and audio. Pause takes effect at the UI command,
//! even if the worker is inside a slow decode or waiting for the next packet.
use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Timeline {
    anchor: Option<Instant>,
    elapsed: Duration,
    paused: bool,
    stopped: bool,
}

impl Timeline {
    fn position(&self, now: Instant) -> Duration {
        self.elapsed
            + self
                .anchor
                .map_or(Duration::ZERO, |t| now.saturating_duration_since(t))
    }

    fn pause(&mut self, paused: bool, now: Instant) {
        if self.paused == paused {
            return;
        }
        self.elapsed = self.position(now);
        self.anchor = None;
        self.paused = paused;
    }
}

#[derive(Default)]
pub(super) struct Playback {
    timeline: Mutex<Timeline>,
    changed: Condvar,
}

impl Playback {
    pub(super) fn pause(&self, paused: bool) {
        let mut t = self.timeline.lock().unwrap();
        t.pause(paused, Instant::now());
        self.changed.notify_all();
    }

    pub(super) fn stop(&self) {
        self.timeline.lock().unwrap().stopped = true;
        self.changed.notify_all();
    }

    pub(super) fn elapsed(&self) -> Duration {
        self.timeline.lock().unwrap().position(Instant::now())
    }

    /// The clock starts with the first packet, not while the decoder opens.
    /// Both a timed wait and an indefinite pause can be interrupted on exit.
    pub(super) fn wait_for(&self, ms: u64) -> bool {
        let due = Duration::from_millis(ms.saturating_sub(12));
        let mut t = self.timeline.lock().unwrap();
        loop {
            if t.stopped {
                return false;
            }
            if t.paused {
                t = self.changed.wait(t).unwrap();
                continue;
            }
            let now = Instant::now();
            t.anchor.get_or_insert(now);
            let wait = due.saturating_sub(t.position(now));
            if wait.is_zero() {
                return true;
            }
            t = self
                .changed
                .wait_timeout(t, wait.min(Duration::from_secs(1)))
                .unwrap()
                .0;
        }
    }
}

/// Never discard compressed dependencies. Pace only costly display copies.
/// Behind schedule, skip intermediate pictures but keep moving at 15 Hz
/// on a 60 Hz source. Use media time so pausing does not change the cadence.
pub(super) fn display_due(last: Option<u64>, pts: u64, elapsed: Duration) -> bool {
    let interval = if elapsed.as_millis() > pts as u128 + 160 {
        65
    } else {
        32
    };
    last.is_none_or(|prev| pts >= prev.saturating_add(interval))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn slow_display_keeps_moving_and_recovers_normal_cadence() {
        let mut last = None;
        for (second, late, target) in [(0, 0, 30), (1, 300, 15), (2, 0, 30)] {
            let mut count = 0;
            for i in 0..60 {
                let pts = 1000 * second + (i * 1000) / 60;
                if display_due(last, pts, Duration::from_millis(pts + late)) {
                    last = Some(pts);
                    count += 1;
                }
            }
            assert_eq!(count, target);
        }
        assert!(display_due(last, 6000, Duration::from_secs(6)));
    }

    #[test]
    fn repeated_pause_and_resume_preserve_elapsed_time() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut t = Timeline {
            anchor: Some(start),
            ..Default::default()
        };
        t.pause(true, at(375));
        t.pause(true, at(425));
        assert_eq!(t.position(at(3500)), Duration::from_millis(375));
        t.pause(false, at(3500));
        t.anchor.get_or_insert(at(3500));
        t.pause(false, at(3510));
        t.pause(true, at(3550));
        assert_eq!(t.position(at(9000)), Duration::from_millis(425));
    }

    #[test]
    fn pause_before_first_frame_then_cancel() {
        let p = Arc::new(Playback::default());
        p.pause(true);
        let other = p.clone();
        let worker = std::thread::spawn(move || other.wait_for(0));
        assert_eq!(p.elapsed(), Duration::ZERO);
        p.stop();
        assert!(!worker.join().unwrap());
    }

    #[test]
    fn worker_waits_for_resume_and_exit_interrupts_long_gap() {
        let p = Arc::new(Playback::default());
        assert!(p.wait_for(0));
        p.pause(true);
        let before = p.elapsed();
        let (tx, rx) = std::sync::mpsc::channel();
        let other = p.clone();
        let worker = std::thread::spawn(move || {
            tx.send(other.wait_for(0)).unwrap();
            other.wait_for(60_000)
        });
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(p.elapsed(), before);
        p.pause(false);
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        p.stop();
        assert!(!worker.join().unwrap());
    }
}
