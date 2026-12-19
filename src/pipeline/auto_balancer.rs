//! Auto Balancer for xHome: classifies one telemetry row per second and
//! suggests a bitrate cap for the NEXT connection. Observation only: pure
//! state, no I/O, no clock and no effect on the running stream.
//!
//! Possible congestion (includes local scheduling delays) = a queue peak of at least 120 ms confirmed by frame
//! damage or by 50 ms of drift, in 3 of the last 5 useful rows. Local pressure
//! (decoder queue) is reported next to it and never hides it: one second can
//! have both. The thresholds come from a single play session
//! (docs/XHOME-MOBILE.md) and still need independent traces.

/// Highest cap suggested automatically; manual caps above it are untouched.
const AUTO_CEILING_KBPS: u32 = 5_000;
const FLOOR_KBPS: u32 = 500;
const STEP_UP_KBPS: u32 = 500;

const QUEUE_PEAK_US: u64 = 120_000;
const DRIFT_US: i64 = 50_000;
const WINDOW: usize = 5;
const WINDOW_HITS: u32 = 3;
const BASELINE_ROWS: usize = 5;

/// Useful rows in a row without a hit that close a pressure episode. Matches
/// the 10 s minimum filter of the queue estimator.
const EPISODE_CLEAR_ROWS: u32 = 10;
/// Missing rows in a row after which older evidence no longer counts.
const GAP_ROWS: u32 = WINDOW as u32;
/// Stable rows needed before suggesting one step up.
const STABLE_ROWS: u32 = 60;
/// Minimum activity for considering a trial increase.
const NEAR_CAP_PERCENT: u64 = 85;
/// Clock skew tolerated when judging stability (100 ppm, rows are ~1 s). The
/// slip compares the Vita's clock with the console's, so it wanders over a
/// long session; a fixed limit would end up blocking every step up.
const SKEW_US_PER_ROW: i64 = 100;

/// One second of receiver telemetry.
#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    pub queue_peak_us: u64,
    pub slip_us: i64,
    pub dam_holes: u64,
    pub queue_full: u64,
    pub overflow_freezes: u64,
    pub presented: u64,
    pub source_fps: u64,
    pub video_kbps: u64,
    pub waiting_keyframe: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decision {
    /// Pressure signal in 3 of the last 5 useful rows. Cause is unknown.
    pub pressure: bool,
    /// The decoder queue overflowed in this row.
    pub local: bool,
    /// Suggested cap for the next connection.
    pub next_kbps: u32,
}

#[derive(Clone, Debug)]
pub struct Balancer {
    ceiling_kbps: u32,
    next_kbps: u32,
    baseline: [i64; BASELINE_ROWS],
    baseline_len: usize,
    /// Last `WINDOW` useful rows, newest in bit 0.
    hits: u8,
    in_episode: bool,
    clear_rows: u32,
    stable_rows: u32,
    missing_rows: u32,
    rows: i64,
}

impl Balancer {
    /// `requested_cap` is the manual cap in kbps; 0 = no manual cap.
    pub fn new(requested_cap: u32) -> Self {
        let ceiling_kbps = match requested_cap {
            0 => AUTO_CEILING_KBPS,
            cap => cap.min(AUTO_CEILING_KBPS),
        };
        Self {
            ceiling_kbps,
            next_kbps: ceiling_kbps,
            baseline: [0; BASELINE_ROWS],
            baseline_len: 0,
            hits: 0,
            in_episode: false,
            clear_rows: 0,
            stable_rows: 0,
            missing_rows: 0,
            rows: 0,
        }
    }

    /// Feeds one second; `None` = no valid telemetry for it.
    pub fn observe(&mut self, sample: Option<Sample>) -> Decision {
        self.rows = self.rows.saturating_add(1);
        let Some(sample) = sample else {
            self.missing_rows = self.missing_rows.saturating_add(1);
            if self.missing_rows >= GAP_ROWS {
                self.hits = 0;
                self.clear_rows = 0;
                self.stable_rows = 0;
            }
            return self.decision(false, false);
        };
        self.missing_rows = 0;

        let drift_us = self.drift_us(sample.slip_us);
        let queued = sample.queue_peak_us >= QUEUE_PEAK_US;
        let hit = queued && (sample.dam_holes > 0 || drift_us.is_some_and(|d| d >= DRIFT_US));
        self.hits = ((self.hits << 1) | u8::from(hit)) & ((1 << WINDOW) - 1);
        let pressure = self.hits.count_ones() >= WINDOW_HITS;
        let local = sample.queue_full > 0 || sample.overflow_freezes > 0;

        self.track_episode(hit, pressure);

        let drift_limit_us = DRIFT_US.saturating_add(self.rows.saturating_mul(SKEW_US_PER_ROW));
        let delayed = queued || drift_us.is_some_and(|d| d >= drift_limit_us);
        if pressure || local || delayed {
            self.stable_rows = 0;
        } else if drift_us.is_some() && self.has_sustained_activity(&sample) {
            self.stable_rows += 1;
            if self.stable_rows >= STABLE_ROWS {
                self.stable_rows = 0;
                self.next_kbps = (self.next_kbps + STEP_UP_KBPS).min(self.ceiling_kbps);
            }
        }
        // Anything else (quiet menu, isolated damage) neither adds nor resets.

        self.decision(pressure, local)
    }

    /// Lowers the suggestion once, when an episode starts.
    fn track_episode(&mut self, hit: bool, pressure: bool) {
        if pressure && !self.in_episode {
            self.in_episode = true;
            // ~30 % down, on a 100 kbps grid. A manual cap below the floor wins.
            let lowered = self.next_kbps * 7 / 10 / 100 * 100;
            self.next_kbps = lowered.max(FLOOR_KBPS).min(self.ceiling_kbps);
        }
        self.clear_rows = if hit {
            0
        } else {
            self.clear_rows.saturating_add(1)
        };
        if self.clear_rows >= EPISODE_CLEAR_ROWS {
            self.in_episode = false;
        }
    }

    /// Slip above the median of the first useful rows; `None` until it exists.
    fn drift_us(&mut self, slip_us: i64) -> Option<i64> {
        if self.baseline_len < BASELINE_ROWS {
            self.baseline[self.baseline_len] = slip_us;
            self.baseline_len += 1;
            if self.baseline_len == BASELINE_ROWS {
                self.baseline.sort_unstable();
            }
            return None;
        }
        Some(slip_us.saturating_sub(self.baseline[BASELINE_ROWS / 2]))
    }

    /// Clean playback close to the suggested cap. A quiet menu is also smooth
    /// but says nothing about spare capacity.
    fn has_sustained_activity(&self, sample: &Sample) -> bool {
        let source_fps = match sample.source_fps {
            0 => 60,
            fps => fps.min(60),
        };
        sample.dam_holes == 0
            && !sample.waiting_keyframe
            && sample.presented.saturating_mul(4) >= source_fps * 3
            && sample.video_kbps.saturating_mul(100) >= u64::from(self.next_kbps) * NEAR_CAP_PERCENT
    }

    fn decision(&self, pressure: bool, local: bool) -> Decision {
        Decision {
            pressure,
            local,
            next_kbps: self.next_kbps,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn smooth() -> Sample {
        Sample {
            queue_peak_us: 40_000,
            presented: 58,
            source_fps: 60,
            video_kbps: 4_900,
            ..Default::default()
        }
    }

    fn damaged() -> Sample {
        Sample {
            queue_peak_us: 150_000,
            dam_holes: 1,
            ..smooth()
        }
    }

    fn feed(b: &mut Balancer, sample: Sample, rows: usize) -> Decision {
        assert!(rows > 0);
        (0..rows).map(|_| b.observe(Some(sample))).last().unwrap()
    }

    /// Past the baseline, with no stable rows accumulated.
    fn ready(cap: u32) -> Balancer {
        let mut b = Balancer::new(cap);
        feed(&mut b, smooth(), BASELINE_ROWS);
        b
    }

    #[test]
    fn ceiling_respects_manual_cap_and_auto_limit() {
        for (cap, expected) in [
            (0, 5_000),
            (8_000, 5_000),
            (5_000, 5_000),
            (1_500, 1_500),
            (300, 300),
        ] {
            assert_eq!(
                Balancer::new(cap).observe(None).next_kbps,
                expected,
                "cap {cap}"
            );
        }
    }

    #[test]
    fn needs_three_hits_in_five_rows() {
        let mut b = ready(5_000);
        let pattern = [true, false, true, false, true];
        let seen = pattern.map(|hit| {
            b.observe(Some(if hit { damaged() } else { smooth() }))
                .pressure
        });
        assert_eq!(seen, [false, false, false, false, true]);

        let mut b = ready(5_000);
        for hit in [true, true, false, false, false, true, true] {
            let d = b.observe(Some(if hit { damaged() } else { smooth() }));
            assert_eq!((d.pressure, d.next_kbps), (false, 5_000));
        }
    }

    #[test]
    fn thresholds_are_inclusive_and_need_both_signals() {
        let cases = [
            (120_000, 1, 0, true),
            (119_999, 1, 0, false),
            (120_000, 0, 50_000, true),
            (120_000, 0, 49_999, false),
            (900_000, 0, 0, false),
            (0, 9, 900_000, false),
        ];
        for (queue_peak_us, dam_holes, slip_us, expected) in cases {
            let mut b = ready(5_000);
            let s = Sample {
                queue_peak_us,
                dam_holes,
                slip_us,
                ..smooth()
            };
            assert_eq!(feed(&mut b, s, 3).pressure, expected, "{s:?}");
        }
    }

    #[test]
    fn drift_uses_the_median_of_the_first_useful_rows() {
        let mut b = Balancer::new(0);
        for slip_us in [10_000, 900_000, 12_000, -500_000, 11_000] {
            b.observe(None); // missing rows must not enter the baseline
            b.observe(Some(Sample {
                slip_us,
                ..smooth()
            }));
        }
        let late = |slip_us| Sample {
            queue_peak_us: 130_000,
            slip_us,
            ..smooth()
        };
        assert!(!feed(&mut b.clone(), late(60_999), 5).pressure);
        assert!(feed(&mut b, late(61_000), 3).pressure);
    }

    #[test]
    fn local_queue_is_reported_without_hiding_the_network() {
        let mut b = ready(5_000);
        let both = Sample {
            queue_full: 4,
            overflow_freezes: 1,
            ..damaged()
        };
        let d = feed(&mut b, both, 3);
        assert!(d.pressure && d.local);

        let mut b = ready(5_000);
        for s in [
            Sample {
                queue_full: 9,
                ..smooth()
            },
            Sample {
                overflow_freezes: 1,
                ..smooth()
            },
        ] {
            let d = feed(&mut b, s, 20);
            assert_eq!(
                d,
                Decision {
                    pressure: false,
                    local: true,
                    next_kbps: 5_000
                }
            );
        }
    }

    #[test]
    fn missing_rows_are_not_evidence() {
        let mut b = ready(5_000);
        feed(&mut b, damaged(), 2);
        let d = b.observe(None);
        assert_eq!(
            d,
            Decision {
                pressure: false,
                local: false,
                next_kbps: 5_000
            }
        );
        // A short gap keeps the window: this is the third hit.
        assert!(b.observe(Some(damaged())).pressure);

        // A long gap drops it.
        let mut b = ready(5_000);
        feed(&mut b, damaged(), 2);
        for _ in 0..GAP_ROWS {
            b.observe(None);
        }
        assert!(!b.observe(Some(damaged())).pressure);
    }

    #[test]
    fn lowers_once_per_episode_even_if_it_flickers() {
        let mut b = ready(5_000);
        assert_eq!(feed(&mut b, damaged(), 3).next_kbps, 3_500);
        assert_eq!(feed(&mut b, damaged(), 100).next_kbps, 3_500);
        // Pressure drops and returns before the episode has cleared.
        assert!(!feed(&mut b, smooth(), 9).pressure);
        let d = feed(&mut b, damaged(), 3);
        assert_eq!((d.pressure, d.next_kbps), (true, 3_500));
        // Ten clear rows end it; the next one is a new episode.
        feed(&mut b, smooth(), 10);
        assert_eq!(feed(&mut b, damaged(), 3).next_kbps, 2_400);
    }

    #[test]
    fn never_goes_below_the_floor_or_above_a_lower_manual_cap() {
        for (cap, lowest) in [(0, 500), (600, 500), (300, 300)] {
            let mut b = ready(cap);
            for _ in 0..12 {
                feed(&mut b, damaged(), 3);
                feed(&mut b, smooth(), 10);
            }
            assert_eq!(b.next_kbps, lowest, "cap {cap}");
        }
    }

    #[test]
    fn steps_up_after_sixty_stable_rows_up_to_the_ceiling() {
        let mut b = ready(4_000);
        assert_eq!(feed(&mut b, damaged(), 3).next_kbps, 2_800);
        // Two hits are still inside the 5-row window for two more rows.
        feed(&mut b, smooth(), 2);
        assert_eq!(feed(&mut b, smooth(), 59).next_kbps, 2_800);
        assert_eq!(feed(&mut b, smooth(), 1).next_kbps, 3_300);
        assert_eq!(feed(&mut b, smooth(), 60).next_kbps, 3_800);
        assert_eq!(feed(&mut b, smooth(), 600).next_kbps, 4_000);
    }

    #[test]
    fn quiet_menus_and_choppy_playback_do_not_count_as_capacity() {
        for s in [
            Sample {
                video_kbps: 200,
                ..smooth()
            },
            Sample {
                presented: 30,
                ..smooth()
            },
            Sample {
                waiting_keyframe: true,
                ..smooth()
            },
            Sample {
                dam_holes: 1,
                ..smooth()
            },
            Sample {
                queue_full: 1,
                ..smooth()
            },
            Sample {
                queue_peak_us: 120_000,
                ..smooth()
            },
        ] {
            let mut b = ready(5_000);
            feed(&mut b, damaged(), 3);
            assert_eq!(feed(&mut b, s, 600).next_kbps, 3_500, "{s:?}");
        }
    }

    #[test]
    fn quiet_rows_pause_the_count_and_local_pressure_resets_it() {
        let after = |interruption: Sample| {
            let mut b = ready(5_000);
            feed(&mut b, damaged(), 3);
            feed(&mut b, smooth(), 2 + 50);
            feed(&mut b, interruption, 1);
            feed(&mut b, smooth(), 10).next_kbps
        };
        assert_eq!(
            after(Sample {
                video_kbps: 200,
                ..smooth()
            }),
            4_000
        );
        assert_eq!(
            after(Sample {
                queue_full: 1,
                ..smooth()
            }),
            3_500
        );
    }

    #[test]
    fn absorbed_standing_queue_is_not_stable_but_clock_skew_is() {
        // The queue estimator re-bases after 10 s; the drift still shows it.
        let mut b = ready(5_000);
        feed(&mut b, damaged(), 3);
        let absorbed = Sample {
            queue_peak_us: 5_000,
            slip_us: 200_000,
            ..smooth()
        };
        assert_eq!(feed(&mut b, absorbed, 600).next_kbps, 3_500);

        // 50 ppm of skew for an hour (180 ms) must not trap it at a low cap.
        let mut b = ready(5_000);
        for row in 0..3_600_i64 {
            b.observe(Some(Sample {
                slip_us: row * 50,
                ..smooth()
            }));
        }
        feed(
            &mut b,
            Sample {
                slip_us: 180_000,
                ..damaged()
            },
            3,
        );
        let skewed = Sample {
            slip_us: 180_000,
            ..smooth()
        };
        assert_eq!(feed(&mut b, skewed, 2 + 60).next_kbps, 4_000);
    }

    #[test]
    fn extreme_values_do_not_overflow() {
        let mut b = Balancer::new(u32::MAX);
        for slip_us in [
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
            i64::MAX,
            i64::MIN,
        ] {
            let s = Sample {
                queue_peak_us: u64::MAX,
                slip_us,
                dam_holes: u64::MAX,
                queue_full: u64::MAX,
                overflow_freezes: u64::MAX,
                presented: u64::MAX,
                source_fps: u64::MAX,
                video_kbps: u64::MAX,
                waiting_keyframe: true,
            };
            assert!(b.observe(Some(s)).next_kbps <= 5_000);
        }
    }
}
