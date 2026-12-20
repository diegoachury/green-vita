//! Single-use, offline Lab benchmark for the profile measured on xHome.
//! No access to a peer, real media, credentials, or a live SRTP context.
use rtc_srtp::{
    context::Context, option::srtp_replay_protection, protection_profile::ProtectionProfile,
};
use std::{fmt::Write, path::Path, time::Instant};

fn fixture_context() -> Option<Context> {
    // Public dummy inputs for synthetic packets only.
    Context::new(
        &[0x51; 16],
        &[0x17; 14],
        ProtectionProfile::Aes128CmHmacSha1_80,
        Some(srtp_replay_protection(128)),
        None,
    )
    .ok()
}

fn bench() -> Option<String> {
    let mut tx = fixture_context()?;
    let mut rx = fixture_context()?;
    let mut seq = 0u16;
    let mut csv = String::from("wire_bytes,packets,elapsed_us,round\n");
    // Rotate packet sizes to avoid associating a size with initial warmup.
    for round in 0..=9 {
        for i in 0..3 {
            let wire = [240, 800, 1200][(round + i) % 3];
            let mut packets = Vec::with_capacity(32);
            for _ in 0..32 {
                let mut original = vec![0x35; wire - 10];
                original[..2].copy_from_slice(&[0x80, 100]);
                seq += 1;
                original[2..4].copy_from_slice(&seq.to_be_bytes());
                original[4..8].copy_from_slice(&(u32::from(seq) * 1500).to_be_bytes());
                let packet = tx.encrypt_rtp(&original).ok()?;
                if packet.len() != wire {
                    return None;
                }
                packets.push((original, packet));
            }
            let mut decoded = Vec::with_capacity(packets.len());
            let start = Instant::now();
            for (_, packet) in &packets {
                decoded.push(rx.decrypt_rtp(packet).ok()?);
            }
            let elapsed = start.elapsed().as_micros();
            for ((original, _), clear) in packets.iter().zip(&decoded) {
                if original.as_slice() != &clear[..] {
                    return None;
                }
            }
            if round > 0 {
                writeln!(&mut csv, "{wire},{},{elapsed},{round}", packets.len()).ok()?;
            }
        }
    }
    Some(csv)
}

pub(crate) fn run_once(dir: &Path, lab: bool) {
    if !lab {
        return;
    }
    let trigger = dir.join("srtp51.once");
    if !trigger.is_file() || std::fs::remove_file(trigger).is_err() {
        return;
    }
    let out = dir.join("srtp51.csv");
    let _ = std::fs::remove_file(&out);
    if let Some(csv) = bench() {
        let _ = std::fs::write(out, csv);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lab_only_one_shot() {
        let dir = std::env::temp_dir().join(format!("gv-bench-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let trigger = dir.join("srtp51.once");
        let out = dir.join("srtp51.csv");
        std::fs::write(&trigger, []).unwrap();
        run_once(&dir, false);
        assert!(trigger.is_file() && !out.exists());
        run_once(&dir, true);
        assert!(!trigger.exists());
        let csv = std::fs::read_to_string(&out).unwrap();
        assert_eq!(csv.lines().count(), 28);
        for size in [240, 800, 1200] {
            assert_eq!(
                csv.lines()
                    .filter(|s| s.starts_with(&format!("{size},32,")))
                    .count(),
                9
            );
        }
        std::fs::remove_file(out).unwrap();
        run_once(&dir, true);
        std::fs::remove_dir(dir).unwrap();
    }
}
