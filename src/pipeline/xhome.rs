//! Policy shared by signaling, the settings screen and receiver diagnostics.
// Declared here so `rustc --test src/pipeline/xhome.rs` runs its tests.
#[path = "next_cap.rs"]
pub(crate) mod next_cap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub cap_kbps: u32,
    pub observe: bool,
    pub active: bool,
    pub lab_kbps: u32,
    pub idr_admission: bool,
    pub input_priority: bool,
    pub safe_recovery: bool,
    pub arrival_deadlines: bool,
    pub input_edges: bool,
    pub cap_advice: bool,
    /// Highest cap the advice may name. 0 = advice off.
    pub advice_ceiling: u32,
}

/// Lab experiments of one session, as requested in the settings file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Experiments {
    pub safe_recovery: bool,
    pub arrival_deadlines: bool,
    pub input_edges: bool,
    pub cap_advice: bool,
}

impl Profile {
    /// Each one only in a home session of a Lab build, and only if requested.
    pub fn with_experiments(mut self, home: bool, lab_build: bool, requested: Experiments) -> Self {
        let on = home && lab_build;
        self.safe_recovery = on && requested.safe_recovery;
        self.arrival_deadlines = on && requested.arrival_deadlines;
        self.input_edges = on && requested.input_edges;
        self.cap_advice = on && requested.cap_advice;
        self
    }

    /// `accepted`: suggested cap the player took for this connection, 0 = none.
    /// Only lowers the cap, and only with the experiment on.
    pub fn with_accepted_cap(mut self, accepted: u32) -> Self {
        if self.cap_advice {
            self.advice_ceiling = next_cap::ceiling(self.cap_kbps);
            self.cap_kbps = next_cap::apply(self.cap_kbps, accepted);
        }
        self
    }

    pub fn experiments(&self) -> Experiments {
        Experiments {
            safe_recovery: self.safe_recovery,
            arrival_deadlines: self.arrival_deadlines,
            input_edges: self.input_edges,
            cap_advice: self.cap_advice,
        }
    }

    pub fn with_input_priority(mut self, home: bool, lab_build: bool, requested: bool) -> Self {
        self.input_priority = home && lab_build && requested;
        self
    }

    pub fn with_idr_admission(mut self, home: bool, lab_build: bool, requested: bool) -> Self {
        self.idr_admission = home && lab_build && requested;
        self
    }

    pub fn select(home: bool, manual: u32, monitor: bool, enable: bool, lab: u32) -> Self {
        let active = home && enable;
        let lab_kbps = match lab {
            1500 | 2500 | 3500 | 20000 if home => lab,
            _ => 0,
        };
        Self {
            cap_kbps: if active {
                if manual == 0 { 5000 } else { manual.min(5000) }
            } else {
                manual
            },
            observe: home && (monitor || active || lab_kbps != 0),
            active,
            lab_kbps,
            idr_admission: false,
            input_priority: false,
            safe_recovery: false,
            arrival_deadlines: false,
            input_edges: false,
            cap_advice: false,
            advice_ceiling: 0,
        }
    }
}

/// One interval. Never substitute processing timestamps for missing socket stamps.
#[derive(Default)]
pub struct Timing {
    pub matched: u64,
    pub missed: u64,
    pub frames: u64,
    pub local_max_us: u64,
}

impl Timing {
    pub fn record(&mut self, stamp: Option<u64>, now_us: u64) {
        match stamp {
            Some(t) if t <= now_us => {
                self.matched += 1;
                self.local_max_us = self.local_max_us.max(now_us - t);
            }
            _ => self.missed += 1,
        }
    }

    pub fn reliable(&self, rx_gap_us: u64) -> bool {
        self.frames >= 5
            && self.matched >= 19 * self.missed
            && self.matched > 0
            && rx_gap_us < 50_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn priority_never_implied_by_diagnostics_or_adaptation() {
        for mask in 0..8 {
            let home = mask & 1 != 0;
            let p = Profile::select(home, 5000, true, true, 3500);
            assert!(!p.input_priority);
            let q = p.with_input_priority(home, mask & 2 != 0, mask & 4 != 0);
            assert_eq!(q.input_priority, mask == 7);
            assert_eq!(Profile { input_priority: false, ..q }, p);
        }
    }
    #[test]
    fn experiments_are_independent_and_need_home_lab_and_opt_in() {
        for mask in 0..64 {
            let bit = |n: u32| mask & (1 << n) != 0;
            let (home, lab) = (bit(0), bit(1));
            let want = Experiments {
                safe_recovery: bit(2),
                arrival_deadlines: bit(3),
                input_edges: bit(4),
                cap_advice: bit(5),
            };
            let p = Profile::select(home, 5000, true, true, 3500);
            assert_eq!(p.with_experiments(home, lab, Experiments::default()), p);
            let q = p.with_experiments(home, lab, want);
            assert_eq!(q.experiments(), if home && lab { want } else { Experiments::default() });
            assert_eq!(q.with_accepted_cap(0).cap_kbps, p.cap_kbps);
            assert_eq!(q.with_accepted_cap(8000).cap_kbps, p.cap_kbps);
            let lowered = q.with_accepted_cap(3500);
            assert_eq!(lowered.cap_kbps, if q.cap_advice { 3500 } else { p.cap_kbps });
            assert_eq!(lowered.advice_ceiling, if q.cap_advice { 5000 } else { 0 });
            // Nothing else moves: cap, TWCC policy and the auto.8 / auto.9 arms.
            assert_eq!(q.with_experiments(false, false, want), p);
        }
    }
    #[test]
    fn admission_requires_lab_home_and_opt_in() {
        for mask in 0..8 {
            let p = Profile::default().with_idr_admission(mask & 1 != 0, mask & 2 != 0, mask & 4 != 0);
            assert_eq!(p.idr_admission, mask == 7);
            assert!(!p.observe && !p.active);
        }
    }
    #[test]
    fn cloud_and_manual_are_untouched() {
        for cap in [0, 250, 500, 3500, 8000] {
            let manual = Profile {
                cap_kbps: cap,
                ..Profile::default()
            };
            assert_eq!(Profile::select(false, cap, true, true, 2500), manual);
            assert_eq!(Profile::select(true, cap, false, false, 0), manual);
            let monitor = Profile::select(true, cap, true, false, 0);
            assert!(monitor.observe && !monitor.active);
            assert_eq!(monitor.cap_kbps, cap);
        }
    }
    #[test]
    fn auto_respects_lower_manual_and_rejects_unknown_lab_rates() {
        for (cap, expected) in [(0, 5000), (8000, 5000), (3500, 3500), (200, 200)] {
            let p = Profile::select(true, cap, false, true, 100);
            assert!(p.observe && p.active);
            assert_eq!((p.cap_kbps, p.lab_kbps), (expected, 0));
        }
        assert_eq!(
            Profile::select(true, 5000, false, false, 2500).lab_kbps,
            2500
        );
    }
    #[test]
    fn exclude_poor_coverage_and_receive_stalls() {
        let mut t = Timing::default();
        assert!(!t.reliable(0));
        t.frames = 5;
        t.record(None, 100);
        for i in 0..19 {
            t.record(Some(i), i + 90_000);
        }
        assert_eq!(t.local_max_us, 90_000);
        assert!(t.reliable(1000));
        assert!(!t.reliable(50_000));
        t.record(None, 500);
        assert!(!t.reliable(0));
    }
}
