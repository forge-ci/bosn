//! Published ports of a manifest stack's long-lived container (#956): what Docker bound, and what
//! happens when a declared host port is taken.
//!
//! A changed stack gets its new container before the previous one is retired, so a fixed port is
//! normally still held by this same stack. That container is stopped first, under the rule for
//! retired generations (#383): only when no task or lease uses it. Any other holder is named and
//! left alone.

use crate::*;
use bosn_core::manifest::StackPort;
use bosn_registry::SupersededContainer;
use bosn_setup::{SetupEnsureError, SetupPortFailure};

const ENGINE_DEADLINE: Duration = Duration::from_secs(30);
const ENGINE_OUTPUT: usize = 256 * 1024;
/// More previous containers than this cannot each hold one of a stack's ports.
const MAX_HANDOVERS: usize = 64;

/// One live host binding of a stack's container, as Docker reports it.
#[derive(Clone, Eq, Message, Ord, PartialEq, PartialOrd, serde::Deserialize, serde::Serialize)]
pub struct PublishedPort {
    #[prost(string, tag = "1")]
    pub stack: String,
    #[prost(string, tag = "2")]
    pub host_ip: String,
    #[prost(uint32, tag = "3")]
    pub host_port: u32,
    #[prost(uint32, tag = "4")]
    pub container_port: u32,
    #[prost(string, tag = "5")]
    pub protocol: String,
}

impl std::fmt::Display for PublishedPort {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let host = if self.host_ip.contains(':') {
            format!("[{}]", self.host_ip)
        } else {
            self.host_ip.clone()
        };
        write!(
            formatter,
            "{}: {host}:{} -> {}/{}",
            self.stack, self.host_port, self.container_port, self.protocol
        )
    }
}

/// The job log lines that announce `ports`.
pub(crate) fn lines(ports: &[PublishedPort]) -> Vec<String> {
    ports.iter().map(|port| format!("[ports] {port}")).collect()
}

/// Said by a per-run task of a stack that declares ports, so a server started there is not
/// mistaken for a published one.
pub(crate) async fn send_per_run_notice(
    stack: &str,
    logs: &async_engine::Sender<String>,
) -> Result<(), String> {
    logs.send(format!(
        "[ports] stack {stack}: ports are not published for this per-run task; \
         set keep = true on the task to run it in the stack's container"
    ))
    .await
    .map_err(|_| "manifest app task log consumer closed".to_owned())
}

/// `generation` with the declared ports folded in. A stack without ports keeps the generation,
/// and so the container, it had before ports existed.
pub(crate) fn generation(generation: String, ports: &[StackPort]) -> String {
    if ports.is_empty() {
        return generation;
    }
    let mut values: Vec<String> = ports.iter().map(StackPort::docker_value).collect();
    values.sort_unstable();
    let mut hasher = Sha256Hasher::new();
    manifest_generation_field(&mut hasher, b"bosn-manifest-ports-v1");
    manifest_generation_field(&mut hasher, generation.as_bytes());
    for value in values {
        manifest_generation_field(&mut hasher, value.as_bytes());
    }
    format!("sha256:{}", hasher.finalize())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct HostBinding {
    host_ip: String,
    host_port: String,
}

/// Parse Docker's `NetworkSettings.Ports`, sorted by container port.
fn parse_live(stack: &str, json: &str) -> Result<Vec<PublishedPort>, String> {
    let invalid = || "Docker reported invalid published ports".to_owned();
    let map: Option<BTreeMap<String, Option<Vec<HostBinding>>>> =
        serde_json::from_str(json.trim()).map_err(|_| invalid())?;
    let mut ports = Vec::new();
    for (target, bindings) in map.unwrap_or_default() {
        let (container, protocol) = target.split_once('/').ok_or_else(invalid)?;
        // An exposed port without a host binding is `null`.
        for binding in bindings.unwrap_or_default() {
            ports.push(PublishedPort {
                stack: stack.to_owned(),
                host_ip: binding.host_ip,
                host_port: binding.host_port.parse().map_err(|_| invalid())?,
                container_port: container.parse().map_err(|_| invalid())?,
                protocol: protocol.to_owned(),
            });
        }
    }
    ports.sort_by(|left, right| (left.container_port, left).cmp(&(right.container_port, right)));
    Ok(ports)
}

async fn docker(engine: &DockerEngine, args: &[&str]) -> Result<CommandResult, String> {
    engine
        .with_args(args)
        .capture_async(RunOptions::bounded(ENGINE_DEADLINE, ENGINE_OUTPUT))
        .await
        .map_err(|_| "Docker did not answer a published-port query".to_owned())
}

/// The bindings of the running `container`, read back because Docker picks a new free port every
/// time a container starts.
///
/// A failed bind also makes Docker drop the container's network for good: it starts later, but
/// unconnected and without ports (Docker 29.7.2). Connecting it again binds the ports.
pub(crate) async fn observe(
    engine: &DockerEngine,
    stack: &str,
    container: &str,
    declared: &[StackPort],
) -> Result<Vec<PublishedPort>, String> {
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let ports = read_live(engine, stack, container).await?;
    if ports.len() >= declared.len() {
        return Ok(ports);
    }
    let connected = docker(engine, &["network", "connect", "bridge", container]).await?;
    let ports = read_live(engine, stack, container).await?;
    if connected.ok() && ports.len() >= declared.len() {
        return Ok(ports);
    }
    let wanted: Vec<String> = declared.iter().map(StackPort::docker_value).collect();
    Err(format!(
        "container {container} runs, but Docker did not publish {}; free its host ports, or stop \
         the container, and retry",
        wanted.join(", ")
    ))
}

async fn read_live(
    engine: &DockerEngine,
    stack: &str,
    container: &str,
) -> Result<Vec<PublishedPort>, String> {
    let format = "{{json .NetworkSettings.Ports}}";
    let result = docker(
        engine,
        &["container", "inspect", "--format", format, container],
    )
    .await?;
    if !result.ok() {
        return Err(format!("published ports of {container} could not be read"));
    }
    parse_live(stack, &String::from_utf8_lossy(&result.stdout))
}

/// [`observe`], with the result in the ensure job's log.
pub(crate) async fn observe_logged(
    engine: &DockerEngine,
    stack: &str,
    container: &str,
    declared: &[StackPort],
    logs: &async_engine::Sender<String>,
) -> Result<Vec<PublishedPort>, String> {
    let ports = observe(engine, stack, container, declared).await?;
    for line in lines(&ports) {
        logs.send(line)
            .await
            .map_err(|_| "manifest log consumer closed".to_owned())?;
    }
    Ok(ports)
}

/// Settles a stack container's failure to bind a declared host port.
pub(crate) struct PortHandover<'a> {
    pub(crate) engine: &'a DockerEngine,
    pub(crate) registry: &'a RegistryActor,
    pub(crate) workspace: &'a Path,
    pub(crate) stack: &'a str,
}

impl PortHandover<'_> {
    /// `Ok(line)` after stopping this stack's own previous container, when starting again is
    /// worthwhile; `Err` with the whole story otherwise.
    pub(crate) async fn settle(&self, failure: &SetupPortFailure) -> Result<String, String> {
        self.remove_never_started(&failure.container).await;
        self.release(failure).await
    }

    async fn release(&self, failure: &SetupPortFailure) -> Result<String, String> {
        if !failure.in_use {
            return Err(failure.to_string());
        }
        let holders = self.holders(&failure.port).await.unwrap_or_default();
        let workspace = self.workspace.to_string_lossy();
        for holder in &holders {
            let Some(previous) = self
                .registry
                .superseded_manifest_container(
                    workspace.clone().into_owned(),
                    self.stack.to_owned(),
                    holder.clone(),
                )
                .await
                .map_err(|error| format!("{failure}; its holder could not be checked: {error}"))?
            else {
                continue;
            };
            return self.stop_previous(failure, previous).await;
        }
        let held = match holders.first() {
            Some(holder) => format!(" (held by container {holder})"),
            None => String::new(),
        };
        Err(format!(
            "{failure}{held}; free it, or publish \"{}\" alone and let Docker choose a free host port",
            failure.port.container
        ))
    }

    async fn stop_previous(
        &self,
        failure: &SetupPortFailure,
        previous: SupersededContainer,
    ) -> Result<String, String> {
        let name = previous.container.name.clone();
        if previous.busy {
            return Err(format!(
                "{failure} (held by container {name}, the previous container of stack {}, \
                 where a task is still running); let that task end or cancel it, then retry",
                self.stack
            ));
        }
        gc_apply::stop_proven_container(
            self.engine,
            &previous.container,
            "1",
            SETUP_GC_ENGINE_DEADLINE,
        )
        .await
        .map_err(|error| {
            format!("{failure}; its previous container {name} did not stop: {error}")
        })?;
        Ok(format!(
            "[ports] stopped {name}, the previous container of stack {}, to free host port {}",
            self.stack,
            failure.port.host_label()
        ))
    }

    /// Running containers whose live binding overlaps `port`.
    async fn holders(&self, port: &StackPort) -> Result<Vec<String>, String> {
        let filter = format!(
            "publish={}/{}",
            port.host.unwrap_or_default(),
            port.protocol
        );
        let listed = docker(
            self.engine,
            &["container", "ls", "--quiet", "--filter", &filter],
        )
        .await?;
        let ids = String::from_utf8_lossy(&listed.stdout).into_owned();
        let mut args = vec![
            "container",
            "inspect",
            "--format",
            "{{.Name}}\t{{json .NetworkSettings.Ports}}",
        ];
        args.extend(ids.split_whitespace());
        if args.len() == 4 {
            return Ok(Vec::new());
        }
        let inspected = docker(self.engine, &args).await?;
        Ok(String::from_utf8_lossy(&inspected.stdout)
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .filter(|(_, json)| {
                parse_live("", json).is_ok_and(|live| live.iter().any(|live| overlaps(port, live)))
            })
            .map(|(name, _)| name.trim_start_matches('/').to_owned())
            .collect())
    }

    /// Docker leaves the container it could not start in `created`, without the network it had.
    /// The registry never recorded it, so nothing would reclaim it, and a retry needs a new one.
    /// A container that ever ran has state worth keeping; [`observe`] reconnects it once it runs.
    async fn remove_never_started(&self, container: &str) {
        let format = "{{.State.Running}} {{.State.StartedAt}}";
        let Ok(result) = docker(
            self.engine,
            &["container", "inspect", "--format", format, container],
        )
        .await
        else {
            return;
        };
        if never_started(&String::from_utf8_lossy(&result.stdout))
            // Without --force Docker refuses one that a concurrent job has just started.
            && !docker(self.engine, &["container", "rm", container])
                .await
                .is_ok_and(|removed| removed.ok())
        {
            daemon_log!("bosn ports: container {container} never started and was not removed");
        }
    }
}

fn never_started(state: &str) -> bool {
    state.trim().starts_with("false 0001-01-01T")
}

fn overlaps(port: &StackPort, live: &PublishedPort) -> bool {
    let Ok(address) = live.host_ip.parse::<std::net::IpAddr>() else {
        return false;
    };
    port.host.map(u32::from) == Some(live.host_port)
        && port.protocol.as_str() == live.protocol
        && (address == port.address || address.is_unspecified() || port.address.is_unspecified())
}

/// What one settled port failure means for the attempt that hit it.
pub(crate) enum Next {
    Retry(String),
    Fail(String),
}

/// Retry while `handover` frees ports; every other error is final.
pub(crate) async fn next_attempt(
    handover: &PortHandover<'_>,
    attempts: &mut usize,
    error: SetupEnsureError,
) -> Next {
    let SetupEnsureError::Port(failure) = error else {
        return Next::Fail(error.to_string());
    };
    *attempts += 1;
    match handover.settle(&failure).await {
        Ok(line) if *attempts <= MAX_HANDOVERS => Next::Retry(line),
        Ok(_) => Next::Fail(failure.to_string()),
        Err(message) => Next::Fail(message),
    }
}

/// Ensure the stack container for a `keep = true` task and report its ports on the task's job.
pub(crate) async fn ensure_for_task(
    engine: &DockerEngine,
    setup: CoreSetupEnsureRequest<'_>,
    stack: &str,
    session: &dyn ManifestAppTaskSessionRecorder,
) -> Result<SetupEnsureResult, String> {
    let mut attempts = 0;
    let ensured = loop {
        let request = CoreSetupEnsureRequest {
            plan: setup.plan,
            workspace_root: setup.workspace_root.clone(),
            prepared_image: setup.prepared_image,
            options: setup.options,
            cancellation: setup.cancellation,
            events: setup.events,
        };
        let error = match ensure_setup_app(engine, request).await {
            Ok(ensured) => break ensured,
            Err(error) => error,
        };
        let (registry, _) = match &error {
            SetupEnsureError::Port(_) => session.registry_authority()?,
            _ => return Err(error.to_string()),
        };
        let handover = PortHandover {
            engine,
            registry,
            workspace: &setup.plan.workspace_root,
            stack,
        };
        match next_attempt(&handover, &mut attempts, error).await {
            Next::Retry(line) => session.published_ports(Vec::new(), vec![line]).await?,
            Next::Fail(message) => return Err(message),
        }
    };
    let declared = &setup.plan.published_ports;
    let ports = observe(engine, stack, &ensured.container_name, declared).await?;
    if !ports.is_empty() {
        let lines = lines(&ports);
        session.published_ports(ports, lines).await?;
    }
    Ok(ensured)
}

#[cfg(test)]
#[path = "published_ports_tests.rs"]
mod tests;
