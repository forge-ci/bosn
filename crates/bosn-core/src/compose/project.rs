//! One Compose document as an inert, fully named project plan (#931).
//!
//! The plan says what a daemon must create, in which order and under which names and labels.
//! It opens no file, contacts no engine and reads no clock.

use super::*;
use crate::{LABEL_TASK, LabelError, ResourceKind, ResourceLabels, Scope};

/// Exact identity of the project an object belongs to: the key in its derived names.
pub const LABEL_PROJECT: &str = "com.zackees.bosn.compose.project";
/// The Compose service, network or volume name an object was created for.
pub const LABEL_PROJECT_MEMBER: &str = "com.zackees.bosn.compose.member";
/// Whether the project's containers may outlive the daemon job that made them.
pub const LABEL_PROJECT_LIFETIME: &str = "com.zackees.bosn.compose.lifetime";

const DEFAULT_NETWORK: &str = "default";
const PROJECT_NAME_MAX: usize = 63;
const RESERVED_LABELS: [&str; 2] = ["com.zackees.bosn", "com.docker.compose"];

/// How long a project's containers may live.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectLifetime {
    /// They belong to one daemon job and are removed with it, or by the next daemon.
    Attached,
    /// They stay until `compose down`.
    Detached,
}

impl ProjectLifetime {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Attached => "attached",
            Self::Detached => "detached",
        }
    }
}

/// What the caller asked to start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectTarget<'a> {
    /// Every service outside a profile, and their dependencies.
    All,
    /// One service and its dependencies; `args` replace its command when not empty.
    Service { name: &'a str, args: &'a [String] },
}

/// Who and where a project is. Two checkouts, files or names never share an identity.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectIdentity {
    /// The registry that owns every object of the project.
    pub registry: String,
    /// Stable identity of the directory holding the Compose file.
    pub workspace_identity: String,
    /// That directory as an absolute path, for ownership labels.
    pub workspace: String,
    /// Compose file name inside that directory.
    pub file: String,
    /// Caller-chosen project name; the document's `name`, else the directory, by default.
    pub name: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectImage {
    /// Use this reference, pulling it when absent.
    Reference(String),
    /// Build it under `tag`, as `service` declares; that service need not be in the plan.
    Build {
        service: String,
        spec: BuildSpec,
        tag: String,
    },
}

/// One host-to-container port publication, on loopback unless the file names an address.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedPort {
    pub address: String,
    /// Empty when Docker picks a free port.
    pub host: String,
    pub container: String,
    pub protocol: &'static str,
}

impl PublishedPort {
    /// The `--publish` value.
    #[must_use]
    pub fn docker_value(&self) -> String {
        format!(
            "{}:{}:{}/{}",
            self.address, self.host, self.container, self.protocol
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectService {
    pub name: String,
    pub container: String,
    pub image: ProjectImage,
    pub spec: ServiceSpec,
    /// Dependencies this plan starts before the service.
    pub depends_on: BTreeMap<String, DependencySpec>,
    /// Derived names of the networks to join, in declaration-name order.
    pub networks: Vec<String>,
    pub ports: Vec<PublishedPort>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectNetwork {
    pub member: String,
    pub name: String,
    pub internal: bool,
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectVolume {
    pub member: String,
    pub name: String,
    pub labels: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectPlan {
    pub identity: ProjectIdentity,
    /// The resolved project name.
    pub name: String,
    /// Prefix of every derived object name, and the value of [`LABEL_PROJECT`].
    pub key: String,
    /// Digest of the document the plan was made from.
    pub digest: String,
    /// Every service to start, each after its dependencies.
    pub services: Vec<ProjectService>,
    pub networks: Vec<ProjectNetwork>,
    pub volumes: Vec<ProjectVolume>,
}

impl ProjectPlan {
    /// The derived volume name for a declared one.
    #[must_use]
    pub fn volume(&self, member: &str) -> Option<&ProjectVolume> {
        self.volumes.iter().find(|volume| volume.member == member)
    }

    /// Complete ownership labels for one object of this project.
    ///
    /// `created` is seconds since the epoch. An image passes a constant instead: its labels are
    /// part of its content, so a real time would mint a new image on every build.
    pub fn labels(
        &self,
        kind: ResourceKind,
        member: &str,
        created: &str,
    ) -> Result<BTreeMap<String, String>, LabelError> {
        let mut labels = BTreeMap::from([
            (LABEL_PROJECT.to_owned(), self.key.clone()),
            (LABEL_PROJECT_MEMBER.to_owned(), member.to_owned()),
        ]);
        labels.extend(
            ResourceLabels::new(
                &self.identity.registry,
                kind,
                &self.key,
                &self.digest,
                Scope::Stack,
                &self.identity.workspace,
                created,
                None,
            )?
            .to_map()
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
        );
        if kind == ResourceKind::Image {
            labels.insert(LABEL_TASK.into(), member.into());
        }
        Ok(labels)
    }
}

/// Resolve the project's name and key without planning its services, for `compose down`.
pub fn project_key(
    document: &ComposeDocument,
    identity: &ProjectIdentity,
) -> Result<(String, String), ComposeError> {
    let name = match identity.name.as_ref().or(document.name.as_ref()) {
        Some(name) => {
            let first = name.bytes().next();
            let valid = name.len() <= PROJECT_NAME_MAX
                && first.is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
                && name.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"_-".contains(&byte)
                });
            if !valid {
                return Err(invalid(
                    "name",
                    "a project name is 1-63 lowercase letters, digits, `-` or `_`, starting with a letter or digit",
                ));
            }
            name.clone()
        }
        None => default_name(&identity.workspace),
    };
    let mut hasher = Sha256::new();
    for part in [&identity.workspace_identity, &identity.file, &name] {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    let hash = format!("{:x}", hasher.finalize());
    let key = format!("bosn-p-{name}-{}", &hash[..12]);
    Ok((name, key))
}

/// The directory name reduced to the project-name alphabet, as Compose does.
fn default_name(workspace: &str) -> String {
    let base = workspace.rsplit(['/', '\\']).next().unwrap_or_default();
    let name: String = base
        .to_lowercase()
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || "_-".contains(*character))
        .collect();
    let name = name.trim_start_matches(['_', '-']);
    let name = &name[..name.len().min(PROJECT_NAME_MAX)];
    if name.is_empty() {
        "project".into()
    } else {
        name.into()
    }
}

/// Plan the services `target` needs, refusing anything a project run cannot honour.
pub fn plan_project(
    plan: &ComposePlan,
    identity: ProjectIdentity,
    target: ProjectTarget<'_>,
) -> Result<ProjectPlan, ComposeError> {
    let document = &plan.document;
    let (name, key) = project_key(document, &identity)?;
    let selected = select(document, target)?;
    let mut services = Vec::new();
    let mut networks = BTreeSet::new();
    let mut volumes = BTreeSet::new();
    for service in graph::start_order(&document.services)? {
        if !selected.contains(&service) {
            continue;
        }
        let planned = plan_service(document, &service, &key, &selected, target)?;
        networks.extend(joined_networks(&planned.spec));
        volumes.extend(planned.spec.mounts.iter().filter_map(|mount| match mount {
            MountSpec::Volume { source, .. } => Some(source.clone()),
            _ => None,
        }));
        services.push(planned);
    }
    let networks = networks
        .into_iter()
        .map(|member| {
            let path = format!("networks.{member}");
            let spec = document.networks.get(&member);
            Ok(ProjectNetwork {
                name: format!("{key}-{member}"),
                internal: spec.is_some_and(|spec| spec.internal == Some(true)),
                labels: resource_labels(spec, &path, "bridge")?,
                member,
            })
        })
        .collect::<Result<_, ComposeError>>()?;
    let volumes = volumes
        .into_iter()
        .map(|member| {
            let path = format!("volumes.{member}");
            Ok(ProjectVolume {
                name: format!("{key}-{member}"),
                labels: resource_labels(document.volumes.get(&member), &path, "local")?,
                member,
            })
        })
        .collect::<Result<_, ComposeError>>()?;
    Ok(ProjectPlan {
        identity,
        name,
        key,
        digest: plan.digest.clone(),
        services,
        networks,
        volumes,
    })
}

/// The target and everything it depends on. With no profile selected, a service in a profile
/// runs only when it is the target, or when it shares a profile with the target.
fn select(
    document: &ComposeDocument,
    target: ProjectTarget<'_>,
) -> Result<BTreeSet<String>, ComposeError> {
    let (mut pending, active): (Vec<&str>, &[String]) = match target {
        ProjectTarget::All => (
            document
                .services
                .iter()
                .filter(|(_, spec)| spec.profiles.is_empty())
                .map(|(name, _)| name.as_str())
                .collect(),
            &[],
        ),
        ProjectTarget::Service { name, .. } => {
            let spec = document.services.get(name).ok_or_else(|| {
                invalid(
                    format!("services.{name}"),
                    format!("the file declares no service {name:?}"),
                )
            })?;
            (vec![name], &spec.profiles)
        }
    };
    if pending.is_empty() {
        return Err(invalid(
            "services",
            "every service is in a profile; run one by name",
        ));
    }
    let mut selected = BTreeSet::new();
    while let Some(service) = pending.pop() {
        if !selected.insert(service.to_owned()) {
            continue;
        }
        for (dependency, condition) in &document.services[service].depends_on {
            let profiles = &document.services[dependency].profiles;
            if profiles.is_empty() || profiles.iter().any(|profile| active.contains(profile)) {
                pending.push(dependency);
            } else if condition.required {
                return Err(ComposeError::unsupported(
                    format!("services.{service}.depends_on.{dependency}"),
                    "the dependency is in a profile that is not active; profile selection is not supported",
                ));
            }
        }
    }
    Ok(selected)
}

fn plan_service(
    document: &ComposeDocument,
    name: &str,
    key: &str,
    selected: &BTreeSet<String>,
    target: ProjectTarget<'_>,
) -> Result<ProjectService, ComposeError> {
    let mut spec = document.services[name].clone();
    let path = format!("services.{name}");
    refuse_unhonoured(&spec, &path)?;
    let mut ports = published_ports(&spec.ports, &format!("{path}.ports"))?;
    if let ProjectTarget::Service { name: chosen, args } = target
        && chosen == name
    {
        // As in Compose, a one-off run publishes only its dependencies' ports, so it never
        // fights a running copy of the same service for one.
        ports.clear();
        if !args.is_empty() {
            spec.command = Some(args.to_vec());
        }
    }
    let networks = joined_networks(&spec)
        .into_iter()
        .map(|network| format!("{key}-{network}"))
        .collect();
    let depends_on = spec
        .depends_on
        .iter()
        .filter(|(dependency, _)| selected.contains(*dependency))
        .map(|(dependency, condition)| (dependency.clone(), condition.clone()))
        .collect();
    Ok(ProjectService {
        name: name.to_owned(),
        container: format!("{key}-{name}"),
        image: project_image(document, name, key),
        spec,
        depends_on,
        networks,
        ports,
    })
}

/// A service naming the `image` another service builds means that build, not a registry's.
fn project_image(document: &ComposeDocument, name: &str, key: &str) -> ProjectImage {
    let build = |service: &str, spec: &BuildSpec| ProjectImage::Build {
        service: service.to_owned(),
        spec: spec.clone(),
        tag: format!("bosn-compose/{key}-{}:latest", service.to_lowercase()),
    };
    let own = &document.services[name];
    if let Some(spec) = &own.build {
        return build(name, spec);
    }
    let reference = own.image.clone().unwrap_or_default();
    document
        .services
        .iter()
        .filter(|(_, other)| other.image.as_ref() == Some(&reference))
        .find_map(|(service, other)| other.build.as_ref().map(|spec| build(service, spec)))
        .unwrap_or(ProjectImage::Reference(reference))
}

fn joined_networks(spec: &ServiceSpec) -> BTreeSet<String> {
    if spec.networks.is_empty() {
        BTreeSet::from([DEFAULT_NETWORK.to_owned()])
    } else {
        spec.networks.clone()
    }
}

fn refuse_unhonoured(spec: &ServiceSpec, path: &str) -> Result<(), ComposeError> {
    if spec.container_name.is_some() {
        return Err(ComposeError::unsupported(
            format!("{path}.container_name"),
            "remove it; Bosn names containers per project so that two runs never collide",
        ));
    }
    if spec
        .restart
        .as_deref()
        .is_some_and(|restart| restart != "no")
    {
        return Err(ComposeError::unsupported(
            format!("{path}.restart"),
            "remove it or use \"no\"; Docker would revive the container after its run ended",
        ));
    }
    refuse_reserved(&spec.labels, &format!("{path}.labels"))
}

fn refuse_reserved(labels: &BTreeMap<String, String>, path: &str) -> Result<(), ComposeError> {
    for key in labels.keys() {
        if RESERVED_LABELS.iter().any(|prefix| {
            key.strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        }) {
            return Err(ComposeError::unsupported(
                format!("{path}.{key}"),
                "this label prefix records ownership and cannot be set by a file",
            ));
        }
    }
    Ok(())
}

/// Accept a plain project-owned volume or network, and return the caller's labels for it.
fn resource_labels(
    spec: Option<&ResourceSpec>,
    path: &str,
    driver: &str,
) -> Result<BTreeMap<String, String>, ComposeError> {
    let Some(spec) = spec else {
        return Ok(BTreeMap::new());
    };
    let refused = if spec.external {
        Some((
            "external",
            "Bosn runs only objects it creates and can remove; declare it without `external`",
        ))
    } else if spec.name.is_some() {
        Some(("name", "remove it; Bosn names objects per project"))
    } else if spec.driver.as_deref().is_some_and(|name| name != driver) {
        Some(("driver", "only Docker's default driver is supported"))
    } else if !spec.driver_opts.is_empty() {
        Some(("driver_opts", "driver options are not supported"))
    } else {
        None
    };
    if let Some((field, remedy)) = refused {
        return Err(ComposeError::unsupported(format!("{path}.{field}"), remedy));
    }
    refuse_reserved(&spec.labels, &format!("{path}.labels"))?;
    Ok(spec.labels.clone())
}

/// Parse `[[address:]host:]container[/protocol]`, each port a number or a range.
fn published_ports(ports: &[String], path: &str) -> Result<Vec<PublishedPort>, ComposeError> {
    ports
        .iter()
        .enumerate()
        .map(|(index, text)| {
            published_port(text).ok_or_else(|| {
                invalid(
                    format!("{path}[{index}]"),
                    format!("{text:?} is not [[address:]host:]container[/tcp|/udp]"),
                )
            })
        })
        .collect()
}

/// One entry of `ports`; also the grammar of a manifest stack's `ports` (#956).
pub(crate) fn published_port(text: &str) -> Option<PublishedPort> {
    let (rest, protocol) = match text.rsplit_once('/') {
        Some((rest, "tcp")) => (rest, "tcp"),
        Some((rest, "udp")) => (rest, "udp"),
        Some(_) => return None,
        None => (text, "tcp"),
    };
    let (host_part, container) = match rest.rsplit_once(':') {
        Some((host, container)) => (Some(host), container),
        None => (None, rest),
    };
    let (address, host) = match host_part.map(|part| (part, part.rsplit_once(':'))) {
        None => ("127.0.0.1", ""),
        Some((_, Some((address, host)))) => (address, host),
        Some((host, None)) => ("127.0.0.1", host),
    };
    let bare = address
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(address);
    let address: std::net::IpAddr = bare.parse().ok()?;
    let host_valid =
        port_range(host) || (host.is_empty() && host_part.is_none_or(|part| part.contains(':')));
    (port_range(container) && host_valid).then(|| PublishedPort {
        address: match address {
            std::net::IpAddr::V4(address) => address.to_string(),
            std::net::IpAddr::V6(address) => format!("[{address}]"),
        },
        host: host.to_owned(),
        container: container.to_owned(),
        protocol,
    })
}

fn port_range(text: &str) -> bool {
    let port = |text: &str| {
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse::<u16>().ok())
            .flatten()
            .filter(|port| *port != 0)
    };
    match text.split_once('-') {
        Some((first, last)) => matches!((port(first), port(last)), (Some(a), Some(b)) if a <= b),
        None => port(text).is_some(),
    }
}
