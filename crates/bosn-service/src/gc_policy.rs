//! The idle-retention policy: one place that decides how long a retired
//! managed container may live before it becomes collectable.
//!
//! Every GC surface resolves its gate here rather than choosing a number, so a
//! preview, an apply, a manual stop, and the unattended reap pass cannot drift
//! apart. Drift would be silent and dangerous in one direction in particular:
//! a preview that applies a *shorter* grace than the apply it mints a token for
//! would show an operator a candidate that then refuses to be removed, and one
//! that applies a *longer* grace would remove something the operator never saw.

use bosn_registry::{DEFAULT_IDLE_TTL_SECONDS, IdleGate};

/// The environment override. `0` disables the age gate entirely, which restores
/// the previous "any retired candidate is collectable" behaviour for an
/// operator who wants it — useful when recovering from a machine that has
/// already accumulated too much to age out on its own.
pub const IDLE_TTL_ENV: &str = "BOSN_GC_IDLE_TTL_SECONDS";

/// The resolved idle gate: `None` means "no age gate".
///
/// Resolution is deliberately total and side-effect free. A malformed value
/// falls back to the default rather than to "no gate", because the failure mode
/// of a typo must not be unbounded retention -- the exact bug this policy
/// exists to fix.
#[must_use]
pub fn resolve_gate() -> IdleGate {
    let seconds = match std::env::var(IDLE_TTL_ENV) {
        Ok(raw) => parse_idle_ttl(raw.trim()).unwrap_or(Some(DEFAULT_IDLE_TTL_SECONDS)),
        Err(_) => Some(DEFAULT_IDLE_TTL_SECONDS),
    };
    seconds.map_or_else(IdleGate::disabled, IdleGate::after)
}

/// Parse one TTL. `Ok(None)` is the explicit disable; a negative or
/// unparseable value is rejected so the caller can fall back to the default.
#[must_use]
pub fn parse_idle_ttl(raw: &str) -> Option<Option<f64>> {
    let seconds: f64 = raw.parse().ok()?;
    if seconds.is_finite() && seconds >= 0.0 {
        Some(if seconds == 0.0 { None } else { Some(seconds) })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_disables_the_gate_and_a_positive_value_enables_it() {
        assert_eq!(parse_idle_ttl("0"), Some(None));
        assert_eq!(parse_idle_ttl("3600"), Some(Some(3600.0)));
        assert!(IdleGate::after(3600.0).is_enabled());
        assert!(!IdleGate::disabled().is_enabled());
    }

    #[test]
    fn a_malformed_or_negative_value_is_rejected_rather_than_disabling() {
        // Rejection is what makes the caller's fallback safe: an unparseable
        // value must not read as "no age gate".
        assert_eq!(parse_idle_ttl("soon"), None);
        assert_eq!(parse_idle_ttl("-1"), None);
        assert_eq!(parse_idle_ttl("NaN"), None);
    }
}
