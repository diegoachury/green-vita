//! User-editable settings, persisted to `the application data directory, settings.json` on each change.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const SETTINGS_DIR: &str = crate::identity::data_path!("");
const SETTINGS_PATH: &str = crate::identity::data_path!("/settings.json");
/// Where an unparsable settings.json is kept before defaults are written.
const SETTINGS_INVALID_PATH: &str = crate::identity::data_path!("/settings.invalid.json");

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Locale {
    #[default]
    EnUs,
    EnGb,
    PtBr,
    PtPt,
    EsEs,
    EsMx,
    FrFr,
    DeDe,
    ItIt,
    JaJp,
    KoKr,
    ZhCn,
    ZhTw,
    RuRu,
    PlPl,
    NlNl,
    SvSe,
    TrTr,
    ArSa,
}

impl Locale {
    pub const ALL: [Locale; 19] = [
        Self::EnUs,
        Self::EnGb,
        Self::PtBr,
        Self::PtPt,
        Self::EsEs,
        Self::EsMx,
        Self::FrFr,
        Self::DeDe,
        Self::ItIt,
        Self::JaJp,
        Self::KoKr,
        Self::ZhCn,
        Self::ZhTw,
        Self::RuRu,
        Self::PlPl,
        Self::NlNl,
        Self::SvSe,
        Self::TrTr,
        Self::ArSa,
    ];

    /// `(locale code, store market, native-language label)`.
    fn info(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::EnUs => ("en-US", "US", "English (US)"),
            Self::EnGb => ("en-GB", "GB", "English (UK)"),
            Self::PtBr => ("pt-BR", "BR", "Português (Brasil)"),
            Self::PtPt => ("pt-PT", "PT", "Português (Portugal)"),
            Self::EsEs => ("es-ES", "ES", "Español (España)"),
            Self::EsMx => ("es-MX", "MX", "Español (México)"),
            Self::FrFr => ("fr-FR", "FR", "Français"),
            Self::DeDe => ("de-DE", "DE", "Deutsch"),
            Self::ItIt => ("it-IT", "IT", "Italiano"),
            Self::JaJp => ("ja-JP", "JP", "日本語"),
            Self::KoKr => ("ko-KR", "KR", "한국어"),
            Self::ZhCn => ("zh-CN", "CN", "中文（简体）"),
            Self::ZhTw => ("zh-TW", "TW", "中文（繁體）"),
            Self::RuRu => ("ru-RU", "RU", "Русский"),
            Self::PlPl => ("pl-PL", "PL", "Polski"),
            Self::NlNl => ("nl-NL", "NL", "Nederlands"),
            Self::SvSe => ("sv-SE", "SE", "Svenska"),
            Self::TrTr => ("tr-TR", "TR", "Türkçe"),
            Self::ArSa => ("ar-SA", "SA", "العربية"),
        }
    }

    /// The locale code sent to xCloud, e.g. `"pt-BR"`.
    pub fn as_str(self) -> &'static str {
        self.info().0
    }

    /// The Microsoft Store catalog's `market` query param, e.g. `"BR"`.
    pub fn market(self) -> &'static str {
        self.info().1
    }

    /// Display label in the language's own native name, e.g. `"Русский"`.
    pub fn label(self) -> &'static str {
        self.info().2
    }
}

/// Live performance strip and optional expanded diagnostics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamDebugMode {
    #[default]
    Off,
    /// Compact playback, link and battery readout.
    Minimal,
    /// The existing full debug overlay, unchanged.
    Full,
}

/// Button combo that opens the in-stream quick menu (0.5.47). SELECT on its
/// own always reaches the game as View -- held for any length -- so games
/// that use View for scoreboards or action menus work. Replaces the old
/// "hold SELECT 1.5 s" gesture, which had to withhold View from the game.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MenuShortcut {
    /// Hold SELECT, then press START (START is withheld from the game).
    #[default]
    SelectStart,
    /// Hold SELECT, then press PS. Needs `ps_button_capture`; without it the
    /// PS press belongs to the Vita, so SELECT + START applies instead.
    SelectPs,
}

/// Repair-window policy (perf plan 2026-11-25): how long the assembler may
/// hold the reference chain on a damaged AU while RTX retransmissions fill
/// its holes. A park avoids a PLI/IDR and persistent artefacts at the cost of
/// a bounded chain freeze (the screen holds the last good picture); the
/// follow-up frames are decoded in order after the fill, so nothing stale is
/// ever published. Presets map to the RepairPolicy table in assembler.rs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum RepairWindow {
    /// No park: damage resolves immediately (no RTX repair window).
    Off,
    /// 0.5.30 (default): park for the budget learned from this session's
    /// NACK -> repair delays (90th percentile, 3-45 ms; no hold when repairs
    /// arrive too late), starting at the 17 ms the old fixed "Short" used --
    /// with the decoder drain that repaired 87-100 % of damaged frames on the
    /// home LAN. The fixed 40 ms Balanced and 60 ms Patient presets were
    /// removed 2026-12-14 (each park holds the whole queue: they froze on
    /// every damaged AU). Old settings files load all three as Auto.
    #[default]
    #[serde(alias = "Short", alias = "Balanced", alias = "Patient")]
    Auto,
}

impl RepairWindow {
    /// The assembler preset (`REPAIR_WINDOW_POLICY`): 0 Off, 1 Auto.
    pub fn preset(self) -> u8 {
        match self {
            Self::Off => 0,
            Self::Auto => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TwccFeedback {
    /// On for cloud streams, off for the home console.
    #[default]
    Auto,
    On,
    Off,
}

impl TwccFeedback {
    pub fn enabled(self, cloud: bool) -> bool {
        match self {
            Self::Auto => cloud,
            Self::On => true,
            Self::Off => false,
        }
    }
}

/// returns `None` for anything that is not a valid IPv4/IPv6 address.
pub fn parse_region_bypass_ip(input: &str) -> Option<String> {
    input
        .trim()
        .parse::<std::net::IpAddr>()
        .ok()
        .filter(|ip| !ip.is_unspecified() && !ip.is_loopback())
        .map(|ip| ip.to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub locale: Locale,
    /// Video bitrate cap in kbps sent to the console via SDP (b=AS / b=TIAS).
    /// NOTE: the old `unlock_video_fps` 60/30 switch was removed (2026-11-03)
    /// as misleading — the console encodes ~60 fps regardless of the
    /// `a=framerate` SDP attribute (54-session src_fps survey: 58 median
    /// across every era, cap, and setting). The offer always requests 60.
    /// `null` (an emptied value) means the default, 5000; 0 means no cap.
    #[serde(deserialize_with = "bitrate_or_default")]
    pub video_bitrate_kbps: u32,
    /// Observe xHome conditions without modifying the current stream.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_auto_balance: bool,
    /// A missing name preserves the user's previous settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_preset: Option<String>,
    #[serde(default)]
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_adaptive: bool,
    /// Independent Lab experiment. Never implied by monitoring or TWCC.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_idr_admission: bool,
    /// xHome Lab only. Check for new input during long receive bursts.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_input_priority: bool,
    /// xHome Lab only. Keep waiting until the decoder really takes an IDR.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_safe_recovery: bool,
    /// xHome Lab only. Repair deadlines follow packet arrival, not processing.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_arrival_deadlines: bool,
    /// xHome Lab only. Send short button presses that a newer sample replaced.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_input_edges: bool,
    /// xHome Lab only. Offer a lower bitrate cap for the next connection.
    #[cfg_attr(not(greenvita_lab), serde(skip))]
    pub xhome_cap_advice: bool,
    /// Shows internal stream/session state on the `Streaming` screen. Off by default.
    pub stream_debug_mode: StreamDebugMode,
    /// Home-console LAN IPv4 override (e.g. "192.168.0.123"). When set, home-stream ICE
    /// candidates target this address directly instead of the Teredo-decoded WAN endpoint,
    /// bypassing router NAT hairpin (which can be slow/lossy and cause growing video lag).
    pub home_console_ip: Option<String>,
    /// Repair-window policy: how long a damaged AU may be held for RTX repair
    /// before resolving Damaged (PLI + decode-through concealment). See RepairWindow.
    pub repair_window: RepairWindow,
    /// Hidden (no settings row): 60 ms TWCC feedback to the sender (per-packet
    /// transport-wide congestion reports). Auto (default, 0.5.30) = on for
    /// cloud, off for home. Home A/B: 3.2x less damage on a bad link but
    /// regressions on good ones; for cloud it is the only bandwidth feedback
    /// left since REMB was removed. Replaces the `manual_twcc_60ms` bool
    /// (old key ignored). Applies at stream start.
    pub twcc_feedback: TwccFeedback,
    /// Hidden, 0.5.15: latency-probe button. 0 = Xbox/guide (default),
    /// 1 = Menu (in-game pause menu; includes the game's render queue).
    pub probe_button: u8,
    /// Hidden: decoder drain (streaming::video::drain). 1 = restart the
    /// decoder handle in place before an IDR when it holds extra pictures
    /// (default), 0 = off. Applies at the next stream start.
    pub decoder_drain: u8,
    /// Hidden: sceAvcdecSetLowDelayModeNongameapp mode, called right after
    /// the decoder library starts. 2 (default since 0.5.46) = the decoder
    /// returns each picture immediately instead of holding 5 (~72 ms less
    /// delay, docs/DECODER-LOW-DELAY.md). -1 = not called (old behaviour).
    /// 4 = partial, 6 = same as 2. Next stream start.
    pub low_delay_mode: i32,
    /// Hidden: sceVideodecSetConfig mode, called before the decoder library
    /// starts. 2 (default) is required for `low_delay_mode` to be accepted.
    /// -1 = not called. Next stream start.
    pub videodec_config: i32,
    /// Hidden, 0.5.28: absorb bursts instead of freezing. 1 = the decode
    /// queue may grow to 12 AUs and any backlog of 3+ is decoded without the
    /// pacing gap (catch-up); 0 = 6 AUs, catch-up only after a 500 ms
    /// standing backlog (default, the 0.5.27 behaviour). Next stream start.
    pub burst_queue: u8,
    /// Hidden since 2026-12-14 (no settings row): direct present (own CDRAM
    /// buffers + SetFrameBuf IMMEDIATE), default on. Choosing a debug overlay
    /// turns it off for that stream (connection.rs), since the overlay needs
    /// the SDL path (+1 frame). (The old `video_h264_profile` /
    /// `color_profile` keys are ignored since 2026-12-14: the offer is
    /// High/Main, output is RGBA8888.)
    pub direct_present: bool,
    /// Swap L1/L2 with R1/R2 (shoulders and triggers) for every title, not just
    /// titles with the per-game toggle enabled.
    pub swap_shoulders_and_triggers: bool,
    /// When true, latency test mode is active - shows a blinking square and stopwatch
    /// on button press to measure glass-to-glass latency with a phone camera.
    pub latency_test_mode: bool,
    /// Hidden (settings.json only), 2026-12-14: shows the latency tools that
    /// need our analysis scripts -- the in-stream "Latency test" probe
    /// (result goes to metrics.csv only) and the Settings latency-test
    /// square. Default off.
    pub dev_tools: bool,
    /// Private performance comparison. Off by default, numerical CSV only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub validation_metrics: bool,
    /// Capture the PS button while streaming (tap = Xbox guide, hold =
    /// Vita menu passthrough); experimental.
    pub ps_button_capture: bool,
    /// Combo that opens the in-stream quick menu. Stored as chosen; use
    /// `Settings::menu_combo` for the one that applies (SELECT + PS falls
    /// back to SELECT + START while PS capture is off).
    pub menu_shortcut: MenuShortcut,
    /// Hidden (settings.json only since 2026-12-14; README "Advanced
    /// settings"): xCloud region-restriction bypass. When set to a public
    /// IPv4/IPv6 address of a supported country, the two xCloud logins
    /// (xgpuweb, xgpuwebf2p -- never xhome) carry it as `X-Forwarded-For`, so
    /// xCloud hands out a region as if the account were there. Read at
    /// sign-in (app start). `None` = off (default); invalid values are
    /// ignored. Same risks as a VPN, including Microsoft's terms of use.
    /// (The old `region_bypass_history` key is ignored.)
    pub region_bypass_ip: Option<String>,
    pub game_profiles: HashMap<String, GameProfile>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GameProfile {
    pub swap_shoulders_and_triggers: bool,
    /// When enabled, front touch mirrors the rear L2/R2/L3/R3 zones instead of acting as a
    /// clickable xCloud pointer. Defaults to pointer mode for existing profiles.
    pub front_touch_auxiliary_buttons: bool,
    /// Controls only input from the physical rear touch panel. Front touch remains independent.
    pub rear_touch_enabled: bool,
}

impl Default for GameProfile {
    fn default() -> Self {
        Self {
            swap_shoulders_and_triggers: false,
            front_touch_auxiliary_buttons: false,
            rear_touch_enabled: true,
        }
    }
}

impl Settings {
    pub fn home_preset(&self) -> crate::pipeline::xhome::Preset {
        use crate::pipeline::xhome::Preset;
        if crate::identity::LAB { Preset::read(self.xhome_preset.as_deref()) } else { Preset::Balance }
    }

    pub fn feedback_enabled(&self, cloud: bool) -> bool {
        if !cloud && !crate::identity::LAB {
            return true;
        }
        self.twcc_feedback.enabled(cloud || self.xhome_adaptive
            || self.home_preset() != crate::pipeline::xhome::Preset::Default)
    }

    pub fn xhome_experiments(&self) -> crate::pipeline::xhome::Experiments {
        crate::pipeline::xhome::Experiments {
            safe_recovery: self.xhome_safe_recovery,
            arrival_deadlines: self.xhome_arrival_deadlines,
            input_edges: self.xhome_input_edges,
            cap_advice: self.xhome_cap_advice,
        }
    }
}

fn bitrate_or_default<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    use serde::Deserialize;
    Ok(Option::<u32>::deserialize(deserializer)?.unwrap_or(Settings::default().video_bitrate_kbps))
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            locale: Locale::default(),
            stream_debug_mode: StreamDebugMode::default(),
            home_console_ip: None,
            video_bitrate_kbps: 5_000,
            xhome_auto_balance: false,
            xhome_preset: None,
            xhome_adaptive: false,
            xhome_idr_admission: false,
            xhome_input_priority: false,
            xhome_safe_recovery: false,
            xhome_arrival_deadlines: false,
            xhome_input_edges: false,
            xhome_cap_advice: false,
            repair_window: RepairWindow::default(),
            twcc_feedback: TwccFeedback::default(),
            probe_button: 0,
            decoder_drain: 1,
            low_delay_mode: 2,
            videodec_config: 2,
            burst_queue: 0,
            direct_present: true,
            swap_shoulders_and_triggers: false,
            latency_test_mode: false,
            dev_tools: false,
            validation_metrics: false,
            ps_button_capture: false,
            menu_shortcut: MenuShortcut::default(),
            region_bypass_ip: None,
            game_profiles: HashMap::new(),
        }
    }
}

impl Settings {
    /// The quick-menu combo that applies: SELECT + PS only while PS capture
    /// is on (otherwise the PS press goes to the Vita and the menu would be
    /// unreachable), else SELECT + START.
    pub fn menu_combo(&self) -> MenuShortcut {
        if self.ps_button_capture {
            self.menu_shortcut
        } else {
            MenuShortcut::SelectStart
        }
    }

    /// The latency-test square is shown only with `dev_tools` on, so a key
    /// left on in settings.json cannot get stuck without a settings row.
    pub fn latency_test_active(&self) -> bool {
        crate::identity::LAB && self.dev_tools && self.latency_test_mode
    }

    pub fn active_region_bypass_ip(&self) -> Option<String> {
        self.region_bypass_ip
            .as_deref()
            .and_then(parse_region_bypass_ip)
    }

    pub fn game_profile(&self, title_id: &str) -> Option<&GameProfile> {
        self.game_profiles.get(title_id)
    }

    pub fn set_swap_shoulders_and_triggers(&mut self, title_id: String, enabled: bool) {
        self.game_profiles
            .entry(title_id)
            .or_default()
            .swap_shoulders_and_triggers = enabled;
    }

    pub fn set_front_touch_auxiliary_buttons(&mut self, title_id: String, enabled: bool) {
        self.game_profiles
            .entry(title_id)
            .or_default()
            .front_touch_auxiliary_buttons = enabled;
    }

    pub fn set_rear_touch_enabled(&mut self, title_id: String, enabled: bool) {
        self.game_profiles
            .entry(title_id)
            .or_default()
            .rear_touch_enabled = enabled;
    }

    /// Loads from disk, falling back to defaults on any error.
    /// Loads the settings and writes them straight back, so the file always
    /// lists every key with its current value (new keys appear on the first
    /// start of a new version, keys of removed features disappear) and a user
    /// can edit values instead of adding keys from the README. A file that
    /// does not parse is kept as `settings.invalid.json` before the defaults
    /// are written, so a typo never silently loses the user's settings.
    pub fn load() -> Self {
        let settings = Self::load_from(SETTINGS_PATH, SETTINGS_INVALID_PATH);
        settings.save();
        settings
    }

    fn load_from(path: &str, invalid_path: &str) -> Self {
        let data = match std::fs::read_to_string(path) {
            Ok(data) => data,
            Err(error) => {
                eprintln!("Settings: no existing {path} ({error}), using defaults");
                return Self::default();
            }
        };
        match serde_json::from_str(&data) {
            Ok(settings) => settings,
            Err(error) => {
                eprintln!(
                    "Settings: failed to parse {path} ({error}), kept as {invalid_path}, using defaults"
                );
                let _ = std::fs::remove_file(invalid_path);
                let _ = std::fs::write(invalid_path, data);
                Self::default()
            }
        }
    }

    /// Saves to disk; errors are logged rather than surfaced.
    pub fn save(&self) {
        let result = std::fs::create_dir_all(SETTINGS_DIR)
            .context("failed to create settings directory")
            .and_then(|_| {
                serde_json::to_string_pretty(self).context("failed to serialize settings")
            })
            .and_then(|data| crate::fs_utils::write_file_truncating(SETTINGS_PATH, data));

        if let Err(error) = result {
            eprintln!("Settings: failed to save: {error:#}");
        }
    }
}

#[cfg(test)]
mod region_bypass_tests {
    use super::*;

    #[test]
    fn parses_and_normalises_ips() {
        assert_eq!(parse_region_bypass_ip(" 1.2.3.4 ").as_deref(), Some("1.2.3.4"));
        assert_eq!(parse_region_bypass_ip("2001:DB8::1").as_deref(), Some("2001:db8::1"));
        assert_eq!(parse_region_bypass_ip("1.2.3"), None);
        assert_eq!(parse_region_bypass_ip("0.0.0.0"), None);
        assert_eq!(parse_region_bypass_ip("127.0.0.1"), None);
        assert_eq!(parse_region_bypass_ip(""), None);
    }

    #[test]
    fn settings_from_older_builds_still_load() {
        // Removed options must not make the whole file fall back to defaults
        // (that would drop the console IP and every other choice).
        let old = r#"{"repair_window":"Patient","damage_policy":"Quality","latency_profile":"Smooth","periodic_reset_mode":1,"srtp_gcm":true,"home_console_ip":"192.168.0.10"}"#;
        let settings: Settings = serde_json::from_str(old).expect("old settings parse");
        assert_eq!(settings.repair_window, RepairWindow::Auto);
        assert_eq!(settings.home_console_ip.as_deref(), Some("192.168.0.10"));
        let balanced: Settings = serde_json::from_str(r#"{"repair_window":"Balanced"}"#).unwrap();
        assert_eq!(balanced.repair_window, RepairWindow::Auto);
    }

    #[test]
    fn removed_profile_keys_are_ignored() {
        let old = r#"{"video_h264_profile":"Baseline","color_profile":"Rgb565","manual_twcc_60ms":true,"region_bypass_history":["1.1.1.1"],"home_console_ip":"192.168.0.10"}"#;
        let settings: Settings = serde_json::from_str(old).expect("old settings parse");
        assert_eq!(settings.home_console_ip.as_deref(), Some("192.168.0.10"));
        assert!(!settings.xhome_auto_balance && !settings.xhome_adaptive);
        assert_eq!(settings.twcc_feedback, TwccFeedback::Auto);
        assert_eq!(settings.xhome_experiments(), Default::default());
    }

    #[test]
    #[cfg(greenvita_lab)]
    fn each_lab_experiment_has_its_own_key() {
        use crate::pipeline::xhome::Experiments;
        let read = |json: &str| {
            let settings: Settings = serde_json::from_str(json).unwrap();
            assert!(!settings.xhome_idr_admission && !settings.xhome_input_priority);
            settings.xhome_experiments()
        };
        let off = Experiments::default();
        assert_eq!(read("{}"), off);
        assert_eq!(read(r#"{"xhome_safe_recovery":true}"#), Experiments { safe_recovery: true, ..off });
        assert_eq!(read(r#"{"xhome_arrival_deadlines":true}"#), Experiments { arrival_deadlines: true, ..off });
        assert_eq!(read(r#"{"xhome_input_edges":true}"#), Experiments { input_edges: true, ..off });
        assert_eq!(read(r#"{"xhome_cap_advice":true}"#), Experiments { cap_advice: true, ..off });
    }

    #[test]
    fn twcc_auto_is_on_for_cloud_only() {
        assert!(TwccFeedback::Auto.enabled(true));
        assert!(!TwccFeedback::Auto.enabled(false));
        assert!(TwccFeedback::On.enabled(false));
        assert!(!TwccFeedback::Off.enabled(true));
    }

    #[test]
    fn a_mistyped_file_is_kept_before_defaults_are_used() {
        let dir = std::env::temp_dir().join(format!("gv-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let invalid = dir.join("settings.invalid.json");
        let broken = r#"{"twcc_feedback":"Autto","home_console_ip":"192.168.0.10"}"#;
        std::fs::write(&path, broken).unwrap();
        let settings = Settings::load_from(path.to_str().unwrap(), invalid.to_str().unwrap());
        assert_eq!(settings.home_console_ip, None, "defaults");
        assert_eq!(std::fs::read_to_string(&invalid).unwrap(), broken, "original kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(greenvita_lab)]
    fn profile_selection_is_persistent_and_cloud_is_unchanged() {
        use crate::pipeline::xhome::Preset;
        for p in [Preset::Default, Preset::Balance, Preset::Extreme] {
            for twcc in [TwccFeedback::Auto, TwccFeedback::On, TwccFeedback::Off] {
                let settings = Settings {
                    xhome_preset: Some(p.name().to_owned()),
                    twcc_feedback: twcc,
                    ..Settings::default()
                };
                let json = serde_json::to_vec(&settings).unwrap();
                let s: Settings = serde_json::from_slice(&json).unwrap();
                assert_eq!(s.home_preset(), p);
                assert_eq!(s.feedback_enabled(false), twcc.enabled(p != Preset::Default));
                assert_eq!(s.feedback_enabled(true), twcc.enabled(true));
            }
        }
        let old: Settings = serde_json::from_str(r#"{"xhome_adaptive":true}"#).unwrap();
        assert_eq!(old.home_preset(), Preset::Default);
        assert!(old.feedback_enabled(false));
    }

    #[test]
    #[cfg(not(greenvita_lab))]
    fn retail_migration_preserves_choices_and_ignores_experimental_keys() {
        use crate::pipeline::xhome::Preset;
        for old in [r#"{}"#, r#"{"xhome_preset":"Extreme","xhome_adaptive":true,
            "xhome_input_priority":true,"xhome_cap_advice":true,"xhome_auto_balance":"stale"}"#] {
            let s: Settings = serde_json::from_str(old).unwrap();
            assert_eq!(s.home_preset(), Preset::Balance);
            assert!(!s.xhome_input_priority && !s.xhome_adaptive && !s.xhome_cap_advice);
            assert!(!serde_json::to_string(&s).unwrap().contains("xhome_"));
        }
        let mut s = Settings::default();
        s.locale = Locale::EsEs;
        s.home_console_ip = Some("192.0.2.3".into());
        s.ps_button_capture = true;
        s.set_swap_shoulders_and_triggers("game".into(), true);
        s.video_bitrate_kbps = 8000;
        s.twcc_feedback = TwccFeedback::Off;
        let s: Settings = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        assert!(s.feedback_enabled(false) && !s.feedback_enabled(true));
        assert_eq!(s.locale, Locale::EsEs);
        assert_eq!(s.home_console_ip.as_deref(), Some("192.0.2.3"));
        assert!(s.ps_button_capture && s.game_profile("game").unwrap().swap_shoulders_and_triggers);
        assert_eq!(s.video_bitrate_kbps, 8000);
    }

    #[test]
    fn every_key_is_written_including_empty_ones() {
        let json = serde_json::to_string(&Settings::default()).unwrap();
        for key in ["\"region_bypass_ip\":null", "\"home_console_ip\":null", "\"dev_tools\":false", "\"twcc_feedback\":\"Auto\""] {
            assert!(json.contains(key), "{key} missing from {json}");
        }
    }
}

#[cfg(test)]
mod bitrate_default_tests {
    use super::*;

    #[test]
    fn new_install_caps_at_5000() {
        assert_eq!(Settings::default().video_bitrate_kbps, 5_000);
    }

    #[test]
    fn set_cap_is_kept_and_missing_or_empty_means_5000() {
        let cap = |json: &str| serde_json::from_str::<Settings>(json).unwrap().video_bitrate_kbps;
        assert_eq!(cap(r#"{}"#), 5_000);
        assert_eq!(cap(r#"{"video_bitrate_kbps":null}"#), 5_000);
        assert_eq!(cap(r#"{"video_bitrate_kbps":0}"#), 0);
        assert_eq!(cap(r#"{"video_bitrate_kbps":15000}"#), 15_000);
    }
}
