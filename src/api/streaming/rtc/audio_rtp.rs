//! Audio from RTP to Opus packets in order. In greenvita-51 Lab sessions it also
//! tells which packets the network really lost from the silences, duplicates
//! and late arrivals that look like it. That never changes which packets leave
//! the reorder buffer, nor when.
use super::{AUDIO_MAX_LATE_PACKETS, MAX_PENDING_AUDIO_PACKETS, OpusPacket, SampleBuilder};
use crate::pipeline::recovery::lab51::{self, Key};
use bytes::Bytes;
use rtc::rtp::Packet;
use rtc_media::Sample;
use std::time::{Duration, Instant};

pub(in super::super) struct AudioRtp {
    pub(in super::super) recording: crate::pipeline::recording::Feed,
    samples: SampleBuilder<OpusPacket>,
    payload_type: u8,
    losses: Losses,
}

impl AudioRtp {
    pub(in super::super) fn new(sample_rate: u32, payload_type: u8) -> Self {
        Self {
            recording: Default::default(),
            samples: SampleBuilder::new(AUDIO_MAX_LATE_PACKETS, OpusPacket, sample_rate)
                .with_max_time_delay(Duration::from_millis(80)),
            payload_type,
            losses: Losses::new(),
        }
    }

    /// An empty `Bytes` in `audio_packets` is ours: one lost block to conceal
    /// before the packet that follows. The network cannot put one there, and
    /// neither the recording nor the packet limit sees it.
    pub(in super::super) fn receive(&mut self, packet: Packet, audio_packets: &mut Vec<Bytes>) {
        if packet.header.payload_type != self.payload_type {
            return;
        }

        let observe = lab51::enabled() || lab51::marks_losses();
        if observe {
            self.losses.arrived(&packet);
        }
        self.samples.push(packet);
        let pending = if lab51::marks_losses() {
            audio_packets.iter().filter(|packet| !packet.is_empty()).count()
        } else {
            audio_packets.len()
        };
        for _ in pending..MAX_PENDING_AUDIO_PACKETS {
            let Some(sample) = self.samples.pop() else {
                break;
            };
            if sample.data.is_empty() {
                continue;
            }
            if observe {
                let lost = self.losses.delivered(&sample);
                audio_packets.extend(std::iter::repeat_n(Bytes::new(), lost));
            }
            self.recording.audio(sample.packet_timestamp, &sample.data);
            audio_packets.push(sample.data);
        }
    }
}

/// Twice what the reorder buffer holds.
const RECENT: usize = 64;
/// RTP units of Opus, always 48 kHz.
const UNITS_PER_MS: u32 = 48;
/// The most the decoder is asked to make up for one loss.
const MAX_CONCEAL: u32 = 60 * UNITS_PER_MS;
/// After a longer cut the sound before it says nothing about the sound after.
const MAX_LOSS: u32 = 200 * UNITS_PER_MS;

#[derive(Clone, Copy)]
struct Seen {
    seq: u16,
    ts: u32,
    /// Duration in RTP units; 0 without a valid Opus header.
    units: u32,
    empty: bool,
    /// Opus sends one or two bytes when it has nothing to say (DTX).
    quiet: bool,
    at: Instant,
}

struct Losses {
    seen: [Option<Seen>; RECENT],
    ssrc: u32,
    newest: Option<u16>,
    /// The last packet that left the reorder buffer.
    last: Option<Seen>,
}

/// `to` is this far ahead of `from`; negative when behind.
fn ahead(from: u16, to: u16) -> i16 {
    to.wrapping_sub(from) as i16
}

/// Duration of an Opus packet in 48 kHz samples, from its header (RFC 6716, 3.1).
fn opus_units(packet: &[u8]) -> Option<u32> {
    let config = packet.first()? >> 3;
    let frame = match config {
        0..12 => [480, 960, 1_920, 2_880][usize::from(config & 3)],
        12..16 => [480, 960][usize::from(config & 1)],
        _ => 120 << (config & 3),
    };
    let frames = match packet[0] & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u32::from(packet.get(1)? & 63),
    };
    Some(frame * frames).filter(|units| (1..=5_760).contains(units))
}

impl Losses {
    fn new() -> Self {
        Self { seen: [None; RECENT], ssrc: 0, newest: None, last: None }
    }

    /// Every audio packet, before it enters the reorder buffer.
    fn arrived(&mut self, packet: &Packet) {
        let (seq, ssrc) = (packet.header.sequence_number, packet.header.ssrc);
        let restarted = self.newest.is_some_and(|newest| ahead(newest, seq) <= -(RECENT as i16));
        if restarted || ssrc != self.ssrc {
            *self = Self { ssrc, ..Self::new() };
        }
        let slot = &mut self.seen[usize::from(seq) % RECENT];
        if slot.is_some_and(|seen| seen.seq == seq) {
            return; // duplicate
        }
        if self.last.is_some_and(|last| ahead(last.seq, seq) <= 0) {
            lab51::add(Key::AudioLate, 1);
        }
        *slot = Some(Seen {
            seq,
            ts: packet.header.timestamp,
            units: opus_units(&packet.payload).unwrap_or(0),
            empty: packet.payload.is_empty(),
            quiet: packet.payload.len() <= 2,
            at: Instant::now(),
        });
        if self.newest.is_none_or(|newest| ahead(newest, seq) > 0) {
            self.newest = Some(seq);
        }
    }

    /// A packet leaves the reorder buffer. Returns how many blocks of its own
    /// duration to conceal before it: 0 unless the loss is certain.
    fn delivered(&mut self, sample: &Sample) -> usize {
        let Some(next) = self.find(sample.packet_timestamp) else {
            if sample.prev_dropped_packets > 0 {
                lab51::add(Key::AudioAmbiguous, 1);
            }
            self.last = None;
            return 0;
        };
        let Some(last) = self.last.replace(next) else { return 0 };
        let skipped = next.seq.wrapping_sub(last.seq).wrapping_sub(1);
        if skipped == 0 {
            return 0; // a timestamp jump alone is DTX
        }
        let came = self.seen.iter().flatten()
            .filter(|s| ahead(last.seq, s.seq) > 0 && ahead(s.seq, next.seq) > 0)
            .count();
        if came == usize::from(skipped) {
            return 0; // they came without sound, nothing is missing
        }
        let span = next.ts.wrapping_sub(last.ts);
        let certain = came == 0
            && last.units > 0
            && last.units == next.units
            && span == last.units * (u32::from(skipped) + 1)
            && sample.prev_dropped_packets == skipped
            && sample.prev_padding_packets == 0;
        if !certain {
            lab51::add(Key::AudioAmbiguous, 1);
            return 0;
        }
        let lost = span - last.units;
        lab51::add(Key::AudioLost, u64::from(skipped));
        lab51::add(Key::AudioLostMs, u64::from(lost / UNITS_PER_MS));
        lab51::max(Key::AudioHoldMaxUs, next.at.elapsed().as_micros() as u64);
        if !lab51::marks_losses() || last.quiet || next.quiet || lost > MAX_LOSS {
            return 0;
        }
        (lost.min(MAX_CONCEAL) / last.units) as usize
    }

    /// The received packet behind a sample, which does not carry its sequence.
    fn find(&self, ts: u32) -> Option<Seen> {
        let matches = |s: &Seen| {
            s.ts == ts && !s.empty && self.last.is_none_or(|last| ahead(last.seq, s.seq) > 0)
        };
        let expected = self.last.and_then(|last| {
            self.seen[usize::from(last.seq.wrapping_add(1)) % RECENT].filter(matches)
        });
        expected.or_else(|| self.seen.iter().flatten().copied().find(matches))
    }
}

#[cfg(test)]
#[path = "../../../../tools/audio_rtp_tests.rs"]
mod audio_rtp_tests;
