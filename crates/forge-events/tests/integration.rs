//! Golden round trips for every kind, the unknown-kind rule, and drift of the
//! generated JSON Schema and TypeScript against their checked-in copies.

use std::path::{Path, PathBuf};

use forge_events::{Body, Envelope, Event, KINDS};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn every_kind_has_a_golden_fixture_that_round_trips() {
    let fixtures = crate_dir().join("tests/fixtures");
    for kind in KINDS {
        let text = read(&fixtures.join(format!("{kind}.json")));
        let golden: serde_json::Value = serde_json::from_str(&text).unwrap();
        let envelope: Envelope = serde_json::from_str(&text)
            .unwrap_or_else(|e| panic!("{kind}: {e}"));
        assert_eq!(envelope.kind(), *kind);
        assert!(matches!(envelope.body, Body::Known(_)), "{kind} parsed as unknown");
        let back = serde_json::to_value(&envelope).unwrap();
        assert_eq!(back, golden, "{kind} does not round-trip");
    }
    let count = std::fs::read_dir(&fixtures).unwrap().count();
    assert_eq!(count, KINDS.len(), "a fixture exists for a kind KINDS does not list");
}

#[test]
fn a_v1_consumer_skips_a_kind_it_does_not_know() {
    let text = read(&crate_dir().join("tests/streams/v1-with-unknown.ndjson"));
    let envelopes: Vec<Envelope> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(envelopes.len(), 3);
    match &envelopes[1].body {
        Body::Unknown { kind, data } => {
            assert_eq!(kind, "gpu.sample");
            assert_eq!(data["util"], 0.93);
        }
        other => panic!("expected an unknown kind, got {other:?}"),
    }
    let known: Vec<&Event> = envelopes.iter().filter_map(Envelope::known).collect();
    assert_eq!(known.len(), 2);
    // An unknown kind is carried, not dropped, by a relay that re-serializes.
    let relayed = serde_json::to_value(&envelopes[1]).unwrap();
    assert_eq!(relayed["kind"], "gpu.sample");
    assert_eq!(relayed["data"]["vram_bytes"], 1024);
}

#[test]
fn a_malformed_known_kind_is_an_error_not_an_unknown_kind() {
    let line = r#"{"v":1,"id":"01JF3Q8Z9X0000000000000200","ts":"2026-11-28T12:00:00Z","source":"x","kind":"resync","data":{"skipped":"many"}}"#;
    assert!(serde_json::from_str::<Envelope>(line).is_err());
}

fn check_generated(relative: &str, generated: &str) {
    let path = crate_dir().join(relative);
    if std::env::var_os("FORGE_EVENTS_UPDATE").is_some() {
        std::fs::write(&path, generated).unwrap();
    }
    let published = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        published == generated,
        "crates/forge-events/{relative} is stale; rerun with FORGE_EVENTS_UPDATE=1"
    );
}

/// `FORGE_EVENTS_UPDATE=1 soldr cargo test -p forge-events` rewrites both.
#[test]
fn generated_schema_and_typescript_match_the_checked_in_copies() {
    check_generated("schema/forge-events.schema.json", &forge_events::schema_json());
    check_generated("ts/src/types.ts", &forge_events::typescript());
}
