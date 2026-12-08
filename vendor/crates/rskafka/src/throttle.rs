//! Helpers to implement throttling within the Kafka protocol.

use std::time::Duration;

use tracing::warn;

use crate::{backoff::ErrorOrThrottle, protocol::primitives::Int32};

pub fn maybe_throttle<E>(throttle_time_ms: Option<Int32>) -> Result<(), ErrorOrThrottle<E>>
where
    E: Send,
{
    let throttle_time_ms = throttle_time_ms.map(|t| t.0).unwrap_or_default();
    let throttle_time_ms: u64 = match throttle_time_ms.try_into() {
        Ok(t) => t,
        Err(_) => {
            warn!(throttle_time_ms, "Invalid throttle time",);
            return Ok(());
        }
    };

    if throttle_time_ms == 0 {
        return Ok(());
    }

    let duration = Duration::from_millis(throttle_time_ms);
    Err(ErrorOrThrottle::Throttle(duration))
}

/// The throttle a broker asked for, if any (a zero, a missing or a negative time is none).
///
/// TentaFlow patch P11: for a request that must not be sent twice (produce), the caller reads the throttle after it
/// has dealt with the answer, instead of failing the attempt with [`maybe_throttle`].
pub fn throttle_of(throttle_time_ms: Option<Int32>) -> Option<Duration> {
    let ms = u64::try_from(throttle_time_ms?.0).ok()?;
    (ms > 0).then(|| Duration::from_millis(ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_throttle_is_a_positive_time_and_nothing_else() {
        assert_eq!(throttle_of(None), None);
        assert_eq!(throttle_of(Some(Int32(0))), None);
        assert_eq!(throttle_of(Some(Int32(-5))), None);
        assert_eq!(
            throttle_of(Some(Int32(50))),
            Some(Duration::from_millis(50))
        );
    }
}
