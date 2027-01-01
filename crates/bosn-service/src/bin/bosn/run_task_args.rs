pub(crate) fn collect_args(
    arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Result<Vec<String>, String> {
    arguments
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "task arguments must be UTF-8".to_owned())
        })
        .collect()
}

use std::path::Path;

pub(super) fn validate_task_args(
    text: &str,
    workspace: &Path,
    task: Option<&str>,
    args: &[String],
) -> Result<(), String> {
    if let Some(task) = task {
        let roots = bosn_core::manifest::ManifestRoots::new(
            "bosn.toml",
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        );
        bosn_core::manifest::parse_manifest_toml(text, roots)
            .map_err(|e| e.to_string())?
            .task(task)
            .map_err(|e| e.to_string())?
            .validate_args(args)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub(super) fn set_switch(
    flag: &str,
    no_ensure: &mut bool,
    detach: &mut bool,
    clean: &mut bosn_service::CleanVolumes,
    wait: &mut bool,
    json: &mut bool,
) -> Result<bool, String> {
    if flag.starts_with("--clean") {
        if *clean != bosn_service::CleanVolumes::None {
            return Err("--clean given twice".into());
        }
        *clean = match flag {
            "--clean" => bosn_service::CleanVolumes::Checkout,
            "--clean=all" => bosn_service::CleanVolumes::All,
            _ => return Err("expected --clean or --clean=all".into()),
        };
        return Ok(true);
    }
    let switch = match flag {
        "--no-ensure" => no_ensure,
        "--detach" => detach,
        "--wait" => wait,
        "--json" => json,
        _ => return Ok(false),
    };
    if std::mem::replace(switch, true) {
        return Err(format!("{flag} given twice"));
    }
    Ok(true)
}

/// A run names a task or a stack; the task-only switches need a task, and `--json`
/// would mix with a task's own stdout.
pub(super) fn require_target(
    task: bool,
    stack: bool,
    task_switches: bool,
    json: bool,
) -> Result<(), String> {
    if !task && !stack {
        return Err("--task or --stack is required".into());
    }
    if !task && task_switches {
        return Err("--no-ensure, --detach, --clean and --wait require --task".into());
    }
    if json && task {
        return Err("--json reports a stack; it cannot be combined with --task".into());
    }
    Ok(())
}

pub(super) fn output_limit(text: &str) -> Result<usize, String> {
    let max = bosn_service::MANIFEST_MAX_OUTPUT;
    let value: usize = text
        .parse()
        .map_err(|_| "--output-limit must be an integer".to_owned())?;
    if value == 0 || value > max {
        return Err(format!("--output-limit must be 1..={max}"));
    }
    Ok(value)
}

/// Report an ensured stack: one JSON document on stdout, or a line on stderr (the live ports are
/// already in the job log above it).
pub(super) fn report_stack(stack: &str, ports: &[bosn_service::PublishedPort], json: bool) {
    eprintln!("bosn run: stack {stack} is ensured");
    if json {
        println!(
            "{}",
            serde_json::json!({"stack": stack, "published_ports": ports})
        );
    }
}

pub(crate) fn utf8_value(flag: &str, value: &std::ffi::OsStr) -> Result<String, String> {
    value
        .to_os_string()
        .into_string()
        .map_err(|_| format!("{flag} value must be UTF-8"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn separator_preserves_args_and_requires_a_task() {
        let parse = |args: &[&str]| {
            super::super::parse_arguments(args.iter().map(std::ffi::OsString::from))
        };
        assert_eq!(
            parse(&["--task", "check", "--", "a", "b c", "--detach"])
                .unwrap()
                .args,
            ["a", "b c", "--detach"]
        );
        assert!(parse(&["--stack", "app", "--", "a"]).is_err());
    }

    #[test]
    fn manifest_refuses_args_before_submission() {
        let text = "[stack.app]\nimage = 'alpine:3'\n[task.check]\ncmd = 'echo'\nargs = false\n";
        let error = super::validate_task_args(
            text,
            std::path::Path::new("/tmp"),
            Some("check"),
            &["a".into()],
        )
        .unwrap_err();
        assert!(error.contains("refuses extra arguments"), "{error}");
        super::validate_task_args(text, std::path::Path::new("/tmp"), Some("check"), &[]).unwrap();
    }
}

#[cfg(test)]
mod clean_tests {
    #[test]
    fn clean_flags_require_a_task_and_accept_only_the_two_modes() {
        let parse = |args: &[&str]| {
            super::super::parse_arguments(args.iter().map(std::ffi::OsString::from))
        };
        assert!(parse(&["--task", "check", "--clean"]).is_ok());
        assert!(parse(&["--task", "check", "--clean=all"]).is_ok());
        assert!(parse(&["--stack", "app", "--clean"]).is_err());
        assert!(parse(&["--task", "check", "--clean=bad"]).is_err());
        assert!(parse(&["--task", "check", "--clean", "--clean=all"]).is_err());
    }
}

#[cfg(test)]
mod json_tests {
    #[test]
    fn json_reports_a_stack_and_refuses_a_task_whose_stdout_it_would_mix_with() {
        let parse = |args: &[&str]| {
            super::super::parse_arguments(args.iter().map(std::ffi::OsString::from))
        };
        assert!(parse(&["--stack", "web", "--json"]).unwrap().json);
        assert!(!parse(&["--stack", "web"]).unwrap().json);
        assert!(parse(&["--task", "serve", "--json"]).is_err());
        assert!(parse(&["--stack", "web", "--task", "serve", "--json"]).is_err());
        assert!(parse(&["--stack", "web", "--json", "--json"]).is_err());
    }
}

#[cfg(test)]
mod wait_tests {
    #[test]
    fn wait_requires_a_task_and_cannot_repeat() {
        let parse = |args: &[&str]| {
            super::super::parse_arguments(args.iter().map(std::ffi::OsString::from))
        };
        assert!(parse(&["--task", "probe", "--wait"]).unwrap().wait);
        assert!(parse(&["--stack", "app", "--wait"]).is_err());
        assert!(parse(&["--task", "probe", "--wait", "--wait"]).is_err());
    }
}

pub(super) fn report_wait(status: &bosn_service::JobStatus, reported: &mut Option<String>) {
    if status.waiting_on != *reported {
        if let Some(name) = &status.waiting_on {
            eprintln!("bosn run: job {} is waiting on container {name}", status.id);
        }
        reported.clone_from(&status.waiting_on);
    }
}

pub(crate) fn flag_text(flag: std::ffi::OsString) -> Result<String, String> {
    flag.into_string()
        .map_err(|_| "arguments must be UTF-8".to_owned())
}

pub(crate) fn next_value(
    arguments: &mut impl Iterator<Item = std::ffi::OsString>,
    flag: &str,
) -> Result<std::ffi::OsString, String> {
    arguments
        .next()
        .ok_or_else(|| format!("{flag} needs a value"))
}

pub(super) fn needs_task(
    switches: [bool; 3],
    args: &[String],
    clean: bosn_service::CleanVolumes,
) -> bool {
    switches.into_iter().any(|flag| flag)
        || !args.is_empty()
        || clean != bosn_service::CleanVolumes::None
}
