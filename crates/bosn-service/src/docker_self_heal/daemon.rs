//! Managed rootless Docker daemon process lifecycle and persisted state file.

use std::{
    fs::{self, OpenOptions},
    io,
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use bosn_engine::{DockerEngine, RunOptions, missing_bridge_remediation};
use kernal_api::{async_engine, platform::ipc};
use serde::{Deserialize, Serialize};

use super::tools::{ROOTLESS_SUBDIR, RootlessCommandSpec, RootlessLayout};

/// Maximum `rootless.log` size before rotation to `rootless.log.1` on launch.
const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
/// How long startup waits for the managed rootless Docker daemon to answer `docker info`.
const READY_TIMEOUT: Duration = Duration::from_secs(30);
/// Poll interval while waiting for rootless `dockerd` readiness or shutdown.
const POLL_INTERVAL: Duration = Duration::from_millis(150);
/// Graceful shutdown wait after `SIGTERM` before escalating to `SIGKILL`.
const STOP_GRACE: Duration = Duration::from_secs(10);
/// Per-probe budget for `docker info` against the managed rootless socket.
const INFO_PROBE_TIMEOUT: Duration = Duration::from_secs(3);

/// Persisted state describing an active managed rootless Docker fallback.
/// Written atomically to `<state_dir>/rootless-docker/state.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActiveSelfHealState {
    pub active: bool,
    pub mode: String,
    pub broken_bridge: String,
    pub docker_host: String,
    pub socket_path: String,
    pub pid: u32,
    pub started_at_unix_ms: u64,
    pub remediation: String,
}

impl ActiveSelfHealState {
    #[must_use]
    pub fn new(broken_bridge: &str, layout: &RootlessLayout, pid: u32) -> Self {
        Self {
            active: true,
            mode: "rootless".into(),
            broken_bridge: broken_bridge.to_owned(),
            docker_host: layout.docker_host(),
            socket_path: layout.socket_path.to_string_lossy().into_owned(),
            pid,
            started_at_unix_ms: now_unix_ms(),
            remediation: missing_bridge_remediation(broken_bridge),
        }
    }
}

/// Handle to a running (owned or adopted) managed rootless Docker daemon.
pub(crate) struct RootlessProcess {
    pub(crate) child: Option<Child>,
    pub(crate) pid: u32,
    pub(crate) layout: RootlessLayout,
}

/// Read the active self-heal state for `state_dir`, returning `None` if absent,
/// unreadable, or if its recorded PID/socket is no longer live.
#[must_use]
pub fn read_active_state(state_dir: &Path) -> Option<ActiveSelfHealState> {
    let path = state_dir.join(ROOTLESS_SUBDIR).join("state.json");
    let state = read_raw_state(&path)?;
    if !state.active || !Path::new(&state.socket_path).exists() || !is_pid_alive(state.pid) {
        return None;
    }
    Some(state)
}

pub(crate) fn read_raw_state(path: &Path) -> Option<ActiveSelfHealState> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Atomically persist `<state_dir>/rootless-docker/state.json` (write temp + rename).
pub(crate) fn write_state_atomic(path: &Path, state: &ActiveSelfHealState) -> io::Result<()> {
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(state).map_err(io::Error::other)?;
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)
}

pub(crate) fn remove_state_file(path: &Path) {
    let _ = fs::remove_file(path);
}

/// Spawn the managed rootless Docker daemon in its own process group.
pub(crate) fn spawn_rootless_daemon(
    spec: &RootlessCommandSpec,
    layout: &RootlessLayout,
) -> Result<RootlessProcess, String> {
    prepare_directories(layout).map_err(|e| format!("prepare rootless directories: {e}"))?;
    clean_stale_runtime_files(layout);
    rotate_log_if_large(&layout.log_file);
    let stdout_file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&layout.log_file)
        .map_err(|e| format!("open rootless log {}: {e}", layout.log_file.display()))?;
    let stderr_file = stdout_file
        .try_clone()
        .map_err(|e| format!("clone rootless log handle: {e}"))?;
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args)
        .env_remove("DOCKER_HOST")
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));
    for (key, value) in &spec.env {
        cmd.env(key, value);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", spec.program.display()))?;
    let pid = child.id();
    Ok(RootlessProcess {
        child: Some(child),
        pid,
        layout: layout.clone(),
    })
}

/// Wait asynchronously until the spawned rootless Docker daemon answers `docker info`
/// or exits early with an error.
pub(crate) async fn wait_until_ready(process: &mut RootlessProcess) -> Result<String, String> {
    let docker_host = process.layout.docker_host();
    let started = Instant::now();
    loop {
        if let Some(child) = process.child.as_mut()
            && let Ok(Some(status)) = child.try_wait()
        {
            let tail = read_log_tail(&process.layout.log_file, 2048);
            return Err(format!(
                "managed rootless Docker exited early with {status}{}",
                format_log_suffix(&tail)
            ));
        }
        if process.layout.socket_path.exists()
            && let Some(version) = probe_rootless_ready(&docker_host).await
        {
            return Ok(version);
        }
        if started.elapsed() >= READY_TIMEOUT {
            let tail = read_log_tail(&process.layout.log_file, 2048);
            return Err(format!(
                "managed rootless Docker did not become ready within {}s{}",
                READY_TIMEOUT.as_secs(),
                format_log_suffix(&tail)
            ));
        }
        async_engine::sleep(POLL_INTERVAL).await;
    }
}

/// Probe whether `docker_host` is responsive (`docker info --format {{.ServerVersion}}`).
pub(crate) async fn probe_rootless_ready(docker_host: &str) -> Option<String> {
    let result = DockerEngine::docker_without_override()
        .env("DOCKER_HOST", docker_host)
        .with_args(["info", "--format", "{{.ServerVersion}}"])
        .capture_async(RunOptions::bounded(INFO_PROBE_TIMEOUT, 4096))
        .await
        .ok()?;
    if !result.ok() {
        return None;
    }
    let version = String::from_utf8_lossy(&result.stdout).trim().to_owned();
    (!version.is_empty()).then_some(version)
}

/// Stop a managed rootless Docker process cleanly (`SIGTERM`, wait up to
/// [`STOP_GRACE`], then `SIGKILL` its process group), and remove its state/socket.
pub(crate) fn stop_process_sync(mut process: RootlessProcess) {
    remove_state_file(&process.layout.state_file);
    let inner_pid = read_pid_file(&process.layout.pid_file);
    send_signal_to_pid(process.pid, "TERM");
    if let Some(inner) = inner_pid
        && inner != process.pid
    {
        send_signal_to_pid(inner, "TERM");
    }
    let deadline = Instant::now() + STOP_GRACE;
    while Instant::now() < deadline {
        if let Some(child) = process.child.as_mut() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                clean_stale_runtime_files(&process.layout);
                return;
            }
        } else if !is_pid_alive(process.pid) {
            clean_stale_runtime_files(&process.layout);
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    send_signal_to_group(process.pid, "KILL");
    if let Some(mut child) = process.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(inner) = inner_pid
        && inner != process.pid
    {
        send_signal_to_pid(inner, "KILL");
    }
    clean_stale_runtime_files(&process.layout);
}

/// Stop an orphaned rootless Docker process recorded in `state.json` (for example
/// after a previous daemon was `SIGKILL`'d and host `docker0` has now recovered).
pub(crate) fn stop_orphaned_rootless_sync(state_dir: &Path, uid: &str) -> bool {
    let layout = RootlessLayout::for_state_dir(state_dir, uid);
    let Some(state) = read_raw_state(&layout.state_file) else {
        return false;
    };
    let was_alive = is_pid_alive(state.pid);
    if was_alive {
        stop_process_sync(RootlessProcess {
            child: None,
            pid: state.pid,
            layout,
        });
    } else {
        remove_state_file(&layout.state_file);
        clean_stale_runtime_files(&layout);
    }
    was_alive
}

/// Whether `pid` currently names a live (non-zombie) process on this host.
#[must_use]
pub(crate) fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    match kernal_api::platform::process::capture_identity(pid) {
        kernal_api::platform::process::ProcessIdentityCapture::Found(_) => !is_zombie(pid),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn is_zombie(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.split_whitespace().next())
        == Some("Z")
}

#[cfg(not(target_os = "linux"))]
fn is_zombie(_pid: u32) -> bool {
    false
}

fn prepare_directories(layout: &RootlessLayout) -> io::Result<()> {
    ipc::ensure_owner_private_directory(&layout.root_dir)?;
    ipc::ensure_owner_private_directory(&layout.data_dir)?;
    ipc::ensure_owner_private_directory(&layout.runtime_base)?;
    ipc::ensure_owner_private_directory(&layout.xdg_runtime_dir)?;
    ipc::ensure_owner_private_directory(&layout.exec_dir)?;
    Ok(())
}

fn clean_stale_runtime_files(layout: &RootlessLayout) {
    let _ = fs::remove_file(&layout.socket_path);
    let _ = fs::remove_file(&layout.pid_file);
    let _ = fs::remove_dir_all(&layout.rootlesskit_state_dir);
    let _ = fs::remove_dir_all(&layout.containerd_rootless_dir);
}

fn rotate_log_if_large(path: &Path) {
    if let Ok(meta) = fs::metadata(path)
        && meta.len() >= MAX_LOG_BYTES
    {
        let backup = path.with_extension("log.1");
        let _ = fs::rename(path, backup);
    }
}

fn read_pid_file(path: &Path) -> Option<u32> {
    fs::read_to_string(path).ok()?.trim().parse::<u32>().ok()
}

fn read_log_tail(path: &Path, max_bytes: usize) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(max_bytes);
    String::from_utf8_lossy(&bytes[start..]).trim().to_owned()
}

fn format_log_suffix(tail: &str) -> String {
    if tail.is_empty() {
        String::new()
    } else {
        format!("; log tail:\n{tail}")
    }
}

#[cfg(unix)]
fn send_signal_to_pid(pid: u32, signal: &str) {
    let _ = Command::new("/bin/sh")
        .args([
            "-c",
            r#"kill -s "$1" "$2" 2>/dev/null || true"#,
            "--",
            signal,
            &pid.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn send_signal_to_pid(_pid: u32, _signal: &str) {}

#[cfg(unix)]
fn send_signal_to_group(pgid: u32, signal: &str) {
    let _ = Command::new("/bin/sh")
        .args([
            "-c",
            r#"kill -s "$1" -"$2" 2>/dev/null || kill -s "$1" "$2" 2>/dev/null || true"#,
            "--",
            signal,
            &pgid.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(unix))]
fn send_signal_to_group(_pgid: u32, _signal: &str) {}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
