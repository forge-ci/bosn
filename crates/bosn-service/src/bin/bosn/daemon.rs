//! `bosn daemon` and `bosn mcp`.

use super::*;

/// Run the deliberately small, package-ready foreground daemon surface. It
/// does not fork, register an autostart entry, or make Docker calls. The
/// service itself owns state-directory hardening, registry-writer exclusion,
/// and authenticated local IPC.
/// Register or unregister the daemon with the platform's user service manager.
///
/// Writing the entry file is not the operation — registering it is. The Python
/// implementation wrote a LaunchAgent plist and returned, so a macOS user who asked for
/// autostart got nothing until their next login.
pub(crate) fn run_daemon_autostart(mut arguments: impl Iterator<Item = std::ffi::OsString>) {
    let Some(verb) = arguments.next() else {
        usage();
    };
    let mut state_dir = None;
    let mut json_output = false;
    while let Some(argument) = arguments.next() {
        match argument.to_string_lossy().as_ref() {
            "--state-dir" => set_once_parsed(&mut state_dir, arguments.next(), parse_state_dir),
            "--json" if !json_output => {
                json_output = true;
                Ok(())
            }
            _ => Err(()),
        }
        .unwrap_or_else(|_| usage());
    }
    let Some(platform) = bosn_service::autostart::Platform::current() else {
        bosn_service::daemon_log!(
            "bosn daemon autostart: this platform has no supported service manager"
        );
        std::process::exit(2);
    };
    let Some(home) = bosn_core::env_key::EnvKey::Home
        .read_os()
        .map(PathBuf::from)
    else {
        bosn_service::daemon_log!("bosn daemon autostart: HOME is not set");
        std::process::exit(2);
    };
    let runner = bosn_service::autostart::SystemRunner;
    let state_dir = state_dir.unwrap_or_else(bosn_service::mcp::default_state_dir);
    let action = verb.to_string_lossy().into_owned();
    let result = match action.as_str() {
        "enable" => {
            crate::daemon_exe::install_daemon_executable(&state_dir, env!("CARGO_PKG_VERSION"))
                .and_then(|_| bosn_service::autostart::enable(&runner, platform, &home, &state_dir))
        }
        "disable" => bosn_service::autostart::disable(&runner, platform, &home),
        "status" => Ok(bosn_service::autostart::status(platform, &home)),
        _ => usage(),
    };
    match result {
        Ok(status) => {
            if json_output {
                println!(
                    "{}",
                    json!({
                        "action": format!("daemon_autostart_{action}"),
                        "written": status.written,
                        "registered": status.registered,
                        "path": status.path.to_string_lossy(),
                    })
                );
            } else {
                println!("daemon autostart {action}");
                println!("entry:      {}", status.path.to_string_lossy());
                println!("written:    {}", status.written);
                println!("registered: {}", status.registered);
            }
        }
        Err(detail) => {
            bosn_service::daemon_log!("bosn daemon autostart {action}: {detail}");
            std::process::exit(1);
        }
    }
}

/// Internal bridge for library retry through the normal CLI startup policy.
fn run_ensure(arguments: impl Iterator<Item = std::ffi::OsString>) {
    let (state, _) = parse_daemon_client_arguments(arguments).unwrap_or_else(|_| usage());
    let runtime = RuntimeBuilder::multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap_or_else(|_| std::process::exit(1));
    let client = Client::for_state(&state)
        .unwrap_or_else(|_| std::process::exit(1))
        .without_recovery();
    if let Err(error) = super::run::ensure_daemon(&runtime, &client, &state) {
        bosn_service::daemon_log!("bosn daemon ensure: {error}");
        std::process::exit(1);
    }
}

pub(crate) fn run_daemon(mut arguments: impl Iterator<Item = std::ffi::OsString>) {
    let Some(command) = arguments.next() else {
        usage();
    };
    // Autostart is not a daemon invocation: it never contacts a running daemon, and it
    // returns rather than entering the runtime below.
    match command.to_string_lossy().as_ref() {
        "autostart" => return run_daemon_autostart(arguments),
        "enable" | "disable" => {
            crate::daemon_switch::run(&command.to_string_lossy(), arguments);
            return;
        }
        "ensure" => return run_ensure(arguments),
        "serve" => clear_daemon_originator(),
        _ => {}
    }
    let invocation = match command.to_string_lossy().as_ref() {
        "serve" => parse_daemon_serve_arguments(arguments)
            .map(|(state_dir, runners)| DaemonInvocation::Serve { state_dir, runners }),
        "status" => parse_daemon_client_arguments(arguments)
            .map(|(state_dir, json)| DaemonInvocation::Status { state_dir, json }),
        "url" => parse_daemon_client_arguments(arguments)
            .map(|(state_dir, json)| DaemonInvocation::Url { state_dir, json }),
        "token" => parse_daemon_client_arguments(arguments)
            .map(|(state_dir, json)| DaemonInvocation::Token { state_dir, json }),
        "stop" => parse_daemon_stop_arguments(arguments),
        _ => Err(()),
    };
    let invocation = match invocation {
        Ok(invocation) => invocation,
        Err(()) => usage(),
    };

    let runtime = RuntimeBuilder::multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap_or_else(|_| daemon_failure(invocation.action(), invocation.json()));
    match invocation {
        DaemonInvocation::Serve { state_dir, runners } => {
            if serve_refused_while_disabled(&state_dir) {
                return;
            }
            let mut service = bosn_service::Service::new(&state_dir)
                .with_release_version(env!("CARGO_PKG_VERSION"))
                .with_idle_exit(idle_exit_from_env());
            if !runners.is_empty() {
                let mut capacity = match bosn_service::capacity::RunnerCapacity::load(&state_dir) {
                    Ok(capacity) => capacity,
                    Err(error) => {
                        bosn_service::daemon_log!("bosn daemon serve: {error}");
                        std::process::exit(2);
                    }
                };
                for (key, value) in &runners {
                    if let Err(error) = capacity.set(key, value) {
                        bosn_service::daemon_log!("bosn daemon serve: {error}");
                        std::process::exit(2);
                    }
                }
                service = service.with_runner_capacity(capacity);
            }
            if let Err(error) = runtime.run(service.serve()) {
                if matches!(
                    error,
                    bosn_service::Error::Registry(bosn_registry::Error::WriterAlreadyHeld(_))
                ) {
                    bosn_service::daemon_log!(
                        "bosn daemon serve: another daemon holds the registry writer; leaving it in charge"
                    );
                    return;
                }
                bosn_service::daemon_log!("bosn daemon serve: {error}");
                std::process::exit(1);
            }
            println!("daemon stopped");
        }
        DaemonInvocation::Status { state_dir, json } => {
            run_daemon_status(&runtime, &state_dir, json);
        }
        DaemonInvocation::Stop { state_dir, json } => {
            if crate::daemon_client(&state_dir)
                .and_then(|client| {
                    runtime.run(client.shutdown_and_wait(std::time::Duration::from_secs(30)))
                })
                .is_err()
            {
                daemon_failure("stop", json);
            }
            if json {
                println!("{}", json!({"action": "daemon_stop", "stopped": true}));
            } else {
                println!("daemon stopped");
            }
        }
        DaemonInvocation::Url { state_dir, json } => {
            print_run_http_value(&runtime, &state_dir, "url", json);
        }
        DaemonInvocation::Token { state_dir, json } => {
            print_run_http_value(&runtime, &state_dir, "token", json);
        }
    }
}

#[cfg(unix)]
fn clear_daemon_originator() {
    use bosn_core::env_key::{CommandEnvExt, process_vars_os};
    use std::os::unix::process::CommandExt;

    let markers = bosn_service::session_env::markers(process_vars_os());
    if markers.is_empty() {
        return;
    }
    // The initial environment remains visible in /proc after unsetenv.
    // Replace this image before starting workers, preserving the daemon PID.
    let result = std::env::current_exe().map(|exe| {
        let mut command = std::process::Command::new(exe);
        command.args(std::env::args_os().skip(1));
        for name in &markers {
            command.env_remove_marker(std::ffi::OsStr::new(name));
        }
        command.exec()
    });
    let error = match result {
        Ok(error) | Err(error) => error,
    };
    bosn_service::daemon_log!(
        "bosn daemon serve: cannot clear inherited process ownership: {error}"
    );
    std::process::exit(2);
}

#[cfg(windows)]
fn clear_daemon_originator() {
    // SAFETY: called at startup before any runtime or worker threads exist.
    unsafe { bosn_service::session_env::scrub() };
}

/// A disabled state directory (#670) exits cleanly, so the unit's `Restart=on-failure`
/// never retries it.
fn serve_refused_while_disabled(state_dir: &Path) -> bool {
    let disabled = bosn_service::daemon_switch::is_disabled(state_dir);
    if disabled {
        bosn_service::daemon_log!(
            "bosn daemon serve: {}",
            bosn_service::daemon_switch::DISABLED
        );
    }
    disabled
}

fn run_daemon_status(runtime: &kernal_api::async_engine::Runtime, state_dir: &Path, json: bool) {
    let Ok(client) = crate::daemon_client(state_dir) else {
        daemon_failure("status", json)
    };
    // Ask for the version first: it is the one request every daemon
    // release answers, so a mismatch is reported, not a bare failure.
    let identity = runtime.run(client.daemon_identity()).ok();
    let status = match runtime.run(client.status()) {
        Ok(status) => status,
        Err(_) => {
            if let Some(mismatch) = identity.as_ref().and_then(|identity| {
                bosn_service::daemon_version_mismatch(
                    state_dir,
                    env!("CARGO_PKG_VERSION"),
                    identity,
                )
            }) && !json
            {
                bosn_service::daemon_log!("bosn daemon status: {mismatch}");
            }
            daemon_failure("status", json)
        }
    };
    print_daemon_status(&status, identity.as_ref(), state_dir, json);
}

pub(crate) enum DaemonInvocation {
    Serve {
        state_dir: PathBuf,
        runners: RunnerOverrides,
    },
    Status {
        state_dir: PathBuf,
        json: bool,
    },
    Url {
        state_dir: PathBuf,
        json: bool,
    },
    Token {
        state_dir: PathBuf,
        json: bool,
    },
    Stop {
        state_dir: PathBuf,
        json: bool,
    },
}

impl DaemonInvocation {
    pub(crate) fn action(&self) -> &'static str {
        match self {
            Self::Serve { .. } => "serve",
            Self::Status { .. } => "status",
            Self::Url { .. } => "url",
            Self::Token { .. } => "token",
            Self::Stop { .. } => "stop",
        }
    }

    pub(crate) fn json(&self) -> bool {
        match self {
            Self::Serve { .. } => false,
            Self::Status { json, .. }
            | Self::Url { json, .. }
            | Self::Token { json, .. }
            | Self::Stop { json, .. } => *json,
        }
    }
}

/// A daemon started by the CLI exits after this much idle time, so the next command
/// runs a daemon of its own release instead of a stale one (`BOSN_DAEMON_IDLE_EXIT_SECS`;
/// `0` keeps the daemon running until it is stopped).
const DEFAULT_IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(600);

fn idle_exit_from_env() -> Option<std::time::Duration> {
    let Some(raw) = bosn_core::env_key::EnvKey::BosnDaemonIdleExitSecs.read_os() else {
        return Some(DEFAULT_IDLE_EXIT);
    };
    match raw.to_string_lossy().trim().parse::<u64>() {
        Ok(0) => None,
        Ok(secs) => Some(std::time::Duration::from_secs(secs)),
        Err(_) => {
            bosn_service::daemon_log!(
                "bosn daemon serve: BOSN_DAEMON_IDLE_EXIT_SECS must be whole seconds"
            );
            std::process::exit(2);
        }
    }
}

/// `bosn daemon serve` runner flags (#358) override `runners.toml` and the
/// `BOSN_RUNNER_*` environment; each names one `runners.toml` key.
const DAEMON_RUNNER_FLAGS: &[(&str, &str)] = &[
    ("--runner-slots", "slots"),
    ("--runner-cpus", "cpus"),
    ("--max-task-cpus", "max_task_cpus"),
    ("--runner-memory", "memory"),
    ("--control-slots", "control_slots"),
    ("--stall-seconds", "stall_seconds"),
    ("--docker-proxy", "docker_proxy"),
];

/// `runners.toml` key and value pairs from `bosn daemon serve` flags.
pub(crate) type RunnerOverrides = Vec<(&'static str, String)>;

/// Parse every daemon argument before constructing a runtime, asking the
/// client to resolve an endpoint, or allowing `serve` to create state.
pub(crate) fn parse_daemon_serve_arguments(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(PathBuf, RunnerOverrides), ()> {
    let mut state_dir = None;
    let mut overrides = Vec::new();
    while let Some(argument) = arguments.next() {
        let argument = argument.to_string_lossy().into_owned();
        if argument == "--state-dir" {
            set_once_parsed(&mut state_dir, arguments.next(), parse_state_dir)?;
        } else if let Some((_, key)) = DAEMON_RUNNER_FLAGS.iter().find(|(f, _)| *f == argument) {
            let value = arguments.next().ok_or(())?;
            if overrides.iter().any(|(k, _)| k == key) {
                return Err(());
            }
            overrides.push((*key, value.to_string_lossy().into_owned()));
        } else {
            return Err(());
        }
    }
    Ok((state_dir.ok_or(())?, overrides))
}

/// Stopping cancels running work, so it never picks its target by default.
fn parse_daemon_stop_arguments(
    arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Result<DaemonInvocation, ()> {
    let arguments: Vec<_> = arguments.collect();
    if !arguments.iter().any(|argument| argument == "--state-dir") {
        eprintln!("bosn daemon stop: name the daemon to stop with --state-dir STATE_DIR");
        std::process::exit(2);
    }
    parse_daemon_client_arguments(arguments.into_iter())
        .map(|(state_dir, json)| DaemonInvocation::Stop { state_dir, json })
}

pub(crate) fn parse_daemon_client_arguments(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Result<(PathBuf, bool), ()> {
    let mut state_dir = None;
    let mut json = false;
    while let Some(argument) = arguments.next() {
        match argument.to_string_lossy().as_ref() {
            "--state-dir" => set_once_parsed(&mut state_dir, arguments.next(), parse_state_dir),
            "--json" if !json => {
                json = true;
                Ok(())
            }
            _ => Err(()),
        }?;
    }
    Ok((
        state_dir.unwrap_or_else(bosn_service::mcp::default_state_dir),
        json,
    ))
}

pub(crate) fn daemon_failure(action: &str, json: bool) -> ! {
    if json {
        println!(
            "{}",
            json!({"action": format!("daemon_{action}"), "error": "request failed"})
        );
    } else {
        bosn_service::daemon_log!("bosn daemon {action}: request failed");
    }
    std::process::exit(1)
}

fn print_run_http_value(
    runtime: &kernal_api::async_engine::Runtime,
    state_dir: &Path,
    field: &str,
    json_output: bool,
) {
    let live = crate::daemon_client(state_dir)
        .and_then(|client| runtime.run(client.status()))
        .is_ok();
    if !live {
        daemon_failure(field, json_output);
    }
    let path = state_dir.join(format!("run-http.{field}"));
    let value = match std::fs::read_to_string(path) {
        Ok(value) if !value.trim().is_empty() => value,
        _ => daemon_failure(field, json_output),
    };
    if json_output {
        let mut reply = serde_json::Map::new();
        reply.insert("action".into(), json!(format!("daemon_{field}")));
        reply.insert(field.into(), json!(value.trim()));
        println!("{}", serde_json::Value::Object(reply));
    } else {
        println!("{}", value.trim());
    }
}

pub(crate) fn print_daemon_status(
    status: &bosn_service::Status,
    identity: Option<&bosn_service::DaemonIdentity>,
    state_dir: &Path,
    json: bool,
) {
    let installed = crate::daemon_exe::installed_build(state_dir);
    let running = identity.and_then(|identity| identity.build.as_ref());
    let stale = identity
        .is_some_and(|identity| crate::daemon_exe::stale_build(identity, installed.as_ref()));
    let daemon_version = identity.map(|identity| identity.release.as_str());
    // Zero is a daemon that predates the protocol handshake (#509).
    let daemon_protocol = identity
        .map(|identity| identity.protocol)
        .filter(|protocol| *protocol != 0);
    let client_version = env!("CARGO_PKG_VERSION");
    let mismatch = identity.and_then(|identity| {
        bosn_service::daemon_version_mismatch(state_dir, client_version, identity)
    });
    let docker_self_heal = bosn_service::docker_self_heal::read_diagnostic(state_dir, false);
    if json {
        println!(
            "{}",
            json!({
                "action": "daemon_status",
                "running_build": running,
                "installed_build": installed,
                "stale_build": stale,
                "daemon": "online",
                "registry_id": status.registry_id,
                "schema_version": status.schema_version,
                "resources": status.resources,
                "leases": status.leases,
                "sessions": status.sessions,
                "reconciliation_required": status.reconciliation_required,
                "daemon_version": daemon_version.filter(|version| !version.is_empty()),
                "client_version": client_version,
                "daemon_protocol": daemon_protocol,
                "daemon_protocol_min": daemon_protocol
                    .and(identity.map(|identity| identity.protocol_window().0)),
                "client_protocol": bosn_service::DAEMON_PROTOCOL,
                "version_mismatch": mismatch,
                "docker_self_heal": docker_self_heal,
            })
        );
    } else {
        println!("daemon status");
        println!(
            "running_build: {}",
            serde_json::to_string(&running).unwrap()
        );
        println!(
            "installed_build: {}",
            serde_json::to_string(&installed).unwrap()
        );
        if stale {
            println!("daemon is running a stale build; it will be replaced when idle");
        }
        println!("daemon: online");
        println!(
            "daemon_version: {}",
            daemon_version
                .filter(|version| !version.is_empty())
                .unwrap_or("unknown")
        );
        println!("client_version: {client_version}");
        println!("registry_id: {}", status.registry_id);
        println!("schema_version: {}", status.schema_version);
        println!("resources: {}", status.resources);
        println!("leases: {}", status.leases);
        println!("sessions: {}", status.sessions);
        println!(
            "reconciliation_required: {}",
            status.reconciliation_required
        );
        if let Some(bosn_service::docker_self_heal::SelfHealDiagnostic::Active {
            mode,
            broken_bridge,
            docker_host,
            pid,
            remediation,
        }) = docker_self_heal
        {
            println!(
                "docker_self_heal: active ({mode}; host bridge '{broken_bridge}' missing, pid {pid})"
            );
            println!("docker_self_heal_host: {docker_host}");
            println!("docker_self_heal_remediation: {remediation}");
        }
        if let Some(mismatch) = mismatch {
            bosn_service::daemon_log!("bosn daemon status: {mismatch}");
        }
    }
}

pub(crate) fn run_mcp(mut arguments: impl Iterator<Item = std::ffi::OsString>) {
    let state_dir = match arguments.next() {
        None => bosn_service::mcp::default_state_dir(),
        Some(flag) if flag == "--state-dir" => match arguments.next() {
            Some(path) if arguments.next().is_none() => PathBuf::from(path),
            _ => usage(),
        },
        _ => usage(),
    };
    if let Err(error) = bosn_service::mcp::serve_stdio(state_dir) {
        bosn_service::daemon_log!("bosn mcp: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod client_argument_tests {
    use super::*;

    #[test]
    fn max_task_cpu_flag_overrides_file_and_environment() {
        let (_, overrides) = parse_daemon_serve_arguments(
            ["--state-dir", "/tmp/bosn", "--max-task-cpus", "12"]
                .into_iter()
                .map(Into::into),
        )
        .unwrap();
        let mut capacity = bosn_service::capacity::RunnerCapacity::defaults(Some(16));
        capacity.apply_file("max_task_cpus = 6").unwrap();
        capacity
            .apply_env(|k| (k == "BOSN_MAX_TASK_CPUS").then(|| "8".into()))
            .unwrap();
        for (key, value) in overrides {
            capacity.set(key, &value).unwrap();
        }
        assert_eq!(capacity.max_task_cpus, Some(12.0));
    }

    #[test]
    fn a_client_command_defaults_to_the_default_state_directory() {
        assert_eq!(
            parse_daemon_client_arguments(std::iter::empty()),
            Ok((bosn_service::mcp::default_state_dir(), false))
        );
        let explicit = ["--state-dir", "/state", "--json"].map(std::ffi::OsString::from);
        assert_eq!(
            parse_daemon_client_arguments(explicit.into_iter()),
            Ok((PathBuf::from("/state"), true))
        );
    }
}
