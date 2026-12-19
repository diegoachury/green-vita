//! Policy shared by signaling, the settings screen and receiver diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub cap_kbps: u32,
    pub observe: bool,
    pub active: bool,
    pub lab_kbps: u32,
    pub idr_admission: bool,
    pub input_priority: bool,
}

impl Profile {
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
