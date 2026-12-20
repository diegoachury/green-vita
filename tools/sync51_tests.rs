//! `vsync51` against a model of the display: which buffer it reads, which one is
//! set for the next blank, and a decoder that writes whenever `Ring` lets it.
use super::*;

struct Random(u64);
impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}
const SDL: usize = 99;

#[test]
fn never_writes_where_the_display_reads_or_will_read() {
    let (mut pictures, mut unseen, mut menus) = (0u64, 0u64, 0u64);
    for seed in 1..=300u64 {
        let mut r = Random(seed * 0x9E37_79B9 | 1);
        let mut ring = Ring::default();
        // The counter starts before its wrap. `late` blanks do not change the picture.
        let mut blank = 65_536 - r.below(400);
        let (mut reads, mut next): (usize, Option<usize>) = (SDL, None);
        let (mut displayed, mut last): (Option<usize>, Option<usize>) = (None, None);
        let late = seed % 5 == 0;
        let burst = 1 + r.below(4);
        let mut menu = 0;
        for _ in 0..3_000 {
            // Between two blanks: some pictures, with the menu open or not.
            if menu == 0 && r.below(200) == 0 {
                (menu, menus) = (1 + r.below(8), menus + 1);
            }
            for _ in 0..r.below(burst + 1) {
                pictures += 1;
                let Some(slot) = ring.free(blank as u32 & 0xffff, reads, [displayed, last, None]) else {
                    unseen += 1;
                    continue;
                };
                assert!(reads != slot && next != Some(slot), "seed {seed}: writes into {slot}");
                // The blank may come while it decodes: the buffer must still be safe.
                if r.below(2) == 0 {
                    blank += 1;
                    reads = next.take().unwrap_or(reads);
                    assert_ne!(reads, slot);
                }
                (last, displayed) = (displayed, Some(slot));
                if menu > 0 {
                    // The UI draws it into a surface of its own, shown at the next blank.
                    next = Some(SDL);
                } else {
                    next = Some(slot);
                }
                ring.add(slot, slot, blank as u32 & 0xffff);
            }
            blank += 1;
            menu = menu.saturating_sub(1);
            if !(late && r.below(10) == 0) {
                reads = next.take().unwrap_or(reads);
            }
        }
    }
    eprintln!("{pictures} pictures, {unseen} without a buffer, {menus} menus");
    assert!(menus > 1_000 && unseen * 5 < pictures);
}

/// A display that still reads an old buffer keeps it, however long that takes.
#[test]
fn age_alone_frees_nothing() {
    let mut ring = Ring::default();
    for slot in 0..3 {
        ring.add(slot, 100 + slot, 10 + slot as u32);
    }
    assert_eq!(ring.free(5_000, 100, [None; 3]), Some(1));
    assert!(ring.slots[0].is_some());
    ring.add(1, 101, 65_535);
    // One blank later, over the wrap, the new one may not be on screen yet.
    assert_eq!(ring.free(0, 100, [None; 3]), Some(2));
    // Nor a thousand later, if the display is late: it was the last one.
    assert_eq!(ring.free(1_000, 100, [Some(2), Some(3), None]), None);
    ring.add(2, 102, 1_000);
    assert_eq!(ring.free(1_000, 100, [Some(3), None, None]), Some(1), "replaced before it was seen");
    ring.clear();
    assert_eq!(ring.free(1, 100, [None; 3]), Some(0), "new buffers in a new session");
}
