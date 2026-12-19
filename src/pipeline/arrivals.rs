//! Matches each video RTP packet with the instant its datagram reached the
//! socket. The transport calls `offer` with the raw datagram; the receiver
//! calls `take` once the packet has been decrypted.
//!
//! This is a lookup, not a queue: a packet that is never taken (dropped by
//! SRTP, or a retransmission, which has its own sequence numbers) cannot block
//! the ones behind it. A missing match is `None`, never another packet's time.
//!
//! One instance per transport. Two tables indexed by the low bits of the
//! sequence number, allocated once: O(1), no allocation per packet. A slot is
//! reused after a full turn of its table.

/// About 8 s of video at 5 Mbps, and twice the receive channel's depth.
const PRIMARY_SLOTS: usize = 4_096;
const RTX_SLOTS: usize = 1_024;
const RTP_HEADER_LEN: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    pt: u8,
    seq: u16,
    ts: u32,
    ssrc: u32,
}

#[derive(Clone, Copy)]
struct Entry {
    key: Key,
    at_us: u64,
}

pub struct Arrivals {
    primary: Box<[Option<Entry>]>,
    /// Kept apart so retransmissions cannot evict primary packets.
    rtx: Box<[Option<Entry>]>,
}

impl Default for Arrivals {
    fn default() -> Self {
        Self::new()
    }
}

impl Arrivals {
    pub fn new() -> Self {
        Self {
            primary: vec![None; PRIMARY_SLOTS].into_boxed_slice(),
            rtx: vec![None; RTX_SLOTS].into_boxed_slice(),
        }
    }

    /// Records a datagram's arrival. Anything but video RTP is ignored.
    pub fn offer(&mut self, data: &[u8], at_us: u64) {
        let Some(key) = parse(data) else { return };
        let Some(slot) = self.slot(key.pt, key.seq) else {
            return;
        };
        // A duplicate keeps the first arrival: SRTP discards the later copy.
        if slot.is_none_or(|entry| entry.key != key) {
            *slot = Some(Entry { key, at_us });
        }
    }

    /// Returns and forgets the arrival of one packet. `seq` is the one in its
    /// RTP header; for RTX that is NOT the original sequence number carried in
    /// the payload. The RTX `ssrc` is ignored, because it has already been
    /// rewritten to the primary one by now.
    pub fn take(&mut self, pt: u8, ssrc: u32, seq: u16, ts: u32) -> Option<u64> {
        let slot = self.slot(pt, seq)?;
        let stored = slot.as_ref()?;
        let ssrc = if is_rtx(pt) { stored.key.ssrc } else { ssrc };
        if stored.key != (Key { pt, seq, ts, ssrc }) {
            return None;
        }
        slot.take().map(|entry| entry.at_us)
    }

    fn slot(&mut self, pt: u8, seq: u16) -> Option<&mut Option<Entry>> {
        let table = match pt {
            100 | 102 => &mut self.primary,
            _ if is_rtx(pt) => &mut self.rtx,
            _ => return None,
        };
        let index = usize::from(seq) % table.len();
        table.get_mut(index)
    }
}

fn is_rtx(pt: u8) -> bool {
    matches!(pt, 101 | 112)
}

/// The clear part of an RTP header. SRTP leaves it unencrypted.
fn parse(data: &[u8]) -> Option<Key> {
    let header: &[u8; RTP_HEADER_LEN] = data.first_chunk()?;
    if header[0] >> 6 != 2 {
        return None; // STUN or DTLS
    }
    Some(Key {
        pt: header[1] & 0x7F,
        seq: u16::from_be_bytes([header[2], header[3]]),
        ts: u32::from_be_bytes([header[4], header[5], header[6], header[7]]),
        ssrc: u32::from_be_bytes([header[8], header[9], header[10], header[11]]),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIDEO: u32 = 0x1111_1111;
    const RTX: u32 = 0x2222_2222;

    fn rtp(pt: u8, ssrc: u32, seq: u16, ts: u32) -> Vec<u8> {
        let mut data = vec![0x90, pt];
        data.extend(seq.to_be_bytes());
        data.extend(ts.to_be_bytes());
        data.extend(ssrc.to_be_bytes());
        data.extend([0xAB; 20]);
        data
    }

    #[test]
    fn interleaved_rtx_never_disturbs_the_video_stamps() {
        // The old FIFO got stuck behind the first RTX: every later packet was
        // stamped with the fallback clock.
        for (video_pt, rtx_pt) in [(100, 101), (102, 112)] {
            // RTX numbering far away, equal, just ahead, and wrapping.
            for rtx_start in [40_000_u16, 1_000, 1_050, 65_500] {
                let mut arrivals = Arrivals::new();
                for i in 0..20_000_u32 {
                    let (seq, ts) = (1_000_u16.wrapping_add(i as u16), i / 10 * 1_500);
                    let at = u64::from(i) * 2_000;
                    let rtx_seq = rtx_start.wrapping_add((i / 10) as u16);
                    let retransmits = i % 10 == 5;
                    if retransmits {
                        arrivals.offer(&rtp(rtx_pt, RTX, rtx_seq, ts), at + 1);
                    }
                    arrivals.offer(&rtp(video_pt, VIDEO, seq, ts), at);
                    assert_eq!(
                        arrivals.take(video_pt, VIDEO, seq, ts),
                        Some(at),
                        "packet {i}"
                    );
                    // Every other RTX is never asked for. The rest arrive with
                    // the SSRC already rewritten.
                    if retransmits && i % 20 == 5 {
                        assert_eq!(arrivals.take(rtx_pt, VIDEO, rtx_seq, ts), Some(at + 1));
                    }
                }
            }
        }
    }

    #[test]
    fn reordering_and_loss_keep_each_packets_own_time() {
        let mut arrivals = Arrivals::new();
        let order = [10_u16, 13, 11, 12, 17, 14, 16, 15];
        for (i, seq) in order.iter().enumerate() {
            arrivals.offer(&rtp(102, VIDEO, *seq, 9_000), 100 + i as u64);
        }
        // Consumed in another order; 12 was dropped after the socket.
        for seq in [17_u16, 10, 11, 13, 14, 15, 16] {
            let i = order.iter().position(|s| *s == seq).unwrap();
            assert_eq!(
                arrivals.take(102, VIDEO, seq, 9_000),
                Some(100 + i as u64),
                "seq {seq}"
            );
        }
        assert_eq!(arrivals.take(102, VIDEO, 18, 9_000), None); // lost on the network
    }

    #[test]
    fn a_full_receive_channel_is_matched_in_one_batch() {
        let mut arrivals = Arrivals::new();
        let start = 65_000_u16; // wraps inside the batch
        for i in 0..PRIMARY_SLOTS as u32 {
            arrivals.offer(
                &rtp(100, VIDEO, start.wrapping_add(i as u16), i / 20),
                u64::from(i),
            );
            arrivals.offer(
                &rtp(101, RTX, start.wrapping_add(i as u16), i / 20),
                9_999_999,
            );
        }
        for i in 0..PRIMARY_SLOTS as u32 {
            let seq = start.wrapping_add(i as u16);
            assert_eq!(arrivals.take(100, VIDEO, seq, i / 20), Some(u64::from(i)));
        }
    }

    #[test]
    fn every_key_field_must_match() {
        let mut arrivals = Arrivals::new();
        arrivals.offer(&rtp(100, VIDEO, 7, 900), 1);
        for (pt, ssrc, seq, ts) in [
            (102, VIDEO, 7, 900),
            (101, VIDEO, 7, 900),
            (100, RTX, 7, 900),
            (100, VIDEO, 8, 900),
            (100, VIDEO, 7 + PRIMARY_SLOTS as u16, 900), // same slot
            (100, VIDEO, 7, 901),
        ] {
            assert_eq!(arrivals.take(pt, ssrc, seq, ts), None);
        }
        // Failed lookups do not consume it; a successful one does.
        assert_eq!(arrivals.take(100, VIDEO, 7, 900), Some(1));
        assert_eq!(arrivals.take(100, VIDEO, 7, 900), None);
    }

    #[test]
    fn rtx_ignores_only_the_ssrc() {
        for pt in [101, 112] {
            let mut arrivals = Arrivals::new();
            arrivals.offer(&rtp(pt, RTX, 7, 900), 5);
            assert_eq!(arrivals.take(pt, VIDEO, 8, 900), None);
            assert_eq!(arrivals.take(pt, VIDEO, 7, 901), None);
            assert_eq!(arrivals.take(213 - pt, VIDEO, 7, 900), None); // the other RTX type
            assert_eq!(arrivals.take(pt, VIDEO, 7, 900), Some(5));
        }
    }

    #[test]
    fn old_entries_are_replaced_and_never_returned_for_a_new_packet() {
        let mut arrivals = Arrivals::new();
        arrivals.offer(&rtp(100, VIDEO, 7, 900), 1);
        // Same sequence number one wrap later, not offered yet.
        assert_eq!(arrivals.take(100, VIDEO, 7, 5_000_000), None);
        arrivals.offer(&rtp(100, VIDEO, 7, 5_000_000), 2);
        assert_eq!(arrivals.take(100, VIDEO, 7, 900), None);
        assert_eq!(arrivals.take(100, VIDEO, 7, 5_000_000), Some(2));
    }

    #[test]
    fn duplicates_keep_the_first_arrival() {
        let mut arrivals = Arrivals::new();
        arrivals.offer(&rtp(100, VIDEO, 7, 900), 10);
        arrivals.offer(&rtp(100, VIDEO, 7, 900), 20);
        assert_eq!(arrivals.take(100, VIDEO, 7, 900), Some(10));
    }

    #[test]
    fn marker_bit_is_not_part_of_the_payload_type() {
        let mut arrivals = Arrivals::new();
        arrivals.offer(&rtp(100 | 0x80, VIDEO, 7, 900), 3);
        assert_eq!(arrivals.take(100, VIDEO, 7, 900), Some(3));
    }

    #[test]
    fn anything_but_video_rtp_is_ignored() {
        let mut arrivals = Arrivals::new();
        let video = rtp(100, VIDEO, 7, 900);
        let mut stun = video.clone();
        stun[0] = 0x00;
        let mut dtls = video.clone();
        dtls[0] = 0x16;
        for data in [
            &[][..],
            &video[..11],
            &stun,
            &dtls,
            &rtp(111, VIDEO, 7, 900),
            &rtp(200, VIDEO, 7, 900),
        ] {
            arrivals.offer(data, 1);
        }
        assert!(
            arrivals
                .primary
                .iter()
                .chain(&arrivals.rtx)
                .all(Option::is_none)
        );
        assert_eq!(arrivals.take(111, VIDEO, 7, 900), None);
        // The bare 12-byte header is enough.
        arrivals.offer(&video[..12], 2);
        assert_eq!(arrivals.take(100, VIDEO, 7, 900), Some(2));
    }

    #[test]
    fn memory_is_fixed_and_instances_are_independent() {
        assert!(size_of::<Option<Entry>>() * (PRIMARY_SLOTS + RTX_SLOTS) <= 160 * 1024);
        let (mut a, mut b) = (Arrivals::new(), Arrivals::new());
        a.offer(&rtp(100, VIDEO, 7, 900), 1);
        assert_eq!(b.take(100, VIDEO, 7, 900), None);
        assert_eq!(a.take(100, VIDEO, 7, 900), Some(1));
    }
}
