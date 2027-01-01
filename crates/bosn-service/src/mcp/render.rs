//! Rendering typed daemon replies as MCP tool results.

use std::path::PathBuf;

use serde::Serialize;

use super::*;

fn to_value<T: Serialize>(payload: T) -> Value {
    serde_json::to_value(payload).expect("typed MCP reply must serialize to JSON")
}

#[derive(Serialize)]
struct StatusPayload {
    registry_id: String,
    schema_version: u32,
    resources: u64,
    leases: u64,
    sessions: u64,
    reconciliation_required: bool,
}

pub(crate) fn status_json(status: Status) -> Value {
    to_value(StatusPayload {
        registry_id: status.registry_id,
        schema_version: status.schema_version,
        resources: status.resources,
        leases: status.leases,
        sessions: status.sessions,
        reconciliation_required: status.reconciliation_required,
    })
}

#[derive(Serialize)]
struct DoctorPayload {
    daemon: String,
    registry: String,
    engine: String,
    client_version: Option<String>,
    server_version: Option<String>,
}

pub(crate) fn doctor_json(report: DoctorReport) -> Value {
    to_value(DoctorPayload {
        daemon: report.daemon,
        registry: report.registry,
        engine: report.engine,
        client_version: report.client_version,
        server_version: report.server_version,
    })
}

#[derive(Serialize)]
struct ResourceRecordPayload {
    id: String,
    kind: String,
    name: String,
    stack: String,
    generation: String,
    state: String,
    retention: String,
    created_at: f64,
    last_used: f64,
}

#[derive(Serialize)]
struct ResourcePagePayload {
    next: Option<u64>,
    records: Vec<ResourceRecordPayload>,
}

pub(crate) fn resource_page_json(page: RegistryResourcePage) -> Value {
    to_value(ResourcePagePayload {
        next: page.next,
        records: page
            .records
            .into_iter()
            .map(|record| ResourceRecordPayload {
                id: record.id,
                kind: record.kind,
                name: record.name,
                stack: record.stack,
                generation: record.generation,
                state: record.state,
                retention: record.retention,
                created_at: record.created_at,
                last_used: record.last_used,
            })
            .collect(),
    })
}

#[derive(Serialize)]
struct SetupEnsureEventPayload {
    cursor: u64,
    at: f64,
    kind: String,
    detail: String,
}

#[derive(Serialize)]
struct SetupEnsureEventPagePayload {
    next: Option<u64>,
    records: Vec<SetupEnsureEventPayload>,
}

pub(crate) fn setup_ensure_event_page_json(page: SetupEnsureEventPage) -> Value {
    to_value(SetupEnsureEventPagePayload {
        next: page.next,
        records: page
            .records
            .into_iter()
            .map(|record| SetupEnsureEventPayload {
                cursor: record.cursor,
                at: record.at,
                kind: record.kind,
                detail: record.detail,
            })
            .collect(),
    })
}

#[derive(Serialize)]
struct GcCandidatePayload {
    id: String,
    name: String,
    generation: String,
    token: String,
    reason: String,
}

#[derive(Serialize)]
struct SetupGcCountsPayload {
    protected_not_retired: u64,
    protected_ambiguous_use: u64,
    protected_lease: u64,
    protected_session: u64,
    excluded_unmanaged: u64,
}

#[derive(Serialize)]
struct SetupGcPreviewPayload {
    next: Option<u64>,
    candidates: Vec<GcCandidatePayload>,
    counts: SetupGcCountsPayload,
}

pub(crate) fn setup_gc_preview_json(page: SetupGcPreviewPage) -> Value {
    to_value(SetupGcPreviewPayload {
        next: page.next,
        candidates: page
            .candidates
            .into_iter()
            .map(|candidate| GcCandidatePayload {
                id: candidate.id,
                name: candidate.name,
                generation: candidate.generation,
                token: candidate.token,
                reason: candidate.reason,
            })
            .collect(),
        counts: SetupGcCountsPayload {
            protected_not_retired: page.counts.protected_not_retired,
            protected_ambiguous_use: page.counts.protected_ambiguous_use,
            protected_lease: page.counts.protected_lease,
            protected_session: page.counts.protected_session,
            excluded_unmanaged: page.counts.excluded_unmanaged,
        },
    })
}

#[derive(Serialize)]
struct SetupReconcileRecordPayload {
    id: String,
    name: String,
    generation: String,
    drift: crate::SetupReconcileDrift,
    repair_token: Option<String>,
}

#[derive(Serialize)]
struct SetupReconcilePreviewPayload {
    preview_only: bool,
    next: Option<u64>,
    records: Vec<SetupReconcileRecordPayload>,
}

pub(crate) fn setup_reconcile_preview_json(page: SetupReconcilePreviewPage) -> Value {
    to_value(SetupReconcilePreviewPayload {
        preview_only: true,
        next: page.next,
        records: page
            .records
            .into_iter()
            .map(|record| SetupReconcileRecordPayload {
                id: record.id,
                name: record.name,
                generation: record.generation,
                drift: record.drift,
                repair_token: record.repair_token,
            })
            .collect(),
    })
}

#[derive(Serialize)]
struct SetupReconcileRepairPayload {
    repaired: bool,
    already_repaired: bool,
}

pub(crate) fn setup_reconcile_repair_missing_json(
    result: SetupReconcileMissingRepairResult,
) -> Value {
    to_value(SetupReconcileRepairPayload {
        repaired: result.repaired,
        already_repaired: result.already_repaired,
    })
}

#[derive(Serialize)]
struct GcApplyPayload {
    removed: bool,
    reconciled_missing: bool,
}

pub(crate) fn setup_gc_apply_json(result: SetupGcApplyResult) -> Value {
    to_value(GcApplyPayload {
        removed: result.removed,
        reconciled_missing: result.reconciled_missing,
    })
}

#[derive(Serialize)]
struct ManifestVolumeGcCountsPayload {
    protected_not_retired: u64,
    protected_policy: u64,
    protected_ambiguous_use: u64,
    protected_lease: u64,
    protected_session: u64,
    protected_intent: u64,
    excluded_unmanaged: u64,
}

#[derive(Serialize)]
struct ManifestVolumeGcPreviewPayload {
    preview_only: bool,
    next: Option<u64>,
    candidates: Vec<GcCandidatePayload>,
    counts: ManifestVolumeGcCountsPayload,
}

pub(crate) fn manifest_volume_gc_preview_json(page: ManifestVolumeGcPreviewPage) -> Value {
    to_value(ManifestVolumeGcPreviewPayload {
        preview_only: true,
        next: page.next,
        candidates: page
            .candidates
            .into_iter()
            .map(|v| GcCandidatePayload {
                id: v.id,
                name: v.name,
                generation: v.generation,
                token: v.token,
                reason: v.reason,
            })
            .collect(),
        counts: ManifestVolumeGcCountsPayload {
            protected_not_retired: page.counts.protected_not_retired,
            protected_policy: page.counts.protected_policy,
            protected_ambiguous_use: page.counts.protected_ambiguous_use,
            protected_lease: page.counts.protected_lease,
            protected_session: page.counts.protected_session,
            protected_intent: page.counts.protected_intent,
            excluded_unmanaged: page.counts.excluded_unmanaged,
        },
    })
}

pub(crate) fn manifest_volume_gc_apply_json(result: ManifestVolumeGcApplyResult) -> Value {
    to_value(GcApplyPayload {
        removed: result.removed,
        reconciled_missing: result.reconciled_missing,
    })
}

#[derive(Serialize)]
struct SetupStopRetiredPayload {
    stopped: bool,
    already_stopped: bool,
}

pub(crate) fn setup_stop_retired_json(result: SetupRetiredStopResult) -> Value {
    to_value(SetupStopRetiredPayload {
        stopped: result.stopped,
        already_stopped: result.already_stopped,
    })
}

#[derive(Serialize)]
struct SetupDonePayload {
    uses_completed: u64,
    resources_completed: u64,
}

pub(crate) fn setup_done_json(result: SetupDoneResult) -> Value {
    to_value(SetupDonePayload {
        uses_completed: result.uses_completed,
        resources_completed: result.resources_completed,
    })
}

#[derive(Serialize)]
struct JobPayload {
    job_id: u64,
    state: String,
    error: Option<String>,
    published_ports: Vec<crate::PublishedPort>,
}

pub(crate) fn job_json(job: JobStatus) -> Value {
    to_value(JobPayload {
        job_id: job.id,
        state: job.state,
        error: job.error,
        published_ports: job.published_ports,
    })
}

#[derive(Serialize)]
struct LogRecordPayload {
    cursor: u64,
    line: String,
}

#[derive(Serialize)]
struct LogPagePayload {
    retained_from: u64,
    next: u64,
    gap: bool,
    records: Vec<LogRecordPayload>,
}

pub(crate) fn log_page_json(page: JobLogPage) -> Value {
    to_value(LogPagePayload {
        retained_from: page.retained_from,
        next: page.next,
        gap: page.gap,
        records: page
            .records
            .into_iter()
            .map(|record| LogRecordPayload {
                cursor: record.cursor,
                line: record.line,
            })
            .collect(),
    })
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SetupAppSourcePayload {
    PinnedImage { image: String },
    InlineDockerfile { dockerfile_path: PathBuf },
}

#[derive(Serialize)]
struct SetupPlanPayload {
    action: &'static str,
    applied: bool,
    source_kind: &'static str,
    content_sha256: String,
    schema_version: u64,
    workspace: PathBuf,
    asset_root: Option<PathBuf>,
    task_names: Vec<String>,
    app_source: SetupAppSourcePayload,
}

pub(crate) fn setup_plan_json(plan: SetupPlan) -> Value {
    let app_source = match plan.app_source {
        SetupPlanAppSource::PinnedImage { image } => SetupAppSourcePayload::PinnedImage { image },
        SetupPlanAppSource::InlineDockerfile { dockerfile_path } => {
            SetupAppSourcePayload::InlineDockerfile { dockerfile_path }
        }
    };
    to_value(SetupPlanPayload {
        action: "plan",
        applied: false,
        source_kind: match plan.source_kind {
            SetupSourceKind::LocalFile => "local_file",
            SetupSourceKind::Https => "https",
        },
        content_sha256: plan.content_sha256,
        schema_version: plan.schema_version,
        workspace: plan.workspace_root,
        asset_root: plan.asset_root,
        task_names: plan.task_names,
        app_source,
    })
}

#[derive(Serialize)]
struct ComposePlanPayload {
    action: &'static str,
    applied: bool,
    version: u32,
    digest: String,
    document: bosn_core::ComposeDocument,
    normalized_json: String,
}

pub(crate) fn compose_plan_json(plan: bosn_core::ComposePlan) -> Value {
    to_value(ComposePlanPayload {
        action: "compose_plan",
        applied: false,
        version: plan.version,
        digest: plan.digest,
        document: plan.document,
        normalized_json: plan.normalized_json,
    })
}
