//! Project the durable local journal into a resumable forge-events stream.

use std::collections::{HashMap, VecDeque};

use forge_events::{
    Body, Conclusion, Envelope, Event, JobCompleted, JobLog, JobQueued, JobRunner, JobStep, Resync,
    RunPhase, RunStatus, StepStatus,
};
use kernal_api::http_server::SseEvent;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::ci::{
    cursor::{self, Payload},
    model::{ItemConclusion, ItemStatus, Job, LogRecord},
    status::StatusSnapshot,
    wire::{self, RunRecord, RunState},
};

use super::local::{ORG, REPO, job_id, numeric_id};

const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

pub(super) struct Projection {
    run: u64,
    identity: u128,
    timestamp: OffsetDateTime,
    after: Option<u128>,
    phase: Option<RunStatus>,
    jobs: HashMap<String, Job>,
}

impl Projection {
    pub(super) fn new(record: &RunRecord, resume: Option<&str>) -> Option<Self> {
        let run = numeric_id(&record.id);
        let timestamp =
            OffsetDateTime::from_unix_timestamp_nanos((record.created_at * 1e9) as i128)
                .unwrap_or(OffsetDateTime::UNIX_EPOCH);
        // A ULID carries 48 timestamp bits and 80 payload bits. Use 32 bits
        // for the run, 32 for its journal position after BASE, and 16 for
        // multiple changes recorded in the same snapshot.
        let millis = (timestamp.unix_timestamp_nanos() / 1_000_000).clamp(0, (1 << 48) - 1);
        let identity = ((millis as u128) << 80) | (u128::from(run as u32) << 48);
        let after = match resume {
            Some(id) => {
                let after = decode(id)?;
                if after >> 48 != identity >> 48 {
                    return None;
                }
                Some(after)
            }
            None => None,
        };
        Some(Self {
            run,
            identity,
            timestamp,
            after,
            phase: None,
            jobs: HashMap::new(),
        })
    }

    pub(super) fn apply(&mut self, record: cursor::Event) -> VecDeque<SseEvent> {
        // Reserve the lower half of the position space for legacy snapshots.
        let position = if record.seq < cursor::BASE {
            record.seq
        } else {
            (1 << 31) + record.seq - cursor::BASE
        };
        let Ok(position) = u32::try_from(position) else {
            return VecDeque::new();
        };
        let base = self.identity | (u128::from(position) << 16);
        let mut changes = Vec::new();
        match record.payload {
            Payload::Status(status) => self.status_changes(status, &mut changes),
            Payload::Log(log) => changes.push(self.log_change(log)),
        }

        let mut output = VecDeque::new();
        for ((job, timestamp, event), index) in changes.into_iter().zip(1..=u16::MAX) {
            let id = base | u128::from(index);
            if let Some(after) = self.after {
                if id <= after {
                    if id == after {
                        self.after = None;
                    }
                    continue;
                }
                // A cursor inside a gap may refer to a status that was lost.
                // Reserve index zero in each entry for this marker.
                output.push_back(self.frame(
                    id - 1,
                    None,
                    None,
                    Event::Resync(Resync { skipped: 0 }),
                ));
                self.after = None;
            }
            output.push_back(self.frame(id, job, timestamp.as_deref(), event));
        }
        output
    }

    fn status_changes(&mut self, status: StatusSnapshot, changes: &mut Vec<Change>) {
        let phase = RunStatus {
            status: match status.state {
                RunState::Queued => RunPhase::Queued,
                RunState::Running if status.cancel_requested_at.is_some() => RunPhase::Cancelling,
                RunState::Running => RunPhase::Running,
                RunState::Done => RunPhase::Completed,
            },
            conclusion: status.conclusion.map(run_conclusion),
        };
        if self.phase.as_ref() != Some(&phase) {
            self.phase = Some(phase.clone());
            changes.push((None, None, Event::RunStatus(phase)));
        }
        for job in status.tree.groups.into_iter().flat_map(|group| group.jobs) {
            self.job_changes(&job, changes);
            self.jobs.insert(job.key.clone(), job);
        }
    }

    fn job_changes(&self, job: &Job, changes: &mut Vec<Change>) {
        let id = Some(job_id(self.run, &job.key));
        let old = self.jobs.get(&job.key);
        if old.is_none() {
            changes.push((
                id,
                None,
                Event::JobQueued(JobQueued {
                    labels: Vec::new(),
                    workflow: None,
                }),
            ));
        }
        if job.status == ItemStatus::InProgress
            && old.is_none_or(|previous| previous.status != job.status)
        {
            changes.push((
                id,
                job.started_at.clone(),
                Event::JobStarted(JobRunner {
                    runner: "bosn".into(),
                }),
            ));
        }
        for (index, step) in job.sections.iter().enumerate() {
            let prior = old.and_then(|job| job.sections.iter().find(|old| old.id == step.id));
            if prior.is_some_and(|prior| prior.status == step.status) {
                continue;
            }
            let (state, time) = match step.status {
                ItemStatus::Queued => continue,
                ItemStatus::InProgress => (StepStatus::Started, &step.started_at),
                ItemStatus::Completed => (StepStatus::Completed, &step.completed_at),
            };
            changes.push((
                id,
                time.clone(),
                Event::JobStep(JobStep {
                    number: (index + 1) as u32,
                    name: step.name.clone(),
                    status: state,
                    conclusion: step.conclusion.map(item_conclusion),
                }),
            ));
        }
        if job.status == ItemStatus::Completed
            && old.is_none_or(|previous| previous.status != job.status)
        {
            changes.push((
                id,
                job.completed_at.clone(),
                Event::JobCompleted(JobCompleted {
                    conclusion: job.conclusion.map_or(Conclusion::Skipped, item_conclusion),
                    duration_ms: job.duration_ms.unwrap_or(0),
                }),
            ));
        }
    }

    fn log_change(&self, log: LogRecord) -> Change {
        let job_id = log.job.as_deref().map(|key| job_id(self.run, key));
        let step = log
            .job
            .as_ref()
            .and_then(|key| self.jobs.get(key))
            .and_then(|job| {
                let section = log.section.as_deref()?;
                let index = job.sections.iter().position(|item| item.id == section)?;
                u32::try_from(index + 1).ok()
            });
        (
            job_id,
            None,
            Event::JobLog(JobLog {
                line: log.seq,
                step,
                text: log.text,
            }),
        )
    }

    fn frame(&self, id: u128, job_id: Option<u64>, time: Option<&str>, event: Event) -> SseEvent {
        let timestamp = time
            .and_then(|time| OffsetDateTime::parse(time, &Rfc3339).ok())
            .unwrap_or(self.timestamp);
        let envelope = Envelope {
            v: forge_events::V,
            id: encode(id),
            ts: timestamp.format(&Rfc3339).expect("valid local timestamp"),
            source: "bosn".into(),
            org: Some(ORG.into()),
            repo: Some(REPO.into()),
            run_id: Some(self.run),
            run_attempt: Some(1),
            job_id,
            scope: Some(if job_id.is_some() { "job" } else { "run" }.into()),
            host: None,
            vm: None,
            body: Body::Known(event),
        };
        SseEvent {
            id: Some(envelope.id.clone()),
            event: Some(envelope.kind().into()),
            data: serde_json::to_string(&envelope).expect("forge event serializes"),
        }
    }
}

type Change = (Option<u64>, Option<String>, Event);

fn encode(mut value: u128) -> String {
    let mut encoded = [b'0'; 26];
    for digit in encoded.iter_mut().rev() {
        *digit = DIGITS[(value & 31) as usize];
        value >>= 5;
    }
    String::from_utf8(encoded.to_vec()).expect("ULID alphabet is ASCII")
}

fn decode(encoded: &str) -> Option<u128> {
    if encoded.len() != 26 {
        return None;
    }
    encoded.bytes().try_fold(0u128, |value, digit| {
        let digit = DIGITS.iter().position(|&candidate| candidate == digit)?;
        value.checked_mul(32)?.checked_add(digit as u128)
    })
}

fn item_conclusion(value: ItemConclusion) -> Conclusion {
    match value {
        ItemConclusion::Success => Conclusion::Success,
        ItemConclusion::Failure => Conclusion::Failure,
        ItemConclusion::Cancelled => Conclusion::Cancelled,
        ItemConclusion::Skipped | ItemConclusion::Unsupported | ItemConclusion::RemoteOnly => {
            Conclusion::Skipped
        }
    }
}

fn run_conclusion(value: wire::Conclusion) -> Conclusion {
    match value {
        wire::Conclusion::Success => Conclusion::Success,
        wire::Conclusion::Cancelled => Conclusion::Cancelled,
        wire::Conclusion::TimedOut => Conclusion::TimedOut,
        _ => Conclusion::Failure,
    }
}
