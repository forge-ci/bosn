//! Finding a project's objects by their ownership labels, and removing them in order.

use super::docker::{control, require};
use super::*;
use bosn_core::compose::{LABEL_PROJECT, LABEL_PROJECT_LIFETIME};
use bosn_core::{LABEL_KIND, LABEL_REGISTRY};

/// Seconds a container has to exit on its own once asked to stop.
const STOP_GRACE_SECS: &str = "10";
const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_secs(1);

/// Every Docker object carrying one project's exact ownership labels.
///
/// Docker applies the filters itself, and each object is then removed by its immutable ID, so
/// nothing of another project, registry or tool can be reached from here.
pub(super) struct ProjectObjects<'a> {
    pub(super) engine: &'a DockerEngine,
    pub(super) registry: &'a str,
    pub(super) key: &'a str,
}

impl ProjectObjects<'_> {
    fn filters(&self, kind: &str) -> [String; 6] {
        [
            "--filter".into(),
            format!("label={LABEL_REGISTRY}={}", self.registry),
            "--filter".into(),
            format!("label={LABEL_PROJECT}={}", self.key),
            "--filter".into(),
            format!("label={LABEL_KIND}={kind}"),
        ]
    }

    async fn list(&self, command: &[&str], kind: &str) -> Result<Vec<String>, String> {
        let mut args: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        args.extend(self.filters(kind));
        lines(self.engine, &args).await
    }

    /// Newest first, which is the reverse of the order they were created in.
    async fn containers(&self) -> Result<Vec<String>, String> {
        self.list(&["ps", "-a", "-q", "--no-trunc"], "container")
            .await
    }

    pub(super) async fn any_detached(&self) -> Result<bool, String> {
        let mut args = Vec::from(["ps", "-a", "-q", "--no-trunc"].map(String::from));
        args.extend(self.filters("container"));
        args.extend([
            "--filter".into(),
            format!(
                "label={LABEL_PROJECT_LIFETIME}={}",
                ProjectLifetime::Detached.as_str()
            ),
        ]);
        Ok(!lines(self.engine, &args).await?.is_empty())
    }

    /// Remove the project's containers, then its networks, then its named volumes when asked.
    /// Tried a few times: a container Docker is still creating can appear between the reads.
    pub(super) async fn remove(&self, volumes: bool) -> Result<String, String> {
        let mut attempt = 1;
        loop {
            match self.remove_once(volumes).await {
                Err(_) if attempt < ATTEMPTS => {
                    attempt += 1;
                    async_engine::sleep(RETRY_DELAY).await;
                }
                result => return result,
            }
        }
    }

    async fn remove_once(&self, volumes: bool) -> Result<String, String> {
        let containers = self.containers().await?;
        if !containers.is_empty() {
            let mut stop =
                Vec::from(["container", "stop", "--time", STOP_GRACE_SECS].map(String::from));
            stop.extend(containers.iter().cloned());
            // Only a courtesy before the forced removal below, which is what must succeed.
            let _ = control(self.engine, &stop).await;
            // `--volumes` takes the anonymous volumes an image declares; named ones stay.
            let mut remove =
                Vec::from(["container", "rm", "--force", "--volumes"].map(String::from));
            remove.extend(containers.iter().cloned());
            require_gone(self.engine, &remove).await?;
        }
        let networks = self
            .list(&["network", "ls", "-q", "--no-trunc"], "network")
            .await?;
        for network in &networks {
            require_gone(
                self.engine,
                &["network".into(), "rm".into(), network.clone()],
            )
            .await?;
        }
        let mut removed = format!(
            "removed {} container(s), {} network(s)",
            containers.len(),
            networks.len()
        );
        if volumes {
            let names = self.list(&["volume", "ls", "-q"], "volume").await?;
            for name in &names {
                require_gone(self.engine, &["volume".into(), "rm".into(), name.clone()]).await?;
            }
            removed.push_str(&format!(", {} volume(s)", names.len()));
        }
        Ok(removed)
    }
}

async fn lines(engine: &DockerEngine, args: &[String]) -> Result<Vec<String>, String> {
    Ok(require(engine, args)
        .await?
        .lines()
        .map(str::to_owned)
        .collect())
}

/// A removal succeeded when the object is gone, whoever removed it.
async fn require_gone(engine: &DockerEngine, args: &[String]) -> Result<(), String> {
    let result = control(engine, args).await?;
    if result.ok() || result.reports_missing() {
        Ok(())
    } else {
        Err(format!(
            "docker {} {} failed: {}",
            args[0],
            args[1],
            String::from_utf8_lossy(&result.stderr).trim()
        ))
    }
}

/// Remove every attached project a previous daemon left. The job each one belonged to died with
/// that daemon. Detached projects are left running.
///
/// It runs beside new work, so each project is removed under its lock: a project this daemon is
/// already running is skipped, since that run has cleared the leftovers itself.
pub(crate) async fn sweep_attached(engine: &DockerEngine, registry: &str) {
    let mut args = Vec::from(["ps", "-a", "--no-trunc", "--format"].map(String::from));
    args.push(format!("{{{{.Label \"{LABEL_PROJECT}\"}}}}"));
    for filter in [
        format!("label={LABEL_REGISTRY}={registry}"),
        format!(
            "label={LABEL_PROJECT_LIFETIME}={}",
            ProjectLifetime::Attached.as_str()
        ),
    ] {
        args.extend(["--filter".into(), filter]);
    }
    // An unreachable Docker is reported by the daemon's other startup work.
    let Ok(keys) = lines(engine, &args).await else {
        return;
    };
    let keys: BTreeSet<String> = keys.into_iter().filter(|key| !key.is_empty()).collect();
    for key in keys {
        let Ok(_lock) = lock::ProjectLock::acquire(&key) else {
            continue;
        };
        let objects = ProjectObjects {
            engine,
            registry,
            key: &key,
        };
        match objects.remove(false).await {
            Ok(removed) => {
                daemon_log!("bosn compose: cleaned interrupted project {key}: {removed}");
            }
            Err(error) => {
                daemon_log!("bosn compose: interrupted project {key} was not cleaned: {error}");
            }
        }
    }
}
