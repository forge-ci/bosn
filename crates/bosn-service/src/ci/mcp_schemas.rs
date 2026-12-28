//! Typed MCP tool descriptor and JSON Schema definitions for `bosn_ci_*`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::{MAX_LOG_PAGE_BYTES, MAX_REPORT_TAIL};

const DETACH_DESCRIPTION: &str = "Let the run outlive this MCP server. By default the daemon cancels it, removing its containers, once the server exits.";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolAnnotations {
    read_only_hint: bool,
    destructive_hint: bool,
    idempotent_hint: bool,
    open_world_hint: bool,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct PropertySchema {
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    #[serde(rename = "enum", skip_serializing_if = "Option::is_none")]
    variants: Option<&'static [&'static str]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    minimum: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maximum: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_length: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    additional_properties: Option<Box<PropertySchema>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<&'static str>,
}

impl PropertySchema {
    fn string() -> Self {
        Self {
            kind: Some("string"),
            ..Self::default()
        }
    }
    fn string_desc(description: &'static str) -> Self {
        Self {
            kind: Some("string"),
            description: Some(description),
            ..Self::default()
        }
    }
    fn boolean() -> Self {
        Self {
            kind: Some("boolean"),
            ..Self::default()
        }
    }
    fn boolean_desc(description: &'static str) -> Self {
        Self {
            kind: Some("boolean"),
            description: Some(description),
            ..Self::default()
        }
    }
    fn integer(minimum: usize, maximum: Option<usize>) -> Self {
        Self {
            kind: Some("integer"),
            minimum: Some(minimum),
            maximum,
            ..Self::default()
        }
    }
    fn string_map(description: &'static str) -> Self {
        Self {
            kind: Some("object"),
            additional_properties: Some(Box::new(Self::string())),
            description: Some(description),
            ..Self::default()
        }
    }
    fn enum_values(variants: &'static [&'static str]) -> Self {
        Self {
            variants: Some(variants),
            ..Self::default()
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ObjectSchema {
    #[serde(rename = "type")]
    kind: &'static str,
    additional_properties: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    required: Option<&'static [&'static str]>,
    properties: BTreeMap<&'static str, PropertySchema>,
}

impl ObjectSchema {
    fn closed(
        required: Option<&'static [&'static str]>,
        properties: impl IntoIterator<Item = (&'static str, PropertySchema)>,
    ) -> Self {
        Self {
            kind: "object",
            additional_properties: false,
            required,
            properties: properties.into_iter().collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ToolDescriptor {
    name: &'static str,
    description: &'static str,
    input_schema: ObjectSchema,
    annotations: ToolAnnotations,
}

fn run_schema_typed() -> ObjectSchema {
    ObjectSchema::closed(
        Some(&["workspace"]),
        [
            (
                "workspace",
                PropertySchema::string_desc("Absolute path of the Git checkout root."),
            ),
            (
                "workflow",
                PropertySchema::string_desc(
                    "Workflow file (default: .github/workflows/ci.yml, else the only workflow).",
                ),
            ),
            ("job", PropertySchema::string()),
            (
                "provider",
                PropertySchema::enum_values(&["github", "gitlab"]),
            ),
            (
                "trigger",
                PropertySchema {
                    variants: Some(&[
                        "pr",
                        "push",
                        "release",
                        "workflow_dispatch",
                        "workflow_call",
                    ]),
                    description: Some("workflow_dispatch and workflow_call take inputs."),
                    ..PropertySchema::default()
                },
            ),
            (
                "mode",
                PropertySchema::enum_values(&["minimal", "test", "full"]),
            ),
            ("pr_number", PropertySchema::integer(1, None)),
            (
                "pr_title",
                PropertySchema {
                    kind: Some("string"),
                    max_length: Some(4096),
                    description: Some(
                        "Synthetic PR title (trigger pr only); recorded in run identity.",
                    ),
                    ..PropertySchema::default()
                },
            ),
            ("timeout_secs", PropertySchema::integer(1, Some(43200))),
            (
                "github_token",
                PropertySchema::boolean_desc("Pass the daemon-owned github_token to the workflow."),
            ),
            (
                "github_proxy",
                PropertySchema::boolean_desc(
                    "Give jobs a per-run stand-in GITHUB_TOKEN that the daemon swaps for the host's gh credential on allowlisted api.github.com calls; the real token never enters a container.",
                ),
            ),
            (
                "github_writes",
                PropertySchema {
                    kind: Some("string"),
                    variants: Some(&["off", "dry-run", "on"]),
                    description: Some(
                        "With github_proxy: allowlisted writes (Actions cache deletes) are refused (off, the default), logged and answered without being sent (dry-run), or sent (on).",
                    ),
                    ..PropertySchema::default()
                },
            ),
            (
                "inputs",
                PropertySchema::string_map(
                    "Workflow inputs (trigger workflow_dispatch or workflow_call).",
                ),
            ),
            (
                "matrix",
                PropertySchema::string_map(
                    "Run only the matrix legs whose key has this value (act --matrix K:V).",
                ),
            ),
            (
                "env",
                PropertySchema::string_map(
                    "Extra job environment (act --env K=V); never a secret.",
                ),
            ),
            ("detach", PropertySchema::boolean_desc(DETACH_DESCRIPTION)),
        ],
    )
}

#[cfg(test)]
pub(super) fn run_schema() -> Value {
    serde_json::to_value(run_schema_typed()).expect("run schema serializes")
}

fn run_ref_schema(extra: impl IntoIterator<Item = (&'static str, PropertySchema)>) -> ObjectSchema {
    let mut properties = BTreeMap::from([(
        "run",
        PropertySchema::string_desc("Run ID from bosn_ci_run."),
    )]);
    properties.extend(extra);
    ObjectSchema::closed(Some(&["run"]), properties)
}

const fn annotations(read_only: bool, destructive: bool) -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: read_only,
        destructive_hint: destructive,
        idempotent_hint: read_only,
        open_world_hint: false,
    }
}

/// The CI tool descriptors for `tools/list`.
#[expect(
    clippy::too_many_lines,
    reason = "declarative MCP tool descriptor table for bosn_ci_*"
)]
pub(super) fn tools() -> Vec<Value> {
    let descriptors = [
        ToolDescriptor {
            name: "bosn_ci_plan",
            description: "Show what bosn_ci_run would execute for a checkout (provider, workflow, event payload, SHA, dirty), without copying anything or contacting the daemon.",
            input_schema: run_schema_typed(),
            annotations: annotations(true, false),
        },
        ToolDescriptor {
            name: "bosn_ci_run",
            description: "Snapshot the checkout (uncommitted work included) and queue a local CI run on a daemon-owned isolated engine. Returns the run ID at once; identical submissions share one run. The run lives only as long as this MCP server (the daemon cancels it when the server exits) unless `detach` is true. Follow with bosn_ci_wait / bosn_ci_logs / bosn_ci_report.",
            input_schema: run_schema_typed(),
            annotations: annotations(false, false),
        },
        ToolDescriptor {
            name: "bosn_ci_status",
            description: "Read one run's state, conclusion and exit code (0 success, 1 failure/error, 2 cancelled/timed out, 3 refused/incomplete). `tree: true` adds the stage/job/step tree.",
            input_schema: run_ref_schema([("tree", PropertySchema::boolean())]),
            annotations: annotations(true, false),
        },
        ToolDescriptor {
            name: "bosn_ci_list",
            description: "List recent runs (newest first, at most 50) with runner status.",
            input_schema: ObjectSchema::closed(
                None,
                [
                    ("workspace", PropertySchema::string()),
                    (
                        "state",
                        PropertySchema::enum_values(&["queued", "running", "done"]),
                    ),
                    ("limit", PropertySchema::integer(1, Some(50))),
                ],
            ),
            annotations: annotations(true, false),
        },
        ToolDescriptor {
            name: "bosn_ci_logs",
            description: "Read one bounded page of a run's log records after `since_seq` (each record exactly once across pages). Filter by `job` and `section` (`<stage>:<step id>` from bosn_ci_report). Continue with the returned `next_seq` while `more` is true.",
            input_schema: run_ref_schema([
                ("job", PropertySchema::string()),
                ("section", PropertySchema::string()),
                ("since_seq", PropertySchema::integer(0, None)),
                ("limit", PropertySchema::integer(1, Some(5000))),
                (
                    "max_bytes",
                    PropertySchema::integer(1024, Some(MAX_LOG_PAGE_BYTES)),
                ),
            ]),
            annotations: annotations(true, false),
        },
        ToolDescriptor {
            name: "bosn_ci_wait",
            description: "Wait up to `deadline_ms` (at most 10 minutes) for a run to finish; returns its summary with `finished`. Call again to keep waiting.",
            input_schema: ObjectSchema::closed(
                Some(&["run", "deadline_ms"]),
                [
                    ("run", PropertySchema::string()),
                    ("deadline_ms", PropertySchema::integer(0, Some(600_000))),
                ],
            ),
            annotations: annotations(true, false),
        },
        ToolDescriptor {
            name: "bosn_ci_cancel",
            description: "Cancel a queued or running run. Its engine is removed and the run ends `cancelled`.",
            input_schema: run_ref_schema([]),
            annotations: annotations(false, true),
        },
        ToolDescriptor {
            name: "bosn_ci_retry",
            description: "Run a finished run again from its frozen source snapshot (the same commit and uncommitted work), optionally only one `job`. Returns the new run, which records `retry_of`.",
            input_schema: run_ref_schema([
                (
                    "job",
                    PropertySchema::string_desc("Job ID to rerun alone (from bosn_ci_report)."),
                ),
                ("detach", PropertySchema::boolean_desc(DETACH_DESCRIPTION)),
            ]),
            annotations: annotations(false, false),
        },
        ToolDescriptor {
            name: "bosn_ci_report",
            description: "The agent failure summary: conclusion, exit code, the first failing job and step with only that step's last lines, skipped and unsupported jobs listed separately, and remote-only jobs (GATE-012: only GitHub can run them; never a failure) with their reasons. Never reports success for partial coverage.",
            input_schema: run_ref_schema([(
                "tail",
                PropertySchema::integer(1, Some(MAX_REPORT_TAIL)),
            )]),
            annotations: annotations(true, false),
        },
        ToolDescriptor {
            name: "bosn_ci_runners",
            description: "Runner management: list; drain/resume (stop or restart taking new runs); set_limit (live concurrency limit); prune_cache (finished runs by age/size); cache_usage (size of the machine-wide cache volume); clear_cache (remove that volume; refused while a run executes).",
            input_schema: ObjectSchema::closed(
                Some(&["action"]),
                [
                    (
                        "action",
                        PropertySchema::enum_values(&[
                            "list",
                            "drain",
                            "resume",
                            "set_limit",
                            "prune_cache",
                            "cache_usage",
                            "clear_cache",
                        ]),
                    ),
                    ("limit", PropertySchema::integer(1, Some(256))),
                    ("older_than_secs", PropertySchema::integer(0, None)),
                    ("max_bytes", PropertySchema::integer(0, None)),
                ],
            ),
            annotations: annotations(false, true),
        },
    ];
    descriptors
        .into_iter()
        .map(|descriptor| serde_json::to_value(descriptor).expect("CI MCP descriptor serializes"))
        .collect()
}
