//! Lab `vsync51.on` (home, Balance): the decoder thread hands each picture to the
//! display for the next vertical blank instead of at once, so no refresh shows
//! parts of two pictures. Nothing here waits.
//!
//! With several pictures before a blank, "the one on screen and the one before"
//! no longer tells which buffers are safe: the one still being read may be older.
//! `Ring` keeps every buffer handed over until the display says that it reads
//! another one. If none is free the picture is decoded into the scratch buffer:
//! the decoder keeps its references and that picture is not seen.
//!
//! Cost: a picture waits for the blank, up to 16.7 ms, and one handed over before
//! the blank takes the place of another that nobody will see. `stream51::estimate`
//! gives both in every Balance Lab session, also without the marker.
use super::NUM_DISPLAY_TEXTURES;

/// A buffer handed to the display, and the blank counter (16 bits) read after
/// the call: if it is ever shown, it is from the next blank at the latest.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Handed {
    base: usize,
    blank: u32,
}

#[derive(Default)]
pub(crate) struct Ring {
    slots: [Option<Handed>; NUM_DISPLAY_TEXTURES],
    /// The last one handed over: on a display that is late it may still be waiting,
    /// however many blanks have passed. Only another one takes its place.
    newest: Option<usize>,
}

impl Ring {
    pub(crate) fn add(&mut self, slot: usize, base: usize, blank: u32) {
        if let Some(handed) = self.slots.get_mut(slot) {
            *handed = Some(Handed { base, blank });
            self.newest = Some(slot);
        }
    }

    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// A slot that the display does not read now and will not at the next blank,
    /// and that `kept` (shown, shown before, waiting for the UI) does not name.
    /// `shown`: the address that the display says it reads. A buffer is let go only
    /// when that is another one and the blank that could show it has passed for
    /// sure. Age alone proves nothing. `blank` must be read before `shown`: after it,
    /// a buffer that came on screen in between would look old and not shown.
    pub(crate) fn free(&mut self, blank: u32, shown: usize, kept: [Option<usize>; 3]) -> Option<usize> {
        for (slot, handed) in self.slots.iter_mut().enumerate() {
            let held = self.newest == Some(slot) || kept.contains(&Some(slot));
            if !held && handed.is_some_and(|h| h.base != shown && blank.wrapping_sub(h.blank) & 0xffff >= 2) {
                *handed = None;
            }
        }
        self.unused(kept)
    }

    /// The same without news from the display: only what it was never given, or
    /// had let go before.
    pub(crate) fn unused(&self, kept: [Option<usize>; 3]) -> Option<usize> {
        (0..NUM_DISPLAY_TEXTURES).find(|i| self.slots[*i].is_none() && !kept.contains(&Some(*i)))
    }
}

#[cfg(test)]
#[path = "../../../tools/sync51_tests.rs"]
mod sync51_tests;
