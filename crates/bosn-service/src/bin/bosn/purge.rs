//! `bosn purge`: stop every Bosn daemon, then remove Docker objects fast, in parallel
//! dependency waves, restarting a wedged dockerd at most once (#664).

use std::time::{Duration, Instant};

use super::{
    purge_exec::{
        CallOutcome, CliTransport, DockerTransport, Found, Session, Step, Tally, discover,
        next_step, prune_build_cache, run_waves,
    },
    purge_plan::{ALL_KINDS, Scope},
    purge_prompt::{Decision, choose, confirm, decide, interactive},
    purge_restart::{Restarter, SystemRestarter, live_daemon_state_dirs, stop_daemons},
};

pub(crate) const USAGE: &str =
    "usage: bosn purge [--scope bosn|all] [--yes] [--dry-run] [--jobs N (default 32)]";
const DEFAULT_JOBS: usize = 32;
const MAX_JOBS: usize = 256;
const RECOVERY_LIMIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PurgeArgs {
    pub(crate) scope: Option<Scope>,
    pub(crate) yes: bool,
    pub(crate) dry_run: bool,
    pub(crate) jobs: usize,
}

pub(crate) fn parse_args(
    mut arguments: impl Iterator<Item = std::ffi::OsString>,
) -> Result<PurgeArgs, ()> {
    let mut scope = None;
    let mut jobs = None;
    let (mut yes, mut dry_run) = (false, false);
    while let Some(argument) = arguments.next() {
        match argument.to_str().ok_or(())? {
            "--scope" => super::set_once_parsed(&mut scope, arguments.next(), |value| {
                Scope::parse(value.to_str().ok_or(())?)
            })?,
            "--jobs" => super::set_once_parsed(&mut jobs, arguments.next(), |value| {
                super::parse_usize(value)
                    .and_then(|n| (1..=MAX_JOBS).contains(&n).then_some(n).ok_or(()))
            })?,
            "--yes" if !yes => yes = true,
            "--dry-run" if !dry_run => dry_run = true,
            _ => return Err(()),
        }
    }
    Ok(PurgeArgs {
        scope,
        yes,
        dry_run,
        jobs: jobs.unwrap_or(DEFAULT_JOBS),
    })
}

pub(crate) fn run(arguments: impl Iterator<Item = std::ffi::OsString>) {
    let args = parse_args(arguments).unwrap_or_else(|()| {
        eprintln!("{USAGE}");
        std::process::exit(2)
    });
    let decision =
        decide(args.scope, args.yes, args.dry_run, interactive()).unwrap_or_else(|refusal| {
            eprintln!("{refusal}");
            std::process::exit(2)
        });
    let scope = match decision {
        Decision::Run(scope) => Some(scope),
        Decision::Confirm(scope) => confirm(scope).then_some(scope),
        Decision::Choose => choose(),
    }
    .unwrap_or_else(|| {
        eprintln!("bosn purge: aborted, nothing removed");
        std::process::exit(1)
    });
    println!(
        "bosn purge: {}{}",
        scope.label(),
        if args.dry_run { " (dry run)" } else { "" }
    );
    if !args.dry_run {
        stop_all_daemons();
    }
    let before = free_bytes();
    let started = Instant::now();
    let result = purge(
        &CliTransport,
        &SystemRestarter,
        scope,
        args.jobs,
        args.dry_run,
        &mut |line| println!("{line}"),
    );
    if !args.dry_run {
        println!(
            "free: {} -> {} in {:.1}s",
            gigabytes(before),
            gigabytes(free_bytes()),
            started.elapsed().as_secs_f64()
        );
        println!("note: the next bosn command starts a fresh daemon");
    }
    match result {
        Ok(summary) if summary.failed == 0 => {}
        Ok(summary) => {
            eprintln!("bosn purge: {} removals failed", summary.failed);
            std::process::exit(1)
        }
        Err(error) => {
            eprintln!("bosn purge: {error}");
            std::process::exit(1)
        }
    }
}

/// Stop every live daemon so none recreates objects mid-purge.
fn stop_all_daemons() {
    let dirs = live_daemon_state_dirs();
    if dirs.is_empty() {
        println!("daemons: none running");
        return;
    }
    let failures = stop_daemons(&dirs);
    println!(
        "daemons: stopped {} of {}",
        dirs.len() - failures.len(),
        dirs.len()
    );
    for (dir, error) in failures {
        eprintln!("  could not stop the daemon for {}: {error}", dir.display());
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Summary {
    pub(crate) removed: usize,
    pub(crate) failed: usize,
    pub(crate) restarts: u32,
}

/// The run loop: attempt, and on a wedged dockerd restart it once and rediscover.
pub(crate) fn purge(
    transport: &dyn DockerTransport,
    restarter: &dyn Restarter,
    scope: Scope,
    jobs: usize,
    dry_run: bool,
    out: &mut dyn FnMut(&str),
) -> Result<Summary, String> {
    let mut summary = Summary::default();
    loop {
        let session = Session::new(transport);
        let attempt = attempt(&session, scope, jobs, dry_run, out, &mut summary);
        match next_step(session.wedged(), summary.restarts) {
            Step::Done => return attempt.map(|()| summary),
            Step::GiveUp => {
                return Err("dockerd stopped answering again after a restart; \
                     restart Docker and run bosn purge again"
                    .to_owned());
            }
            Step::Restart => {
                out("dockerd is wedged (a docker call hit its deadline); restarting it");
                restarter.restart()?;
                wait_for_docker(transport)?;
                summary.restarts += 1;
                out("dockerd answers again; resuming from rediscovery");
            }
        }
    }
}

fn attempt(
    session: &Session<'_>,
    scope: Scope,
    jobs: usize,
    dry_run: bool,
    out: &mut dyn FnMut(&str),
    summary: &mut Summary,
) -> Result<(), String> {
    if !session.probe() {
        return Err(if session.wedged() {
            "docker version did not answer".to_owned()
        } else {
            "Docker is not reachable (docker version failed)".to_owned()
        });
    }
    let tick = Instant::now();
    let found = discover(session, scope)?;
    out(&format!(
        "[{:6.2}s] discover: {}",
        tick.elapsed().as_secs_f64(),
        counts(&found)
    ));
    if dry_run {
        for kind in ALL_KINDS {
            for target in found.get(&kind).into_iter().flatten() {
                out(&format!("  {:10} {}", kind.label(), target.name));
            }
        }
        if scope.prunes_build_cache() {
            out("  build cache: all of it (docker builder prune --all)");
        }
        return Ok(());
    }
    std::thread::scope(|threads| {
        let prune = scope
            .prunes_build_cache()
            .then(|| (Instant::now(), threads.spawn(|| prune_build_cache(session))));
        let report_failure =
            |kind: super::purge_plan::Kind, target: &super::purge_plan::Target, error: &str| {
                eprintln!("  failed: {} {}: {error}", kind.label(), target.name);
            };
        run_waves(
            session,
            jobs,
            &found,
            &mut |report| {
                for (kind, tally) in &report.kinds {
                    summary.removed += tally.removed;
                    summary.failed += tally.failed;
                    out(&format!(
                        "[{:6.2}s] {}: {}",
                        report.elapsed.as_secs_f64(),
                        kind.label(),
                        tally_text(*tally)
                    ));
                }
            },
            &report_failure,
        );
        if let Some((started, handle)) = prune {
            let text = match handle.join() {
                Ok(CallOutcome::Ok(stdout)) => stdout
                    .lines()
                    .rfind(|line| line.to_ascii_lowercase().contains("reclaimed"))
                    .unwrap_or("nothing reclaimed")
                    .trim()
                    .to_owned(),
                Ok(CallOutcome::Failed(error)) => format!("failed: {error}"),
                Ok(CallOutcome::Hung) => "hung".to_owned(),
                Err(_) => "panicked".to_owned(),
            };
            out(&format!(
                "[{:6.2}s] build cache: {text}",
                started.elapsed().as_secs_f64()
            ));
        }
    });
    Ok(())
}

/// Wait (bounded) for `docker version` to answer after a restart.
fn wait_for_docker(transport: &dyn DockerTransport) -> Result<(), String> {
    let started = Instant::now();
    while started.elapsed() < RECOVERY_LIMIT {
        if Session::new(transport).probe() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(format!(
        "dockerd did not answer within {}s of its restart",
        RECOVERY_LIMIT.as_secs()
    ))
}

pub(crate) fn counts(found: &Found) -> String {
    ALL_KINDS
        .iter()
        .map(|kind| format!("{} {}", found.get(kind).map_or(0, Vec::len), kind.label()))
        .collect::<Vec<_>>()
        .join(", ")
}

fn tally_text(tally: Tally) -> String {
    let mut text = format!("{} removed, {} failed", tally.removed, tally.failed);
    if tally.hung > 0 {
        text.push_str(&format!(", {} hung", tally.hung));
    }
    text
}

fn free_bytes() -> Option<u64> {
    let root = std::path::Path::new("/var/lib/docker");
    let path = if root.exists() {
        root
    } else {
        std::path::Path::new("/")
    };
    kernal_api::platform::resources::available_space(path).ok()
}

fn gigabytes(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || "?".to_owned(),
        |bytes| format!("{:.0} GB", bytes as f64 / 1e9),
    )
}
