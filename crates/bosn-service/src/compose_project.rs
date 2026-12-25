//! Daemon-owned multi-service Compose projects (#931).
//!
//! [`bosn_core::compose::plan_project`] decides every name, label and order; this module does
//! the I/O. A project's objects are found again by their ownership labels alone, so a run that
//! died at any point is cleaned by the next run, by the next daemon ([`sweep_attached`]) or by
//! ordinary retention. No Compose text ever reaches Docker.

use crate::*;
use bosn_core::compose::{
    ComposePlan, ProjectIdentity, ProjectLifetime, ProjectPlan, ProjectTarget, plan_project,
    project_key,
};

mod client;
mod commands;
mod docker;
mod lifecycle;
mod lock;
mod sources;
mod teardown;
#[cfg(test)]
mod tests;

pub(crate) use lifecycle::VOLUME_RECORD;
pub(crate) use teardown::sweep_attached;

/// The request operation that submits one [`ComposeJobRequest`].
pub(crate) const OPERATION: u32 = 41;
/// The first daemon protocol that has [`OPERATION`].
const MIN_PROTOCOL: u32 = 6;
/// Largest Compose file a daemon reads.
const MAX_COMPOSE_FILE_BYTES: u64 = 1024 * 1024;

/// What to do with a project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ComposeAction {
    /// Start `service`'s dependencies, run it to its end, then remove everything but volumes.
    Run { service: String, args: Vec<String> },
    /// Start every service. Attached, the project ends with its job; detached, it stays.
    Up { detach: bool },
    /// Remove the project's containers and networks, and its named volumes when asked.
    Down { volumes: bool },
}

impl ComposeAction {
    pub(crate) fn wire(&self) -> u32 {
        match self {
            Self::Run { .. } => 1,
            Self::Up { detach: false } => 2,
            Self::Up { detach: true } => 3,
            Self::Down { volumes: false } => 4,
            Self::Down { volumes: true } => 5,
        }
    }

    pub(crate) fn from_wire(
        code: Option<u32>,
        service: String,
        args: Vec<String>,
    ) -> Result<Self, Error> {
        let action = match code {
            Some(1) if !service.is_empty() => return Ok(Self::Run { service, args }),
            Some(2) => Self::Up { detach: false },
            Some(3) => Self::Up { detach: true },
            Some(4) => Self::Down { volumes: false },
            Some(5) => Self::Down { volumes: true },
            _ => return Err(Error::Protocol("invalid compose action")),
        };
        if service.is_empty() && args.is_empty() {
            Ok(action)
        } else {
            Err(Error::Protocol("only compose run selects a service"))
        }
    }

    pub(crate) fn verb(&self) -> &'static str {
        match self {
            Self::Run { .. } => "run",
            Self::Up { .. } => "up",
            Self::Down { .. } => "down",
        }
    }
}

/// One project operation. The file is a name inside `directory`, which is the project root:
/// nothing a service mounts or builds may lie outside it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComposeJobRequest {
    pub directory: PathBuf,
    pub file: String,
    pub project: Option<String>,
    pub action: ComposeAction,
    pub deadline: Duration,
    pub output_limit: usize,
}

impl ComposeJobRequest {
    /// The scheduler key. Different commands never share one, so none supersedes another.
    pub(crate) fn key(&self) -> String {
        format!("compose-{}:{}", self.action.verb(), self.digest())
    }

    pub(crate) fn digest(&self) -> String {
        kernal_api::hash::blake3_bytes(format!("{self:?}").as_bytes())
            .to_hex()
            .to_string()
    }

    /// The name of its raw run log.
    pub(crate) fn log_name(&self) -> &'static str {
        match self.action {
            ComposeAction::Run { .. } => "compose-run",
            ComposeAction::Up { .. } => "compose-up",
            ComposeAction::Down { .. } => "compose-down",
        }
    }
}

/// Admit one operation. Running a service or a project holds a runner slot, as a task does;
/// `down` is short daemon work and must not wait behind them.
pub(crate) fn admit(
    jobs: &mut Jobs,
    requests: &mut BTreeMap<u64, SetupJobRequest>,
    request: ComposeJobRequest,
) -> Result<(u64, bool), Error> {
    let class = match request.action {
        ComposeAction::Run { .. } | ComposeAction::Up { .. } => jobs::JobClass::Runner,
        ComposeAction::Down { .. } => jobs::JobClass::Control,
    };
    let submission = jobs
        .submit_class(
            &request.directory.to_string_lossy(),
            &request.key(),
            &request.digest(),
            class,
        )
        .map_err(|_| Error::Protocol("compose job admission"))?;
    let id = match submission {
        Submission::Joined(id) => return Ok((id, false)),
        Submission::Started(id) | Submission::Queued(id) => id,
        Submission::Superseded { replacement, .. } => replacement,
    };
    if let ComposeAction::Run { args, .. } = &request.action {
        jobs.set_args(id, args.clone());
    }
    requests.insert(id, SetupJobRequest::Compose(request));
    Ok((id, true))
}

/// The daemon's answer to [`OPERATION`].
pub(crate) async fn submit(jobs: &JobActor, request: Request) -> ReplyWire {
    let lease =
        (request.follow_lease_ms != 0).then(|| Duration::from_millis(request.follow_lease_ms));
    let parsed = request
        .owner()
        .and_then(|owner| Ok((parse_compose_request_wire(request)?, owner)));
    let submitted = match parsed {
        Ok((request, owner)) => jobs.submit_followed(request, lease, owner).await,
        Err(error) => Err(error),
    };
    match submitted {
        Ok(id) => ReplyWire {
            code: 40,
            job_id: id,
            ..Default::default()
        },
        Err(_) => ReplyWire {
            code: 3,
            ..Default::default()
        },
    }
}

/// Run one admitted job against the host's Docker engine.
pub(crate) async fn run_job(
    request: ComposeJobRequest,
    registry: &RegistryActor,
    runners: Option<&runners::Runners>,
    cancellation: &async_engine::CancellationToken,
    logs: &JobLogSink,
) -> Result<String, String> {
    let context = ProjectContext {
        engine: &DockerEngine::docker(),
        registry,
        limits: container_limits(runners),
        cancellation,
        logs,
        deadline: Instant::now() + request.deadline,
        output_limit: request.output_limit,
    };
    execute(&context, request).await
}

/// Everything one project operation borrows from its job.
pub(crate) struct ProjectContext<'a> {
    pub engine: &'a DockerEngine,
    pub registry: &'a RegistryActor,
    pub limits: Vec<String>,
    pub cancellation: &'a async_engine::CancellationToken,
    pub logs: &'a JobLogSink,
    pub deadline: Instant,
    pub output_limit: usize,
}

impl ProjectContext<'_> {
    pub(super) async fn say(&self, line: impl Into<String>) -> Result<(), String> {
        self.logs
            .send(format!("[compose] {}", line.into()))
            .await
            .map_err(|_| "compose log consumer closed".to_owned())
    }

    pub(super) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Fail once the job was cancelled or ran out of time.
    pub(super) fn check(&self) -> Result<(), String> {
        if self.cancellation.is_cancelled() {
            Err("compose project was cancelled".into())
        } else if self.remaining().is_zero() {
            Err("compose project exceeded its deadline".into())
        } else {
            Ok(())
        }
    }
}

/// CPU and memory flags for each container: the per-slot quota of the task lane.
fn container_limits(runners: Option<&runners::Runners>) -> Vec<String> {
    let Some(capacity) = runners.map(runners::Runners::capacity) else {
        return Vec::new();
    };
    let mut limits = Vec::new();
    if capacity.cpus_per_slot > 0.0 {
        limits.push(format!("--cpus={}", capacity.cpus_per_slot));
    }
    if let Some(memory) = capacity.memory_per_slot {
        limits.push(format!("--memory={memory}"));
        limits.push(format!("--memory-swap={memory}"));
    }
    limits
}

/// Run one project operation to its end.
async fn execute(
    context: &ProjectContext<'_>,
    request: ComposeJobRequest,
) -> Result<String, String> {
    let registry = context
        .registry
        .status()
        .await
        .map_err(|error| format!("registry unavailable: {error}"))?
        .registry_id;
    let ComposeJobRequest {
        directory,
        file,
        project,
        action,
        ..
    } = request;
    let source =
        async_engine::launch_blocking(move || sources::load(&directory, &file, registry, project))
            .await
            .map_err(|_| "compose file reader stopped".to_owned())??;
    let (name, key) =
        project_key(&source.plan.document, &source.identity).map_err(|error| error.to_string())?;
    let _lock = lock::ProjectLock::acquire(&key)?;
    let objects = teardown::ProjectObjects {
        engine: context.engine,
        registry: &source.identity.registry,
        key: &key,
    };
    match action {
        ComposeAction::Down { volumes } => {
            let removed = objects.remove(volumes).await?;
            Ok(format!("compose project {name} is down: {removed}"))
        }
        ComposeAction::Run { service, args } => {
            let project = source.project(ProjectTarget::Service {
                name: &service,
                args: &args,
            })?;
            if objects.any_detached().await? {
                return Err(format!(
                    "compose project {name} is up; run `bosn compose down` first, or use another --project"
                ));
            }
            lifecycle::run_service(context, &project, &objects, &service).await
        }
        ComposeAction::Up { detach } => {
            let project = source.project(ProjectTarget::All)?;
            lifecycle::up(context, &project, &objects, detach).await
        }
    }
}
