//! Host Docker default-bridge health detection, missing-bridge error
//! classification, and process-wide active `DOCKER_HOST` override.
//!
//! On Linux, a root `dockerd` can remain reachable after its kernel `docker0`
//! bridge interface disappears (for example, when a `--network=host` DinD
//! container deletes it). Because `dockerd` keeps its stale in-memory default
//! `bridge` network pointing at `docker0`, `docker info` still succeeds while
//! every `docker build` `RUN` step and default-bridge `docker run` fails with
//! `adding interface veth... to bridge docker0 failed: Device does not exist`.

use std::{ffi::OsString, path::Path, sync::RwLock, time::Duration};

use crate::{CommandResult, DockerEngine, Placement, RunOptions};

/// Local root Docker engine sockets. Explicit non-local or rootless
/// `DOCKER_HOST` targets are never treated as the host root daemon.
pub const LOCAL_ROOT_DOCKER_HOSTS: [&str; 2] =
    ["unix:///var/run/docker.sock", "unix:///run/docker.sock"];

/// Default Linux bridge interface name used by Docker's built-in `bridge` network.
pub const DEFAULT_BRIDGE_NAME: &str = "docker0";

const PROBE_OUTPUT_LIMIT: usize = 64 * 1024;

static ACTIVE_DOCKER_HOST_OVERRIDE: RwLock<Option<String>> = RwLock::new(None);

/// Whether `docker_host` targets the host's local root Docker socket.
#[must_use]
pub fn is_local_root_docker_host(docker_host: Option<&str>) -> bool {
    match docker_host.map(str::trim) {
        None | Some("") => true,
        Some(host) => LOCAL_ROOT_DOCKER_HOSTS.contains(&host),
    }
}

/// Set or clear the process-wide `DOCKER_HOST` override used by
/// [`DockerEngine::docker`] when self-healing activates or returns to host Docker.
pub fn set_active_docker_host_override(host: Option<String>) {
    let mut guard = ACTIVE_DOCKER_HOST_OVERRIDE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *guard = host;
}

/// Read the active process-wide `DOCKER_HOST` override, if self-healing is active.
#[must_use]
pub fn active_docker_host_override() -> Option<String> {
    ACTIVE_DOCKER_HOST_OVERRIDE
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

pub(crate) fn effective_docker_host_override(
    env: &[(OsString, OsString)],
    uses_default_endpoint: bool,
) -> Option<String> {
    if !uses_default_endpoint || env.iter().any(|(key, _)| key == "DOCKER_HOST") {
        return None;
    }
    active_docker_host_override()
}

pub(crate) fn effective_placement(
    env: &[(OsString, OsString)],
    uses_default_endpoint: bool,
) -> Placement {
    let effective_host = env
        .iter()
        .rev()
        .find_map(|(k, v)| (k == "DOCKER_HOST").then(|| v.to_string_lossy().into_owned()))
        .or_else(|| {
            uses_default_endpoint
                .then(active_docker_host_override)
                .flatten()
        });
    if effective_host
        .as_deref()
        .is_some_and(|host| !is_local_root_docker_host(Some(host)))
    {
        Placement::WeightOnly
    } else {
        crate::placement()
    }
}

/// Structured classification of a Docker missing-bridge networking error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MissingBridgeError {
    pub bridge: String,
}

/// Manual host-side remediation command for a missing default Docker bridge.
#[must_use]
pub fn missing_bridge_remediation(bridge: &str) -> String {
    format!("sudo systemctl restart docker (or recreate the '{bridge}' bridge and restart dockerd)")
}

/// Classify Docker CLI/BuildKit output for the missing Linux bridge failure:
/// `adding interface veth<id> to bridge <bridge> failed: Device does not exist`.
#[must_use]
pub fn classify_missing_bridge_error(text: &str) -> Option<MissingBridgeError> {
    for line in text.lines() {
        let lower = line.to_ascii_lowercase();
        if !has_missing_device_phrase(&lower) {
            continue;
        }
        if let Some(bridge) = extract_adding_interface_bridge(line, &lower) {
            return Some(MissingBridgeError { bridge });
        }
        if (lower.contains("failed to create endpoint")
            || lower.contains("failed to set up container networking"))
            && let Some(bridge) = extract_named_bridge(line, &lower)
        {
            return Some(MissingBridgeError { bridge });
        }
    }
    None
}

impl CommandResult {
    /// Whether this failed Docker command reported a missing Linux bridge device.
    #[must_use]
    pub fn missing_bridge_error(&self) -> Option<MissingBridgeError> {
        if self.ok() {
            return None;
        }
        let stderr = String::from_utf8_lossy(&self.stderr);
        if let Some(found) = classify_missing_bridge_error(&stderr) {
            return Some(found);
        }
        let stdout = String::from_utf8_lossy(&self.stdout);
        classify_missing_bridge_error(&stdout)
    }
}

/// Observed health of the host root Docker daemon's default bridge interface.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BridgeHealth {
    /// The local root daemon is reachable and its default bridge exists.
    Healthy { bridge: String },
    /// The local root daemon is reachable, but its default bridge interface is absent.
    MissingBridge { bridge: String },
    /// Not a local Linux root Docker daemon, inside a container, or unreachable.
    NotApplicable,
}

/// Pure facts gathered by the host default-bridge probe.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BridgeProbeFacts<'a> {
    pub is_linux: bool,
    pub docker_host: Option<&'a str>,
    pub in_container: bool,
    pub security_options: Option<&'a str>,
    pub default_bridge_name: Option<&'a str>,
    pub bridge_interface_exists: bool,
}

/// Decide host default-bridge health purely from observed probe facts.
#[must_use]
pub fn evaluate_bridge_health(facts: &BridgeProbeFacts<'_>) -> BridgeHealth {
    if !facts.is_linux || facts.in_container || !is_local_root_docker_host(facts.docker_host) {
        return BridgeHealth::NotApplicable;
    }
    let Some(security_options) = facts.security_options else {
        return BridgeHealth::NotApplicable;
    };
    if security_options.to_ascii_lowercase().contains("rootless") {
        return BridgeHealth::NotApplicable;
    }
    let Some(bridge) = facts.default_bridge_name.and_then(parse_bridge_name) else {
        return BridgeHealth::NotApplicable;
    };
    if facts.bridge_interface_exists {
        BridgeHealth::Healthy { bridge }
    } else {
        BridgeHealth::MissingBridge { bridge }
    }
}

/// Parse Docker's `com.docker.network.bridge.name` option, defaulting empty /
/// `<no value>` to `docker0`.
#[must_use]
pub fn parse_bridge_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "<no value>" {
        return Some(DEFAULT_BRIDGE_NAME.to_owned());
    }
    valid_interface_name(trimmed).then(|| trimmed.to_owned())
}

/// Fast local sysfs check for whether `bridge` exists on the host network namespace.
/// Returns `None` on non-Linux, inside a container, or with a non-local `DOCKER_HOST`.
#[must_use]
pub fn sysfs_bridge_exists(bridge: &str) -> Option<bool> {
    if !cfg!(target_os = "linux") || !valid_interface_name(bridge) {
        return None;
    }
    let host = std::env::var("DOCKER_HOST").ok();
    if !is_local_root_docker_host(host.as_deref()) || running_in_container() {
        return None;
    }
    Some(Path::new("/sys/class/net").join(bridge).exists())
}

/// Probe the host root Docker daemon directly (bypassing any active self-heal
/// `DOCKER_HOST` override) to determine whether its default bridge exists.
#[must_use]
pub fn probe_host_default_bridge(deadline: Duration) -> BridgeHealth {
    if !cfg!(target_os = "linux") {
        return BridgeHealth::NotApplicable;
    }
    let host = std::env::var("DOCKER_HOST").ok();
    if !is_local_root_docker_host(host.as_deref()) || running_in_container() {
        return BridgeHealth::NotApplicable;
    }
    let engine = DockerEngine::docker_without_override();
    let options = RunOptions::bounded(deadline, PROBE_OUTPUT_LIMIT);
    let info = match engine
        .with_args(["info", "--format", "{{.SecurityOptions}}"])
        .capture(options)
    {
        Ok(result) if result.ok() => String::from_utf8_lossy(&result.stdout).into_owned(),
        _ => return BridgeHealth::NotApplicable,
    };
    let inspected = match engine
        .with_args([
            "network",
            "inspect",
            "bridge",
            "--format",
            r#"{{index .Options "com.docker.network.bridge.name"}}"#,
        ])
        .capture(options)
    {
        Ok(result) if result.ok() => String::from_utf8_lossy(&result.stdout).into_owned(),
        _ => return BridgeHealth::NotApplicable,
    };
    let bridge = parse_bridge_name(&inspected);
    let exists = bridge
        .as_deref()
        .is_some_and(|name| Path::new("/sys/class/net").join(name).exists());
    evaluate_bridge_health(&BridgeProbeFacts {
        is_linux: true,
        docker_host: host.as_deref(),
        in_container: false,
        security_options: Some(&info),
        default_bridge_name: bridge.as_deref(),
        bridge_interface_exists: exists,
    })
}

fn running_in_container() -> bool {
    Path::new("/.dockerenv").exists() || Path::new("/run/.containerenv").exists()
}

fn has_missing_device_phrase(lower: &str) -> bool {
    lower.contains("device does not exist")
        || lower.contains("no such device")
        || lower.contains("link not found")
}

fn extract_adding_interface_bridge(line: &str, lower: &str) -> Option<String> {
    if !lower.contains("adding interface ") {
        return None;
    }
    let marker = " to bridge ";
    let start = lower.find(marker)? + marker.len();
    let rest = line.get(start..)?;
    let raw = rest
        .split_whitespace()
        .next()?
        .trim_matches(|ch: char| matches!(ch, ':' | ',' | '\'' | '"' | '.'));
    valid_interface_name(raw).then(|| raw.to_owned())
}

fn extract_named_bridge(line: &str, lower: &str) -> Option<String> {
    let marker = " bridge ";
    let mut offset = 0;
    while let Some(pos) = lower[offset..].find(marker) {
        let start = offset + pos + marker.len();
        if let Some(rest) = line.get(start..)
            && let Some(token) = rest.split_whitespace().next()
        {
            let cleaned = token.trim_matches(|ch: char| matches!(ch, ':' | ',' | '\'' | '"' | '.'));
            if cleaned != "failed" && valid_interface_name(cleaned) {
                return Some(cleaned.to_owned());
            }
        }
        offset = start;
    }
    None
}

/// Linux IFNAMSIZ is 16 bytes including the NUL terminator (max 15 chars).
fn valid_interface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 15
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[cfg(test)]
#[path = "bridge_health_tests.rs"]
mod tests;
