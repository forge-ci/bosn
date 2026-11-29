//! Drop another tool's session ownership from the daemon's environment.
//!
//! A daemon started from an agent session (clud, Codex) inherits markers such as
//! `RUNNING_PROCESS_ORIGINATOR=CLUD:<pid>`. Once that session exits, clud's orphan
//! sweep SIGKILLs every process still carrying the dead originator, which killed the
//! daemon's long-lived `docker exec` clients mid-run (forge-ci/bosn#912). The daemon
//! outlives any session, so it must own none of these markers, and neither may the
//! children that inherit its environment.

/// Whether `name` marks ownership by an agent session.
#[must_use]
pub fn is_session_marker(name: &str) -> bool {
    name == "RUNNING_PROCESS_ORIGINATOR" || name.starts_with("CLUD_") || name.starts_with("CODEX_")
}

/// The names in `vars` that [`scrub`] removes.
#[must_use]
pub fn markers<I, K, V>(vars: I) -> Vec<String>
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<std::ffi::OsStr>,
{
    vars.into_iter()
        .filter_map(|(key, _)| key.as_ref().to_str().map(str::to_owned))
        .filter(|name| is_session_marker(name))
        .collect()
}

/// Remove every session marker from this process's environment.
///
/// # Safety
/// Mutates the process environment: call it before any other thread exists
/// (before the async runtime is built).
pub unsafe fn scrub() {
    for name in markers(std::env::vars_os()) {
        // SAFETY: the caller guarantees this process is still single-threaded.
        unsafe { std::env::remove_var(name) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn originator_and_agent_session_vars_are_markers() {
        let found = markers([
            ("RUNNING_PROCESS_ORIGINATOR", "CLUD:7478"),
            ("CLUD_SESSION_ID", "x"),
            ("CODEX_THREAD_ID", "y"),
            ("PATH", "/bin"),
            ("HOME", "/home/u"),
            ("XCLUD_KEEP", "z"),
        ]);
        assert_eq!(
            found,
            [
                "RUNNING_PROCESS_ORIGINATOR",
                "CLUD_SESSION_ID",
                "CODEX_THREAD_ID"
            ]
        );
    }
}
