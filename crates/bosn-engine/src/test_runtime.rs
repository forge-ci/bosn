//! Test-mode isolation check (GATE-005, bosn#361).
//!
//! Bosn's test harnesses set [`TESTING_ENV`] (`ci/test_guard.sh` for Rust
//! test binaries, `tests/conftest.py` for pytest), and every process they
//! start inherits it. Unit tests run anywhere, the developer host included.
//! The dangerous paths (starting a daemon, running the CLI, executing the real
//! Docker client) call [`require_isolated`]: in test mode they run only in CI,
//! in a Docker container (which covers a bosn task), or where the isolated test
//! image set [`ISOLATION_MARKER`]. Elsewhere they fail, so a test that reaches
//! one of them on a bare host fails instead of touching the host's daemon,
//! state root or Docker.

use std::path::Path;

/// Set to `1` by the test harnesses; inherited by every child they start.
pub const TESTING_ENV: &str = "BOSN_TESTING";
/// Set by `docker/test.Dockerfile`, the isolated test image.
pub const ISOLATION_MARKER: &str = "BOSN_TEST_ISOLATED";

/// The facts the decision reads, so the rule is testable without the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeFacts {
    pub testing: bool,
    pub ci: bool,
    pub isolation_marker: bool,
    pub container: bool,
}

impl RuntimeFacts {
    /// Read this process's environment and container markers.
    #[must_use]
    pub fn observe() -> Self {
        let set = |name: &str| std::env::var_os(name).is_some_and(|value| !value.is_empty());
        Self {
            testing: set(TESTING_ENV),
            ci: std::env::var(TESTING_CI_ENV).is_ok_and(|value| value.eq_ignore_ascii_case("true")),
            isolation_marker: set(ISOLATION_MARKER),
            container: Path::new("/.dockerenv").exists()
                || Path::new("/run/.containerenv").exists(),
        }
    }

    /// `Some(reason)` when a test-mode process is on a bare host.
    #[must_use]
    pub fn refusal(self, what: &str) -> Option<String> {
        if !self.testing || self.ci || self.isolation_marker || self.container {
            return None;
        }
        Some(format!(
            "{TESTING_ENV} is set, so this is a test, and it tried to {what} outside CI, \
             Docker or a bosn task. Integration tests that start the bosn CLI, the daemon \
             or Docker run isolated: `bosn run --task test` / `bosn run --task rust-test` \
             (or the whole local gate: ci-lint local-gate run). Unit tests run anywhere."
        ))
    }
}

/// GitHub runners and act set `CI=true`.
const TESTING_CI_ENV: &str = "CI";

/// Panic when a test-mode process on a bare host reaches a dangerous path.
/// A no-op outside test mode, so production behaviour is unchanged.
///
/// # Panics
/// When [`TESTING_ENV`] is set and the process is not in CI, a container or
/// the isolated test image.
pub fn require_isolated(what: &str) {
    if let Some(reason) = RuntimeFacts::observe().refusal(what) {
        panic!("{reason}");
    }
}

#[cfg(test)]
mod tests {
    use super::RuntimeFacts;

    const HOST: RuntimeFacts = RuntimeFacts {
        testing: true,
        ci: false,
        isolation_marker: false,
        container: false,
    };

    #[test]
    fn a_test_on_a_bare_host_is_refused() {
        let reason = HOST.refusal("start the daemon").expect("refused");
        assert!(reason.contains("start the daemon"), "{reason}");
        assert!(reason.contains("bosn run --task test"), "{reason}");
    }

    #[test]
    fn ci_docker_and_the_isolated_image_are_allowed() {
        for allowed in [
            RuntimeFacts { ci: true, ..HOST },
            RuntimeFacts { container: true, ..HOST },
            RuntimeFacts { isolation_marker: true, ..HOST },
        ] {
            assert_eq!(allowed.refusal("run docker"), None, "{allowed:?}");
        }
    }

    #[test]
    fn production_is_never_refused() {
        assert_eq!(RuntimeFacts { testing: false, ..HOST }.refusal("run docker"), None);
    }
}
