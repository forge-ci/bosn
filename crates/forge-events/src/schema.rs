//! The published JSON Schema (`schema/forge-events.schema.json`).

use crate::Envelope;

/// The schema of one [`Envelope`].
pub fn document() -> serde_json::Value {
    let mut schema = schemars::schema_for!(Envelope).to_value();
    schema["$id"] = "https://github.com/forge-ci/bosn/crates/forge-events/v1".into();
    schema
}

/// [`document`] exactly as checked in: pretty, with a trailing newline.
pub fn schema_json() -> String {
    serde_json::to_string_pretty(&document()).expect("a schema serializes") + "\n"
}
