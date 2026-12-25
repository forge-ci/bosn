//! One operation at a time per project in this daemon, the only writer of its objects.

use super::*;

static ACTIVE: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());

pub(super) struct ProjectLock(String);

impl ProjectLock {
    pub(super) fn acquire(key: &str) -> Result<Self, String> {
        if active().insert(key.to_owned()) {
            Ok(Self(key.to_owned()))
        } else {
            Err(format!(
                "compose project {key} is busy with another command; wait for it, or use another --project"
            ))
        }
    }
}

impl Drop for ProjectLock {
    fn drop(&mut self) {
        active().remove(&self.0);
    }
}

fn active() -> std::sync::MutexGuard<'static, BTreeSet<String>> {
    ACTIVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
