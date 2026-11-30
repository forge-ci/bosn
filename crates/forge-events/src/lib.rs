//! forge-events: the forge-ci fleet event envelope, its kinds and their
//! JSON Schema, with a generated TypeScript mirror (`ts/`).
//!
//! Rules: within a major [`V`] changes are additive only (new kinds, new
//! optional fields). A consumer skips a kind it does not know: it parses as
//! [`Body::Unknown`] rather than failing, and re-serializes unchanged.

mod kinds;
mod schema;
mod typescript;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub use kinds::*;
pub use schema::{document, schema_json};
pub use typescript::typescript;

/// Produces one generated file's full text.
pub type Generator = fn() -> String;

/// Every generated file, relative to the crate, and what produces it.
/// `tests/integration.rs` fails when a checked-in copy drifts.
pub const GENERATED: &[(&str, Generator)] = &[
    ("schema/forge-events.schema.json", schema_json),
    ("ts/src/types.ts", typescript),
];

/// The major version of the envelope this crate writes.
pub const V: u32 = 1;

/// One event on the fleet feed. Header fields that do not apply to an event
/// are absent: a `vm.booted` has no `job_id`, a `toggle.set` no `host`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Envelope {
    /// Major envelope version.
    pub v: u32,
    /// ULID: unique, and sorts by creation time. The SSE `id:` of the event.
    #[schemars(regex(pattern = r"^[0-9A-HJKMNP-TV-Z]{26}$"))]
    pub id: String,
    /// RFC 3339 time the event happened.
    #[schemars(extend("format" = "date-time"))]
    pub ts: String,
    /// The producer, e.g. `node-agent` or `control-plane`.
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub org: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_attempt: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<u64>,
    /// What the event is about: `job`, `host`, `fleet`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vm: Option<String>,
    /// `kind` and `data`.
    #[serde(flatten)]
    pub body: Body,
}

impl Envelope {
    pub fn kind(&self) -> &str {
        match &self.body {
            Body::Known(event) => event.kind(),
            Body::Unknown { kind, .. } => kind,
        }
    }

    /// The event, or `None` for a kind this version does not know.
    pub fn known(&self) -> Option<&Event> {
        match &self.body {
            Body::Known(event) => Some(event),
            Body::Unknown { .. } => None,
        }
    }
}

/// `kind` + `data`, for a kind this version knows or one it does not.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged, try_from = "RawBody")]
pub enum Body {
    Known(Event),
    /// A kind from a newer producer; carried as-is, never interpreted.
    Unknown {
        kind: String,
        data: serde_json::Value,
    },
}

/// The schema publishes only the known kinds; `Unknown` is a consumer rule.
impl JsonSchema for Body {
    fn inline_schema() -> bool {
        true
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Body".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Event::json_schema(generator)
    }
}

#[derive(Deserialize)]
struct RawBody {
    kind: String,
    #[serde(default)]
    data: serde_json::Value,
}

impl TryFrom<RawBody> for Body {
    type Error = serde_json::Error;

    fn try_from(raw: RawBody) -> Result<Self, Self::Error> {
        if !KINDS.contains(&raw.kind.as_str()) {
            return Ok(Self::Unknown {
                kind: raw.kind,
                data: raw.data,
            });
        }
        // A known kind with a bad payload is an error, not an unknown kind.
        let tagged = serde_json::json!({ "kind": raw.kind, "data": raw.data });
        serde_json::from_value(tagged).map(Self::Known)
    }
}
