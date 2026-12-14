//! Time lengths the test driver accepts, converted once in one way.

#[cfg(any(feature = "js", feature = "agent", not(target_arch = "wasm32")))]
use std::time::Duration;
#[cfg(any(feature = "js", feature = "agent"))]
use std::time::SystemTime;

/// The longest a test step may last: ten years. A longer one is no wait a
/// test means, and the platforms differ in how far off a clock can be set.
#[cfg(any(feature = "js", feature = "agent", not(target_arch = "wasm32")))]
pub(crate) const LONGEST_WAIT: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// `ms` milliseconds as a duration, when it is finite, nonnegative,
/// representable and no longer than [`LONGEST_WAIT`].
#[cfg(any(feature = "js", feature = "agent"))]
pub(crate) fn milliseconds(ms: f64) -> Option<Duration> {
    if !ms.is_finite() {
        return None;
    }
    Duration::try_from_secs_f64(ms / 1000.0)
        .ok()
        .filter(|time| *time <= LONGEST_WAIT)
}

/// `ms` milliseconds as a positive duration of [`milliseconds`].
#[cfg(feature = "js")]
pub(crate) fn positive_milliseconds(ms: f64) -> Option<Duration> {
    (ms > 0.0).then(|| milliseconds(ms)).flatten()
}

/// `ms` milliseconds as a duration of [`milliseconds`], a finite negative
/// one standing for no time; `NaN` and infinities are no number of
/// milliseconds either.
#[cfg(feature = "js")]
pub(crate) fn milliseconds_or_zero(ms: f64) -> Option<Duration> {
    if !ms.is_finite() {
        return None;
    }
    milliseconds(ms.max(0.0))
}

/// `ms` milliseconds as a duration, when the millisecond count itself is
/// representable and no longer than [`LONGEST_WAIT`].
#[cfg(feature = "agent")]
pub(crate) fn milliseconds_u64(ms: u64) -> Option<Duration> {
    let time = Duration::from_millis(ms);
    (time <= LONGEST_WAIT).then_some(time)
}

/// `ms` milliseconds as a duration, the f32 a view's long-press delay is.
#[cfg(any(not(target_arch = "wasm32"), feature = "agent"))]
pub(crate) fn milliseconds_f32(ms: f32) -> Option<Duration> {
    if !ms.is_finite() {
        return None;
    }
    Duration::try_from_secs_f32(ms / 1000.0)
        .ok()
        .filter(|time| *time <= LONGEST_WAIT)
}

/// A view's long-press delay, or why it is no length of time.
#[cfg(any(not(target_arch = "wasm32"), feature = "agent"))]
pub(crate) fn long_press_delay(ms: f32) -> Result<Duration, String> {
    milliseconds_f32(ms).ok_or_else(|| format!("a long-press delay is milliseconds, not {ms}"))
}

/// The wall time `ms` milliseconds from the Unix epoch (before it when
/// negative), when it is finite and representable.
#[cfg(any(feature = "js", feature = "agent"))]
pub(crate) fn system_time(ms: f64) -> Option<SystemTime> {
    if !ms.is_finite() {
        return None;
    }
    let since = Duration::try_from_secs_f64(ms.abs() / 1000.0).ok()?;
    if ms >= 0.0 {
        SystemTime::UNIX_EPOCH.checked_add(since)
    } else {
        SystemTime::UNIX_EPOCH.checked_sub(since)
    }
}

/// An error for a duration the platform's monotonic clock cannot represent.
#[cfg(any(not(target_arch = "wasm32"), feature = "agent"))]
pub(crate) fn clock_range() -> String {
    "the duration's end does not fit this platform's clock".into()
}

#[cfg(test)]
mod tests {
    #[cfg(any(feature = "js", feature = "agent", not(target_arch = "wasm32")))]
    use std::time::Duration;

    #[cfg(any(feature = "js", feature = "agent"))]
    #[test]
    fn milliseconds_accept_zero_and_the_longest_wait_only() {
        let longest_ms = super::LONGEST_WAIT.as_secs_f64() * 1000.0;
        assert_eq!(super::milliseconds(-0.0), Some(Duration::ZERO));
        assert_eq!(super::milliseconds(longest_ms), Some(super::LONGEST_WAIT));
        assert_eq!(super::milliseconds(longest_ms + 1.0), None);
        assert_eq!(super::milliseconds(-1.0), None);
    }

    #[cfg(feature = "js")]
    #[test]
    fn finite_negative_waits_are_zero_but_infinities_are_not() {
        assert_eq!(super::milliseconds_or_zero(-0.0), Some(Duration::ZERO));
        assert_eq!(super::milliseconds_or_zero(-1.0), Some(Duration::ZERO));
        assert_eq!(super::milliseconds_or_zero(f64::NEG_INFINITY), None);
        assert_eq!(super::milliseconds_or_zero(f64::INFINITY), None);
        assert_eq!(super::milliseconds_or_zero(f64::NAN), None);
    }

    #[cfg(any(feature = "js", feature = "agent"))]
    #[test]
    fn system_time_reads_before_the_epoch() {
        // 1960-01-01T00:00:00Z: 3,653 days before the epoch.
        let ms = -3653.0 * 24.0 * 60.0 * 60.0 * 1000.0;
        let at =
            std::time::SystemTime::UNIX_EPOCH.checked_sub(Duration::from_secs(3653 * 24 * 60 * 60));
        assert_eq!(super::system_time(ms), at);
    }

    #[cfg(any(not(target_arch = "wasm32"), feature = "agent"))]
    #[test]
    fn long_press_delays_reject_negative_nan_and_infinite_values() {
        assert_eq!(super::long_press_delay(0.0), Ok(Duration::ZERO));
        assert!(super::long_press_delay(-1.0).is_err());
        assert!(super::long_press_delay(f32::NAN).is_err());
        assert!(super::long_press_delay(f32::INFINITY).is_err());
    }
}
