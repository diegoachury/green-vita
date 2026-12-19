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

pub(crate) fn compact(status: &str, (bat, wifi): (String, String)) -> [String; 3] {
    let field = |key: &str| {
        status
            .split_ascii_whitespace()
            .find_map(|s| s.strip_prefix(key))
            .filter(|s| !s.is_empty())
            .unwrap_or("--")
    };
    let rx = field("rxK:")
        .parse::<u64>()
        .map(|n| format!("{:.2}", n as f64 / 1000.))
        .unwrap_or_else(|_| "--".into());
    [
        format!("{} FPS   {}   BAT {bat}", field("shown:"), field("enc:")),
        format!("RX {rx} Mbps   Wi-Fi {wifi}"),
        format!(
            "V {} kbps   QF {}   GAP {} ms",
            field("bw:"),
            field("qFull:"),
            field("rxGap:")
        ),
    ]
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
        let rows = compact(
            "enc:1280x720 d/p:60/57 bw:3421 rxK:4123 shown:56.8 rxGap:31 qFull:2",
            ("76%+".into(), "71%".into()),
        );
        assert_eq!(
            rows,
            [
                "56.8 FPS   1280x720   BAT 76%+",
                "RX 4.12 Mbps   Wi-Fi 71%",
                "V 3421 kbps   QF 2   GAP 31 ms"
            ]
        );
    }
    #[test]
    fn invalid_values_are_not_zero() {
        assert_eq!(percent(-1), "--");
        assert_eq!(percent(101), "--");
        assert_eq!(percent(0), "0%");
        assert!(compact("srcfps:60", device())[0].starts_with("-- FPS"));
    }
}
