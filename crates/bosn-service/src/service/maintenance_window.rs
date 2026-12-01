//! Give persisted owners time to reconnect before unattended Docker reclamation.

use std::time::{Duration, Instant, SystemTime};

pub(super) const TICK: Duration = Duration::from_secs(20);
const GRACE: Duration = Duration::from_secs(crate::FOLLOW_LEASE_MAX.as_secs() * 2);
const SUSPEND_SKEW: Duration = Duration::from_secs(1);

pub(super) struct MaintenanceWindow {
    last: (Instant, SystemTime),
    grace_until: Instant,
    next_pass: Instant,
}

impl MaintenanceWindow {
    pub(super) fn new(now: Instant, wall: SystemTime) -> Self {
        let grace_until = now + GRACE;
        Self {
            last: (now, wall),
            grace_until,
            next_pass: grace_until,
        }
    }

    pub(super) fn ready(&mut self, now: Instant, wall: SystemTime) -> bool {
        let (last, last_wall) = std::mem::replace(&mut self.last, (now, wall));
        let elapsed = now.saturating_duration_since(last);
        if !wall.duration_since(last_wall).is_ok_and(|wall_elapsed| {
            wall_elapsed <= TICK * 2 && wall_elapsed <= elapsed + SUSPEND_SKEW
        }) {
            self.grace_until = now + GRACE;
        }
        now >= self.next_pass && now >= self.grace_until
    }

    pub(super) fn finished(&mut self, now: Instant, wall: SystemTime) {
        self.last = (now, wall);
        self.next_pass = now + crate::unmanaged::MAINTENANCE_INTERVAL;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_and_resume_both_require_a_full_grace_window() {
        let initial = Instant::now();
        let initial_wall = SystemTime::now();
        let mut window = MaintenanceWindow::new(initial, initial_wall);
        let mut now = initial;
        let mut wall = initial_wall;
        for _ in 0..GRACE.as_secs() / TICK.as_secs() {
            assert!(!window.ready(now, wall), "startup grace");
            now += TICK;
            wall += TICK;
        }
        assert!(window.ready(now, wall));

        wall += Duration::from_secs(10);
        for _ in 0..GRACE.as_secs() / TICK.as_secs() {
            assert!(!window.ready(now, wall), "resume grace");
            now += TICK;
            wall += TICK;
        }
        assert!(window.ready(now, wall));
    }
}
