//! `bosn purge`: parallel discovery and removal waves over a bounded worker pool.
//!
//! Every Docker call goes through [`DockerTransport`] with a deadline. A call that hits
//! its deadline marks dockerd wedged: workers stop issuing calls, and the run loop decides
//! (see [`next_step`]) whether to restart dockerd once and rediscover.

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use bosn_engine::{CommandError, DockerEngine, RunOptions};

use super::purge_plan::{ALL_KINDS, Kind, Scope, Target, WAVES, argv, select};

pub(crate) const LIST_DEADLINE: Duration = Duration::from_secs(60);
pub(crate) const REMOVE_DEADLINE: Duration = Duration::from_secs(120);
pub(crate) const PROBE_DEADLINE: Duration = Duration::from_secs(15);
pub(crate) const PRUNE_DEADLINE: Duration = Duration::from_secs(1_800);
const OUTPUT_LIMIT: usize = 16 * 1024 * 1024;

/// What one Docker call came back with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CallOutcome {
    Ok(String),
    Failed(String),
    /// The call hit its deadline: dockerd is treated as wedged.
    Hung,
}

/// The seam between purge and the Docker CLI; tests supply a fake.
pub(crate) trait DockerTransport: Sync {
    fn call(&self, args: &[String], deadline: Duration) -> CallOutcome;
}

/// The product transport: bosn-engine's bounded Docker CLI.
pub(crate) struct CliTransport;

impl DockerTransport for CliTransport {
    fn call(&self, args: &[String], deadline: Duration) -> CallOutcome {
        let options = RunOptions::bounded(deadline, OUTPUT_LIMIT);
        match DockerEngine::docker().with_args(args).capture(options) {
            Ok(result) if result.ok() => {
                CallOutcome::Ok(String::from_utf8_lossy(&result.stdout).into_owned())
            }
            Ok(result) => {
                CallOutcome::Failed(String::from_utf8_lossy(&result.stderr).trim().to_owned())
            }
            Err(CommandError::Deadline { .. }) => CallOutcome::Hung,
            Err(error) => CallOutcome::Failed(error.to_string()),
        }
    }
}

/// One attempt's view of dockerd: the transport plus the wedge flag every worker reads.
pub(crate) struct Session<'a> {
    transport: &'a dyn DockerTransport,
    wedged: AtomicBool,
}

impl<'a> Session<'a> {
    pub(crate) fn new(transport: &'a dyn DockerTransport) -> Self {
        Self {
            transport,
            wedged: AtomicBool::new(false),
        }
    }

    pub(crate) fn wedged(&self) -> bool {
        self.wedged.load(Ordering::SeqCst)
    }

    /// Run one call unless dockerd is already wedged (then report it hung at once).
    pub(crate) fn call(&self, args: &[String], deadline: Duration) -> CallOutcome {
        if self.wedged() {
            return CallOutcome::Hung;
        }
        let outcome = self.transport.call(args, deadline);
        if outcome == CallOutcome::Hung {
            self.wedged.store(true, Ordering::SeqCst);
        }
        outcome
    }

    /// `docker version` answering is the liveness proof for dockerd.
    pub(crate) fn probe(&self) -> bool {
        matches!(
            self.call(
                &argv(["version", "--format", "{{.Server.Version}}"]),
                PROBE_DEADLINE
            ),
            CallOutcome::Ok(_)
        )
    }
}

/// Run `work` over `items` on at most `jobs` threads, keeping the input order.
pub(crate) fn pool<T: Sync, R: Send>(
    jobs: usize,
    items: &[T],
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..jobs.clamp(1, items.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(index) else { break };
                    let result = work(item);
                    if let Ok(mut slots) = results.lock() {
                        slots[index] = Some(result);
                    }
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect()
}

pub(crate) type Found = HashMap<Kind, Vec<Target>>;

/// List all four kinds in parallel. `Err` names the first listing that failed.
pub(crate) fn discover(session: &Session<'_>, scope: Scope) -> Result<Found, String> {
    let listings = pool(ALL_KINDS.len(), &ALL_KINDS, |kind| {
        (*kind, session.call(&kind.list_argv(), LIST_DEADLINE))
    });
    let mut found = Found::new();
    for (kind, outcome) in listings {
        match outcome {
            CallOutcome::Ok(listing) => {
                found.insert(kind, select(scope, kind, &listing));
            }
            CallOutcome::Failed(error) => {
                return Err(format!("listing {} failed: {error}", kind.label()));
            }
            CallOutcome::Hung => return Err(format!("listing {} hung", kind.label())),
        }
    }
    Ok(found)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tally {
    pub(crate) removed: usize,
    pub(crate) failed: usize,
    /// Not attempted, or hung, because dockerd was wedged.
    pub(crate) hung: usize,
}

/// One wave's result per kind, with its wall time.
#[derive(Debug)]
pub(crate) struct WaveReport {
    pub(crate) kinds: Vec<(Kind, Tally)>,
    pub(crate) elapsed: Duration,
}

/// Remove one wave: every object of every kind in it, through one pool.
pub(crate) fn run_wave(
    session: &Session<'_>,
    jobs: usize,
    wave: &[Kind],
    found: &Found,
    on_failure: &(dyn Fn(Kind, &Target, &str) + Sync),
) -> WaveReport {
    let started = Instant::now();
    let work: Vec<(Kind, &Target)> = wave
        .iter()
        .flat_map(|kind| {
            found
                .get(kind)
                .into_iter()
                .flatten()
                .map(move |target| (*kind, target))
        })
        .collect();
    let outcomes = pool(jobs, &work, |(kind, target)| {
        session.call(&kind.remove_argv(target), REMOVE_DEADLINE)
    });
    let mut kinds: Vec<(Kind, Tally)> = wave.iter().map(|kind| (*kind, Tally::default())).collect();
    for ((kind, target), outcome) in work.iter().zip(outcomes) {
        let Some((_, tally)) = kinds.iter_mut().find(|(k, _)| k == kind) else {
            continue;
        };
        match outcome {
            CallOutcome::Ok(_) => tally.removed += 1,
            CallOutcome::Failed(error) => {
                tally.failed += 1;
                on_failure(*kind, target, &error);
            }
            CallOutcome::Hung => tally.hung += 1,
        }
    }
    WaveReport {
        kinds,
        elapsed: started.elapsed(),
    }
}

/// Every wave in dependency order. A wedged dockerd stops the run after the current wave.
pub(crate) fn run_waves(
    session: &Session<'_>,
    jobs: usize,
    found: &Found,
    on_wave: &mut dyn FnMut(&WaveReport),
    on_failure: &(dyn Fn(Kind, &Target, &str) + Sync),
) {
    for wave in WAVES {
        let report = run_wave(session, jobs, wave, found, on_failure);
        on_wave(&report);
        if session.wedged() {
            return;
        }
    }
}

/// `docker builder prune --all --force`, for the `all` scope.
pub(crate) fn prune_build_cache(session: &Session<'_>) -> CallOutcome {
    session.call(
        &argv(["builder", "prune", "--all", "--force"]),
        PRUNE_DEADLINE,
    )
}

/// What the run loop does after one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    Done,
    Restart,
    GiveUp,
}

/// At most one dockerd restart per run.
pub(crate) const MAX_RESTARTS: u32 = 1;

pub(crate) const fn next_step(wedged: bool, restarts_used: u32) -> Step {
    match (wedged, restarts_used < MAX_RESTARTS) {
        (false, _) => Step::Done,
        (true, true) => Step::Restart,
        (true, false) => Step::GiveUp,
    }
}
