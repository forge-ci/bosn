//! The engine calls a project makes, each with one bound and one way to fail.

use super::*;

const CONTROL_DEADLINE: Duration = Duration::from_secs(60);
const CONTROL_OUTPUT: usize = 4 * 1024 * 1024;
/// Pull and build progress kept for one command.
const PROGRESS_OUTPUT: usize = 32 * 1024 * 1024;
/// How much of a failed command's own words an error repeats.
const DETAIL_BYTES: usize = 2 * 1024;

/// Run one short command to its end, even while the job is being cancelled: an object whose
/// creation was requested must exist, or not, before teardown looks for it.
pub(super) async fn control(
    engine: &DockerEngine,
    args: &[String],
) -> Result<CommandResult, String> {
    engine
        .with_args(args)
        .capture_async(RunOptions::bounded(CONTROL_DEADLINE, CONTROL_OUTPUT))
        .await
        .map_err(|error| format!("docker {}: {error}", action(args)))
}

/// [`control`] for a command that must succeed, returning its trimmed output.
pub(super) async fn require(engine: &DockerEngine, args: &[String]) -> Result<String, String> {
    let result = control(engine, args).await?;
    if !result.ok() {
        return Err(failure(args, &result));
    }
    String::from_utf8(result.stdout)
        .map(|text| text.trim().to_owned())
        .map_err(|_| format!("docker {} returned non-UTF-8 output", action(args)))
}

/// Run a pull or build. Its progress goes to the raw run log, never into the job's output.
pub(super) async fn progress(context: &ProjectContext<'_>, args: &[String]) -> Result<(), String> {
    let (events, mut receiver) = async_engine::channel(MANIFEST_ENGINE_EVENT_QUEUE);
    let logs = context.logs.clone();
    let recorder = async_engine::launch(async move {
        while let Some(event) = receiver.recv().await {
            logs.append(&event)?;
            logs.activity().await?;
        }
        Ok::<(), String>(())
    });
    let result = context
        .engine
        .with_args(args)
        .stream(
            RunOptions::streaming(context.remaining(), PROGRESS_OUTPUT),
            Some(context.cancellation),
            &events,
        )
        .await;
    drop(events);
    recorder
        .await
        .map_err(|_| "compose progress recorder stopped".to_owned())??;
    let result = result.map_err(|error| format!("docker {}: {error}", action(args)))?;
    if result.ok() {
        Ok(())
    } else {
        Err(failure(args, &result))
    }
}

/// Stream one container command's output to the job, each event passed through `present`.
pub(super) async fn follow(
    context: &ProjectContext<'_>,
    args: &[String],
    mut present: impl FnMut(EngineEvent) -> EngineEvent + Send + 'static,
) -> Result<CommandResult, String> {
    let (events, mut receiver) = async_engine::channel(MANIFEST_ENGINE_EVENT_QUEUE);
    let logs = context.logs.clone();
    let forwarder = async_engine::launch(async move {
        while let Some(event) = receiver.recv().await {
            forward_engine_event(&logs, present(event)).await?;
        }
        Ok::<(), String>(())
    });
    let result = context
        .engine
        .with_args(args)
        .stream(
            RunOptions::streaming(context.remaining(), context.output_limit),
            Some(context.cancellation),
            &events,
        )
        .await;
    drop(events);
    forwarder
        .await
        .map_err(|_| "compose output forwarder stopped".to_owned())??;
    result.map_err(|error| format!("docker {}: {error}", action(args)))
}

/// The command's name without its values, which can hold environment secrets.
fn action(args: &[String]) -> String {
    let words = match args.first().map(String::as_str) {
        Some("build" | "ps") | None => 1,
        Some(_) => 2,
    };
    args.iter()
        .take(words)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ")
}

fn failure(args: &[String], result: &CommandResult) -> String {
    let detail = [&result.stderr, &result.stdout]
        .into_iter()
        .map(|bytes| String::from_utf8_lossy(bytes).trim().to_owned())
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| "no output".into());
    let mut start = detail.len().saturating_sub(DETAIL_BYTES);
    while !detail.is_char_boundary(start) {
        start += 1;
    }
    format!(
        "docker {} failed with {}: {}",
        action(args),
        result.exit_code,
        &detail[start..]
    )
}
