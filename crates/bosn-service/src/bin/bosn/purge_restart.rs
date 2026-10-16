//! `bosn purge`: restart a wedged dockerd, and stop every Bosn daemon first.

use std::{path::PathBuf, time::Duration};

use kernal_api::{SpawnSpec, StreamMode};

const RESTART_DEADLINE: Duration = Duration::from_secs(180);
const DAEMON_STOP_LIMIT: Duration = Duration::from_secs(30);
pub(crate) const MANUAL_RESTART: &str = "sudo systemctl restart docker";

/// How a wedged dockerd is restarted; tests supply a fake.
pub(crate) trait Restarter {
    /// `Err` carries what the operator should do instead.
    fn restart(&self) -> Result<(), String>;
}

/// Linux with systemd: `systemctl restart docker`, through `sudo -n` when not root.
pub(crate) struct SystemRestarter;

impl Restarter for SystemRestarter {
    fn restart(&self) -> Result<(), String> {
        if !cfg!(target_os = "linux") || !std::path::Path::new("/run/systemd/system").exists() {
            return Err(
                "dockerd is not answering; restart Docker (Docker Desktop: Troubleshoot > \
                 Restart) and run bosn purge again"
                    .to_owned(),
            );
        }
        let argv = restart_argv(is_root());
        let spec = argv.iter().skip(1).fold(
            SpawnSpec::new(&argv[0])
                .stdin(StreamMode::Null)
                .stdout(StreamMode::Piped)
                .stderr(StreamMode::Piped),
            |spec, arg| spec.arg(arg),
        );
        let output = kernal_api::run_bounded_command(spec, RESTART_DEADLINE, 64 * 1024).map_err(
            |error| format!("{} failed: {error}; run: {MANUAL_RESTART}", argv.join(" ")),
        )?;
        if output.exit.raw_code() == 0 {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(restart_refusal(&stderr))
    }
}

pub(crate) fn restart_argv(root: bool) -> Vec<String> {
    let base = ["systemctl", "restart", "docker"];
    let prefix: &[&str] = if root { &[] } else { &["sudo", "-n"] };
    prefix
        .iter()
        .chain(base.iter())
        .map(|s| (*s).to_owned())
        .collect()
}

/// `sudo -n` refuses rather than prompting; tell the operator the exact command.
pub(crate) fn restart_refusal(stderr: &str) -> String {
    if stderr.contains("password") {
        format!("restarting dockerd needs your password; run: {MANUAL_RESTART}")
    } else {
        format!(
            "restarting dockerd failed ({}); run: {MANUAL_RESTART}",
            stderr.trim()
        )
    }
}

/// The effective UID from `/proc/self/status`; anything unreadable is "not root".
fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status
                .lines()
                .find_map(|line| line.strip_prefix("Uid:"))
                .and_then(|ids| ids.split_whitespace().nth(1).map(|euid| euid == "0"))
        })
        .unwrap_or(false)
}

/// The state directory of a `... daemon serve --state-dir X` command line, if it is one.
pub(crate) fn daemon_state_dir(cmdline: &str) -> Option<PathBuf> {
    let words: Vec<&str> = cmdline.split_whitespace().collect();
    let serve = words
        .windows(2)
        .position(|pair| pair == ["daemon", "serve"])?;
    let flag = words[serve..]
        .iter()
        .position(|word| *word == "--state-dir")?;
    let rest = &words[serve + flag + 1..];
    // `/proc` joins argv with spaces; a state directory may hold one, so take words up to
    // the next flag.
    let end = rest
        .iter()
        .position(|word| word.starts_with("--"))
        .unwrap_or(rest.len());
    (end > 0).then(|| PathBuf::from(rest[..end].join(" ")))
}

/// Every live Bosn daemon's state directory on this machine, de-duplicated.
pub(crate) fn live_daemon_state_dirs() -> Vec<PathBuf> {
    let me = std::process::id();
    let mut dirs: Vec<PathBuf> = kernal_api::platform::host_processes::snapshot()
        .iter()
        .filter(|process| process.pid() != me && process.running())
        .filter_map(|process| {
            kernal_api::platform::process::read_process_cmdline(process.pid()).ok()
        })
        .filter_map(|cmdline| daemon_state_dir(&cmdline))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Stop each daemon through its own stop operation, in parallel. Returns failures.
pub(crate) fn stop_daemons(dirs: &[PathBuf]) -> Vec<(PathBuf, String)> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = dirs
            .iter()
            .map(|dir| (dir, scope.spawn(move || stop_daemon(dir))))
            .collect();
        handles
            .into_iter()
            .filter_map(|(dir, handle)| match handle.join() {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some((dir.clone(), error)),
                Err(_) => Some((dir.clone(), "stop panicked".to_owned())),
            })
            .collect()
    })
}

fn stop_daemon(dir: &std::path::Path) -> Result<(), String> {
    let client = bosn_service::Client::for_state(dir).map_err(|error| error.to_string())?;
    kernal_api::async_engine::RuntimeBuilder::current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?
        .run(client.shutdown_and_wait(DAEMON_STOP_LIMIT))
        .map_err(|error| error.to_string())
}
