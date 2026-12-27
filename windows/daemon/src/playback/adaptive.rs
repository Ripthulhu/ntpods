//! Packet spacing for an opt-in, settled AAC-ELD Game Mode hold.
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_secs(60);
const MIN_CHANGE_INTERVAL: Duration = Duration::from_secs(2);
const HEADROOM: Duration = Duration::from_millis(5);

struct Window {
    minimum: u16,
    current: u16,
    previous: Instant,
    quiet_since: Instant,
}

#[derive(Default)]
pub(super) struct Adaptive {
    window: Option<Window>,
    last_change: Option<Instant>,
}

impl Adaptive {
    // Drop timing across pauses, controller writes and clock corrections. The
    // rate limit survives the quiet period caused by our own target request.
    pub(super) fn reset(&mut self) {
        self.window = None;
    }

    /// Call once per complete accepted packet while adaptation is eligible.
    /// The caller owns the confirmed target until the receiver replies.
    pub(super) fn accepted(
        &mut self,
        at: Instant,
        minimum: u16,
        current: u16,
        aus: usize,
    ) -> Option<u16> {
        if aus != 1
            || !matches!(minimum, 15 | 30 | 60)
            || !matches!(current, 15 | 30 | 60)
            || current < minimum
        {
            self.reset();
            return None;
        }
        let window = self.window.get_or_insert(Window {
            minimum,
            current,
            previous: at,
            quiet_since: at,
        });
        if at <= window.previous {
            return None;
        }
        let gap = at - window.previous;
        window.previous = at;
        if window.minimum != minimum || window.current != current || gap > Duration::from_secs(1) {
            window.minimum = minimum;
            window.current = current;
            window.quiet_since = at;
            return None;
        }

        // A gap that would exhaust the next lower target restarts its quiet minute.
        let lower = minimum.max(if current == 60 { 30 } else { 15 });
        if gap >= Duration::from_millis(lower.into()) {
            window.quiet_since = at;
        }
        let target = if current < 60 && gap >= Duration::from_millis(current.into()) {
            // Round up to a supported target with at least 5 ms to spare when possible.
            if gap + HEADROOM <= Duration::from_millis(30) {
                30
            } else {
                60
            }
        } else if current > minimum && at - window.quiet_since >= QUIET {
            lower
        } else {
            return None;
        };
        if self
            .last_change
            .is_some_and(|last| at.saturating_duration_since(last) < MIN_CHANGE_INTERVAL)
        {
            return None;
        }
        self.last_change = Some(at);
        self.reset();
        Some(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raises_only_at_the_active_target_with_room_for_the_observed_gap() {
        let start = Instant::now();
        for (minimum, current, gap_us, expected) in [
            (15, 15, 14_999, None),
            (15, 15, 15_000, Some(30)),
            (15, 15, 25_000, Some(30)),
            (15, 15, 25_001, Some(60)),
            (15, 30, 29_999, None),
            (30, 30, 30_000, Some(60)),
            (15, 60, 80_000, None),
            (60, 60, 80_000, None),
        ] {
            let mut policy = Adaptive::default();
            assert_eq!(policy.accepted(start, minimum, current, 1), None);
            let next = start + Duration::from_micros(gap_us);
            assert_eq!(policy.accepted(next, minimum, current, 1), expected);
        }
    }

    #[test]
    fn steps_down_once_per_quiet_minute_and_respects_the_saved_minimum() {
        for minimum in [15, 30, 60] {
            let mut policy = Adaptive::default();
            let mut now = Instant::now();
            for current in [60, 30, 15].into_iter().filter(|&ms| ms >= minimum) {
                assert_eq!(policy.accepted(now, minimum, current, 1), None);
                for _ in 1..6000 {
                    now += Duration::from_millis(10);
                    assert_eq!(policy.accepted(now, minimum, current, 1), None);
                }
                now += Duration::from_millis(10);
                let expected = (current > minimum).then_some(current / 2);
                assert_eq!(policy.accepted(now, minimum, current, 1), expected);
                now += Duration::from_millis(500);
            }
        }
    }

    #[test]
    fn gaps_at_the_lower_step_delay_a_reduction_without_raising_the_target() {
        for current in [30, 60] {
            let mut policy = Adaptive::default();
            let mut now = Instant::now();
            assert_eq!(policy.accepted(now, 15, current, 1), None);
            for _ in 0..2 {
                for _ in 0..5999 {
                    now += Duration::from_millis(10);
                    assert_eq!(policy.accepted(now, 15, current, 1), None);
                }
                now += Duration::from_millis(u64::from(current / 2));
                assert_eq!(policy.accepted(now, 15, current, 1), None);
            }
        }
    }

    #[test]
    fn stale_packets_and_stream_boundaries_do_not_create_gaps() {
        let mut policy = Adaptive::default();
        let start = Instant::now();
        for ms in [0, 10, 10, 1, 20, 1_021, 1_031] {
            assert_eq!(
                policy.accepted(start + Duration::from_millis(ms), 15, 15, 1),
                None
            );
        }
        policy.reset();
        let resumed = start + Duration::from_millis(1_531);
        assert_eq!(policy.accepted(resumed, 15, 15, 1), None);
        assert_eq!(
            policy.accepted(resumed + Duration::from_millis(500), 15, 30, 1),
            None
        );
        assert_eq!(
            policy.accepted(resumed + Duration::from_millis(900), 30, 30, 1),
            None
        );
    }

    #[test]
    fn invalid_targets_and_grouped_units_break_the_observation_window() {
        for (minimum, current, aus) in [
            (15, 15, 0),
            (15, 15, 2),
            (20, 30, 1),
            (15, 20, 1),
            (30, 15, 1),
        ] {
            let mut policy = Adaptive::default();
            let start = Instant::now();
            assert_eq!(policy.accepted(start, 15, 15, 1), None);
            for ms in [40, 80] {
                assert_eq!(
                    policy.accepted(start + Duration::from_millis(ms), minimum, current, aus),
                    None
                );
            }
            assert_eq!(
                policy.accepted(start + Duration::from_millis(120), 15, 15, 1),
                None
            );
        }
    }

    #[test]
    fn own_quiet_interval_and_repeated_gaps_cannot_flood_controls() {
        let mut policy = Adaptive::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert_eq!(policy.accepted(at(0), 15, 15, 1), None);
        assert_eq!(policy.accepted(at(15), 15, 15, 1), Some(30));
        policy.reset();
        for ms in [515, 545, 1_000, 1_985] {
            assert_eq!(policy.accepted(at(ms), 15, 30, 1), None);
        }
        assert_eq!(policy.accepted(at(2_015), 15, 30, 1), Some(60));
    }
}
