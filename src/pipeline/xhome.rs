//! Policy shared by signaling, the settings screen and receiver diagnostics.
// Declared here so `rustc --test src/pipeline/xhome.rs` runs its tests.
#[path = "next_cap.rs"]
pub(crate) mod next_cap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// CSV code, zero outside a named xHome configuration.
    pub preset: u8,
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
    /// Lab `540p51`: the request that created this session named 960x540.
    pub asked_panel: bool,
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

    /// After `with_preset`, which starts clean.
    pub fn with_asked_panel(mut self, asked: bool) -> Self {
        self.asked_panel = asked && self.recover_trial();
        self
    }

    /// `recover51` and the other Lab trials may run: Balance as `with_preset` leaves it in a Lab
    /// build, with safe recovery and no other experiment.
    pub fn recover_trial(&self) -> bool {
        let safe = Experiments { safe_recovery: true, ..Experiments::default() };
        self.preset == Preset::Balance as u8
            && self.active
            && self.observe
            && self.experiments() == safe
            && !self.idr_admission
            && !self.input_priority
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
            preset: 0,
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
            asked_panel: false,
        }
    }
}

/// A preset overlays only the next home connection. Default retains the
/// existing manual settings, including explicit TWCC and lower bitrate caps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Preset {
    #[default]
    Default = 1,
    Balance = 2,
    Extreme = 3,
}

impl Preset {
    pub fn read(name: Option<&str>) -> Self {
        match name {
            Some("Balance") => Self::Balance,
            Some("Extreme") => Self::Extreme,
            _ => Self::Default,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Balance => "Balance",
            Self::Extreme => "Extreme",
        }
    }

    pub fn step(self, back: bool) -> Self {
        let all = [Self::Default, Self::Balance, Self::Extreme];
        all[(self as usize + if back { 1 } else { 0 }) % 3]
    }

    pub fn ceiling(self, manual: u32) -> u32 {
        let limit = match self {
            Self::Default => return manual,
            Self::Balance => 5000,
            Self::Extreme => 2500,
        };
        if manual == 0 { limit } else { limit.min(manual) }
    }
}

impl Profile {
    pub fn with_preset(mut self, preset: Preset, home: bool, lab_build: bool) -> Self {
        if !home {
            return self;
        }
        if !lab_build {
            // Do not reuse persisted Lab controls, advice, monitoring or simulation.
            return Self {
                preset: Preset::Balance as u8,
                cap_kbps: Preset::Balance.ceiling(self.cap_kbps),
                safe_recovery: true,
                ..Self::default()
            };
        }
        if preset != Preset::Default {
            // New connections start clean: do not combine with the failed
            // priority, admission, arrival deadline or short press trials.
            self = Self::select(true, preset.ceiling(self.cap_kbps), true, true, self.lab_kbps);
            self.safe_recovery = true;
        }
        self.preset = preset as u8;
        self
    }

    /// Only Extreme changes feedback pacing. Budget a nominal 100 bytes
    /// per report against 5% of observed media throughput. This is a proxy,
    /// not an uplink estimate. Keep the tested cadence on silence.
    pub fn feedback_ms(self, video_kbps: u64) -> u64 {
        if self.preset != Preset::Extreme as u8 || video_kbps == 0 {
            return 60;
        }
        16_000_u64.div_ceil(video_kbps).clamp(50, 100)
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
    fn named_presets_are_reversible_and_missing_settings_are_safe() {
        use Preset::*;
        assert_eq!(Preset::read(None), Default);
        assert_eq!(Preset::read(Some("other")), Default);
        assert_eq!(Default.step(false), Balance);
        assert_eq!(Default.step(true), Extreme);
        for p in [Default, Balance, Extreme] {
            assert_eq!(p.step(true).step(false), p);
            assert_eq!(Preset::read(Some(p.name())), p);
            let cloud = Profile::select(false, 8000, true, true, 2500);
            assert_eq!(cloud.with_preset(p, false, true), cloud);
        }
    }

    #[test]
    fn named_profiles_do_not_leak_other_experiments_or_exceed_manual_cap() {
        for (manual, balance, extreme) in [(0,5000,2500),(8000,5000,2500),(3500,3500,2500),(500,500,500)] {
            let mut start = Profile::select(true, manual, true, false, 1500);
            start.idr_admission = true;
            start.input_priority = true;
            start.arrival_deadlines = true;
            start.input_edges = true;
            start.cap_advice = true;
            assert_eq!(start.with_preset(Preset::Default, true, true), Profile {preset:1,..start});
            for (p, expected) in [(Preset::Balance, balance), (Preset::Extreme, extreme)] {
                for lab in [true, false] {
                    let selected = start.with_preset(p, true, lab).with_accepted_cap(100);
                    if !lab {
                        assert_eq!(selected, Profile {
                            preset: 2, cap_kbps: balance, safe_recovery: true, ..Profile::default()
                        });
                        assert!(!selected.recover_trial());
                        continue;
                    }
                    assert_eq!(selected.cap_kbps, expected);
                    assert!(selected.active && selected.observe);
                    assert_eq!(selected.lab_kbps, 1500);
                    assert_eq!(selected.safe_recovery, lab);
                    assert!(!selected.idr_admission && !selected.input_priority);
                    assert!(!selected.arrival_deadlines && !selected.input_edges && !selected.cap_advice);
                }
            }
        }
    }

    #[test]
    fn release_ignores_default_extreme_and_stale_lab_state_but_preserves_cloud() {
        for preset in [Preset::Default, Preset::Balance, Preset::Extreme] {
            for (cap, expected) in [(0, 5000), (500, 500), (4500, 4500), (8000, 5000)] {
                let home = Profile::select(true, cap, true, true, 3500)
                    .with_preset(preset, true, false).with_asked_panel(true);
                assert_eq!(home, Profile {
                    cap_kbps: expected, preset: 2, safe_recovery: true, ..Profile::default()
                });
                let cloud = Profile::select(false, cap, false, false, 3500);
                assert_eq!(cloud.with_preset(preset, false, false), Profile {
                    cap_kbps: cap, ..Profile::default()
                });
            }
        }
    }

    #[test]
    fn recover_trial_is_balance_at_home_in_a_lab_build_and_nothing_else() {
        let base = Profile::select(true, 5000, true, true, 3500);
        for p in [Preset::Default, Preset::Balance, Preset::Extreme] {
            for (home, lab) in [(false, false), (false, true), (true, false), (true, true)] {
                let start = Profile::select(home, 5000, true, true, 3500);
                let on = start.with_preset(p, home, lab).recover_trial();
                assert_eq!(on, p == Preset::Balance && home && lab, "{p:?} {home} {lab}");
            }
        }
        // The same switches set by hand are not the Balance profile.
        assert!(!Profile { safe_recovery: true, ..base }.recover_trial());
        let balance = base.with_preset(Preset::Balance, true, true);
        for mixed in [
            Profile { idr_admission: true, ..balance },
            Profile { input_priority: true, ..balance },
            Profile { arrival_deadlines: true, ..balance },
            Profile { input_edges: true, ..balance },
            Profile { cap_advice: true, ..balance },
            Profile { safe_recovery: false, ..balance },
        ] {
            assert!(balance.recover_trial() && !mixed.recover_trial(), "{mixed:?}");
        }
    }

    #[test]
    fn only_the_trial_profile_carries_the_panel_request() {
        for p in [Preset::Default, Preset::Balance, Preset::Extreme] {
            for (home, lab) in [(false, false), (false, true), (true, false), (true, true)] {
                let q = Profile::select(home, 5000, true, true, 0).with_preset(p, home, lab);
                assert!(!q.asked_panel && q.with_asked_panel(false) == q);
                let on = p == Preset::Balance && home && lab;
                assert_eq!(q.with_asked_panel(true), Profile { asked_panel: on, ..q });
                assert_eq!(q.with_asked_panel(true).recover_trial(), q.recover_trial());
            }
        }
    }

    #[test]
    fn feedback_cadence_has_a_floor_and_does_not_starve() {
        let base = Profile::default();
        for rate in [0, 1, 160, 200, 320, 5000, u64::MAX] {
            assert_eq!(base.feedback_ms(rate), 60);
            assert_eq!(base.with_preset(Preset::Balance,true,true).feedback_ms(rate),60);
        }
        let e = base.with_preset(Preset::Extreme, true, true);
        assert_eq!([0,1,160,200,320,5000,u64::MAX].map(|k|e.feedback_ms(k)),[60,100,100,80,50,50,50]);
    }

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
