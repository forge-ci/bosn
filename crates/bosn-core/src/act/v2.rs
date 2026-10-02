//! Version two declarations retain every reusable-call invocation.
//! Inventory and observation fields remain documentary, never authorization.
use super::*;
use crate::act_coverage::ActMatrixTuple;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "tuple",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum InvocationMatrix {
    NoMatrix,
    Exact(ActMatrixTuple),
    Unresolved,
}
/// Local workflows follow the producer-observed candidate. A tracked adapter
/// cannot embed its own resulting Git commit SHA. External sources must name
/// an immutable commit; acquisition still belongs to the trusted producer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SourceRevision {
    Candidate,
    ExactCommit { sha: String },
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSource {
    pub id: String,
    pub repository: RepositoryIdentity,
    pub revision: SourceRevision,
    pub workflow: String,
    pub sha256: String,
    pub size: u64,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallFrame {
    pub source: String,
    pub workflow: String,
    pub job: String,
    pub matrix: InvocationMatrix,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequiredCell {
    pub id: String,
    pub call_path: Vec<CallFrame>,
    pub runner: String,
    pub proof_scope: ActProofScope,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActAdapterV2 {
    pub schema_version: u32,
    pub repository: RepositoryIdentity,
    pub default_branch: String,
    pub pins: ActPins,
    pub workflows: ActWorkflows,
    pub sources: Vec<WorkflowSource>,
    pub cells: Vec<RequiredCell>,
    pub tiers: ActTiers,
    pub release_inputs: ActReleaseInputs,
    pub permitted_secrets: Vec<String>,
}

fn path_key(path: &[CallFrame]) -> Result<String, ActAdapterError> {
    if path.is_empty() || path.len() > 16 {
        return Err(refuse("empty or oversized reusable invocation path"));
    }
    let mut seen = BTreeSet::new();
    let mut key = Vec::new();
    let mut bytes = 0_usize;
    for frame in path {
        if !identifier(&frame.source)
            || !workflow_path(&frame.workflow)
            || !identifier(&frame.job)
            || !seen.insert((&frame.source, &frame.workflow, &frame.job))
        {
            return Err(refuse("invalid or cyclic reusable invocation path"));
        }
        let matrix = match &frame.matrix {
            InvocationMatrix::NoMatrix => ("no_matrix", String::new()),
            InvocationMatrix::Unresolved => ("unresolved", String::new()),
            InvocationMatrix::Exact(tuple) => {
                tuple.validate().map_err(refuse)?;
                ("exact", tuple.canonical_json())
            }
        };
        bytes += frame.source.len() + frame.workflow.len() + frame.job.len() + matrix.1.len() + 128;
        if bytes > 32768 {
            return Err(refuse("reusable invocation key exceeds byte bound"));
        }
        key.push((&frame.source, &frame.workflow, &frame.job, matrix));
    }
    serde_json::to_string(&key).map_err(|_| refuse("invalid invocation key"))
}
impl ActAdapterV2 {
    pub fn validate(&self) -> Result<(), ActAdapterError> {
        if self.schema_version != 2 {
            return Err(refuse("unsupported V2 schema"));
        }
        if self.cells.is_empty() || self.cells.len() > MAX_CELLS {
            return Err(refuse("empty or oversized V2 cell inventory"));
        }
        if self.sources.is_empty() || self.sources.len() > 128 {
            return Err(refuse("empty or oversized workflow source inventory"));
        }
        let mut sources = BTreeMap::new();
        let mut physical_sources = BTreeSet::new();
        let mut total = 0_u64;
        for source in &self.sources {
            total = total
                .checked_add(source.size)
                .ok_or(refuse("source size overflow"))?;
            if !identifier(&source.id)
                || !source.repository.valid()
                || match &source.revision {
                    SourceRevision::Candidate => source.repository != self.repository,
                    SourceRevision::ExactCommit { sha } => {
                        !hex(sha, 40) || source.repository == self.repository
                    }
                }
                || !workflow_path(&source.workflow)
                || !digest(&source.sha256)
                || source.size == 0
                || source.size > 262144
                || total > 1048576
                || sources.insert(source.id.as_str(), source).is_some()
                || !physical_sources.insert((
                    source.repository.full_name(),
                    serde_json::to_string(&source.revision)
                        .map_err(|_| refuse("invalid source revision"))?,
                    &source.workflow,
                ))
            {
                return Err(refuse("invalid, duplicate or stale workflow source"));
            }
        }
        let mut roots = BTreeSet::new();
        for list in [
            &self.workflows.pull_request,
            &self.workflows.push,
            &self.workflows.release,
        ] {
            for root in unique(list)? {
                if !workflow_path(root)
                    || !self
                        .sources
                        .iter()
                        .any(|s| s.repository == self.repository && s.workflow == root)
                {
                    return Err(refuse("event root missing exact candidate source"));
                }
                roots.insert(root);
            }
        }
        let mut keys = BTreeSet::new();
        let mut converted = Vec::new();
        for cell in &self.cells {
            let key = path_key(&cell.call_path)?;
            if !keys.insert((key, &cell.runner)) {
                return Err(refuse("duplicate required V2 invocation"));
            }
            for (index, frame) in cell.call_path.iter().enumerate() {
                let source = sources
                    .get(frame.source.as_str())
                    .ok_or(refuse("invocation source missing"))?;
                if source.workflow != frame.workflow
                    || (index == 0
                        && (source.repository != self.repository
                            || !roots.contains(frame.workflow.as_str())))
                {
                    return Err(refuse("foreign root or mismatched invocation source"));
                }
            }
            // Reuse V1's common pins, IDs, tier, runner and release-input rules.
            // The surrogate job ID is the cell ID; V2 physical uniqueness was
            // checked above, including every caller's matrix identity.
            converted.push(ActRequiredCell {
                id: cell.id.clone(),
                workflow: cell.call_path[0].workflow.clone(),
                job: cell.id.clone(),
                runner: cell.runner.clone(),
                proof_scope: cell.proof_scope,
                matrix: None,
            });
        }
        self.legacy_shell(converted).validate()
    }

    fn legacy_shell(&self, cells: Vec<ActRequiredCell>) -> ActAdapterV1 {
        ActAdapterV1 {
            schema_version: 1,
            repository: self.repository.clone(),
            default_branch: self.default_branch.clone(),
            pins: self.pins.clone(),
            workflows: self.workflows.clone(),
            cells,
            tiers: self.tiers.clone(),
            release_inputs: self.release_inputs.clone(),
            permitted_secrets: self.permitted_secrets.clone(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct SourceExpectation {
    pub declaration: WorkflowSource,
    pub commit_sha: String,
}
#[derive(Clone, Debug, Serialize)]
pub struct DeclaredPlanV2 {
    pub schema_version: u32,
    pub event_name: String,
    pub event_payload: Value,
    pub workflows: Vec<String>,
    pub sources: Vec<SourceExpectation>,
    pub required_cells: Vec<RequiredCell>,
    pub github_only_required: Vec<String>,
    pub declaration_only: bool,
    pub graph_matched: bool,
}
/// Uses the same event contract as V1. The source context is supplied by the
/// producer; this pure function neither authenticates it nor acquires blobs.
pub fn resolve_event_v2(
    adapter: &ActAdapterV2,
    event: ActEvent,
    mode: ActMode,
    source: &ActSourceContext,
) -> Result<DeclaredPlanV2, ActAdapterError> {
    adapter.validate()?;
    let shell = adapter.legacy_shell(
        adapter
            .cells
            .iter()
            .map(|cell| ActRequiredCell {
                id: cell.id.clone(),
                workflow: cell.call_path[0].workflow.clone(),
                job: cell.id.clone(),
                runner: cell.runner.clone(),
                proof_scope: cell.proof_scope,
                matrix: None,
            })
            .collect(),
    );
    let common = resolve_act_event(&shell, event, mode, source)?;
    let indexed: BTreeMap<_, _> = adapter.cells.iter().map(|c| (c.id.as_str(), c)).collect();
    Ok(DeclaredPlanV2 {
        schema_version: 2,
        event_name: common.event_name,
        event_payload: common.event_payload,
        workflows: common.workflows,
        sources: adapter
            .sources
            .iter()
            .map(|s| SourceExpectation {
                declaration: s.clone(),
                commit_sha: match &s.revision {
                    SourceRevision::Candidate => source.current_sha.clone(),
                    SourceRevision::ExactCommit { sha } => sha.clone(),
                },
            })
            .collect(),
        required_cells: common
            .required_cells
            .iter()
            .map(|c| indexed[c.id.as_str()].clone())
            .collect(),
        github_only_required: common.github_only_required,
        declaration_only: true,
        graph_matched: false,
    })
}

#[derive(Clone, Debug)]
pub enum VersionedActAdapter {
    V1(ActAdapterV1),
    V2(ActAdapterV2),
}

/// Check actual bytes against the declared inventory without filesystem I/O.
/// This establishes consistency with the adapter only: callers must separately
/// acquire the adapter and blobs from authenticated exact-commit observations.
pub fn check_declared_workflow_bytes(
    adapter: &ActAdapterV2,
    blobs: &[(&str, &[u8])],
) -> Result<(), ActAdapterError> {
    use sha2::{Digest, Sha256};
    adapter.validate()?;
    if blobs.len() != adapter.sources.len() {
        return Err(refuse("incomplete workflow byte inventory"));
    }
    let mut seen = BTreeSet::new();
    for (id, bytes) in blobs {
        let source = adapter
            .sources
            .iter()
            .find(|s| s.id == *id)
            .ok_or(refuse("foreign workflow byte inventory"))?;
        if !seen.insert(*id)
            || bytes.len() as u64 != source.size
            || format!("sha256:{:x}", Sha256::digest(bytes)) != source.sha256
        {
            return Err(refuse("duplicate or changed workflow bytes"));
        }
    }
    Ok(())
}
/// Parse original bytes again after selecting the schema, preserving serde's
/// rejection of duplicate struct fields instead of normalizing through Value.
pub fn parse_versioned_adapter(bytes: &[u8]) -> Result<VersionedActAdapter, ActAdapterError> {
    #[derive(Deserialize)]
    struct Header {
        schema_version: u32,
    }
    if bytes.len() > MAX_DOCUMENT_BYTES {
        return Err(refuse("adapter exceeds document ceiling"));
    }
    let header: Header =
        serde_json::from_slice(bytes).map_err(|_| refuse("invalid adapter version"))?;
    match header.schema_version {
        1 => parse_act_adapter_json(bytes).map(VersionedActAdapter::V1),
        2 => {
            let adapter: ActAdapterV2 =
                serde_json::from_slice(bytes).map_err(|_| refuse("invalid V2 adapter fields"))?;
            adapter.validate()?;
            Ok(VersionedActAdapter::V2(adapter))
        }
        _ => Err(refuse("unsupported adapter version")),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvocationObservation {
    pub call_path: Vec<CallFrame>,
    pub runner: String,
    pub outcome: crate::act_coverage::ActObservedOutcome,
}
/// Exact tuple matching only. Producer-labelled inputs do not prove source
/// acquisition, execution, native platform coverage or authority to publish.
pub fn reconcile_invocations(
    required: &[RequiredCell],
    graph: &[InvocationObservation],
    executed: &[InvocationObservation],
) -> Result<crate::act_coverage::ActCoverageReport, ActAdapterError> {
    use crate::act_coverage::{
        ActCellCoverage, ActCoverageReason as Reason, ActCoverageReport,
        ActObservedOutcome as Outcome,
    };
    if required.is_empty()
        || required.len() > MAX_CELLS
        || graph.len() > MAX_CELLS
        || executed.len() > MAX_CELLS
    {
        return Err(refuse("V2 coverage inventory bound exceeded"));
    }
    let key = |path: &[CallFrame], runner: &str| {
        if !identifier(runner) {
            return Err(refuse("invalid V2 runner identity"));
        }
        Ok((path_key(path)?, runner.to_owned()))
    };
    let mut graph_keys = BTreeMap::new();
    for observation in graph {
        graph_keys
            .entry(key(&observation.call_path, &observation.runner)?)
            .or_insert_with(Vec::new)
            .push(observation);
    }
    let mut execution_keys = BTreeMap::new();
    for observation in executed {
        execution_keys
            .entry(key(&observation.call_path, &observation.runner)?)
            .or_insert_with(Vec::new)
            .push(observation);
    }
    let mut ids = BTreeSet::new();
    let mut required_keys = BTreeSet::new();
    let mut cells = Vec::new();
    for cell in required {
        let identity = key(&cell.call_path, &cell.runner)?;
        if (cell.proof_scope == ActProofScope::LocalLinux
            && !matches!(cell.runner.as_str(), "ubuntu-latest" | "ubuntu-22.04"))
            || !identifier(&cell.id)
            || !ids.insert(&cell.id)
            || !required_keys.insert(identity.clone())
        {
            return Err(refuse("invalid or duplicate V2 required invocation"));
        }
        let g = graph_keys.get(&identity);
        let e = execution_keys.get(&identity);
        let reason = if cell.proof_scope == ActProofScope::GithubOnly {
            Reason::GithubOnly
        } else if cell
            .call_path
            .iter()
            .any(|f| f.matrix == InvocationMatrix::Unresolved)
        {
            Reason::UnresolvedMatrix
        } else if g.is_some_and(|v| v.len() > 1) || e.is_some_and(|v| v.len() > 1) {
            Reason::Ambiguous
        } else if g.is_none() || e.is_none() {
            Reason::Missing
        } else {
            match e.unwrap()[0].outcome {
                Outcome::Success if g.unwrap()[0].outcome == Outcome::Success => Reason::Success,
                Outcome::Success => Reason::Unsupported,
                Outcome::Failed => Reason::Failed,
                Outcome::Skipped => Reason::Skipped,
                Outcome::Unsupported => Reason::Unsupported,
            }
        };
        cells.push(ActCellCoverage {
            id: cell.id.clone(),
            reason,
        });
    }
    Ok(ActCoverageReport {
        local_complete: cells
            .iter()
            .all(|c| matches!(c.reason, Reason::Success | Reason::GithubOnly)),
        full_complete: cells.iter().all(|c| c.reason == Reason::Success),
        cells,
        documentary_only: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::act_coverage::{ActCoverageReason as Reason, ActObservedOutcome as Outcome};
    fn fixture() -> ActAdapterV2 {
        let repository = RepositoryIdentity {
            owner: "owner".into(),
            name: "repo".into(),
        };
        let root = ".github/workflows/ci.yml";
        let leaf = ".github/workflows/test.yml";
        let source = |id: &str, workflow: &str| WorkflowSource {
            id: id.into(),
            repository: repository.clone(),
            revision: SourceRevision::Candidate,
            workflow: workflow.into(),
            sha256: format!("sha256:{}", "b".repeat(64)),
            size: 100,
        };
        let cell = |id: &str, caller: &str| RequiredCell {
            id: id.into(),
            runner: "ubuntu-latest".into(),
            proof_scope: ActProofScope::LocalLinux,
            call_path: vec![
                CallFrame {
                    source: "root".into(),
                    workflow: root.into(),
                    job: caller.into(),
                    matrix: InvocationMatrix::NoMatrix,
                },
                CallFrame {
                    source: "leaf".into(),
                    workflow: leaf.into(),
                    job: "test".into(),
                    matrix: InvocationMatrix::NoMatrix,
                },
            ],
        };
        let pin = format!("sha256:{}", "c".repeat(64));
        ActAdapterV2 {
            schema_version: 2,
            repository: repository.clone(),
            default_branch: "main".into(),
            pins: ActPins {
                interface_schema: 1,
                act_version: ACT_VERSION.into(),
                act_binary_digest: pin.clone(),
                engine_manifest_digest: pin.clone(),
                engine_config_digest: pin.clone(),
                runner_manifest_digest: pin.clone(),
                runner_config_digest: pin,
            },
            workflows: ActWorkflows {
                pull_request: vec![root.into()],
                push: vec![root.into()],
                release: vec![root.into()],
            },
            sources: vec![source("root", root), source("leaf", leaf)],
            cells: vec![cell("one", "check"), cell("two", "test")],
            tiers: ActTiers {
                minimal: vec!["one".into()],
                test: vec!["one".into(), "two".into()],
                full: vec!["one".into(), "two".into()],
            },
            release_inputs: ActReleaseInputs {
                candidate_sha: "candidate_sha".into(),
                full_mode: "tier".into(),
                full_mode_value: "full".into(),
                version: None,
            },
            permitted_secrets: vec![],
        }
    }
    fn observed(cell: &RequiredCell) -> InvocationObservation {
        InvocationObservation {
            call_path: cell.call_path.clone(),
            runner: cell.runner.clone(),
            outcome: Outcome::Success,
        }
    }
    #[test]
    fn repeated_leaf_needs_each_caller_execution() {
        let adapter = fixture();
        adapter.validate().unwrap();
        let graph: Vec<_> = adapter.cells.iter().map(observed).collect();
        let report = reconcile_invocations(&adapter.cells, &graph, &graph[..1]).unwrap();
        assert_eq!(report.cells[0].reason, Reason::Success);
        assert_eq!(report.cells[1].reason, Reason::Missing);
        assert!(!report.local_complete);
        let report = reconcile_invocations(&adapter.cells, &graph, &graph).unwrap();
        assert!(report.full_complete && report.documentary_only);
    }
    #[test]
    fn caller_matrix_is_part_of_physical_identity() {
        let mut adapter = fixture();
        adapter.cells[1].call_path = adapter.cells[0].call_path.clone();
        let tuple = |target: &str| {
            InvocationMatrix::Exact(serde_json::from_value(json!({"target": target})).unwrap())
        };
        adapter.cells[0].call_path[0].matrix = tuple("x64");
        adapter.cells[1].call_path[0].matrix = tuple("arm64");
        adapter.validate().unwrap();
        let graph: Vec<_> = adapter.cells.iter().map(observed).collect();
        let report = reconcile_invocations(&adapter.cells, &graph, &graph[..1]).unwrap();
        assert_eq!(report.cells[1].reason, Reason::Missing);
    }
    #[test]
    fn missing_stale_mutable_duplicate_and_foreign_roots_refuse() {
        for change in 0..6 {
            let mut adapter = fixture();
            match change {
                0 => {
                    adapter.sources.pop();
                }
                1 => {
                    adapter.sources[1].revision = SourceRevision::ExactCommit {
                        sha: "d".repeat(40),
                    }
                }
                2 => {
                    adapter.sources[1].revision = SourceRevision::ExactCommit { sha: "main".into() }
                }
                3 => adapter.sources.push(adapter.sources[1].clone()),
                4 => adapter.sources[0].repository.owner = "foreign".into(),
                _ => adapter.cells[1].call_path = adapter.cells[0].call_path.clone(),
            }
            assert!(adapter.validate().is_err(), "case {change}");
        }
    }
    #[test]
    fn reordered_or_cyclic_paths_cannot_match() {
        let adapter = fixture();
        let graph: Vec<_> = adapter.cells.iter().map(observed).collect();
        let mut wrong = graph.clone();
        wrong[0].call_path.reverse();
        assert_eq!(
            reconcile_invocations(&adapter.cells, &graph, &wrong)
                .unwrap()
                .cells[0]
                .reason,
            Reason::Missing
        );
        let mut cyclic = adapter.clone();
        let repeated = cyclic.cells[0].call_path[0].clone();
        cyclic.cells[0].call_path.push(repeated);
        assert!(cyclic.validate().is_err());
    }
    #[test]
    fn unresolved_skipped_duplicate_and_foreign_native_never_pass() {
        let mut adapter = fixture();
        adapter.cells[0].call_path[0].matrix = InvocationMatrix::Unresolved;
        adapter.cells[1].proof_scope = ActProofScope::GithubOnly;
        adapter.cells[1].runner = "macos-14".into();
        let graph: Vec<_> = adapter.cells.iter().map(observed).collect();
        let report = reconcile_invocations(&adapter.cells, &graph, &graph).unwrap();
        assert_eq!(report.cells[0].reason, Reason::UnresolvedMatrix);
        assert_eq!(report.cells[1].reason, Reason::GithubOnly);
        assert!(!report.full_complete);
        let adapter = fixture();
        let graph: Vec<_> = adapter.cells.iter().map(observed).collect();
        let mut executed = graph.clone();
        executed[0].outcome = Outcome::Skipped;
        assert_eq!(
            reconcile_invocations(&adapter.cells, &graph, &executed)
                .unwrap()
                .cells[0]
                .reason,
            Reason::Skipped
        );
        executed.push(graph[0].clone());
        assert_eq!(
            reconcile_invocations(&adapter.cells, &graph, &executed)
                .unwrap()
                .cells[0]
                .reason,
            Reason::Ambiguous
        );
    }
    #[test]
    fn version_dispatch_preserves_v1_and_rejects_duplicate_fields() {
        let adapter = fixture();
        let bytes = serde_json::to_vec(&adapter).unwrap();
        assert!(matches!(
            parse_versioned_adapter(&bytes).unwrap(),
            VersionedActAdapter::V2(_)
        ));
        let raw = String::from_utf8(bytes).unwrap();
        let duplicate = raw.replacen(
            "\"schema_version\":2",
            "\"schema_version\":2,\"schema_version\":2",
            1,
        );
        assert!(parse_versioned_adapter(duplicate.as_bytes()).is_err());
        let v1 = ActAdapterV1 {
            schema_version: 1,
            repository: adapter.repository,
            default_branch: adapter.default_branch,
            pins: adapter.pins,
            workflows: adapter.workflows,
            cells: adapter
                .cells
                .into_iter()
                .map(|cell| ActRequiredCell {
                    id: cell.id.clone(),
                    workflow: cell.call_path[0].workflow.clone(),
                    job: cell.id,
                    runner: cell.runner,
                    proof_scope: cell.proof_scope,
                    matrix: None,
                })
                .collect(),
            tiers: adapter.tiers,
            release_inputs: adapter.release_inputs,
            permitted_secrets: vec![],
        };
        assert!(matches!(
            parse_versioned_adapter(&serde_json::to_vec(&v1).unwrap()).unwrap(),
            VersionedActAdapter::V1(_)
        ));
    }

    #[test]
    fn actual_bytes_require_complete_exact_inventory() {
        use sha2::{Digest, Sha256};
        let mut adapter = fixture();
        for source in &mut adapter.sources {
            source.size = 4;
            source.sha256 = format!("sha256:{:x}", Sha256::digest(b"data"));
        }
        let blobs: Vec<(&str, &[u8])> = vec![("root", b"data"), ("leaf", b"data")];
        check_declared_workflow_bytes(&adapter, &blobs).unwrap();
        assert!(check_declared_workflow_bytes(&adapter, &blobs[..1]).is_err());
        assert!(
            check_declared_workflow_bytes(&adapter, &[("root", b"data"), ("leaf", b"date")])
                .is_err()
        );
        assert!(
            check_declared_workflow_bytes(&adapter, &[("root", b"data"), ("root", b"data")])
                .is_err()
        );
        assert!(
            check_declared_workflow_bytes(&adapter, &[("root", b"data"), ("foreign", b"data")])
                .is_err()
        );
    }

    #[test]
    fn external_sources_require_immutable_commit_selector() {
        let mut adapter = fixture();
        adapter.sources[1].repository.owner = "external".into();
        assert!(adapter.validate().is_err());
        adapter.sources[1].revision = SourceRevision::ExactCommit {
            sha: "e".repeat(40),
        };
        adapter.validate().unwrap();
        adapter.sources[1].revision = SourceRevision::ExactCommit { sha: "main".into() };
        assert!(adapter.validate().is_err());
    }

    #[test]
    fn event_resolution_binds_candidate_and_preserves_full_invocations() {
        let adapter = fixture();
        let mut source = ActSourceContext {
            repository: adapter.repository.clone(),
            current_sha: "a".repeat(40),
            base_sha: Some("b".repeat(40)),
            pull_request: None,
        };
        let plan = resolve_event_v2(&adapter, ActEvent::Release, ActMode::Full, &source).unwrap();
        assert_eq!(plan.required_cells, adapter.cells);
        assert!(
            plan.sources
                .iter()
                .all(|s| s.commit_sha == source.current_sha)
        );
        assert_eq!(
            plan.event_payload["inputs"]["candidate_sha"],
            source.current_sha
        );
        assert!(plan.declaration_only && !plan.graph_matched);
        assert!(resolve_event_v2(&adapter, ActEvent::Push, ActMode::Full, &source).is_err());
        assert!(resolve_event_v2(&adapter, ActEvent::Release, ActMode::Minimal, &source).is_err());
        source.repository.owner = "foreign".into();
        assert!(resolve_event_v2(&adapter, ActEvent::Release, ActMode::Full, &source).is_err());
    }

    #[test]
    fn foreign_local_scope_and_oversized_caller_keys_refuse() {
        let mut adapter = fixture();
        adapter.cells[0].runner = "macos-14".into();
        assert!(reconcile_invocations(&adapter.cells, &[], &[]).is_err());
        let mut path = fixture().cells.remove(0).call_path;
        let large = InvocationMatrix::Exact(
            serde_json::from_value(json!({"target": "x".repeat(20000)})).unwrap(),
        );
        path[0].matrix = large.clone();
        path[1].matrix = large;
        assert!(path_key(&path).is_err());
    }
}
