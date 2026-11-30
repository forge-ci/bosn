//! Same-origin snapshot endpoints for the embedded run explorer.

use kernal_api::{async_engine, http_server};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ci::{
    CiRuntime,
    model::{ItemConclusion, ItemStatus, Job},
    wire::{Conclusion, RunRecord, RunState},
};

use super::{forge_feed::Projection, header, json, routes::RouteError, status_sse, text};

pub(super) const ORG: &str = "local";
pub(super) const REPO: &str = "workspace";
const PAGE: usize = 50;

pub(super) fn numeric_id(key: &str) -> u64 {
    let hash = Sha256::digest(key.as_bytes());
    let prefix = u64::from_be_bytes(hash[..8].try_into().expect("eight bytes"));
    1 + (prefix >> 12)
}

pub(super) fn job_id(run: u64, key: &str) -> u64 {
    numeric_id(&format!("{run}/{key}"))
}

#[derive(Debug, PartialEq)]
pub enum LocalRoute {
    Organizations,
    Repositories,
    Runs {
        after: Option<u64>,
    },
    Run {
        id: u64,
        after: Option<u64>,
    },
    Job {
        run: u64,
        job: u64,
    },
    Log {
        run: u64,
        job: u64,
        from: u64,
        step: Option<usize>,
    },
    Events {
        run: Option<u64>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    run: Option<u64>,
    attempt: Option<u32>,
    after: Option<u64>,
    from: Option<u64>,
    step: Option<usize>,
}

impl LocalRoute {
    pub(super) fn parse(parts: &[&str], query: &[(String, String)]) -> Result<Self, RouteError> {
        let Query {
            run,
            attempt,
            after,
            from,
            step,
        } = super::routes::typed_query(query)?;
        let id = |value: &str| {
            value
                .parse::<u64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or_else(|| RouteError::BadRequest("invalid local id".into()))
        };
        if attempt.is_some_and(|attempt| attempt != 1) {
            return Err(RouteError::NotFound);
        }
        Ok(match parts {
            ["orgs"] => Self::Organizations,
            [ORG, "orgs", ORG, "repos"] => Self::Repositories,
            [ORG, "orgs", ORG, "repos", REPO] => Self::Runs { after },
            [ORG, "runs", key] => Self::Run {
                id: id(key)?,
                after,
            },
            [ORG, "jobs", key] if let Some(run) = run => Self::Job { run, job: id(key)? },
            [ORG, "jobs", key, "log"] if let Some(run) = run => Self::Log {
                run,
                job: id(key)?,
                from: from.unwrap_or(0),
                step,
            },
            [ORG, "events"] => Self::Events { run },
            _ => return Err(RouteError::NotFound),
        })
    }
}

#[derive(Serialize)]
struct Snapshot<'a, S, C> {
    id: u64,
    run_attempt: u32,
    status: S,
    conclusion: Option<C>,
    name: &'a str,
}

#[derive(Serialize)]
struct Run<'a> {
    #[serde(flatten)]
    snapshot: Snapshot<'a, &'static str, Conclusion>,
    local_id: &'a str,
    workspace: &'a str,
    actor: &'a str,
    reason: Option<&'a str>,
    stages: &'a [crate::ci::wire::StageTiming],
}

#[derive(Serialize)]
struct JobView<'a> {
    #[serde(flatten)]
    snapshot: Snapshot<'a, ItemStatus, ItemConclusion>,
    run_id: u64,
    local_key: &'a str,
}

#[derive(Serialize)]
struct RunView<'a> {
    org: &'static str,
    repo: &'static str,
    run: Run<'a>,

    jobs: Vec<JobView<'a>>,
}

fn run_view(record: &RunRecord) -> Run<'_> {
    Run {
        snapshot: Snapshot {
            id: numeric_id(&record.id),
            run_attempt: 1,
            status: match record.state {
                RunState::Queued => "queued",
                RunState::Running if record.cancel_requested_at.is_some() => "cancelling",
                RunState::Running => "in_progress",
                RunState::Done => "completed",
            },
            conclusion: record.conclusion,
            name: &record.workflow,
        },
        local_id: &record.id,
        workspace: &record.workspace,
        actor: &record.actor,
        reason: record.reason.as_deref(),
        stages: &record.stages,
    }
}

fn job_view(run: u64, job: &Job) -> JobView<'_> {
    JobView {
        snapshot: Snapshot {
            id: job_id(run, &job.key),
            run_attempt: 1,
            status: job.status,
            conclusion: job.conclusion,
            name: &job.name,
        },
        run_id: run,
        local_key: &job.job_id,
    }
}

fn reply(data: &impl Serialize) -> http_server::Response {
    match serde_json::to_string(data) {
        Ok(body) => json(200, body),
        Err(_) => text(500, "response encoding failed"),
    }
}

pub(super) async fn respond(
    ci: &CiRuntime,
    route: LocalRoute,
    request: &http_server::Request,
) -> http_server::Response {
    let load = |id| ci.record_for_ui(|key| numeric_id(key) == id);
    match route {
        LocalRoute::Organizations => reply(&[ORG]),
        LocalRoute::Repositories => reply(&serde_json::json!({ "repos": [REPO] })),
        LocalRoute::Runs { after } => {
            let listing = ci.list_for_ui().runs;
            let start = after
                .and_then(|after| {
                    listing
                        .iter()
                        .position(|view| numeric_id(&view.record.id) == after)
                })
                .map_or(0, |index| index + 1);
            let runs: Vec<_> = listing
                .iter()
                .skip(start)
                .take(PAGE)
                .map(|view| run_view(&view.record))
                .collect();
            reply(&serde_json::json!({ "runs": runs }))
        }
        LocalRoute::Run { id, after } => {
            let Some(record) = load(id) else {
                return text(404, "run not found");
            };
            let start = after
                .and_then(|after| {
                    record
                        .tree
                        .jobs()
                        .position(|job| job_id(id, &job.key) == after)
                })
                .map_or(0, |index| index + 1);
            let jobs = record
                .tree
                .jobs()
                .skip(start)
                .take(PAGE)
                .map(|job| job_view(id, job))
                .collect();
            reply(&RunView {
                org: ORG,
                repo: REPO,
                run: run_view(&record),
                jobs,
            })
        }
        LocalRoute::Job { run, job } => {
            let record = load(run);
            match record.as_ref().and_then(|record| {
                record
                    .tree
                    .jobs()
                    .find(|item| job_id(run, &item.key) == job)
            }) {
                Some(job) => reply(&job_view(run, job)),
                None => text(404, "job not found"),
            }
        }
        LocalRoute::Log {
            run,
            job,
            from,
            step,
        } => {
            let Some(record) = load(run) else {
                return text(404, "run not found");
            };
            log_reply(ci, record, run, job, step, from).await
        }

        LocalRoute::Events { run: Some(run) } => {
            let Some(record) = load(run) else {
                return text(404, "run not found");
            };
            let Some(projection) = Projection::new(&record, header(request, "last-event-id"))
            else {
                return text(400, "invalid Last-Event-ID");
            };
            status_sse::response_with(ci, &record.id, 0, Some(projection))
        }
        LocalRoute::Events { run: None } => http_server::Response::new(200, Vec::new())
            .and_then(|response| response.with_header("content-type", "text/event-stream"))
            .unwrap_or_else(|_| text(500, "event stream unavailable")),
    }
}

async fn log_reply(
    ci: &CiRuntime,
    record: RunRecord,
    run: u64,
    job: u64,
    step: Option<usize>,
    from: u64,
) -> http_server::Response {
    let Some(job) = record
        .tree
        .jobs()
        .find(|item| job_id(run, &item.key) == job)
    else {
        return text(404, "job not found");
    };
    let section = step
        .and_then(|step| step.checked_sub(1))
        .and_then(|index| job.sections.get(index))
        .map(|section| section.id.clone());
    if step.is_some() && section.is_none() {
        return reply(&LogPage {
            next: from,
            eof: record.state == RunState::Done,
            chunks: Vec::new(),
        });
    }
    let job = job.key.clone();
    let store = ci.status_store();
    match async_engine::launch_blocking(move || {
        logs(&store, &record, &job, section.as_deref(), from)
    })
    .await
    {
        Ok(page) => reply(&page),
        Err(_) => text(500, "log read failed"),
    }
}

#[derive(Serialize)]
struct LogChunk {
    offset: u64,
    data: String,
}

#[derive(Serialize)]
struct LogPage {
    next: u64,
    eof: bool,
    chunks: Vec<LogChunk>,
}

fn logs(
    store: &crate::ci::store::Store,
    record: &RunRecord,
    job: &str,
    section: Option<&str>,
    from: u64,
) -> LogPage {
    let mut page = LogPage {
        next: from,
        eof: record.state == RunState::Done,
        chunks: Vec::new(),
    };
    let mut offset = 0;
    for (log, _) in store
        .scan(&record.id, 0)
        .take_while(|(log, _)| log.seq <= record.log_records)
    {
        if log.job.as_deref() != Some(job)
            || section.is_some_and(|section| log.section.as_deref() != Some(section))
        {
            continue;
        }
        let mut data = log.text;
        if !data.ends_with('\n') {
            data.push('\n');
        }
        let end = offset + data.len() as u64;
        if end > from {
            if !page.chunks.is_empty() && end - from > 64 * 1024 {
                page.eof = false;
                break;
            }
            page.chunks.push(LogChunk { offset, data });
            page.next = end;
        }
        offset = end;
    }
    page
}
