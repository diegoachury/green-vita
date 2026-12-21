//! Values sampled over the same interval as the CSV. RX includes all UDP
//! payload bytes at the socket, before any experimental downlink simulation.
pub(crate) fn rates(bytes: u32, presented: u64, window_us: u64) -> (u64, f64) {
    let elapsed = window_us.max(1);
    (
        u64::from(bytes) * 8000 / elapsed,
        presented as f64 * 1_000_000.0 / elapsed as f64,
    )
}

fn percent(value: i32) -> String {
    if (0..=100).contains(&value) {
        format!("{value}%")
    } else {
        "--".into()
    }
}

#[cfg(target_os = "vita")]
fn read_device() -> (i32, bool, i32) {
    use vitasdk_sys::*;
    unsafe {
        let mut info: SceNetCtlInfo = std::mem::zeroed();
        let ok = sceNetCtlInetGetInfo(SCE_NETCTL_INFO_GET_RSSI_PERCENTAGE as i32, &mut info);
        let wifi = if ok == 0 {
            info.rssi_percentage as i32
        } else {
            -1
        };
        (
            scePowerGetBatteryLifePercent(),
            scePowerIsBatteryCharging() > 0,
            wifi,
        )
    }
}
#[cfg(not(target_os = "vita"))]
fn read_device() -> (i32, bool, i32) {
    (-1, false, -1)
}

pub(crate) fn device() -> (String, String) {
    use std::{
        sync::Mutex,
        time::{Duration, Instant},
    };
    static CACHE: Mutex<Option<(Instant, i32, bool, i32)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let (_, battery, charging, wifi) = match *cache {
        Some(v) if v.0.elapsed() < Duration::from_secs(2) => v,
        _ => {
            let (b, c, w) = read_device();
            let data = (Instant::now(), b, c, w);
            *cache = Some(data);
            data
        }
    };
    let mut bat = percent(battery);
    if charging {
        bat.push('+');
    }
    (bat, percent(wifi))
}

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Values(pub [String; 9]);

pub(crate) fn values(status: &str, (bat, wifi): (String, String)) -> Values {
    let field = |key: &str| {
        status
            .split_ascii_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .filter(|s| !s.is_empty())
            .unwrap_or("--")
            .to_owned()
    };
    let rx = field("rxK:")
        .parse::<u64>()
        .map(|n| format!("{:.2}", n as f64 / 1000.))
        .unwrap_or_else(|_| "--".into());
    Values([
        field("shown:"),
        field("enc:"),
        field("txK:"),
        rx,
        field("bw:"),
        field("rxGap:"),
        field("qFull:"),
        wifi,
        bat,
    ])
}
impl Values {
    pub(crate) fn subtitle(&self) -> String {
        let [fps, res, up, down, video, gap, qf, wifi, bat] = &self.0;
        let s = format!(
            "{fps} FPS  {res}  UP {up} kbps  DOWN {down} Mbps  VIDEO {video} kbps  GAP {gap} ms  QF {qf}  WIFI {wifi}  BAT {bat}  REC"
        );
        if s.len() > 105 {
            s.replace("  ", " ")
        } else {
            s
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Record,
    Camera,
    Fold,
    Locked,
}
pub(crate) fn hit(x: f32, y: f32, hidden: bool, recording: bool) -> Option<Action> {
    if !(0.0..=1.0).contains(&x) || !(0.0..=49. / 544.).contains(&y) {
        return None;
    }
    let x = x * 960.;
    if x >= 906. {
        return Some(if recording {
            Action::Locked
        } else {
            Action::Fold
        });
    }
    if hidden {
        return None;
    }
    if x >= 846. {
        Some(Action::Camera)
    } else if x >= 780. {
        Some(Action::Record)
    } else {
        None
    }
}

/// Result edges are independent. Taking a picture during REC must not hide
/// either confirmation, and a completed write cannot keep refreshing it.
#[derive(Default)]
pub(crate) struct Feedback {
    last_photo: u8,
    last_video: bool,
    photo: Option<(std::time::Instant, bool)>,
    video: Option<std::time::Instant>,
}
impl Feedback {
    pub(crate) fn update(&mut self, now: std::time::Instant, shot: u8, saved: bool) {
        if self.last_photo != shot {
            self.last_photo = shot;
            self.photo = (shot == 2 || shot == 3).then_some((now, shot == 2));
        }
        if saved != self.last_video {
            self.last_video = saved;
            self.video = saved.then_some(now);
        }
        let visible = std::time::Duration::from_secs(3);
        self.photo = self.photo.filter(|(t, _)| now.duration_since(*t) < visible);
        self.video = self.video.filter(|t| now.duration_since(*t) < visible);
    }
    pub(crate) fn photo(&self) -> Option<bool> {
        self.photo.map(|(_, ok)| ok)
    }
    pub(crate) fn video(&self) -> bool {
        self.video.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalizes_time() {
        assert_eq!(rates(750_000, 72, 1_200_000), (5000, 60.0));
        assert_eq!(rates(0, 0, 0), (0, 0.0));
    }
    #[test]
    fn network_vs_video() {
        let row = values(
            "enc:1280x720 d/p:60/57 bw:3421 txK:36 rxK:4123 shown:56.8 rxGap:31 qFull:2",
            ("76%+".into(), "71%".into()),
        );
        assert_eq!(
            row.subtitle(),
            "56.8 FPS  1280x720  UP 36 kbps  DOWN 4.12 Mbps  VIDEO 3421 kbps  GAP 31 ms  QF 2  WIFI 71%  BAT 76%+  REC"
        );
    }
    #[test]
    fn notices_wait_for_flush_expire_and_reappear() {
        let t = std::time::Instant::now();
        let mut state = Feedback::default();
        state.update(t, 1, false);
        assert_eq!((state.photo(), state.video()), (None, false));
        state.update(t, 2, true);
        assert_eq!((state.photo(), state.video()), (Some(true), true));
        let t = t + std::time::Duration::from_secs(3);
        state.update(t, 2, true);
        assert_eq!((state.photo(), state.video()), (None, false));
        state.update(t, 1, false);
        state.update(t, 3, false);
        assert_eq!((state.photo(), state.video()), (Some(false), false));
        state.update(t, 1, false);
        state.update(t, 2, false);
        assert_eq!(state.photo(), Some(true));
    }
    #[test]
    fn touch_regions() {
        assert_eq!(hit(799. / 960., 0.05, false, false), Some(Action::Record));
        assert_eq!(hit(834. / 960., 0.05, false, true), Some(Action::Record));
        assert_eq!(hit(850. / 960., 0.05, false, false), Some(Action::Camera));
        assert_eq!(hit(882. / 960., 0.05, false, true), Some(Action::Camera));
        assert_eq!(hit(935. / 960., 0.05, true, false), Some(Action::Fold));
        assert_eq!(hit(935. / 960., 0.05, false, true), Some(Action::Locked));
        assert_eq!(hit(799. / 960., 0.05, true, false), None);
        assert_eq!(hit(850. / 960., 0.15, false, false), None);
    }
    #[test]
    fn invalid_values_are_not_zero() {
        assert_eq!(percent(-1), "--");
        assert_eq!(percent(101), "--");
        assert_eq!(percent(0), "0%");
        assert!(values("srcfps:60", device()).0[0] == "--");
    }
}
