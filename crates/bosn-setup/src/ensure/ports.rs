//! Published ports of a manifest stack's container (#956): exact binding proof, and naming the
//! port in Docker's private start failure.

use super::*;
use bosn_core::manifest::{PortProtocol, StackPort};

/// A declared host port Docker could not bind when it started `container`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SetupPortFailure {
    pub port: StackPort,
    /// The container that did not start.
    pub container: String,
    /// Something else holds the port, as opposed to any other refusal.
    pub in_use: bool,
}
impl std::fmt::Display for SetupPortFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let port = format!(
            "host port {} (container port {}/{})",
            self.port.host_label(),
            self.port.container,
            self.port.protocol
        );
        if self.in_use {
            write!(formatter, "{port} is already in use")
        } else {
            write!(formatter, "Docker could not bind {port}")
        }
    }
}

/// The container's declared `HostConfig.PortBindings` must be exactly `expected`. Reuse would
/// otherwise keep a wider or stale publication alive.
pub(super) fn verify_bindings(
    host: &serde_json::Map<String, serde_json::Value>,
    expected: &[StackPort],
) -> Result<(), SetupEnsureError> {
    let mut observed = observed_bindings(host.get("PortBindings")).ok_or_else(|| fail!())?;
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    observed.sort_unstable();
    if observed == expected {
        Ok(())
    } else {
        Err(fail!())
    }
}

/// `None` for anything but Docker's exact `{"80/tcp": [{"HostIp", "HostPort"}]}` shape.
fn observed_bindings(bindings: Option<&serde_json::Value>) -> Option<Vec<StackPort>> {
    let bindings = bindings?;
    if bindings.is_null() {
        return Some(Vec::new());
    }
    let mut observed = Vec::new();
    for (target, entries) in bindings.as_object()? {
        let (container, protocol) = target.split_once('/')?;
        let container = container.parse().ok()?;
        let protocol = PortProtocol::parse(protocol)?;
        for entry in entries.as_array()? {
            let entry = entry.as_object().filter(|entry| entry.len() == 2)?;
            let host = entry.get("HostPort")?.as_str()?;
            observed.push(StackPort {
                address: entry.get("HostIp")?.as_str()?.parse().ok()?,
                host: if host.is_empty() {
                    None
                } else {
                    Some(host.parse().ok()?)
                },
                container,
                protocol,
            });
        }
    }
    Some(observed)
}

/// Docker's start failure is private output, but a taken port is the user's to fix, so the one
/// declared port it names is reported and nothing else.
pub(super) fn start_failed(result: &CommandResult, derived: &DerivedEnsure) -> SetupEnsureError {
    let ports = &derived.ports;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&result.stderr),
        String::from_utf8_lossy(&result.stdout)
    )
    .to_ascii_lowercase();
    let in_use = [
        "port is already allocated",
        "address already in use",
        "only one usage of each socket address",
    ]
    .iter()
    .any(|phrase| text.contains(phrase));
    let binding = [
        "external connectivity",
        "ports are not available",
        "failed to bind host port",
    ]
    .iter()
    .any(|phrase| text.contains(phrase));
    let named = (in_use || binding).then(|| {
        ports
            .iter()
            .find(|port| port.host.is_some() && mentions(&text, &port.host_label()))
            .or_else(|| {
                // Docker Desktop may report the address its own proxy binds.
                ports.iter().find(|port| {
                    port.host
                        .is_some_and(|host| mentions(&text, &format!(":{host}")))
                })
            })
    });
    match named.flatten() {
        Some(port) => SetupEnsureError::Port(SetupPortFailure {
            port: *port,
            container: derived.container_name.clone(),
            in_use,
        }),
        None => action_failed("container start", result),
    }
}

/// `needle` ends in a port number; a longer number is another port.
fn mentions(text: &str, needle: &str) -> bool {
    text.match_indices(needle)
        .any(|(at, _)| !text[at + needle.len()..].starts_with(|next: char| next.is_ascii_digit()))
}
