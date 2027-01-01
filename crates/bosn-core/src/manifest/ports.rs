//! `[stack.X] ports` (#956): host ports published by the stack's long-lived container.

use std::{collections::BTreeSet, fmt, net::IpAddr};

use super::{ManifestError, err};
use crate::compose::published_port;

/// More entries than this is a mistake, not a dev container.
const MAX_STACK_PORTS: usize = 64;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PortProtocol {
    Tcp,
    Udp,
}
impl PortProtocol {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "tcp" => Some(Self::Tcp),
            "udp" => Some(Self::Udp),
            _ => None,
        }
    }
}
impl fmt::Display for PortProtocol {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// One published port. The address is loopback unless the manifest names one.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct StackPort {
    pub address: IpAddr,
    /// `None` lets Docker choose a free host port each time the container starts.
    pub host: Option<u16>,
    pub container: u16,
    pub protocol: PortProtocol,
}
impl StackPort {
    /// The `--publish` value.
    #[must_use]
    pub fn docker_value(&self) -> String {
        format!("{}:{}/{}", self.host_label(), self.container, self.protocol)
    }

    /// `ADDRESS:PORT`; the port is empty when Docker chooses it.
    #[must_use]
    pub fn host_label(&self) -> String {
        let host = self.host.map(|port| port.to_string()).unwrap_or_default();
        match self.address {
            IpAddr::V4(address) => format!("{address}:{host}"),
            IpAddr::V6(address) => format!("[{address}]:{host}"),
        }
    }

    /// Whether both would bind the same host port.
    fn collides(&self, other: &Self) -> bool {
        self.host.is_some()
            && self.host == other.host
            && self.protocol == other.protocol
            && (self.address == other.address
                || self.address.is_unspecified()
                || other.address.is_unspecified())
    }
}

pub(super) fn parse(
    stack: &str,
    raw: Option<&toml::Value>,
    guest: bool,
) -> Result<Vec<StackPort>, ManifestError> {
    let Some(raw) = raw else { return Ok(vec![]) };
    if guest {
        return err(format!(
            "[stack.{stack}] `ports` is not for a guest stack; it publishes guest.ssh_port and guest.web_port"
        ));
    }
    let strings = || {
        ManifestError(format!(
            "[stack.{stack}] `ports` must be an array of strings"
        ))
    };
    let values = raw.as_array().ok_or_else(strings)?;
    if values.len() > MAX_STACK_PORTS {
        return err(format!(
            "[stack.{stack}] `ports` takes at most {MAX_STACK_PORTS} entries, not {}",
            values.len()
        ));
    }
    let mut ports: Vec<StackPort> = Vec::with_capacity(values.len());
    let mut seen = BTreeSet::new();
    for value in values {
        let text = value.as_str().ok_or_else(strings)?;
        let port = entry(stack, text)?;
        if !seen.insert(port) {
            return err(format!("[stack.{stack}] port {text:?} is declared twice"));
        }
        if let Some(other) = ports.iter().find(|other| other.collides(&port)) {
            return err(format!(
                "[stack.{stack}] ports {:?} and {text:?} both use host port {}/{}",
                other.docker_value(),
                port.host.unwrap_or_default(),
                port.protocol
            ));
        }
        ports.push(port);
    }
    Ok(ports)
}

/// One entry in the grammar Compose projects accept, narrowed to a single port.
fn entry(stack: &str, text: &str) -> Result<StackPort, ManifestError> {
    let malformed = || {
        ManifestError(format!(
            "[stack.{stack}] port {text:?} is not [[address:]host:]container[/tcp|/udp]"
        ))
    };
    let parsed = published_port(text).ok_or_else(malformed)?;
    if parsed.host.contains('-') || parsed.container.contains('-') {
        return err(format!(
            "[stack.{stack}] port {text:?} is a range; list one port per entry"
        ));
    }
    let host = (!parsed.host.is_empty())
        .then(|| parsed.host.parse())
        .transpose()
        .map_err(|_| malformed())?;
    Ok(StackPort {
        address: parsed
            .address
            .trim_matches(['[', ']'])
            .parse()
            .map_err(|_| malformed())?,
        host,
        container: parsed.container.parse().map_err(|_| malformed())?,
        protocol: PortProtocol::parse(parsed.protocol).ok_or_else(malformed)?,
    })
}
