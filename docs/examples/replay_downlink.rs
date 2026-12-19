//! Replay the repository fixture without contacts to a network or a console.
//! Rebuild fixed 12-byte RTP + IPv4/UDP overhead. Audio, SRTP tags and RTP
//! extensions are not present in the fixture, so this is a lower bound.
#[path = "../../src/pipeline/arrivals.rs"]
mod arrivals;
#[path = "../../src/pipeline/downlink_lab.rs"]
mod downlink_lab;
use arrivals::Arrivals;
use downlink_lab::Downlink;

#[derive(Clone, Copy)]
struct Packet {
    at: u64,
    seq: u16,
    ts: u32,
    len: usize,
}

fn main() {
    let raw = std::fs::read("testdata/rtpdump-chrome-wifi-180s.bin").unwrap();
    let mut rest = raw.strip_prefix(b"RTPDUMP1").unwrap();
    let mut packets = Vec::new();
    while !rest.is_empty() {
        let len = u16::from_le_bytes(rest[15..17].try_into().unwrap()) as usize;
        packets.push(Packet {
            at: u64::from_le_bytes(rest[..8].try_into().unwrap()),
            seq: u16::from_le_bytes(rest[8..10].try_into().unwrap()),
            ts: u32::from_le_bytes(rest[10..14].try_into().unwrap()),
            len: len + 40,
        });
        rest = &rest[17 + len..];
    }
    assert_eq!(packets.len(), 45436);
    println!("limit_kbps,offered_packets,drops,drops_pct,p95_wait_us,max_wait_us,stamp_matches");
    for kbps in [0, 20000, 5000, 3500, 2500, 1500, 500, 200] {
        let mut pipe = Downlink::<Packet>::new(kbps);
        let mut arrival = Arrivals::new();
        let mut dropped = 0;
        let mut times = Vec::new();
        let mut matches = 0;
        let mut offered = 0;
        let mut last_exit = 0;
        let mut drain = |pipe: &mut Downlink<Packet>, now: u64| {
            while let Some((exit, packet)) = pipe.pop(now) {
                assert!(last_exit <= exit && packet.at <= exit);
                last_exit = exit;
                let mut header = [0u8; 12];
                header[0] = 0x80;
                header[1] = 100;
                header[2..4].copy_from_slice(&packet.seq.to_be_bytes());
                header[4..8].copy_from_slice(&packet.ts.to_be_bytes());
                arrival.offer(&header, exit);
                assert_eq!(arrival.take(100, 0, packet.seq, packet.ts), Some(exit));
                matches += 1;
                if (60_000_000..120_000_000).contains(&packet.at) {
                    times.push(exit - packet.at);
                } else {
                    assert_eq!(packet.at, exit);
                }
            }
        };
        for &packet in &packets {
            drain(&mut pipe, packet.at);
            let limited = (60_000_000..120_000_000).contains(&packet.at);
            offered += usize::from(limited);
            if !pipe.push(packet.at, packet.len, packet) {
                assert!(limited);
                dropped += 1;
            }
        }
        drain(&mut pipe, u64::MAX);
        assert_eq!(offered, times.len() + dropped);
        assert_eq!(matches + dropped, packets.len());
        times.sort_unstable();
        let p95 = times[(95 * times.len()).div_ceil(100) - 1];
        let max = times.last().unwrap();
        assert!(*max <= 200_000);
        if kbps == 0 {
            assert_eq!((*max, dropped), (0, 0));
        }
        println!(
            "{kbps},{offered},{dropped},{:.2},{p95},{max},{matches}",
            100.0 * dropped as f64 / offered as f64
        );
    }
}
