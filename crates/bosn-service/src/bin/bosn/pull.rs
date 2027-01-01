//! `bosn pull IMAGE`: `docker pull` through the daemon, which then owns the image (#955).

use std::{ffi::OsString, path::PathBuf, time::Duration};

use bosn_service::{
    ImageOwnership, ImagePullReceipt, ImagePullRequest, ImageReference, MANIFEST_MAX_DEADLINE,
    MANIFEST_MAX_OUTPUT,
};
use kernal_api::async_engine::RuntimeBuilder;
use serde_json::json;

use crate::run::{
    DEFAULT_ENSURE_DEADLINE, EXIT_BOSN_FAILURE, EXIT_INTERRUPTED, EXIT_USAGE, FOLLOW_LEASE,
    ensure_daemon, follow_job, task_args,
};

pub const USAGE: &str = "usage: bosn pull IMAGE[:TAG|@DIGEST] [--state-dir STATE_DIR] [--deadline-ms 1..=14400000] [--output-limit 1..=67108864] [--json]";

#[derive(Debug, PartialEq)]
struct Arguments {
    request: ImagePullRequest,
    state_dir: Option<PathBuf>,
    json: bool,
}

pub fn run(arguments: impl Iterator<Item = OsString>) {
    let arguments = parse(arguments).unwrap_or_else(|message| {
        eprintln!("bosn pull: {message}");
        eprintln!("{USAGE}");
        std::process::exit(EXIT_USAGE)
    });
    let code = execute(arguments).unwrap_or_else(|message| {
        eprintln!("bosn pull: {message}");
        EXIT_BOSN_FAILURE
    });
    std::process::exit(code)
}

fn parse(mut arguments: impl Iterator<Item = OsString>) -> Result<Arguments, String> {
    let (mut image, mut state_dir, mut deadline, mut output_limit) = (None, None, None, None);
    let mut json = false;
    while let Some(argument) = arguments.next() {
        let flag = task_args::flag_text(argument)?;
        let previous = match flag.as_str() {
            "--json" => std::mem::replace(&mut json, true),
            "--state-dir" => {
                let value = task_args::next_value(&mut arguments, &flag)?;
                if value.is_empty() {
                    return Err("--state-dir must not be empty".into());
                }
                state_dir.replace(PathBuf::from(value)).is_some()
            }
            "--deadline-ms" => {
                let limit = MANIFEST_MAX_DEADLINE.as_millis() as u64;
                deadline
                    .replace(Duration::from_millis(bounded(
                        &mut arguments,
                        &flag,
                        limit,
                    )?))
                    .is_some()
            }
            "--output-limit" => output_limit
                .replace(bounded(&mut arguments, &flag, MANIFEST_MAX_OUTPUT as u64)? as usize)
                .is_some(),
            name if !name.starts_with('-') => {
                if image.replace(ImageReference::parse(name)?).is_some() {
                    return Err("one image is pulled at a time".into());
                }
                false
            }
            other => return Err(format!("unexpected argument {other}")),
        };
        if previous {
            return Err(format!("{flag} given twice"));
        }
    }
    Ok(Arguments {
        request: ImagePullRequest {
            reference: image.ok_or("an image to pull is required")?,
            deadline: deadline.unwrap_or(DEFAULT_ENSURE_DEADLINE),
            output_limit: output_limit.unwrap_or(MANIFEST_MAX_OUTPUT),
        },
        state_dir,
        json,
    })
}

fn bounded(
    arguments: &mut impl Iterator<Item = OsString>,
    flag: &str,
    limit: u64,
) -> Result<u64, String> {
    let value = task_args::next_value(arguments, flag)?;
    task_args::utf8_value(flag, &value)?
        .parse()
        .ok()
        .filter(|value| (1..=limit).contains(value))
        .ok_or_else(|| format!("{flag} must be 1..={limit}"))
}

/// Submit the pull, follow it to its end and return this process's exit status. This process
/// owns the job, so stopping it cancels the pull.
fn execute(arguments: Arguments) -> Result<i32, String> {
    let state_dir = arguments
        .state_dir
        .unwrap_or_else(bosn_service::mcp::default_state_dir);
    let runtime = RuntimeBuilder::current_thread()
        .enable_all()
        .build()
        .map_err(|_| "cannot start the async runtime".to_owned())?;
    let client = crate::daemon_client(&state_dir).map_err(|_| "invalid state directory")?;
    ensure_daemon(&runtime, &client, &state_dir)?;
    let job = runtime
        .run(client.submit_image_pull(arguments.request, Some(FOLLOW_LEASE)))
        .map_err(|error| format!("the pull was refused: {error}"))?;
    let status = follow_job(&runtime, &client, &state_dir, job, false)?;
    match status.state.as_str() {
        "Succeeded" => {}
        "Cancelled" => return Ok(EXIT_INTERRUPTED),
        _ => return Err(status.error.unwrap_or_else(|| format!("job {job} failed"))),
    }
    let receipt = runtime
        .run(client.image_pull_receipt(job))
        .map_err(|error| format!("the image was pulled, but its result is unreadable: {error}"))?;
    println!("{}", render(&receipt, job, arguments.json)?);
    Ok(0)
}

fn render(receipt: &ImagePullReceipt, job: u64, json: bool) -> Result<String, String> {
    if json {
        let mut value = serde_json::to_value(receipt).map_err(|error| error.to_string())?;
        value["job_id"] = json!(job);
        return Ok(value.to_string());
    }
    Ok(format!(
        "reference: {}\nimage: {}\ndigest: {}\nownership: {}",
        receipt.reference,
        receipt.image_id,
        receipt.digest.as_deref().unwrap_or("none"),
        match receipt.ownership {
            ImageOwnership::Owned => "owned (bosn evicts it once idle past its retention gate)",
            ImageOwnership::Preexisting => "preexisting (not brought in by bosn, never evicted)",
        }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(values: &[&str]) -> Result<Arguments, String> {
        parse(values.iter().map(OsString::from))
    }

    #[test]
    fn an_image_is_required_once_and_flags_go_on_either_side() {
        let arguments = parsed(&[
            "--json",
            "docker.io/library/alpine:3.20",
            "--state-dir",
            "/s",
            "--deadline-ms",
            "5",
            "--output-limit",
            "7",
        ])
        .unwrap();
        assert_eq!(arguments.request.reference.to_string(), "alpine:3.20");
        assert_eq!(arguments.request.deadline, Duration::from_millis(5));
        assert_eq!(arguments.request.output_limit, 7);
        assert_eq!(arguments.state_dir, Some(PathBuf::from("/s")));
        assert!(arguments.json);
        for refused in [
            &[][..],
            &["--json"],
            &["a", "b"],
            &["a", "--json", "--json"],
            &["a", "--deadline-ms", "0"],
            &["a", "--deadline-ms", "14400001"],
            &["a", "--output-limit", "67108865"],
            &["a", "--state-dir", ""],
            &["a", "--all-tags"],
            &["A B"],
        ] {
            assert!(parsed(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn a_receipt_prints_as_text_or_as_one_json_object() {
        let line = r#"{"action":"image_pull","reference":"alpine:3.20","image_id":"sha256:i","digest":"sha256:d","ownership":"preexisting","size_bytes":3}"#;
        let receipt: ImagePullReceipt = serde_json::from_str(line).unwrap();
        let text = render(&receipt, 9, false).unwrap();
        assert!(
            text.contains("digest: sha256:d\nownership: preexisting"),
            "{text}"
        );
        let printed = render(&receipt, 9, true).unwrap();
        assert!(printed.contains(r#""job_id":9"#), "{printed}");
        assert_eq!(
            serde_json::from_str::<ImagePullReceipt>(&printed).unwrap(),
            receipt
        );
    }
}
