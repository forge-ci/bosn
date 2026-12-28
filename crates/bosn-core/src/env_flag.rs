//! Canonical boolean environment-variable parsing split by variable ownership (ENV-05).
//!
//! | Function | Rule | Unknown value | Use for |
//! |---|---|---|---|
//! | [`flag`] / [`flag_value`] | allowlist | **off** | `BOSN_*` / owned switches |
//! | [`foreign_flag`] / [`foreign_flag_value`] | denylist | **on** | `CI`, `GITHUB_ACTIONS`, `NO_COLOR` |
//! | [`is_off_value`] | explicit off | **not off** | default-on opt-out switches (`BOSN_DOCKER_SELF_HEAL`) |
//!
//! Owned switches default unknown values to off so typos never silently flip
//! security or isolation gates. Foreign variables default unknown non-empty
//! values to on because external tools define their own value spaces.

use crate::env_key::EnvKey;

/// Spellings that turn an owned boolean switch on. Nothing else does.
const OWNED_ON: &[&str] = &["1", "true", "yes", "on"];

/// Spellings that explicitly turn a boolean switch off.
///
/// The empty string is deliberately not here: `VAR=` means absent, not
/// explicitly off.
const EXPLICIT_OFF: &[&str] = &["0", "false", "no", "off"];

/// True iff `value` is an owned-switch "on" spelling.
///
/// Trimmed and ASCII case-insensitive; unrecognized values are off.
#[must_use]
pub fn flag_value(value: &str) -> bool {
    let normalized = value.trim().to_ascii_lowercase();
    OWNED_ON.contains(&normalized.as_str())
}

/// True iff `value` is an explicit "off" spelling.
///
/// Trimmed and ASCII case-insensitive; empty is absent, not explicitly off.
#[must_use]
pub fn is_off_value(value: &str) -> bool {
    let normalized = value.trim().to_ascii_lowercase();
    EXPLICIT_OFF.contains(&normalized.as_str())
}

/// True iff `value` enables a foreign boolean environment variable.
///
/// Non-empty and not an explicit off spelling.
#[must_use]
pub fn foreign_flag_value(value: &str) -> bool {
    !value.trim().is_empty() && !is_off_value(value)
}

/// Parse an explicit boolean value (owned on or explicit off), rejecting
/// unrecognized strings.
pub fn parse_strict_bool(value: &str) -> Option<bool> {
    if flag_value(value) {
        Some(true)
    } else if is_off_value(value) {
        Some(false)
    } else {
        None
    }
}

/// Read an owned boolean switch from the process environment. Absent or
/// unrecognized is off.
#[must_use]
pub fn flag(key: EnvKey) -> bool {
    key.read().is_some_and(|value| flag_value(&value))
}

/// Read a foreign boolean switch from the process environment. Absent is off;
/// present with anything other than an explicit off spelling is on.
#[must_use]
pub fn foreign_flag(key: EnvKey) -> bool {
    key.read().is_some_and(|value| foreign_flag_value(&value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_spellings_agree_and_unknown_values_split_by_ownership() {
        for value in ["1", "true", "TRUE", "Yes", "on", " 1 ", "ON"] {
            assert!(flag_value(value), "owned: {value:?} should be on");
            assert!(foreign_flag_value(value), "foreign: {value:?} should be on");
            assert_eq!(parse_strict_bool(value), Some(true));
        }
        for value in ["0", "false", "FALSE", "no", "off", "OFF"] {
            assert!(!flag_value(value), "owned: {value:?} should be off");
            assert!(
                !foreign_flag_value(value),
                "foreign: {value:?} should be off"
            );
            assert!(is_off_value(value), "{value:?} should be explicit off");
            assert_eq!(parse_strict_bool(value), Some(false));
        }
        for value in ["", "   "] {
            assert!(!flag_value(value));
            assert!(!foreign_flag_value(value));
            assert!(!is_off_value(value));
            assert_eq!(parse_strict_bool(value), None);
        }
        for value in ["maybe", "enabled", "2"] {
            assert!(!flag_value(value), "owned: {value:?} must default off");
            assert!(
                foreign_flag_value(value),
                "foreign: {value:?} must default on"
            );
            assert_eq!(parse_strict_bool(value), None);
        }
    }
}
