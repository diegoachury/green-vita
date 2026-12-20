//! greenvita-51 Lab trial (`recover51.on`, off by default): keeps ONE keyframe
//! request that the gate dropped for being too early.
//!
//! `KeyframeGate` answers `Cooldown` and forgets the request. Nobody may ask again
//! for a while: the packets pause, or the damage does not freeze the picture and
//! the next ask is a second away. This remembers that a real request was dropped
//! and offers it again, once per episode, in the first pump where the gate would
//! take it. Only two kinds are kept, see `Cause`.
//!
//! It only offers. The offer is never urgent, so the storm cooldown applies to it
//! in full; the holdoff applies too, and each PLI it causes is taken from the
//! budget of `idr_wait::Retry`. Pure: no clock, no I/O.
use super::idr_wait::Answer;

/// Why the dropped request is worth keeping. The number is the value of the
/// `PliRetry` event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// Urgent, with the picture frozen until an IDR.
    Frozen = 1,
    /// The one that opened the repair of a lost unit. Urgent or not.
    Opening = 2,
}

#[derive(Debug, Default)]
pub(crate) struct Reask {
    /// IDRs admitted so far in the session: tells one episode from the next even
    /// if both belong to the same pump.
    admitted: u32,
    /// The repair is open and connected in this pump, and no IDR was admitted
    /// in it: a request seen now belongs to the episode that is open now.
    settled: bool,
    kept: Option<Cause>,
    used: bool,
}

impl Reask {
    /// Once per pump, before the gate. `open`: the repair has not ended. With no
    /// IDR admitted yet this is the start of the session, not a repair.
    /// Some = a dropped request is waiting for its turn.
    pub(crate) fn poll(&mut self, admitted: u32, open: bool, connected: bool) -> Option<Cause> {
        let same = self.admitted == admitted;
        self.admitted = admitted;
        if !same || !open {
            self.used = false;
        }
        self.settled = same && open && connected && admitted != 0;
        if !self.settled {
            self.kept = None;
        }
        self.kept
    }

    /// What the gate did. `offered`: the request in this pump was only ours.
    /// `asked`: something else asked in this pump, for a reason worth keeping.
    /// True = the gate dropped a request and it is kept from now on.
    pub(crate) fn observe(&mut self, offered: bool, asked: Option<Cause>, answer: Answer) -> bool {
        match answer {
            // Sent, or owned by the gate, which sends or voids it by itself.
            Answer::Asked | Answer::Held => {
                self.kept = None;
                self.used |= offered;
            }
            Answer::Cooldown if self.settled && !self.used && self.kept.is_none() => {
                self.kept = asked;
                return asked.is_some();
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Answer::*;
    use Cause::*;

    #[test]
    fn a_dropped_request_is_offered_once_per_episode() {
        for cause in [Frozen, Opening] {
            let mut r = Reask::default();
            r.poll(1, false, true);
            assert_eq!(r.poll(1, true, true), None);
            assert!(r.observe(false, Some(cause), Cooldown));
            assert!(!r.observe(false, Some(Frozen), Cooldown), "kept once, however many are dropped");
            for _ in 0..50 {
                assert_eq!(r.poll(1, true, true), Some(cause));
                r.observe(false, None, Idle);
            }
            r.observe(true, None, Asked);
            // Nothing more until this repair ends.
            for _ in 0..50 {
                assert_eq!(r.poll(1, true, true), None);
                assert!(!r.observe(false, Some(Frozen), Cooldown));
            }
            r.poll(2, false, true);
            assert_eq!(r.poll(2, true, true), None);
            assert!(r.observe(false, Some(cause), Cooldown), "the next episode has its own");
        }
    }

    #[test]
    fn only_a_dropped_request_of_an_open_connected_repair_is_kept() {
        for (admitted, open, connected, asked, answer) in [
            (0, true, true, Some(Frozen), Cooldown),
            (0, true, true, Some(Opening), Cooldown),
            (1, false, true, Some(Frozen), Cooldown),
            (1, true, false, Some(Opening), Cooldown),
            (1, true, true, None, Cooldown),
            (1, true, true, Some(Frozen), Idle),
            (1, true, true, Some(Opening), Held),
            (1, true, true, Some(Opening), Asked),
        ] {
            let mut r = Reask::default();
            r.poll(admitted, false, connected);
            r.poll(admitted, open, connected);
            assert!(!r.observe(false, asked, answer));
            assert_eq!(r.poll(admitted, true, true), None, "{admitted} {open} {connected} {asked:?} {answer:?}");
        }
    }

    fn keeping() -> Reask {
        let mut r = Reask::default();
        r.poll(1, false, true);
        r.poll(1, true, true);
        assert!(r.observe(false, Some(Frozen), Cooldown));
        assert_eq!(r.poll(1, true, true), Some(Frozen));
        r
    }

    #[test]
    fn another_way_out_cancels_it_without_spending_it() {
        for cancel in [
            (|r| { r.observe(false, Some(Frozen), Asked); }) as fn(&mut Reask),
            |r| { r.observe(false, None, Held); },
            |r| { r.poll(1, true, false); },
        ] {
            let mut r = keeping();
            cancel(&mut r);
            assert_eq!(r.poll(1, true, true), None);
            assert!(r.observe(false, Some(Frozen), Cooldown), "not used yet");
        }
    }

    #[test]
    fn an_offer_held_by_the_gate_is_spent() {
        let mut r = keeping();
        r.observe(true, None, Held);
        assert_eq!(r.poll(1, true, true), None);
        assert!(!r.observe(false, Some(Frozen), Cooldown));
    }

    /// An IDR gets in and something else breaks before the pump ends.
    #[test]
    fn a_new_repair_in_the_same_pump_inherits_nothing() {
        let mut r = keeping();
        assert_eq!(r.poll(2, true, true), None, "the kept request was for the repaired damage");
        assert!(!r.observe(false, Some(Opening), Cooldown), "this one may be of either");
        assert_eq!(r.poll(2, true, true), None);
        assert!(r.observe(false, Some(Frozen), Cooldown));
    }
}
