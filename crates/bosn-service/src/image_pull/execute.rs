//! One pull, from the survey of what is already here to the ownership record.

use super::records::{Command, Ownership, record_id};
use super::*;
use crate::managed_retention::ImageDetail;

const READ_DEADLINE: Duration = Duration::from_secs(60);
const READ_OUTPUT: usize = 32 * 1024 * 1024;
/// How much of Docker's own words a failure repeats.
const DETAIL_BYTES: usize = 1024;
/// Docker's closing line for a pull that fetched nothing.
const UP_TO_DATE: &str = "Status: Image is up to date for ";

/// Run one admitted pull against the host's Docker engine.
pub(crate) async fn run_job(
    request: ImagePullRequest,
    registry: &RegistryActor,
    cancellation: &async_engine::CancellationToken,
    logs: &JobLogSink,
) -> Result<String, String> {
    let receipt = pull(
        &DockerEngine::docker(),
        request,
        registry,
        cancellation,
        logs,
    )
    .await?;
    serde_json::to_string(&receipt).map_err(|error| format!("unprintable receipt: {error}"))
}

/// What was on this machine before the pull.
struct Survey {
    /// Every local image id.
    present: BTreeSet<String>,
    /// References of each image Bosn owned, by id.
    owned: BTreeMap<String, BTreeSet<String>>,
    /// Every image id with a pull record, owned or not.
    recorded: BTreeSet<String>,
}

impl Survey {
    async fn take(engine: &DockerEngine, registry: &RegistryActor) -> Result<Self, String> {
        let records = load(registry).await?;
        let recorded: BTreeSet<String> = records
            .iter()
            .map(|record| record.generation.clone())
            .collect();
        let owned = inspect(engine, recorded.iter().cloned())
            .await?
            .into_iter()
            .filter(|image| {
                let id = record_id(image);
                records.iter().any(|record| record.id == id)
            })
            .map(|image| (image.id, image.repo_tags.into_iter().collect()))
            .collect();
        let present = read(
            engine,
            ["image", "ls", "-a", "-q", "--no-trunc"].map(str::to_owned),
        )
        .await?
        .lines()
        .map(str::to_owned)
        .collect();
        Ok(Self {
            present,
            owned,
            recorded,
        })
    }

    /// Whether Bosn, and nobody else, is responsible for `image` being here.
    fn owns(&self, image: &ImageDetail, pulled: &str, up_to_date: bool) -> bool {
        let known = match self.owned.get(&image.id) {
            Some(references) => references,
            None if self.present.contains(&image.id) || up_to_date => return false,
            None => &BTreeSet::new(),
        };
        image
            .repo_tags
            .iter()
            .all(|reference| reference == pulled || known.contains(reference))
    }
}

pub(super) async fn pull(
    engine: &DockerEngine,
    request: ImagePullRequest,
    registry: &RegistryActor,
    cancellation: &async_engine::CancellationToken,
    logs: &JobLogSink,
) -> Result<ImagePullReceipt, String> {
    let deadline = async_engine::Deadline::after(request.deadline);
    let name = request.reference.to_string();
    let before = Survey::take(engine, registry).await?;
    let displaced = inspect(engine, [name.clone()]).await?.pop();
    let up_to_date = fetch(
        engine,
        &name,
        RunOptions::streaming(deadline.remaining(), request.output_limit),
        cancellation,
        logs,
    )
    .await?;
    let image = inspect(engine, [name.clone()])
        .await?
        .pop()
        .ok_or_else(|| format!("the pulled image {name} is missing"))?;

    let mut own = Vec::new();
    let mut forget = Vec::new();
    let owned = before.owns(&image, &name, up_to_date);
    if owned {
        own.push(Ownership {
            image: image.id.clone(),
            record: record_id(&image),
            used: true,
        });
    } else if before.recorded.contains(&image.id) {
        forget.push(image.id.clone());
    }
    // Moving a tag changes the image that lost it. That was this pull's doing, so an image Bosn
    // owned stays owned.
    if let Some(old) = displaced.filter(|old| old.id != image.id)
        && let Some(references) = before.owned.get(&old.id)
        && let Some(now) = inspect(engine, [old.id.clone()]).await?.pop()
        && now.repo_tags.iter().all(|tag| references.contains(tag))
    {
        own.push(Ownership {
            image: old.id,
            record: record_id(&now),
            used: false,
        });
    }
    if !own.is_empty() || !forget.is_empty() {
        registry
            .pulled_images(Command::Write { own, forget })
            .await
            .map_err(|error| format!("{name} was pulled but not recorded: {error}"))?;
    }
    Ok(ImagePullReceipt {
        action: ReceiptAction::ImagePull,
        digest: image.digest_in(request.reference.repository()),
        size_bytes: image.size_bytes(),
        image_id: image.id,
        reference: name,
        ownership: if owned {
            ImageOwnership::Owned
        } else {
            ImageOwnership::Preexisting
        },
    })
}

/// Drop the record of every image that is gone, so an identical image someone pulls later is
/// never mistaken for Bosn's. Failure keeps the records; the next pass tries again.
pub(crate) async fn forget_absent(engine: &DockerEngine, registry: &RegistryActor) {
    let result = async {
        let mut absent: BTreeSet<String> = load(registry)
            .await?
            .into_iter()
            .map(|record| record.generation)
            .collect();
        for image in inspect(engine, absent.clone()).await? {
            absent.remove(&image.id);
        }
        if absent.is_empty() {
            return Ok(());
        }
        registry
            .pulled_images(Command::Write {
                own: Vec::new(),
                forget: absent.into_iter().collect(),
            })
            .await
            .map(drop)
            .map_err(|error| error.to_string())
    }
    .await;
    if let Err(error) = result {
        daemon_log!("bosn pull: records of removed images were kept: {error}");
    }
}

async fn load(registry: &RegistryActor) -> Result<Vec<Resource>, String> {
    registry
        .pulled_images(Command::Load)
        .await
        .map_err(|error| format!("registry unavailable: {error}"))
}

/// Pull `name`, streaming Docker's progress to the job. Returns whether Docker already had it.
async fn fetch(
    engine: &DockerEngine,
    name: &str,
    options: RunOptions,
    cancellation: &async_engine::CancellationToken,
    logs: &JobLogSink,
) -> Result<bool, String> {
    let (events, mut receiver) = async_engine::channel(MANIFEST_ENGINE_EVENT_QUEUE);
    let sink = logs.clone();
    let forwarder = async_engine::launch(async move {
        while let Some(event) = receiver.recv().await {
            forward_engine_event(&sink, event).await?;
        }
        Ok::<(), String>(())
    });
    let result = engine
        .with_args(["image", "pull", name])
        .stream(options, Some(cancellation), &events)
        .await;
    drop(events);
    forwarder
        .await
        .map_err(|_| "image pull output forwarder stopped".to_owned())??;
    let result = result.map_err(|error| format!("docker image pull: {error}"))?;
    if !result.ok() {
        return Err(failure("image pull", &result));
    }
    Ok(String::from_utf8_lossy(&result.stdout)
        .lines()
        .any(|line| line.starts_with(UP_TO_DATE)))
}

/// Inspect images by id or name. One that does not exist is simply not in the answer.
async fn inspect(
    engine: &DockerEngine,
    images: impl IntoIterator<Item = String>,
) -> Result<Vec<ImageDetail>, String> {
    let images: Vec<String> = images.into_iter().collect();
    if images.is_empty() {
        return Ok(Vec::new());
    }
    let result = engine
        .with_args(
            ["image", "inspect"]
                .map(str::to_owned)
                .into_iter()
                .chain(images),
        )
        .capture_async(RunOptions::bounded(READ_DEADLINE, READ_OUTPUT))
        .await
        .map_err(|error| format!("docker image inspect: {error}"))?;
    if !result.ok() && !result.reports_missing() {
        return Err(failure("image inspect", &result));
    }
    serde_json::from_slice(&result.stdout)
        .map_err(|error| format!("docker image inspect is unreadable: {error}"))
}

async fn read(
    engine: &DockerEngine,
    args: impl IntoIterator<Item = String>,
) -> Result<String, String> {
    let result = engine
        .with_args(args)
        .capture_async(RunOptions::bounded(READ_DEADLINE, READ_OUTPUT))
        .await
        .map_err(|error| format!("docker image ls: {error}"))?;
    if !result.ok() {
        return Err(failure("image ls", &result));
    }
    String::from_utf8(result.stdout).map_err(|_| "docker image ls returned non-UTF-8 text".into())
}

fn failure(action: &str, result: &CommandResult) -> String {
    let words = String::from_utf8_lossy(&result.stderr);
    let words = words.trim();
    let mut start = words.len().saturating_sub(DETAIL_BYTES);
    while !words.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "docker {action} failed with {}: {}",
        result.exit_code,
        &words[start..]
    )
}
