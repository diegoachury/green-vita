//! Replay metrics.csv locally. No telemetry is uploaded.
#[path = "../../src/pipeline/auto_balancer.rs"]
mod auto_balancer;

use auto_balancer::{Balancer, Sample};
use std::{env, fs};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let file = args
        .next()
        .ok_or("usage: replay_xhome metrics.csv cap_kbps")?;
    let cap = args.next().ok_or("missing cap_kbps")?.parse()?;
    let mut balancer = Balancer::new(cap);
    let input = fs::read_to_string(file)?;
    let mut lines = input
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with("//"));
    let header: Vec<_> = lines
        .next()
        .ok_or("missing CSV header")?
        .split(',')
        .collect();
    println!("t_s,presented,pressure,local,next_kbps");
    for (i, line) in lines.enumerate() {
        let fields: Vec<_> = line.split(',').collect();
        let value = |key: &str| -> Result<&str, String> {
            let idx = header
                .iter()
                .position(|k| *k == key)
                .ok_or_else(|| format!("missing {key}"))?;
            fields
                .get(idx)
                .copied()
                .ok_or_else(|| format!("row {} too short", i + 1))
        };
        let socket_timing = header.contains(&"auto_valid");
        let valid = if socket_timing {
            value("auto_valid")? == "1"
        } else {
            i >= 5 && value("rtp_assembly_count")?.parse::<u64>()? > 0
        };
        let sample = Sample {
            queue_peak_us: value("q_us_max")?.parse()?,
            slip_us: if socket_timing {
                0
            } else {
                value("stream_slip_us")?.parse()?
            },
            dam_holes: value("dam_holes")?.parse()?,
            queue_full: value("queue_full")?.parse()?,
            overflow_freezes: value("overflow_freezes")?.parse()?,
            presented: value("presented")?.parse()?,
            source_fps: value("src_fps")?.parse()?,
            video_kbps: value("video_bandwidth_kbps")?.parse()?,
            waiting_keyframe: value("waiting_keyframe")?.parse::<u8>()? != 0,
        };
        let d = balancer.observe(valid.then_some(sample));
        println!(
            "{},{},{},{},{}",
            value("t_s")?,
            sample.presented,
            u8::from(d.pressure),
            u8::from(d.local),
            d.next_kbps
        );
    }
    Ok(())
}
