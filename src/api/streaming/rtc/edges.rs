//! Short button presses that would be lost when a newer sample replaces an
//! unsent one (opt-in, xHome Lab). The normal slot keeps only the newest state,
//! so a press and its release between two sends never reach the console.
//!
//! Here each distinct state of the buttons waits its turn. Sticks are never
//! queued: every packet carries the newest ones. The final state is always the
//! last one sent, so a button cannot stay down. Bounded in number and age; past
//! a bound the states in between are given up, as the normal slot would.
use crate::streaming::input::GamepadFrame;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// At 4 ms per packet, the newest state waits at most ~28 ms behind a full queue.
const LIMIT: usize = 8;
/// A press older than this is no longer what the player is doing.
const MAX_AGE: Duration = Duration::from_millis(300);

/// Result of handing a frame to the sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sent {
    Yes,
    /// The console already has this state.
    Fresh,
    /// Too soon after the previous packet, or no channel.
    NotYet,
}

/// True when every digital control matches (sticks and triggers may differ).
pub(super) fn same_buttons(a: &GamepadFrame, b: &GamepadFrame) -> bool {
    a.gamepad_index == b.gamepad_index
        && a.nexus == b.nexus
        && a.menu == b.menu
        && a.view == b.view
        && a.a == b.a
        && a.b == b.b
        && a.x == b.x
        && a.y == b.y
        && a.dpad_up == b.dpad_up
        && a.dpad_down == b.dpad_down
        && a.dpad_left == b.dpad_left
        && a.dpad_right == b.dpad_right
        && a.left_shoulder == b.left_shoulder
        && a.right_shoulder == b.right_shoulder
        && a.left_thumb == b.left_thumb
        && a.right_thumb == b.right_thumb
}

/// Buttons plus triggers as pressed / not pressed. A trigger moving while
/// pressed is analog: the newest value is enough.
fn same_presses(a: &GamepadFrame, b: &GamepadFrame) -> bool {
    same_buttons(a, b)
        && (a.left_trigger > 0.0) == (b.left_trigger > 0.0)
        && (a.right_trigger > 0.0) == (b.right_trigger > 0.0)
}

#[derive(Debug, Default)]
pub(super) struct Edges {
    states: VecDeque<(GamepadFrame, Instant)>,
    /// States sent that a newer sample had already replaced.
    pub(super) kept: u64,
    /// States given up (full, too old, or replaced by a pulse).
    pub(super) lost: u64,
}

impl Edges {
    pub(super) fn push(&mut self, frame: GamepadFrame, at: Instant) {
        if let Some((last, _)) = self.states.back_mut()
            && same_presses(last, &frame)
        {
            *last = frame;
            return;
        }
        if self.states.len() == LIMIT {
            self.states.clear();
            self.lost += LIMIT as u64;
        }
        self.states.push_back((frame, at));
    }

    /// Moves everything from `newer` behind what is here.
    pub(super) fn append(&mut self, newer: &mut Self) {
        for (frame, at) in newer.states.drain(..) {
            self.push(frame, at);
        }
        self.lost += std::mem::take(&mut newer.lost);
    }

    /// Only the newest state, forgetting the rest. For pulses, which own the pad.
    pub(super) fn take_newest(&mut self) -> Option<GamepadFrame> {
        let newest = self.states.pop_back().map(|(frame, _)| frame);
        self.lost += self.states.len() as u64;
        self.states.clear();
        newest
    }

    /// Offers the next state to `send`, at most one packet per call. `last` is
    /// the state the console has. Nothing leaves the queue until it was sent.
    pub(super) fn send_next(
        &mut self,
        now: Instant,
        last: Option<&GamepadFrame>,
        send: impl FnOnce(&GamepadFrame) -> Sent,
    ) {
        while self.states.len() > 1 {
            let (front, at) = &self.states[0];
            if now.saturating_duration_since(*at) > MAX_AGE {
                self.lost += 1;
            } else if last.is_none_or(|last| !same_presses(last, front)) {
                break;
            }
            self.states.pop_front();
        }
        let Some((newest, _)) = self.states.back() else { return };
        let mut frame = self.states[0].0.clone();
        frame.left_thumb_x_axis = newest.left_thumb_x_axis;
        frame.left_thumb_y_axis = newest.left_thumb_y_axis;
        frame.right_thumb_x_axis = newest.right_thumb_x_axis;
        frame.right_thumb_y_axis = newest.right_thumb_y_axis;
        if send(&frame) != Sent::NotYet {
            self.kept += u64::from(self.states.len() > 1);
            self.states.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }
    fn pad(a: f32, stick: f32) -> GamepadFrame {
        GamepadFrame { a, left_thumb_x_axis: stick, ..Default::default() }
    }

    /// The sender of worker.rs: 4 ms between packets that changed.
    struct Wire {
        log: Vec<(GamepadFrame, Instant)>,
    }
    impl Wire {
        fn pump(&mut self, edges: &mut Edges, now: Instant) {
            let last = self.log.last().cloned();
            edges.send_next(now, last.as_ref().map(|(f, _)| f), |frame| match &last {
                Some((sent, _)) if sent == frame => Sent::Fresh,
                Some((_, at)) if now - *at < ms(4) => Sent::NotYet,
                _ => {
                    self.log.push((frame.clone(), now));
                    Sent::Yes
                }
            });
        }
        fn presses(&self) -> Vec<f32> {
            let mut out: Vec<f32> = self.log.iter().map(|(f, _)| f.a).collect();
            out.dedup();
            out
        }
    }

    #[test]
    fn a_press_and_release_during_a_stall_both_reach_the_wire() {
        let t = Instant::now();
        let (mut edges, mut wire) = (Edges::default(), Wire { log: vec![(pad(0., 0.), t)] });
        // The RTC thread is busy for 20 ms.
        for i in 5..25 {
            let pressed = (9..13).contains(&i);
            edges.push(pad(f32::from(u8::from(pressed)), i as f32 / 100.), t + ms(i));
        }
        for i in 25..60 {
            wire.pump(&mut edges, t + ms(i));
        }
        assert_eq!(wire.presses(), [0., 1., 0.]);
        assert_eq!((edges.kept, edges.lost), (1, 0));
        // The press already carries the newest stick position.
        assert_eq!(wire.log[1].0.left_thumb_x_axis, 0.24);
        assert_eq!(wire.log.last().unwrap().0, pad(0., 0.24));
        assert!(edges.states.is_empty());
    }

    #[test]
    fn analog_motion_never_queues() {
        let t = Instant::now();
        let mut edges = Edges::default();
        for i in 0..1000u16 {
            let mut f = pad(0., f32::from(i) / 1000.);
            f.right_trigger = 0.1 + f32::from(i) / 2000.;
            edges.push(f, t);
        }
        assert_eq!(edges.states.len(), 1);
        let mut wire = Wire { log: vec![] };
        wire.pump(&mut edges, t);
        assert_eq!(wire.log[0].0.left_thumb_x_axis, 0.999);
        assert_eq!(edges.kept, 0);
    }

    #[test]
    fn quick_trigger_pull_counts_as_a_press() {
        let t = Instant::now();
        let mut edges = Edges::default();
        for trigger in [0., 0.4, 0.9, 0.] {
            edges.push(GamepadFrame { right_trigger: trigger, ..Default::default() }, t);
        }
        let mut wire = Wire { log: vec![] };
        for i in 0..20 {
            wire.pump(&mut edges, t + ms(i));
        }
        let sent: Vec<f32> = wire.log.iter().map(|(f, _)| f.right_trigger).collect();
        assert_eq!(sent, [0., 0.9, 0.]);
    }

    #[test]
    fn bounded_and_the_final_state_always_wins() {
        let t = Instant::now();
        for toggles in 1..60 {
            let (mut edges, mut wire) = (Edges::default(), Wire { log: vec![(pad(0., 0.), t)] });
            for i in 0..toggles {
                edges.push(pad(f32::from(u8::from(i % 2 == 0)), 0.), t + ms(10));
                assert!(edges.states.len() <= LIMIT);
            }
            for i in 10..60 {
                wire.pump(&mut edges, t + ms(i));
            }
            assert_eq!(wire.log.last().unwrap().0.a, f32::from(u8::from(toggles % 2 == 1)));
            let late = wire.log.last().unwrap().1 - t;
            assert!(late <= ms(10 + 4 * LIMIT as u64), "{toggles}: {late:?}");
        }
    }

    #[test]
    fn old_presses_are_given_up_but_not_the_release() {
        let t = Instant::now();
        let (mut edges, mut wire) = (Edges::default(), Wire { log: vec![(pad(1., 0.), t)] });
        edges.push(pad(0., 0.), t);
        edges.push(pad(1., 0.), t + ms(1));
        edges.push(pad(0., 0.), t + ms(2));
        wire.pump(&mut edges, t + ms(400));
        assert_eq!(wire.presses(), [1., 0.]);
        assert_eq!((edges.lost, edges.states.len()), (2, 0));
    }

    #[test]
    fn a_refused_packet_is_offered_again() {
        let t = Instant::now();
        let mut edges = Edges::default();
        edges.push(pad(1., 0.), t);
        edges.push(pad(0., 0.), t);
        for _ in 0..5 {
            edges.send_next(t, None, |f| {
                assert_eq!(f.a, 1.);
                Sent::NotYet
            });
        }
        edges.send_next(t, None, |_| Sent::Yes);
        edges.send_next(t, Some(&pad(1., 0.)), |f| {
            assert_eq!(f.a, 0.);
            Sent::Yes
        });
        assert!(edges.states.is_empty());
    }

    #[test]
    fn a_pulse_takes_only_the_newest_state() {
        let t = Instant::now();
        let (mut slot, mut edges) = (Edges::default(), Edges::default());
        edges.push(pad(1., 0.), t);
        slot.push(pad(0., 0.), t);
        slot.push(pad(1., 0.5), t);
        edges.append(&mut slot);
        assert_eq!(edges.take_newest(), Some(pad(1., 0.5)));
        assert_eq!(edges.take_newest(), None, "nothing is left to send after the pulse");
        assert_eq!(edges.lost, 2);
    }
}
