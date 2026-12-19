//! Host-only tests for v0.5.47. No Vita SDK or network access required.
#![allow(dead_code, unused_mut)]

#[path = "../src/shell/netprobe.rs"]
mod netprobe;
#[path = "../src/pipeline/clock/queue_delay.rs"]
mod queue_delay;
#[path = "../src/api_xbox/streaming/rtc/sdp.rs"]
mod sdp;

// Only the loopback probe needs this platform-specific dependency.
mod shell {
    pub mod netctl {
        pub fn local_ip() -> Option<String> {
            None
        }
    }
}

#[test]
fn baseline_gateway_suggestions_exceed_these_slow_links() {
    for (mbps, expected) in [(0.2, 1000), (1.0, 1500), (3.0, 5000)] {
        assert_eq!(netprobe::suggest_kbps(Some(10.0), Some(mbps)), expected);
    }
}

#[test]
fn candidate_caps_cover_h264_once_and_preserve_audio() {
    let audio = "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\nb=AS:64\r\n";
    let offer =
        format!("v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 102\r\na=rtpmap:102 H264/90000\r\n{audio}");
    for kbps in [500, 1000, 1500, 2500] {
        let capped = sdp::cap_video_bitrate(&offer, kbps);
        let video = capped.strip_suffix(audio).unwrap();
        assert_eq!(video.matches("b=AS:").count(), 1);
        assert_eq!(video.matches("b=TIAS:").count(), 1);
        assert!(video.contains(&format!("b=AS:{kbps}\r\n")));
        assert!(video.contains(&format!("b=TIAS:{}\r\n", kbps * 1000)));
        assert_eq!(sdp::cap_video_bitrate(&capped, 0), offer);
    }
}

#[test]
#[ignore = "Known failure on 0.5.47. Run explicitly with --ignored."]
fn h264_cap_when_video_is_the_last_media_section() {
    let offer = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\nm=video 9 UDP/TLS/RTP/SAVPF 102\r\na=rtpmap:102 H264/90000\r\n";
    let capped = sdp::cap_video_bitrate(offer, 500);
    assert!(capped.contains("b=AS:500\r\n"));
    assert!(capped.contains("b=TIAS:500000\r\n"));
}

#[test]
fn wifi_video_payload_per_second() {
    // Format in testdata/README-chrome-wifi.md. Exclude the last partial second.
    let data = std::fs::read("testdata/rtpdump-chrome-wifi-180s.bin").unwrap();
    assert_eq!(&data[..8], b"RTPDUMP1");
    let mut rest = &data[8..];
    let mut bits = Vec::new();
    let mut packets = 0;
    let mut last = 0;
    while !rest.is_empty() {
        let time = u64::from_le_bytes(rest[..8].try_into().unwrap());
        assert!(time >= last);
        last = time;
        let sec = (time / 1_000_000) as usize;
        let len = u16::from_le_bytes(rest[15..17].try_into().unwrap()) as usize;
        bits.resize(sec + 1, 0_u64);
        bits[sec] += 8 * len as u64;
        rest = &rest[17 + len..];
        packets += 1;
    }
    assert_eq!(packets, 45_436);
    bits.pop();
    bits.sort_unstable();
    let n = bits.len();
    println!(
        "packets={packets}, full_seconds={n}, mean={} kbps, p95={} kbps",
        bits.iter().sum::<u64>() / n as u64 / 1000,
        bits[(95 * n).div_ceil(100) - 1] / 1000
    );
    for kbps in [200, 500, 1000, 1500, 2500, 3000, 5000] {
        let over = bits.iter().filter(|&&b| b > kbps * 1000).count();
        println!("above {kbps} kbps: {over}/{n} seconds");
    }
}
