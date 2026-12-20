//! Bounded keyframe retries while a repair is still open (opt-in, xHome Lab).
//!
//! Every other request is made when a packet or a decode result arrives. If the
//! stream goes silent, or the gate answers `Cooldown` (which drops the request),
//! nothing asks again and the picture stays frozen. The session pump polls this
//! state machine instead. It only offers a request: `KeyframeGate` still applies
//! its holdoff, cooldown and storm protection, and decides whether a PLI leaves.
//!
//! Pure: the caller passes the clock and reports what the gate answered. It never
//! cancels or replaces a request made elsewhere.
use std::time::{Duration, Instant};

/// Quiet time after the last PLI of an episode. Same spacing as the staleness
/// re-ask in rtp.rs: an answer takes a median of 835 ms on a bad link.
pub(crate) const PAUSE: Duration = Duration::from_millis(1000);
/// Wait before offering again when the gate dropped the offer.
pub(crate) const AFTER_COOLDOWN: Duration = Duration::from_millis(300);
/// PLIs this module may cause per episode. Requests from arriving packets are
/// not counted and not limited here.
pub(crate) const LIMIT: u8 = 8;

/// What the keyframe gate did in this pump.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Answer {
    Idle,
    /// Kept by the gate, which sends it later on its own.
    Held,
    Cooldown,
    /// Handed to the WebRTC engine (or refused by it). Not a socket send.
    Asked,
}

#[derive(Debug, Default)]
pub(crate) struct Retry {
    enabled: bool,
    /// Earliest next offer of the open episode. `None` = no episode.
    next_at: Option<Instant>,
    count: u8,
    /// An offer of ours is inside the gate.
    held: bool,
}

impl Retry {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            ..Self::default()
        }
    }

    /// One call per pump. True = add a keyframe request to this pump.
    pub(crate) fn poll(&mut self, now: Instant, waiting: bool, connected: bool) -> bool {
        if !self.enabled || !waiting {
            self.next_at = None;
            self.count = 0;
            self.held = false;
            return false;
        }
        if !connected {
            // The budget survives; the pause starts over after reconnecting.
            self.next_at = Some(now + PAUSE);
            return false;
        }
        let next_at = *self.next_at.get_or_insert(now + PAUSE);
        !self.held && self.count < LIMIT && now >= next_at
    }

    /// Another automatic PLI fits in this episode, and none is inside the gate.
    pub(crate) fn can_spend(&self) -> bool {
        self.enabled && !self.held && self.count < LIMIT
    }

    /// Reports the gate's answer. `offered` = this pump included our request.
    /// Returns true when a PLI was asked for because of this module.
    pub(crate) fn observe(&mut self, now: Instant, offered: bool, answer: Answer) -> bool {
        if self.next_at.is_none() {
            return false;
        }
        match answer {
            Answer::Asked => {
                let ours = offered || self.held;
                self.held = false;
                self.next_at = Some(now + PAUSE);
                if ours {
                    self.count += 1;
                }
                return ours;
            }
            // Whoever asked, the gate has one pending: do not add another.
            Answer::Held => self.held |= offered,
            Answer::Cooldown if offered => self.next_at = Some(now + AFTER_COOLDOWN),
            // The gate voided our request (a newer IDR arrived) but that IDR did
            // not end the wait. Start a new pause.
            Answer::Idle if self.held => {
                self.held = false;
                self.next_at = Some(now + PAUSE);
            }
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn off_or_not_waiting_never_offers() {
        let t = Instant::now();
        let mut off = Retry::new(false);
        let mut idle = Retry::new(true);
        for i in 0..60 {
            assert!(!off.poll(t + ms(i * 1000), true, true));
            assert!(!off.observe(t + ms(i * 1000), false, Answer::Asked));
            assert!(!idle.poll(t + ms(i * 1000), false, true));
        }
    }

    #[test]
    fn silence_is_bounded_per_episode_and_spaced() {
        let t = Instant::now();
        let mut retry = Retry::new(true);
        let mut sent = Vec::new();
        for i in 0..60_000 {
            let now = t + ms(i);
            if retry.poll(now, true, true) {
                assert!(retry.observe(now, true, Answer::Asked));
                sent.push(i);
            }
        }
        assert_eq!(sent.len(), usize::from(LIMIT));
        assert_eq!(sent[0], 1000);
        assert!(sent.windows(2).all(|w| w[1] - w[0] == 1000));
        // A repaired stream gets a new budget for the next episode.
        assert!(!retry.poll(t + ms(60_000), false, true));
        assert!(!retry.poll(t + ms(60_001), true, true));
        assert!(retry.poll(t + ms(61_001), true, true));
    }

    #[test]
    fn requests_from_packets_delay_ours_without_using_the_budget() {
        let t = Instant::now();
        let mut retry = Retry::new(true);
        assert!(!retry.poll(t, true, true));
        for i in 1..20 {
            assert!(!retry.poll(t + ms(i * 900), true, true));
            assert!(!retry.observe(t + ms(i * 900), false, Answer::Asked));
        }
        assert_eq!(retry.count, 0);
        assert!(!retry.poll(t + ms(19 * 900 + 999), true, true));
        assert!(retry.poll(t + ms(19 * 900 + 1000), true, true));
    }

    #[test]
    fn cooldown_and_holdoff_do_not_spend_or_duplicate() {
        let t = Instant::now();
        let mut retry = Retry::new(true);
        retry.poll(t, true, true);
        assert!(retry.poll(t + ms(1000), true, true));
        retry.observe(t + ms(1000), true, Answer::Cooldown);
        assert!(!retry.poll(t + ms(1299), true, true));
        assert!(retry.poll(t + ms(1300), true, true));
        retry.observe(t + ms(1300), true, Answer::Held);
        // The gate owns it now. Nothing else is offered however long it takes.
        for i in 1301..5000 {
            assert!(!retry.poll(t + ms(i), true, true));
            retry.observe(t + ms(i), false, Answer::Held);
        }
        assert!(retry.observe(t + ms(5000), false, Answer::Asked));
        assert_eq!(retry.count, 1);
    }

    #[test]
    fn a_voided_hold_recovers_after_a_pause() {
        let t = Instant::now();
        let mut retry = Retry::new(true);
        retry.poll(t, true, true);
        assert!(retry.poll(t + ms(1000), true, true));
        retry.observe(t + ms(1000), true, Answer::Held);
        retry.observe(t + ms(1100), false, Answer::Idle);
        assert!(!retry.poll(t + ms(2099), true, true));
        assert!(retry.poll(t + ms(2100), true, true));
    }

    #[test]
    fn disconnected_pauses_and_a_new_session_starts_clean() {
        let t = Instant::now();
        let mut retry = Retry::new(true);
        for i in 0..30 {
            assert!(!retry.poll(t + ms(i * 1000), true, false));
        }
        assert!(!retry.poll(t + ms(29_999), true, true));
        assert!(retry.poll(t + ms(30_000), true, true));
        retry.observe(t + ms(30_000), true, Answer::Asked);
        assert!(!Retry::new(true).poll(t + ms(31_000), true, true));
    }
}
