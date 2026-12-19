//! Bounded re-publication of local ICE candidates after a failed POST (xHome only).
//!
//! Pure bookkeeping, std only: no I/O, no sleeping, no clock of its own. The
//! backend drives it from its non-blocking maintenance tick and passes `now`,
//! so nothing here can stall the stream loop, and dropping the backend ends
//! every pending retry with it.
//!
//! A batch is published again only when the caller proves that the failed
//! POST never left the device ([`PostFailure::NotSent`]). Any other failure is
//! ambiguous (the service may already hold the candidates) and the batch is
//! released exactly as before this module existed, so a candidate is never
//! delivered twice.
//!
//! Host test:
//!   rustc --edition=2024 --test src/api_xbox/streaming/ice_repost.rs -o /tmp/ice-repost && /tmp/ice-repost

use std::time::{Duration, Instant};

/// Wait before each re-publication of the same streak; its length is the
/// retry budget (one original POST plus this many repeats).
const BACKOFF: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
];
/// A streak of failures stops being retried this long after its first
/// failure, whatever budget is left. ICE checks have moved on by then.
const STREAK_WINDOW: Duration = Duration::from_secs(15);
/// Most candidates kept across a retry. A Vita gathers a handful; anything
/// beyond this is not a transient hiccup worth holding memory for.
const MAX_HELD: usize = 32;

/// What the caller knows about a failed POST.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostFailure {
    /// The connection was never established: no byte of the request left.
    NotSent,
    /// Anything else (timeout, HTTP status, body or decode error, service
    /// error envelope, cancelled task): the service may have the candidates.
    Ambiguous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DropReason {
    /// Retries are off for this session (not xHome).
    Disabled,
    Ambiguous,
    BudgetSpent,
    WindowElapsed,
    TooMany,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The batch is back at the front of the queue; `attempt` counts repeats.
    Requeued { attempt: u8, delay: Duration },
    /// The batch was released; `count` candidates will not be published.
    Dropped { count: usize, reason: DropReason },
}

pub(crate) struct IceRepost<T> {
    enabled: bool,
    queue: Vec<T>,
    /// The batch being posted. It stays here until the POST has an outcome,
    /// so a failed publication can be put back without the job returning it.
    in_flight: Vec<T>,
    busy: bool,
    failures: u8,
    streak_started: Option<Instant>,
    not_before: Option<Instant>,
}

impl<T> IceRepost<T> {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            queue: Vec::new(),
            in_flight: Vec::new(),
            busy: false,
            failures: 0,
            streak_started: None,
            not_before: None,
        }
    }

    pub(crate) fn push(&mut self, candidates: impl IntoIterator<Item = T>) {
        self.queue.extend(candidates);
    }

    /// Lends everything queued as one batch to post, or `None` while a POST is
    /// outstanding, nothing is queued, or a backoff is still running. Every
    /// batch handed out must be settled with `on_success` or `on_failure`.
    pub(crate) fn take_batch(&mut self, now: Instant) -> Option<&[T]> {
        if self.busy || self.queue.is_empty() {
            return None;
        }
        if self.not_before.is_some_and(|at| now < at) {
            return None;
        }
        self.not_before = None;
        self.in_flight = std::mem::take(&mut self.queue);
        self.busy = true;
        Some(&self.in_flight)
    }

    pub(crate) fn on_success(&mut self) {
        self.release();
        self.end_streak();
    }

    pub(crate) fn on_failure(&mut self, failure: PostFailure, now: Instant) -> Verdict {
        let count = self.in_flight.len();
        let reason = if !self.enabled {
            Some(DropReason::Disabled)
        } else if failure == PostFailure::Ambiguous {
            Some(DropReason::Ambiguous)
        } else if usize::from(self.failures) >= BACKOFF.len() {
            Some(DropReason::BudgetSpent)
        } else if count + self.queue.len() > MAX_HELD {
            Some(DropReason::TooMany)
        } else {
            None
        };
        let delay = BACKOFF
            .get(usize::from(self.failures))
            .copied()
            .unwrap_or_default();
        let started = *self.streak_started.get_or_insert(now);
        let reason = reason.or_else(|| {
            (now.saturating_duration_since(started) + delay > STREAK_WINDOW)
                .then_some(DropReason::WindowElapsed)
        });

        if let Some(reason) = reason {
            self.release();
            self.end_streak();
            return Verdict::Dropped { count, reason };
        }

        // Failed batch first, then whatever arrived meanwhile: order is kept.
        let mut requeued = std::mem::take(&mut self.in_flight);
        requeued.append(&mut self.queue);
        self.queue = requeued;
        self.busy = false;
        self.failures += 1;
        self.not_before = Some(now + delay);
        Verdict::Requeued {
            attempt: self.failures,
            delay,
        }
    }

    fn release(&mut self) {
        self.in_flight.clear();
        self.busy = false;
    }

    fn end_streak(&mut self) {
        self.failures = 0;
        self.streak_started = None;
        self.not_before = None;
    }
}

/// True only for a home-console session path (`v5/sessions/home/<id>`). An
/// unrecognised shape reads as "not xHome", which leaves retries off.
pub(crate) fn is_xhome_session_path(path: &str) -> bool {
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    while let Some(segment) = segments.next() {
        if segment == "sessions" {
            return segments.next() == Some("home") && segments.next().is_some();
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn take<T: Clone>(ice: &mut IceRepost<T>, now: Instant) -> Option<Vec<T>> {
        ice.take_batch(now).map(<[T]>::to_vec)
    }

    #[test]
    fn publishes_once_on_success() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a", "b"]);
        assert_eq!(take(&mut ice, t0), Some(vec!["a", "b"]));
        assert_eq!(take(&mut ice, t0), None, "one POST at a time");
        ice.on_success();
        assert_eq!(take(&mut ice, t0 + ms(60_000)), None, "nothing is replayed");
    }

    #[test]
    fn not_sent_failure_is_republished_after_backoff_in_order() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a", "b"]);
        take(&mut ice, t0).unwrap();
        ice.push(["c"]);
        assert_eq!(
            ice.on_failure(PostFailure::NotSent, t0),
            Verdict::Requeued {
                attempt: 1,
                delay: ms(500)
            }
        );
        assert_eq!(take(&mut ice, t0 + ms(499)), None, "backoff still running");
        assert_eq!(take(&mut ice, t0 + ms(500)), Some(vec!["a", "b", "c"]));
        ice.on_success();
        assert_eq!(take(&mut ice, t0 + ms(60_000)), None);
    }

    #[test]
    fn ambiguous_failure_is_never_republished() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a", "b"]);
        take(&mut ice, t0).unwrap();
        assert_eq!(
            ice.on_failure(PostFailure::Ambiguous, t0),
            Verdict::Dropped {
                count: 2,
                reason: DropReason::Ambiguous
            }
        );
        assert_eq!(take(&mut ice, t0 + ms(60_000)), None);
        // Later candidates still go out, immediately and without the old ones.
        ice.push(["c"]);
        assert_eq!(take(&mut ice, t0 + ms(1)), Some(vec!["c"]));
    }

    #[test]
    fn ambiguous_failure_after_a_retry_drops_the_merged_batch() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a"]);
        take(&mut ice, t0).unwrap();
        ice.on_failure(PostFailure::NotSent, t0);
        ice.push(["b"]);
        assert_eq!(take(&mut ice, t0 + ms(500)), Some(vec!["a", "b"]));
        assert_eq!(
            ice.on_failure(PostFailure::Ambiguous, t0 + ms(600)),
            Verdict::Dropped {
                count: 2,
                reason: DropReason::Ambiguous
            }
        );
        assert_eq!(take(&mut ice, t0 + ms(60_000)), None);
    }

    #[test]
    fn budget_is_one_post_plus_three_repeats() {
        let mut now = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a"]);
        let mut posts = 0;
        let mut waited = Duration::ZERO;
        loop {
            let Some(batch) = take(&mut ice, now) else {
                break;
            };
            assert_eq!(batch, vec!["a"]);
            posts += 1;
            match ice.on_failure(PostFailure::NotSent, now) {
                Verdict::Requeued { attempt, delay } => {
                    assert_eq!(usize::from(attempt), posts);
                    waited += delay;
                    now += delay;
                }
                Verdict::Dropped { count, reason } => {
                    assert_eq!((count, reason), (1, DropReason::BudgetSpent));
                }
            }
        }
        assert_eq!(posts, 4);
        assert_eq!(waited, ms(3_500));
        assert_eq!(take(&mut ice, now + ms(60_000)), None);
    }

    #[test]
    fn success_restores_the_budget() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a"]);
        take(&mut ice, t0).unwrap();
        ice.on_failure(PostFailure::NotSent, t0);
        take(&mut ice, t0 + ms(500)).unwrap();
        ice.on_success();
        ice.push(["b"]);
        assert_eq!(
            take(&mut ice, t0 + ms(501)),
            Some(vec!["b"]),
            "no stale backoff"
        );
        assert_eq!(
            ice.on_failure(PostFailure::NotSent, t0 + ms(501)),
            Verdict::Requeued {
                attempt: 1,
                delay: ms(500)
            }
        );
    }

    #[test]
    fn slow_failures_stop_at_the_window() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(["a"]);
        take(&mut ice, t0).unwrap();
        assert!(matches!(
            ice.on_failure(PostFailure::NotSent, t0 + ms(9_000)),
            Verdict::Requeued { attempt: 1, .. }
        ));
        take(&mut ice, t0 + ms(9_500)).unwrap();
        // 9.0 s into the streak plus a 1 s backoff still fits in 15 s.
        assert!(matches!(
            ice.on_failure(PostFailure::NotSent, t0 + ms(18_000)),
            Verdict::Requeued { attempt: 2, .. }
        ));
        take(&mut ice, t0 + ms(19_000)).unwrap();
        assert_eq!(
            ice.on_failure(PostFailure::NotSent, t0 + ms(28_000)),
            Verdict::Dropped {
                count: 1,
                reason: DropReason::WindowElapsed
            }
        );
        assert_eq!(take(&mut ice, t0 + ms(120_000)), None);
    }

    #[test]
    fn oversized_backlog_is_released_instead_of_held() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(true);
        ice.push(0..MAX_HELD);
        take(&mut ice, t0).unwrap();
        ice.push([MAX_HELD]);
        assert_eq!(
            ice.on_failure(PostFailure::NotSent, t0),
            Verdict::Dropped {
                count: MAX_HELD,
                reason: DropReason::TooMany
            }
        );
        // Only the batch that failed is released; the newcomer was never posted.
        assert_eq!(take(&mut ice, t0), Some(vec![MAX_HELD]));
    }

    #[test]
    fn disabled_matches_the_previous_behaviour() {
        let t0 = Instant::now();
        let mut ice = IceRepost::new(false);
        ice.push(["a", "b"]);
        assert_eq!(take(&mut ice, t0), Some(vec!["a", "b"]));
        assert_eq!(
            ice.on_failure(PostFailure::NotSent, t0),
            Verdict::Dropped {
                count: 2,
                reason: DropReason::Disabled
            }
        );
        assert!(
            ice.in_flight.is_empty(),
            "nothing is held once the POST settled"
        );
        ice.push(["c"]);
        assert_eq!(take(&mut ice, t0), Some(vec!["c"]), "no backoff either");
    }

    #[test]
    fn only_home_session_paths_enable_retries() {
        assert!(is_xhome_session_path("v5/sessions/home/ABC-123"));
        assert!(is_xhome_session_path("/v5/sessions/home/ABC-123"));
        assert!(!is_xhome_session_path("v5/sessions/cloud/ABC-123"));
        assert!(!is_xhome_session_path("/v5/sessions/cloud/home"));
        assert!(!is_xhome_session_path("v5/sessions/home"));
        assert!(!is_xhome_session_path("v5/sessions/homework/ABC"));
        assert!(!is_xhome_session_path("home/ABC"));
        assert!(!is_xhome_session_path(""));
    }
}
