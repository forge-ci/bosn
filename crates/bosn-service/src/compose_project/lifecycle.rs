//! Starting a project's services in dependency order, following them, and always cleaning up.

use super::docker::{control, follow, progress, require};
use super::sources::Project;
use super::teardown::ProjectObjects;
use super::*;
/// Record namespace of a project's named volumes in the registry.
pub(crate) const VOLUME_RECORD: &str = "compose-volume:";

use bosn_core::compose::{DependencySpec, LABEL_PROJECT, ProjectImage, ProjectService};

const HEALTH_POLL: Duration = Duration::from_millis(500);
/// Lines of a failed service's own output shown with the failure.
const FAILURE_LOG_LINES: &str = "50";
/// How often a quiet attached project tells the scheduler that it is not stalled.
const FOLLOW_HEARTBEAT: Duration = Duration::from_secs(30);

/// `docker container inspect --format {{json .State}}`, parsed at the boundary.
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ContainerState {
    status: String,
    exit_code: i32,
    #[serde(default)]
    health: Option<Health>,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Health {
    status: String,
}

impl ContainerState {
    fn finished(&self) -> bool {
        matches!(self.status.as_str(), "exited" | "dead")
    }
}

/// What a wait needs of a service before it is over.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Condition {
    Started,
    Healthy,
    Completed,
    /// Healthy when it has a healthcheck; otherwise running, or finished successfully.
    Ready,
}

impl Condition {
    fn of(dependency: &DependencySpec) -> Self {
        match dependency.condition.as_str() {
            "service_healthy" => Self::Healthy,
            "service_completed_successfully" => Self::Completed,
            _ => Self::Started,
        }
    }

    /// `Ok(true)` once met, `Err` once it never can be.
    fn met(self, state: &ContainerState) -> Result<bool, String> {
        let health = state.health.as_ref().map(|health| health.status.as_str());
        match (self, health) {
            (Self::Started, _) => Ok(true),
            (Self::Completed, _) if !state.finished() => Ok(false),
            (Self::Completed | Self::Ready, _) if state.finished() => match state.exit_code {
                0 => Ok(true),
                code => Err(format!("exited with {code}")),
            },
            (_, _) if state.finished() => Err(format!(
                "exited with {} before it was healthy",
                state.exit_code
            )),
            (Self::Healthy, None) => {
                Err("declares no healthcheck, and neither does its image".into())
            }
            (_, Some("unhealthy")) => Err("is unhealthy".into()),
            (_, Some(status)) => Ok(status == "healthy"),
            (_, None) => Ok(state.status == "running"),
        }
    }
}

/// One service's output being streamed.
type Following<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

struct Session<'a> {
    context: &'a ProjectContext<'a>,
    project: &'a Project,
    objects: &'a ProjectObjects<'a>,
    /// Image ID by service.
    images: BTreeMap<String, String>,
    lifetime: ProjectLifetime,
}

/// Start `target`'s dependencies, run it to its end and return its outcome. The project's
/// containers and networks are gone when this returns, unless the error says otherwise.
pub(super) async fn run_service(
    context: &ProjectContext<'_>,
    project: &Project,
    objects: &ProjectObjects<'_>,
    target: &str,
) -> Result<String, String> {
    let result = async {
        let session =
            Session::prepare(context, project, objects, ProjectLifetime::Attached).await?;
        let service = project
            .plan
            .services
            .iter()
            .find(|service| service.name == target)
            .ok_or("the target service was not planned")?;
        for dependency in &project.plan.services {
            if dependency.name != target {
                session.start(dependency).await?;
            }
        }
        session.wait_for_dependencies(service).await?;
        session.create(service).await?;
        context.say(format!("running {target}")).await?;
        let attach =
            Vec::from(["container", "start", "--attach", &service.container].map(String::from));
        follow(context, &attach, |event| event).await?;
        // `docker start` also exits non-zero for its own failures, so ask for the real status.
        match session.state(service).await? {
            state if !state.finished() => Err(format!("compose service {target} did not start")),
            ContainerState { exit_code: 0, .. } => {
                Ok(format!("compose service {target} succeeded"))
            }
            state => Err(format!(
                "compose service exited with {}: {target}",
                state.exit_code
            )),
        }
    }
    .await;
    clean_up(objects, result).await
}

/// Start every service and wait until each is ready. Attached, follow their output until they
/// all end or the job does, then clean up; detached, leave them running.
pub(super) async fn up(
    context: &ProjectContext<'_>,
    project: &Project,
    objects: &ProjectObjects<'_>,
    detach: bool,
) -> Result<String, String> {
    let lifetime = if detach {
        ProjectLifetime::Detached
    } else {
        ProjectLifetime::Attached
    };
    let result = async {
        let session = Session::prepare(context, project, objects, lifetime).await?;
        for service in &project.plan.services {
            session.start(service).await?;
        }
        for service in &project.plan.services {
            session.wait(service, Condition::Ready).await?;
        }
        context
            .say(format!("project {} is up", project.plan.name))
            .await?;
        if !detach {
            session.follow_all().await?;
        }
        Ok(format!(
            "compose project {}: {} service(s)",
            project.plan.name,
            project.plan.services.len()
        ))
    }
    .await;
    if detach && result.is_ok() {
        result
    } else {
        clean_up(objects, result).await
    }
}

async fn clean_up(
    objects: &ProjectObjects<'_>,
    result: Result<String, String>,
) -> Result<String, String> {
    match (objects.remove(false).await, result) {
        (Ok(_), result) => result,
        (Err(cleanup), result) => {
            daemon_log!("bosn compose: project {} cleanup: {cleanup}", objects.key);
            // The service's own outcome leads, so its exit status still reaches the caller.
            let outcome = result.unwrap_or_else(|error| error);
            Err(format!(
                "{outcome}; cleanup failed and will be retried by the next run, daemon start or retention pass: {cleanup}"
            ))
        }
    }
}

fn epoch_seconds() -> Result<String, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs().to_string())
        .map_err(|_| "system clock is before the epoch".into())
}

impl<'a> Session<'a> {
    /// Resolve images, clear what an earlier run left, and create volumes and networks.
    async fn prepare(
        context: &'a ProjectContext<'a>,
        project: &'a Project,
        objects: &'a ProjectObjects<'a>,
        lifetime: ProjectLifetime,
    ) -> Result<Self, String> {
        let mut session = Self {
            context,
            project,
            objects,
            images: BTreeMap::new(),
            lifetime,
        };
        session.resolve_images().await?;
        context.check()?;
        session.objects.remove(false).await?;
        session.create_volumes().await?;
        for network in &project.plan.networks {
            context.check()?;
            let args = commands::create_network(project, network, &epoch_seconds()?)?;
            require(context.engine, &args).await?;
        }
        Ok(session)
    }

    async fn resolve_images(&mut self) -> Result<(), String> {
        let context = self.context;
        let mut resolved: BTreeMap<&str, String> = BTreeMap::new();
        for service in &self.project.plan.services {
            context.check()?;
            let (ProjectImage::Build { tag: name, .. } | ProjectImage::Reference(name)) =
                &service.image;
            let id = match resolved.get(name.as_str()) {
                Some(id) => id.clone(),
                None => self.resolve_image(&service.image).await?,
            };
            resolved.insert(name, id.clone());
            self.images.insert(service.name.clone(), id);
        }
        Ok(())
    }

    async fn resolve_image(&self, image: &ProjectImage) -> Result<String, String> {
        let context = self.context;
        match image {
            ProjectImage::Build { service, tag, .. } => {
                let paths = self
                    .project
                    .builds
                    .get(service)
                    .ok_or("build paths were not resolved")?;
                context.say(format!("building {service}")).await?;
                let args = commands::build(self.project, service, tag, paths)?;
                progress(context, &args).await?;
                image_id(context.engine, tag)
                    .await?
                    .ok_or_else(|| format!("the image built for {service} is missing"))
            }
            ProjectImage::Reference(reference) => {
                if let Some(id) = image_id(context.engine, reference).await? {
                    return Ok(id);
                }
                context.say(format!("pulling {reference}")).await?;
                progress(context, &["image".into(), "pull".into(), reference.clone()]).await?;
                image_id(context.engine, reference)
                    .await?
                    .ok_or_else(|| format!("the pulled image {reference} is missing"))
            }
        }
    }

    /// Create the named volumes, or reuse this project's own from an earlier run.
    async fn create_volumes(&self) -> Result<(), String> {
        let plan = &self.project.plan;
        let mut records = Vec::new();
        for volume in &plan.volumes {
            self.context.check()?;
            // Docker leaves an existing volume and its labels as they are, so ask whose it is.
            let args = commands::create_volume(self.project, volume, &epoch_seconds()?)?;
            require(self.context.engine, &args).await?;
            self.prove_volume(&volume.name).await?;
            records.push(ManifestVolumeResource {
                seed_name: None,
                id: format!("{VOLUME_RECORD}{}", volume.name),
                name: volume.name.clone(),
                stack: plan.key.clone(),
                generation: plan.digest.clone(),
                scope: Scope::Stack,
                workspace: plan.identity.workspace.clone(),
                retention: Retention::Warm,
                target: String::new(),
                labels: BTreeMap::new(),
            });
        }
        if records.is_empty() {
            return Ok(());
        }
        // Recording the use is what keeps a volume in daily use out of age-based retention.
        self.context
            .registry
            .manifest_volume_command(manifest_volume_registry::Command::RecordVolumes(records))
            .await
            .map(drop)
            .map_err(|error| format!("compose volumes were not recorded: {error}"))
    }

    async fn prove_volume(&self, name: &str) -> Result<(), String> {
        let args = Vec::from(
            ["volume", "inspect", "--format", "{{json .Labels}}", name].map(String::from),
        );
        let labels: Option<BTreeMap<String, String>> =
            serde_json::from_str(&require(self.context.engine, &args).await?)
                .map_err(|error| format!("volume {name} labels are unreadable: {error}"))?;
        let labels = labels.unwrap_or_default();
        let plan = &self.project.plan;
        let ours = labels.get(LABEL_PROJECT) == Some(&plan.key)
            && labels.get(bosn_core::LABEL_REGISTRY) == Some(&plan.identity.registry);
        if ours {
            Ok(())
        } else {
            Err(format!(
                "volume {name} exists but does not belong to this project"
            ))
        }
    }

    async fn start(&self, service: &ProjectService) -> Result<(), String> {
        self.wait_for_dependencies(service).await?;
        self.create(service).await?;
        self.context
            .say(format!("starting {}", service.name))
            .await?;
        let args = Vec::from(["container", "start", &service.container].map(String::from));
        require(self.context.engine, &args).await.map(drop)
    }

    async fn create(&self, service: &ProjectService) -> Result<(), String> {
        self.context.check()?;
        let image = self
            .images
            .get(&service.name)
            .ok_or("service image was not resolved")?;
        let args = commands::create_container(
            self.project,
            service,
            image,
            &self.context.limits,
            self.lifetime,
            &epoch_seconds()?,
        )?;
        require(self.context.engine, &args).await?;
        for network in service.networks.iter().skip(1) {
            require(self.context.engine, &commands::connect(service, network)).await?;
        }
        // A volume removed since it was proven would be recreated here without any labels.
        for mount in &service.spec.mounts {
            if let bosn_core::MountSpec::Volume { source, .. } = mount
                && let Some(volume) = self.project.plan.volume(source)
            {
                self.prove_volume(&volume.name).await?;
            }
        }
        Ok(())
    }

    async fn wait_for_dependencies(&self, service: &ProjectService) -> Result<(), String> {
        for (name, dependency) in &service.depends_on {
            let target = self
                .project
                .plan
                .services
                .iter()
                .find(|candidate| candidate.name == *name)
                .ok_or("a dependency was not planned")?;
            match self.wait(target, Condition::of(dependency)).await {
                Err(error) if !dependency.required => {
                    self.context.check()?;
                    self.context
                        .say(format!("continuing without optional {name}: {error}"))
                        .await?;
                }
                result => result?,
            }
        }
        Ok(())
    }

    async fn wait(&self, service: &ProjectService, condition: Condition) -> Result<(), String> {
        let mut announced = false;
        loop {
            self.context.check()?;
            let state = self.state(service).await?;
            match condition.met(&state) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(reason) => {
                    self.show_failure(service).await;
                    return Err(format!("compose service {} {reason}", service.name));
                }
            }
            if !announced {
                self.context
                    .say(format!("waiting for {}", service.name))
                    .await?;
                announced = true;
            }
            self.context.logs.activity().await?;
            async_engine::sleep(HEALTH_POLL).await;
        }
    }

    async fn state(&self, service: &ProjectService) -> Result<ContainerState, String> {
        let args = Vec::from(
            [
                "container",
                "inspect",
                "--format",
                "{{json .State}}",
                &service.container,
            ]
            .map(String::from),
        );
        serde_json::from_str(&require(self.context.engine, &args).await?)
            .map_err(|error| format!("state of {} is unreadable: {error}", service.name))
    }

    /// Show the end of a failed dependency's output; the failure itself is reported anyway.
    async fn show_failure(&self, service: &ProjectService) {
        let args = Vec::from(
            [
                "container",
                "logs",
                "--tail",
                FAILURE_LOG_LINES,
                &service.container,
            ]
            .map(String::from),
        );
        if let Ok(result) = control(self.context.engine, &args).await {
            for bytes in [result.stdout, result.stderr] {
                let mut prefix = LinePrefix::new(&service.name);
                let event = EngineEvent::Stderr(prefix.apply(&bytes));
                let _ = forward_engine_event(self.context.logs, event).await;
            }
        }
    }

    /// Stream every service's output, each line under its name, until all of them end.
    async fn follow_all(&self) -> Result<(), String> {
        let mut following: Vec<Following<'_>> = Vec::new();
        for service in &self.project.plan.services {
            let args =
                Vec::from(["container", "logs", "--follow", &service.container].map(String::from));
            let mut stdout = LinePrefix::new(&service.name);
            let mut stderr = LinePrefix::new(&service.name);
            following.push(Box::pin(async move {
                follow(self.context, &args, move |event| match event {
                    EngineEvent::Stdout(bytes) => EngineEvent::Stdout(stdout.apply(&bytes)),
                    EngineEvent::Stderr(bytes) => EngineEvent::Stderr(stderr.apply(&bytes)),
                })
                .await
                .map(drop)
            }));
        }
        let mut all = std::pin::pin!(join_all(following));
        loop {
            match async_engine::timeout(FOLLOW_HEARTBEAT, all.as_mut()).await {
                Ok(result) => return result,
                Err(_) => self.context.logs.activity().await?,
            }
        }
    }
}

/// Drive every future to its end, then report the first failure.
async fn join_all(mut pending: Vec<Following<'_>>) -> Result<(), String> {
    let mut outcome = Ok(());
    std::future::poll_fn(|task| {
        pending.retain_mut(|future| match future.as_mut().poll(task) {
            std::task::Poll::Ready(result) => {
                if outcome.is_ok() {
                    outcome = result;
                }
                false
            }
            std::task::Poll::Pending => true,
        });
        if pending.is_empty() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    })
    .await;
    outcome
}

/// The local image ID for a reference, or `None` when Docker does not have it.
async fn image_id(engine: &DockerEngine, reference: &str) -> Result<Option<String>, String> {
    let args = Vec::from(["image", "inspect", "--format", "{{.Id}}", reference].map(String::from));
    let result = control(engine, &args).await?;
    if result.reports_missing() {
        return Ok(None);
    }
    let id = String::from_utf8_lossy(&result.stdout).trim().to_owned();
    if result.ok() && id.starts_with("sha256:") {
        Ok(Some(id))
    } else {
        Err(format!(
            "image {reference} could not be inspected: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ))
    }
}

/// Prefix each line of a chunked stream with its service's name.
struct LinePrefix {
    prefix: Vec<u8>,
    at_start: bool,
}

impl LinePrefix {
    fn new(service: &str) -> Self {
        Self {
            prefix: format!("{service} | ").into_bytes(),
            at_start: true,
        }
    }

    fn apply(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut output = Vec::with_capacity(bytes.len() + self.prefix.len());
        for line in bytes.split_inclusive(|byte| *byte == b'\n') {
            if self.at_start {
                output.extend_from_slice(&self.prefix);
            }
            output.extend_from_slice(line);
            self.at_start = line.ends_with(b"\n");
        }
        output
    }
}

#[cfg(test)]
#[path = "tests/lifecycle.rs"]
mod tests;
