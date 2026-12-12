//! Pure scheduling policy: adaptive intervals, failure backoff and the circuit breaker.

use std::time::Duration;

/// Next polling interval after a successful poll.
///
/// Halves the interval when the poll produced new items (the feed is active), grows it by 50%
/// when it did not, always within `[min, max]`.
pub fn next_interval(current: Duration, min: Duration, max: Duration, new_items: u32) -> Duration {
    let next = if new_items > 0 {
        current / 2
    } else {
        current.saturating_mul(3) / 2
    };
    next.clamp(min, max.max(min))
}

/// Decision after a failed poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FailureDecision {
    /// When to try again.
    pub retry_in: Duration,
    /// Set when the circuit opens.
    pub circuit_open_for: Option<Duration>,
}

/// Exponential backoff from `min` (doubling per consecutive failure, capped at `max`), the
/// server's `Retry-After` if larger, and the circuit breaker: after `threshold` consecutive
/// failures the source is parked for `cooldown`.
pub fn on_failure(
    consecutive_failures: u32,
    min: Duration,
    max: Duration,
    retry_after: Option<Duration>,
    threshold: u32,
    cooldown: Duration,
) -> FailureDecision {
    let exponent = consecutive_failures.saturating_sub(1).min(16);
    let backoff = min.saturating_mul(1 << exponent).min(max.max(min));
    let backoff = retry_after.map_or(backoff, |r| backoff.max(r));
    if consecutive_failures >= threshold {
        FailureDecision {
            retry_in: cooldown.max(backoff),
            circuit_open_for: Some(cooldown),
        }
    } else {
        FailureDecision {
            retry_in: backoff,
            circuit_open_for: None,
        }
    }
}

/// Delay before retry `attempt` (1-based) within one poll: `base * 2^(attempt-1)` with ±50%
/// jitter, capped at `max`; a server `Retry-After` wins if it is longer (still capped).
pub fn retry_delay(
    attempt: u32,
    base: Duration,
    max: Duration,
    retry_after: Option<Duration>,
    jitter: f64,
) -> Duration {
    let exp = base.saturating_mul(1 << attempt.saturating_sub(1).min(16));
    let jittered = exp.mul_f64((0.5 + jitter.clamp(0.0, 1.0)).max(0.5));
    let delay = retry_after.map_or(jittered, |r| jittered.max(r));
    delay.min(max)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);
    const MAX: Duration = Duration::from_mins(15);

    #[test]
    fn interval_adapts_within_bounds() {
        assert_eq!(
            next_interval(Duration::from_secs(300), MIN, MAX, 3),
            Duration::from_secs(150)
        );
        assert_eq!(
            next_interval(Duration::from_secs(300), MIN, MAX, 0),
            Duration::from_secs(450)
        );
        assert_eq!(next_interval(Duration::from_secs(70), MIN, MAX, 1), MIN);
        assert_eq!(next_interval(Duration::from_secs(800), MIN, MAX, 0), MAX);
        // Converges to max on a quiet feed.
        let mut i = MIN;
        for _ in 0..20 {
            i = next_interval(i, MIN, MAX, 0);
        }
        assert_eq!(i, MAX);
    }

    #[test]
    fn backoff_and_circuit_breaker() {
        let cooldown = Duration::from_mins(30);
        let d = on_failure(1, MIN, MAX, None, 5, cooldown);
        assert_eq!(
            d,
            FailureDecision {
                retry_in: MIN,
                circuit_open_for: None
            }
        );
        assert_eq!(
            on_failure(3, MIN, MAX, None, 5, cooldown).retry_in,
            Duration::from_secs(240)
        );
        assert_eq!(
            on_failure(4, MIN, MAX, None, 5, cooldown).retry_in,
            Duration::from_secs(480)
        );
        assert_eq!(on_failure(10, MIN, MAX, None, 50, cooldown).retry_in, MAX);
        let open = on_failure(5, MIN, MAX, None, 5, cooldown);
        assert_eq!(open.circuit_open_for, Some(cooldown));
        assert_eq!(open.retry_in, cooldown);
        let honour = on_failure(1, MIN, MAX, Some(Duration::from_secs(600)), 5, cooldown);
        assert_eq!(honour.retry_in, Duration::from_secs(600));
    }

    #[test]
    fn retry_delays_grow_and_cap() {
        let base = Duration::from_secs(2);
        let max = Duration::from_secs(60);
        assert_eq!(retry_delay(1, base, max, None, 0.5), Duration::from_secs(2));
        assert_eq!(retry_delay(2, base, max, None, 0.5), Duration::from_secs(4));
        assert_eq!(retry_delay(10, base, max, None, 0.5), max);
        assert_eq!(
            retry_delay(1, base, max, Some(Duration::from_secs(30)), 0.0),
            Duration::from_secs(30)
        );
        assert_eq!(
            retry_delay(1, base, max, Some(Duration::from_secs(3600)), 0.0),
            max
        );
        assert!(retry_delay(1, base, max, None, 0.0) >= Duration::from_secs(1));
    }
}
