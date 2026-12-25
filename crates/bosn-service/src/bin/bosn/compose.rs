//! `bosn compose run|up|down`: a multi-service project owned by the daemon (#931).

use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use bosn_core::{ManifestRoots, parse_manifest_toml};
use bosn_service::{
    CleanVolumes, ComposeAction, ComposeJobRequest, MANIFEST_MAX_DEADLINE, MANIFEST_MAX_OUTPUT,
};
use kernal_api::async_engine::RuntimeBuilder;

use crate::run::{
    DEFAULT_TASK_DEADLINE, EXIT_BOSN_FAILURE, EXIT_INTERRUPTED, EXIT_USAGE, FOLLOW_LEASE,
    RunArguments, ensure_daemon, follow_job, manifest_location, task_args, task_exit_code,
};

pub const USAGE: &str = "usage: bosn compose run --file COMPOSE_YAML [--project NAME] [--state-dir STATE_DIR] [--deadline-ms 1..=14400000] SERVICE [-- ARGS...]\n   or: bosn compose up --file COMPOSE_YAML [--project NAME] [--state-dir STATE_DIR] [--deadline-ms 1..=14400000] [--detach]\n   or: bosn compose down --file COMPOSE_YAML [--project NAME] [--state-dir STATE_DIR] [--deadline-ms 1..=14400000] [--volumes]";

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verb {
    Run,
    Up,
    Down,
}

#[derive(Debug, PartialEq)]
struct Arguments {
    file: PathBuf,
    project: Option<String>,
    state_dir: Option<PathBuf>,
    deadline: Option<Duration>,
    action: ComposeAction,
}

/// One project operation, ready to submit.
pub struct Submission {
    pub state_dir: PathBuf,
    pub request: ComposeJobRequest,
}

pub fn run(verb: Verb, arguments: impl Iterator<Item = OsString>) {
    let arguments = parse(verb, arguments).unwrap_or_else(|message| {
        eprintln!("bosn compose: {message}");
        eprintln!("{USAGE}");
        std::process::exit(EXIT_USAGE)
    });
    let code = manifest_location(&arguments.file)
        .map_err(|_| {
            format!(
                "compose file {} is not a readable file",
                arguments.file.display()
            )
        })
        .and_then(|(directory, file)| {
            submit_and_follow(Submission {
                state_dir: arguments
                    .state_dir
                    .unwrap_or_else(bosn_service::mcp::default_state_dir),
                request: ComposeJobRequest {
                    directory,
                    file,
                    project: arguments.project,
                    action: arguments.action,
                    deadline: arguments.deadline.unwrap_or(DEFAULT_TASK_DEADLINE),
                    output_limit: MANIFEST_MAX_OUTPUT,
                },
            })
        })
        .unwrap_or_else(|message| {
            eprintln!("bosn compose: {message}");
            EXIT_BOSN_FAILURE
        });
    std::process::exit(code)
}

fn parse(verb: Verb, mut arguments: impl Iterator<Item = OsString>) -> Result<Arguments, String> {
    let (mut file, mut project, mut state_dir, mut deadline) = (None, None, None, None);
    let (mut service, mut args) = (None, Vec::new());
    let (mut detach, mut volumes) = (false, false);
    while let Some(argument) = arguments.next() {
        let flag = task_args::flag_text(argument)?;
        let repeated = || format!("{flag} given twice");
        match (flag.as_str(), verb) {
            ("--", Verb::Run) => {
                args = task_args::collect_args(arguments)?;
                break;
            }
            ("--detach", Verb::Up) if !detach => detach = true,
            ("--volumes", Verb::Down) if !volumes => volumes = true,
            ("--file" | "--project" | "--state-dir" | "--deadline-ms", _) => {
                let value = task_args::next_value(&mut arguments, &flag)?;
                if value.is_empty() {
                    return Err(format!("{flag} must not be empty"));
                }
                let previous = match flag.as_str() {
                    "--file" => file.replace(PathBuf::from(value)).is_some(),
                    "--state-dir" => state_dir.replace(PathBuf::from(value)).is_some(),
                    "--project" => project
                        .replace(task_args::utf8_value(&flag, &value)?)
                        .is_some(),
                    _ => deadline
                        .replace(milliseconds(&task_args::utf8_value(&flag, &value)?)?)
                        .is_some(),
                };
                if previous {
                    return Err(repeated());
                }
            }
            (name, Verb::Run) if !name.starts_with('-') && !name.is_empty() => {
                if service.replace(name.to_owned()).is_some() {
                    return Err("one service is run; its arguments follow `--`".into());
                }
            }
            (other, _) => return Err(format!("unexpected argument {other}")),
        }
    }
    Ok(Arguments {
        file: file.ok_or("--file is required")?,
        project,
        state_dir,
        deadline,
        action: match verb {
            Verb::Run => ComposeAction::Run {
                service: service.ok_or("a service to run is required")?,
                args,
            },
            Verb::Up => ComposeAction::Up { detach },
            Verb::Down => ComposeAction::Down { volumes },
        },
    })
}

fn milliseconds(value: &str) -> Result<Duration, String> {
    value
        .parse()
        .ok()
        .map(Duration::from_millis)
        .filter(|deadline| !deadline.is_zero() && *deadline <= MANIFEST_MAX_DEADLINE)
        .ok_or_else(|| {
            format!(
                "--deadline-ms must be 1..={}",
                MANIFEST_MAX_DEADLINE.as_millis()
            )
        })
}

/// Submit the operation, follow it to its end and return this process's exit status: for a
/// run, the service's own.
///
/// This process owns the job. When it stops or dies, the daemon cancels the job and removes the
/// project, except that `down` always finishes and a detached project, once up, stays.
pub fn submit_and_follow(submission: Submission) -> Result<i32, String> {
    let Submission { state_dir, request } = submission;
    let runtime = RuntimeBuilder::current_thread()
        .enable_all()
        .build()
        .map_err(|_| "cannot start the async runtime".to_owned())?;
    let client = crate::daemon_client(&state_dir).map_err(|_| "invalid state directory")?;
    ensure_daemon(&runtime, &client, &state_dir)?;
    let is_down = matches!(request.action, ComposeAction::Down { .. });
    let job = runtime
        .run(client.submit_compose(request, (!is_down).then_some(FOLLOW_LEASE)))
        .map_err(|error| format!("the operation was refused: {error}"))?;
    eprintln!(
        "bosn compose: job {job}; cancel it with `bosn job cancel --state-dir {} --job-id {job}`",
        state_dir.display()
    );
    let status = follow_job(&runtime, &client, &state_dir, job, true)?;
    match status.state.as_str() {
        "Succeeded" => Ok(0),
        "Cancelled" => Ok(EXIT_INTERRUPTED),
        _ => {
            let error = status.error.unwrap_or_default();
            match task_exit_code(&error) {
                Some(code) => {
                    eprintln!("bosn compose: {error}");
                    Ok(code)
                }
                None => Err(format!("job {job} did not complete: {error}")),
            }
        }
    }
}

/// The Compose service a manifest task stands for, or `None` for an ordinary task.
pub fn task(
    manifest: &str,
    workspace: &Path,
    arguments: &RunArguments,
) -> Result<Option<Submission>, String> {
    let Some(name) = &arguments.task else {
        return Ok(None);
    };
    let root = workspace.to_string_lossy();
    let roots = ManifestRoots::new("bosn.toml", root.clone(), root);
    let mut manifest = parse_manifest_toml(manifest, roots)
        .map_err(|error| format!("manifest is invalid: {error}"))?;
    let Some(task) = manifest.compose_tasks.remove(name) else {
        return Ok(None);
    };
    if arguments.stack.is_some()
        || arguments.wait
        || arguments.detach
        || arguments.no_ensure
        || arguments.clean != CleanVolumes::None
    {
        return Err(format!(
            "task {name} runs a Compose service, so --stack, --no-ensure, --detach, --clean and --wait do not apply"
        ));
    }
    if !task.args && !arguments.args.is_empty() {
        return Err(format!("task {name} refuses extra arguments"));
    }
    let (directory, file) = manifest_location(&workspace.join(&task.compose))
        .map_err(|_| format!("task {name}: compose file {} is not a file", task.compose))?;
    if !directory.starts_with(workspace) {
        return Err(format!(
            "task {name}: compose file {} leaves the manifest's directory",
            task.compose
        ));
    }
    Ok(Some(Submission {
        state_dir: arguments
            .state_dir
            .clone()
            .unwrap_or_else(bosn_service::mcp::default_state_dir),
        request: ComposeJobRequest {
            directory,
            file,
            project: None,
            action: ComposeAction::Run {
                service: task.service,
                args: arguments.args.clone(),
            },
            deadline: arguments.deadline.unwrap_or(DEFAULT_TASK_DEADLINE),
            output_limit: arguments.output_limit,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_manifest_task_can_stand_for_a_compose_service() {
        let temporary = kernal_api::platform::fs::TemporaryDirectory::new().unwrap();
        let root = std::fs::canonicalize(temporary.path()).unwrap();
        std::fs::create_dir(root.join("e2e")).unwrap();
        std::fs::write(root.join("e2e/compose.yaml"), "services: {}").unwrap();
        let manifest = "[task.e2e]\ncompose = 'e2e/compose.yaml'\nservice = 'tests'\n";
        let arguments = |values: &[&str]| {
            crate::run::parse_arguments(values.iter().map(OsString::from)).unwrap()
        };
        let submission = task(manifest, &root, &arguments(&["--task", "e2e", "--", "-k"]))
            .unwrap()
            .unwrap();
        assert_eq!(submission.request.directory, root.join("e2e"));
        assert_eq!(submission.request.file, "compose.yaml");
        assert_eq!(
            submission.request.action,
            ComposeAction::Run {
                service: "tests".into(),
                args: vec!["-k".into()],
            }
        );
        assert!(task(manifest, &root, &arguments(&["--task", "e2e", "--detach"])).is_err());
        let missing = manifest.replace("e2e/compose", "absent");
        assert!(task(&missing, &root, &arguments(&["--task", "e2e"])).is_err());
    }

    fn parsed(verb: Verb, values: &[&str]) -> Result<Arguments, String> {
        parse(verb, values.iter().map(OsString::from))
    }

    #[test]
    fn a_run_names_one_service_and_keeps_argument_boundaries() {
        let arguments = parsed(
            Verb::Run,
            &[
                "--file",
                "c.yaml",
                "--project",
                "p",
                "tests",
                "--",
                "-k",
                "a b",
            ],
        )
        .unwrap();
        assert_eq!(arguments.file, PathBuf::from("c.yaml"));
        assert_eq!(arguments.project.as_deref(), Some("p"));
        assert_eq!(
            arguments.action,
            ComposeAction::Run {
                service: "tests".into(),
                args: vec!["-k".into(), "a b".into()],
            }
        );
    }

    #[test]
    fn each_verb_takes_only_its_own_switch() {
        let file = ["--file", "c.yaml"];
        let with = |switch: &'static str| [file[0], file[1], switch];
        assert_eq!(
            parsed(Verb::Up, &with("--detach")).unwrap().action,
            ComposeAction::Up { detach: true }
        );
        assert_eq!(
            parsed(Verb::Down, &with("--volumes")).unwrap().action,
            ComposeAction::Down { volumes: true }
        );
        for (verb, arguments) in [
            (Verb::Up, &with("--volumes")[..]),
            (Verb::Down, &with("--detach")),
            (Verb::Run, &with("--detach")),
            (Verb::Up, &with("tests")),
            (Verb::Run, &file),
            (Verb::Run, &["tests"]),
            (Verb::Run, &["--file", "c.yaml", "a", "b"]),
            (Verb::Up, &["--file", "a", "--file", "b"]),
            (Verb::Up, &["--file", "a", "--deadline-ms", "0"]),
            (Verb::Up, &["--file", "a", "--project", ""]),
        ] {
            assert!(parsed(verb, arguments).is_err(), "{verb:?} {arguments:?}");
        }
    }

    #[test]
    fn the_service_exit_status_is_recovered_but_a_dependency_failure_is_not_one() {
        assert_eq!(
            task_exit_code("compose service exited with 7: tests"),
            Some(7)
        );
        assert_eq!(task_exit_code("compose service db exited with 7"), None);
    }
}
