//! Frames left without a reference when the decode thread loses an IDR (safe
//! recovery, xHome Lab).
//!
//! The RTC thread learns about the loss later, so until then the frames already
//! queued behind that IDR would reach the decoder and put a broken picture on
//! screen. The decode thread holds them back itself. It looks only at the queue
//! generation the IDR came in: a resync, a reset or an IDR that replaced the
//! backlog start a newer one, which this never touches.
#[derive(Debug, Default)]
pub(crate) struct Orphans {
    /// Generation whose last IDR was lost.
    lost_in: Option<u64>,
}

impl Orphans {
    /// True = do not decode this access unit. `on` = the session opted in.
    pub(crate) fn skip(&mut self, on: bool, generation: u64, is_idr: bool) -> bool {
        if !on || self.lost_in != Some(generation) {
            self.lost_in = None;
            return false;
        }
        !is_idr
    }

    /// Result of an IDR that was still current. Only a decoded one ends it.
    pub(crate) fn idr(&mut self, generation: u64, decoded: bool) {
        self.lost_in = (!decoded).then_some(generation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn holds_dependents_until_a_decoded_idr() {
        let mut o = Orphans::default();
        assert!(!o.skip(true, 4, true));
        o.idr(4, false);
        assert!(o.skip(true, 4, false));
        assert!(o.skip(true, 4, false));
        // Another IDR gets its try; lost too, the wait goes on.
        assert!(!o.skip(true, 4, true));
        o.idr(4, false);
        assert!(o.skip(true, 4, false));
        assert!(!o.skip(true, 4, true));
        o.idr(4, true);
        assert!(!o.skip(true, 4, false));
    }

    #[test]
    fn a_newer_generation_is_never_held() {
        let mut o = Orphans::default();
        o.idr(4, false);
        assert!(!o.skip(true, 5, false));
        assert!(!o.skip(true, 4, false), "forgotten for good");
    }

    #[test]
    fn off_changes_nothing() {
        let mut o = Orphans::default();
        o.idr(4, false);
        assert!(!o.skip(false, 4, false));
        assert!(!o.skip(false, 4, true));
    }
}
