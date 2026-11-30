//! The event kinds and their payloads (`data`).
//!
//! Payloads never deny unknown fields: within a major `v` a producer may add
//! optional fields, and an older consumer must still parse the event.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How a job or step ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Conclusion {
    Success,
    Failure,
    Cancelled,
    Skipped,
    TimedOut,
}

/// Where a step is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Started,
    Completed,
}

/// A node's overall health.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
    Down,
}

/// A local or fleet run changed state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RunStatus {
    pub status: RunPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<Conclusion>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    Queued,
    Running,
    Cancelling,
    Completed,
}

/// A job entered the queue.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobQueued {
    /// The `runs-on` labels the job asked for.
    pub labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<String>,
}

/// A job was given to a runner (`job.assigned`) or began on it (`job.started`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobRunner {
    pub runner: String,
}

/// A step started or completed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobStep {
    pub number: u32,
    pub name: String,
    pub status: StepStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<Conclusion>,
}

/// One log line of a job.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobLog {
    pub line: u64,
    /// Step number when the producer can associate this line with a step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<u32>,
    pub text: String,
}

/// A job finished.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct JobCompleted {
    pub conclusion: Conclusion,
    pub duration_ms: u64,
}

/// A VM finished booting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VmBooted {
    pub image: String,
    pub boot_ms: u64,
}

/// A VM was suspended to a snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VmSuspended {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_bytes: Option<u64>,
}

/// A VM resumed from a snapshot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VmResumed {
    pub resume_ms: u64,
}

/// A VM hit its memory limit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VmOom {
    pub rss_bytes: u64,
    pub limit_bytes: u64,
}

/// A VM was torn down.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct VmDestroyed {
    pub reason: String,
}

/// A memory sample of a VM or host.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct MemSample {
    pub rss_bytes: u64,
    pub limit_bytes: u64,
    pub swap_bytes: u64,
}

/// Where the router sent a job, and why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct RouteDecision {
    pub pool: String,
    pub reason: String,
}

/// A hold was placed on the scope.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HoldOn {
    pub reason: String,
    /// RFC 3339 time the hold lapses, if it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

/// The hold on the scope was lifted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct HoldOff {}

/// A seed image was promoted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct SeedPromoted {
    pub seed: String,
    pub digest: String,
}

/// A policy changed revision.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PolicyChanged {
    pub policy: String,
    pub revision: u64,
}

/// A feature toggle was set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToggleSet {
    pub name: String,
    pub value: bool,
}

/// A node reported its health.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct NodeHealth {
    pub status: HealthStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// This reader missed `skipped` events: refetch state, then follow the feed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Resync {
    pub skipped: u64,
}

/// Declares [`Event`] and [`KINDS`] from one list, so they cannot disagree.
macro_rules! kinds {
    ($($variant:ident = $name:literal ($payload:ty),)*) => {
        /// A known event: `kind` names it and `data` carries its payload.
        #[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
        #[serde(tag = "kind", content = "data")]
        pub enum Event {
            $(#[serde(rename = $name)] $variant($payload),)*
        }

        /// Every kind this version knows, in declaration order.
        pub const KINDS: &[&str] = &[$($name),*];

        impl Event {
            pub fn kind(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $name,)*
                }
            }
        }
    };
}

kinds! {
    RunStatus = "run.status" (RunStatus),
    JobQueued = "job.queued" (JobQueued),
    JobAssigned = "job.assigned" (JobRunner),
    JobStarted = "job.started" (JobRunner),
    JobStep = "job.step" (JobStep),
    JobLog = "job.log" (JobLog),
    JobCompleted = "job.completed" (JobCompleted),
    VmBooted = "vm.booted" (VmBooted),
    VmSuspended = "vm.suspended" (VmSuspended),
    VmResumed = "vm.resumed" (VmResumed),
    VmOom = "vm.oom" (VmOom),
    VmDestroyed = "vm.destroyed" (VmDestroyed),
    MemSample = "mem.sample" (MemSample),
    RouteDecision = "route.decision" (RouteDecision),
    HoldOn = "hold.on" (HoldOn),
    HoldOff = "hold.off" (HoldOff),
    SeedPromoted = "seed.promoted" (SeedPromoted),
    PolicyChanged = "policy.changed" (PolicyChanged),
    ToggleSet = "toggle.set" (ToggleSet),
    NodeHealth = "node.health" (NodeHealth),
    Resync = "resync" (Resync),
}
