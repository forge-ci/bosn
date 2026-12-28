//! Automatic non-privileged self-healing when the host root Docker daemon's
//! default Linux bridge (`docker0`) disappears.
//!
//! Why managed user-space rootless Docker (rather than a custom host bridge
//! network): Docker BuildKit (`docker build`) rejects custom bridge network
//! names (`network mode "<name>" not supported by buildkit`), so a custom
//! bridge on the broken host daemon cannot heal `docker build` `RUN` steps or
//! nested default-bridge workloads. Launching an isolated user-space rootless
//! Docker daemon (`dockerd-rootless` / `dockerd-rootless.sh` + `rootlesskit` +
//! `slirp4netns`) under `<state_dir>/rootless-docker/` gives every build,
//! container, proxy, and CI engine a working `docker0` inside a private user
//! network namespace with zero `sudo` and zero host mutation, while preferring
//! host Docker again as soon as host `docker0` is healthy.

pub mod daemon;
pub mod tools;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use bosn_engine::{
    BridgeHealth, DEFAULT_BRIDGE_NAME, EngineEvent, MissingBridgeError,
    classify_missing_bridge_error, missing_bridge_remediation, probe_host_default_bridge,
    set_active_docker_host_override, sysfs_bridge_exists,
};
use kernal_api::async_engine;
use serde::Serialize;

pub use daemon::{ActiveSelfHealState, read_active_state};
pub use tools::{
    ROOTLESS_SUBDIR, RootlessCommandSpec, RootlessLauncher, RootlessLayout, RootlessPrereqError,
    ToolSearchContext, build_rootless_command, discover_rootless_tools, has_subid_entry,
};

use daemon::{
    RootlessProcess, is_pid_alive, probe_rootless_ready, read_raw_state, remove_state_file,
    spawn_rootless_daemon, stop_orphaned_rootless_sync, stop_process_sync, wait_until_ready,
    write_state_atomic,
};
use tools::validate_host_prerequisites;

/// Environment variable to opt out of automatic rootless Docker self-healing.
pub const SELF_HEAL_ENV: &str = bosn_core::env_key::EnvKey::BosnDockerSelfHeal.as_str();

const HOST_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const WATCHER_LINE_CAP: usize = 4096;

/// Operator-facing diagnostic summary for `bosn doctor` and `bosn daemon status`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum SelfHealDiagnostic {
    /// Managed user-space rootless Docker fallback is currently active.
    Active {
        mode: String,
        broken_bridge: String,
        docker_host: String,
        pid: u32,
        remediation: String,
    },
    /// Host default bridge is missing, and self-healing has not activated yet.
    HostBridgeMissing {
        broken_bridge: String,
        remediation: String,
    },
}

impl From<ActiveSelfHealState> for SelfHealDiagnostic {
    fn from(state: ActiveSelfHealState) -> Self {
        Self::Active {
            mode: state.mode,
            broken_bridge: state.broken_bridge,
            docker_host: state.docker_host,
            pid: state.pid,
            remediation: state.remediation,
        }
    }
}

/// Whether automatic self-healing is enabled by environment policy.
#[must_use]
pub fn self_heal_enabled_from_value(raw: Option<&str>) -> bool {
    let Some(raw) = raw.map(str::trim) else {
        return true;
    };
    !bosn_core::env_flag::is_off_value(raw) && !raw.eq_ignore_ascii_case("disabled")
}

#[must_use]
pub fn self_heal_enabled() -> bool {
    let raw = bosn_core::env_key::EnvKey::BosnDockerSelfHeal.read();
    self_heal_enabled_from_value(raw.as_deref())
}

/// Format an actionable operator warning emitted when self-healing activates.
#[must_use]
pub fn activation_warning(bridge: &str, docker_host: &str, pid: u32) -> String {
    format!(
        "warning: host Docker default bridge '{bridge}' is missing; \
         self-healed using managed rootless Docker at {docker_host} (pid {pid}). \
         Repair host Docker with: {}",
        missing_bridge_remediation(bridge)
    )
}

/// Format an actionable operator warning when host `docker0` is missing and
/// managed rootless fallback could not start.
#[must_use]
pub fn unavailable_warning(bridge: &str, reason: &str) -> String {
    format!(
        "warning: host Docker default bridge '{bridge}' is missing and managed rootless \
         Docker fallback could not start ({reason}). Repair host Docker with: {}",
        missing_bridge_remediation(bridge)
    )
}

struct CoordinatorState {
    active: Option<RootlessProcess>,
    known_bridge: String,
}

/// Daemon-scoped coordinator for detecting a broken host `docker0` bridge,
/// managing the user-space rootless Docker fallback, and returning to host
/// Docker once `docker0` is healthy again.
pub struct DockerSelfHeal {
    state_dir: PathBuf,
    enabled: bool,
    lifecycle_lock: async_engine::Mutex<()>,
    inner: Mutex<CoordinatorState>,
}

impl DockerSelfHeal {
    /// Construct a coordinator for `state_dir`.
    ///
    /// Disabled automatically in unit tests (`cfg!(test)`) so test daemons with
    /// synthetic executors never probe or launch against the developer's host Docker.
    #[must_use]
    pub fn new(state_dir: PathBuf) -> Arc<Self> {
        let enabled = !cfg!(test) && self_heal_enabled();
        Arc::new(Self {
            state_dir,
            enabled,
            lifecycle_lock: async_engine::Mutex::new(()),
            inner: Mutex::new(CoordinatorState {
                active: None,
                known_bridge: DEFAULT_BRIDGE_NAME.to_owned(),
            }),
        })
    }

    /// Whether a managed rootless Docker fallback is currently active.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .is_some()
    }

    /// Proactive check executed at `Service::serve` startup before accepting work.
    pub async fn startup_check(&self) {
        if !self.enabled {
            return;
        }
        let _guard = self.lifecycle_lock.lock().await;
        let health =
            async_engine::launch_blocking(|| probe_host_default_bridge(HOST_PROBE_TIMEOUT))
                .await
                .unwrap_or(BridgeHealth::NotApplicable);
        match health {
            BridgeHealth::Healthy { bridge } => {
                self.set_known_bridge(&bridge);
                self.cleanup_stale_orphan_async().await;
            }
            BridgeHealth::MissingBridge { bridge } => {
                self.set_known_bridge(&bridge);
                match self.activate_rootless_locked(&bridge).await {
                    Ok(warning) => crate::daemon_log!("bosn docker-self-heal: {warning}"),
                    Err(reason) => {
                        crate::daemon_log!(
                            "bosn docker-self-heal: {}",
                            unavailable_warning(&bridge, &reason)
                        );
                    }
                }
            }
            BridgeHealth::NotApplicable => {}
        }
    }

    /// Lightweight proactive check run before Docker job execution.
    ///
    /// Fast path: a single Linux `/sys/class/net/<bridge>` stat (~microseconds)
    /// when host Docker is in use. Only probes and launches rootless fallback if
    /// the bridge interface actually disappeared (or if an active rootless child died).
    pub async fn ensure_ready_before_work(&self) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let (active_notice, active_dead, known_bridge) = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let dead = guard
                .active
                .as_ref()
                .is_some_and(|proc| !is_pid_alive(proc.pid) || !proc.layout.socket_path.exists());
            let notice = guard.active.as_ref().map(|proc| {
                activation_warning(&guard.known_bridge, &proc.layout.docker_host(), proc.pid)
            });
            (notice, dead, guard.known_bridge.clone())
        };
        if let Some(warning) = active_notice
            && !active_dead
        {
            return Some(warning);
        }
        if !active_dead && sysfs_bridge_exists(&known_bridge) != Some(false) {
            return None;
        }
        let _guard = self.lifecycle_lock.lock().await;
        if active_dead {
            self.stop_active_locked().await;
        }
        let health =
            async_engine::launch_blocking(|| probe_host_default_bridge(HOST_PROBE_TIMEOUT))
                .await
                .unwrap_or(BridgeHealth::NotApplicable);
        match health {
            BridgeHealth::MissingBridge { bridge } => {
                self.set_known_bridge(&bridge);
                match self.activate_rootless_locked(&bridge).await {
                    Ok(warning) => {
                        crate::daemon_log!("bosn docker-self-heal: {warning}");
                        Some(warning)
                    }
                    Err(reason) => {
                        let warning = unavailable_warning(&bridge, &reason);
                        crate::daemon_log!("bosn docker-self-heal: {warning}");
                        Some(warning)
                    }
                }
            }
            BridgeHealth::Healthy { bridge } => {
                self.set_known_bridge(&bridge);
                None
            }
            BridgeHealth::NotApplicable => None,
        }
    }

    /// Reactive recovery when a Docker build/run failed with a missing-bridge error.
    ///
    /// Returns `Ok(warning)` when managed rootless Docker was newly activated so
    /// the caller can emit the warning and retry the operation once. Returns `Err`
    /// if self-healing is disabled, already active, or cannot start.
    pub async fn recover_on_missing_bridge(&self, bridge: &str) -> Result<String, String> {
        if !self.enabled {
            return Err("Docker self-healing is disabled".into());
        }
        let _guard = self.lifecycle_lock.lock().await;
        if self.is_active_healthy_locked().await {
            return Err("managed rootless Docker fallback is already active".into());
        }
        self.set_known_bridge(bridge);
        match self.activate_rootless_locked(bridge).await {
            Ok(warning) => {
                crate::daemon_log!("bosn docker-self-heal: {warning}");
                Ok(warning)
            }
            Err(reason) => {
                let warning = unavailable_warning(bridge, &reason);
                crate::daemon_log!("bosn docker-self-heal: {warning}");
                Err(warning)
            }
        }
    }

    /// Called periodically when the daemon has no running jobs, CI runs, or held
    /// leases. If the host default bridge has been repaired, cleanly stops the
    /// managed rootless daemon and returns to host Docker.
    pub async fn maybe_return_to_host_while_idle(&self) -> bool {
        if !self.enabled || !self.is_active() {
            return false;
        }
        let _guard = self.lifecycle_lock.lock().await;
        if !self.is_active() {
            return false;
        }
        let health =
            async_engine::launch_blocking(|| probe_host_default_bridge(HOST_PROBE_TIMEOUT))
                .await
                .unwrap_or(BridgeHealth::NotApplicable);
        let BridgeHealth::Healthy { bridge } = health else {
            return false;
        };
        self.set_known_bridge(&bridge);
        crate::daemon_log!(
            "bosn docker-self-heal: host Docker bridge '{bridge}' is healthy again; \
             stopping managed rootless fallback and returning to host Docker"
        );
        self.stop_active_locked().await;
        true
    }

    /// Cleanly stop any managed rootless Docker daemon owned by this coordinator
    /// (called on `bosn daemon stop` / `Service::serve` shutdown).
    pub async fn shutdown(&self) {
        let _guard = self.lifecycle_lock.lock().await;
        self.stop_active_locked().await;
    }

    /// Run a Docker-backed operation with proactive missing-bridge detection and
    /// at most one automatic retry after activating managed rootless Docker.
    pub async fn run_with_retry<T, F, Fut>(
        &self,
        logs: &crate::raw_run_log::JobLogSink,
        mut attempt: F,
    ) -> Result<T, String>
    where
        F: FnMut(BridgeErrorWatcher) -> Fut,
        Fut: std::future::Future<Output = Result<T, String>>,
    {
        if let Some(warning) = self.ensure_ready_before_work().await {
            let _ = logs.send(warning).await;
        }
        let watcher = BridgeErrorWatcher::new();
        match attempt(watcher.clone()).await {
            Ok(value) => Ok(value),
            Err(error) => {
                let missing = watcher
                    .finish()
                    .or_else(|| classify_missing_bridge_error(&error));
                let Some(missing) = missing else {
                    return Err(error);
                };
                match self.recover_on_missing_bridge(&missing.bridge).await {
                    Ok(warning) => {
                        let _ = logs.send(warning).await;
                        attempt(BridgeErrorWatcher::new()).await
                    }
                    Err(detail) => Err(format!("{error} ({detail})")),
                }
            }
        }
    }

    fn set_known_bridge(&self, bridge: &str) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .known_bridge = bridge.to_owned();
    }

    async fn is_active_healthy_locked(&self) -> bool {
        let candidate = {
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard
                .active
                .as_ref()
                .map(|proc| (proc.pid, proc.layout.docker_host()))
        };
        let Some((pid, host)) = candidate else {
            return false;
        };
        is_pid_alive(pid) && probe_rootless_ready(&host).await.is_some()
    }

    async fn cleanup_stale_orphan_async(&self) {
        let state_dir = self.state_dir.clone();
        let stopped = async_engine::launch_blocking(move || {
            let Ok(uid) = kernal_api::platform::ipc::current_user_id() else {
                return false;
            };
            stop_orphaned_rootless_sync(&state_dir, &uid)
        })
        .await
        .unwrap_or(false);
        if stopped {
            crate::daemon_log!(
                "bosn docker-self-heal: host Docker bridge is healthy; stopped stale managed rootless Docker"
            );
        }
    }

    async fn activate_rootless_locked(&self, bridge: &str) -> Result<String, String> {
        let state_dir = self.state_dir.clone();
        let (launcher, extra_dirs, uid) = async_engine::launch_blocking(|| {
            let ctx = ToolSearchContext::host_default();
            validate_host_prerequisites(&ctx)
        })
        .await
        .map_err(|_| "prerequisite check worker stopped".to_owned())?
        .map_err(|e| e.to_string())?;
        let layout = RootlessLayout::for_state_dir(&state_dir, &uid);

        if let Some(adopted) = self.try_adopt_existing_locked(&layout, bridge).await {
            return Ok(adopted);
        }

        let spec = build_rootless_command(
            &launcher,
            &layout,
            bosn_core::env_key::EnvKey::Path.read_os().as_ref(),
            &extra_dirs,
        );
        let layout_clone = layout.clone();
        let mut process =
            async_engine::launch_blocking(move || spawn_rootless_daemon(&spec, &layout_clone))
                .await
                .map_err(|_| "rootless Docker spawn worker stopped".to_owned())??;

        if let Err(err) = wait_until_ready(&mut process).await {
            let _ = async_engine::launch_blocking(move || stop_process_sync(process)).await;
            return Err(err);
        }

        let state = ActiveSelfHealState::new(bridge, &process.layout, process.pid);
        let state_path = process.layout.state_file.clone();
        let state_for_write = state.clone();
        let _ = async_engine::launch_blocking(move || {
            write_state_atomic(&state_path, &state_for_write)
        })
        .await;

        let warning = activation_warning(bridge, &state.docker_host, state.pid);
        set_active_docker_host_override(Some(state.docker_host));
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active = Some(process);
        Ok(warning)
    }

    async fn try_adopt_existing_locked(
        &self,
        layout: &RootlessLayout,
        bridge: &str,
    ) -> Option<String> {
        let state_file = layout.state_file.clone();
        let existing = async_engine::launch_blocking(move || read_raw_state(&state_file))
            .await
            .ok()
            .flatten()?;
        if !existing.active || !is_pid_alive(existing.pid) {
            let state_dir = self.state_dir.clone();
            let uid = kernal_api::platform::ipc::current_user_id().ok()?;
            let _ = async_engine::launch_blocking(move || {
                stop_orphaned_rootless_sync(&state_dir, &uid)
            })
            .await;
            return None;
        }
        probe_rootless_ready(&existing.docker_host).await?;
        let state = ActiveSelfHealState::new(bridge, layout, existing.pid);
        let state_file = layout.state_file.clone();
        let state_for_write = state.clone();
        let _ = async_engine::launch_blocking(move || {
            write_state_atomic(&state_file, &state_for_write)
        })
        .await;
        set_active_docker_host_override(Some(state.docker_host.clone()));
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active = Some(RootlessProcess {
            child: None,
            pid: existing.pid,
            layout: layout.clone(),
        });
        Some(activation_warning(bridge, &state.docker_host, state.pid))
    }

    async fn stop_active_locked(&self) {
        set_active_docker_host_override(None);
        let process = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .take();
        if let Some(process) = process {
            let pid = process.pid;
            let _ = async_engine::launch_blocking(move || stop_process_sync(process)).await;
            crate::daemon_log!(
                "bosn docker-self-heal: stopped managed rootless Docker (pid {pid})"
            );
        } else {
            let state_file = self.state_dir.join(ROOTLESS_SUBDIR).join("state.json");
            let _ = async_engine::launch_blocking(move || remove_state_file(&state_file)).await;
        }
    }
}

impl Drop for DockerSelfHeal {
    fn drop(&mut self) {
        let process = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .active
            .take();
        if let Some(process) = process {
            set_active_docker_host_override(None);
            stop_process_sync(process);
        }
    }
}

/// Streaming detector that watches `EngineEvent` chunks for a missing-bridge
/// Docker error even when the failure message spans chunk boundaries.
#[derive(Clone, Default)]
pub struct BridgeErrorWatcher {
    inner: Arc<Mutex<WatcherInner>>,
}

#[derive(Default)]
struct WatcherInner {
    pending_stdout: String,
    pending_stderr: String,
    detected: Option<MissingBridgeError>,
}

impl BridgeErrorWatcher {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn observe(&self, event: &EngineEvent) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.detected.is_some() {
            return;
        }
        let (is_stderr, bytes) = match event {
            EngineEvent::Stdout(b) => (false, b.as_slice()),
            EngineEvent::Stderr(b) => (true, b.as_slice()),
        };
        let chunk = String::from_utf8_lossy(bytes);
        let pending = if is_stderr {
            &mut guard.pending_stderr
        } else {
            &mut guard.pending_stdout
        };
        let found = feed_lines(pending, &chunk);
        if found.is_some() {
            guard.detected = found;
        }
    }

    /// Flush any trailing partial line and return the detected missing-bridge error.
    #[must_use]
    pub fn finish(&self) -> Option<MissingBridgeError> {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(found) = &guard.detected {
            return Some(found.clone());
        }
        let found = classify_missing_bridge_error(&guard.pending_stderr)
            .or_else(|| classify_missing_bridge_error(&guard.pending_stdout));
        if let Some(found) = found {
            guard.detected = Some(found.clone());
            return Some(found);
        }
        None
    }
}

fn feed_lines(pending: &mut String, chunk: &str) -> Option<MissingBridgeError> {
    let mut rest = chunk;
    while let Some(newline) = rest.find('\n') {
        let segment = &rest[..newline];
        append_bounded(pending, segment);
        if let Some(found) = classify_missing_bridge_error(pending) {
            pending.clear();
            return Some(found);
        }
        pending.clear();
        rest = &rest[newline + 1..];
    }
    if !rest.is_empty() {
        append_bounded(pending, rest);
        if let Some(found) = classify_missing_bridge_error(pending) {
            return Some(found);
        }
    }
    None
}

fn append_bounded(buf: &mut String, segment: &str) {
    if buf.len() >= WATCHER_LINE_CAP {
        return;
    }
    let remaining = WATCHER_LINE_CAP - buf.len();
    if segment.len() <= remaining {
        buf.push_str(segment);
    } else {
        let mut end = remaining;
        while !segment.is_char_boundary(end) {
            end -= 1;
        }
        buf.push_str(&segment[..end]);
    }
}

/// Produce a diagnostic for `bosn doctor` / `bosn daemon status` without stalling.
#[must_use]
pub fn read_diagnostic(
    state_dir: &Path,
    probe_host_if_inactive: bool,
) -> Option<SelfHealDiagnostic> {
    if let Some(active) = read_active_state(state_dir) {
        return Some(active.into());
    }
    if !probe_host_if_inactive {
        return None;
    }
    match probe_host_default_bridge(Duration::from_secs(1)) {
        BridgeHealth::MissingBridge { bridge } => Some(SelfHealDiagnostic::HostBridgeMissing {
            remediation: missing_bridge_remediation(&bridge),
            broken_bridge: bridge,
        }),
        BridgeHealth::Healthy { .. } | BridgeHealth::NotApplicable => None,
    }
}

#[cfg(test)]
mod tests;
