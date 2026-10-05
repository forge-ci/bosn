//! The GC removal strategy, exercised end to end against a stand-in engine.
//!
//! `unmanaged_apply.rs` proves the *unowned* sweep picks the right artifacts.
//! This proves the harder half: that for an **owned** retired sandbox the
//! strategy applied under a given circumstance is the right one -- stop before
//! remove, never remove a live or protected one, and treat a container that
//! vanished mid-flight as reconciled rather than as a failure.
//!
//! Nothing here touches a real Docker. A shell script stands in for the CLI and
//! records the exact argv it is asked to run, so the assertion is on the *calls
//! made*, not on a side effect a real daemon would have produced.

use super::*;
use bosn_core::{ResourceKind, ResourceState, Retention, Scope};
use bosn_engine::DockerEngine;
use bosn_registry::IdleGate;
use std::path::Path;

/// Write a stand-in `docker` that logs its own argv and models the one state
/// transition that matters here: a `container stop` makes the container report
/// `false` to every later `inspect`. Modelling that transition rather than
/// returning a constant is the point -- the apply path proves the stop landed
/// by re-inspecting, so a mock that ignored `stop` would let a real "stop did
/// nothing" regression pass.
fn scripted(dir: &Path, running: &str, log: &Path) -> DockerEngine {
    let path = dir.join("fake-docker.sh");
    std::fs::write(
        &path,
        format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "{log}"
case "$1 $2" in
  "container stop") : > "{log}.stopped" ;;
esac
case "$1 $2" in
  "container inspect")
    if [ -f "{log}.gone" ]; then exit 1; fi
    if [ -f "{log}.stopped" ]; then state=false; else state={running}; fi
    printf '/{name}\t%s\tv1\t{content}\t{name}\n' "$state"
    ;;
esac
exit 0
"#,
            log = log.display(),
            name = "bosn-setup-mock",
            running = running,
            content = "mock",
        ),
    )
    .expect("write script");
    DockerEngine::synthetic_for_test("/bin/sh", [path.to_string_lossy().into_owned()])
}

fn calls(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// One retired, owned, unambiguous setup container -- the only shape apply may
/// ever act on.
fn seed(registry: &mut Registry) {
    let mut tx = registry.begin_immediate().unwrap();
    tx.put_resource(&Resource {
        id: "setup-container:mock".into(),
        kind: ResourceKind::Container,
        name: "bosn-setup-mock".into(),
        stack: "setup".into(),
        generation: "sha256:mock".into(),
        scope: Scope::Machine,
        workspace: "/work".into(),
        created_at: 1.0,
        last_used: 1.0,
        state: ResourceState::Retired,
        retention: Retention::Pinned,
    })
    .unwrap();
    tx.put_resource_use(&ResourceUse {
        resource_id: "setup-container:mock".into(),
        workspace: "/work".into(),
        stack: "setup".into(),
        generation: "sha256:mock".into(),
        last_used: 1.0,
        state: ResourceState::Retired,
    })
    .unwrap();
    tx.commit().unwrap();
}

/// Run one apply against a scripted engine and return (result, calls).
async fn apply(
    dir: &Path,
    running: &str,
    gate: IdleGate,
) -> (Result<SetupGcApplyResult, Error>, Vec<String>) {
    let state = dir.join("state");
    std::fs::create_dir_all(&state).unwrap();
    let mut registry = Registry::create_writer(
        state.join("registry.sqlite3"),
        "11111111-2222-4333-8444-555555555555",
    )
    .unwrap();
    seed(&mut registry);
    let (sender, receiver) = async_engine::channel(8);
    let actor = RegistryActor { sender };
    let task = async_engine::launch(registry_actor(registry, receiver, None));

    let log = dir.join("calls.log");
    let engine = scripted(dir, running, &log);
    // Mint the token the way the product does, from the candidate the preview
    // would have returned, so this exercises the real token round trip.
    let token = crate::diagnostics::setup_gc_token(&bosn_registry::SetupGcCandidate {
        id: "setup-container:mock".into(),
        name: "bosn-setup-mock".into(),
        generation: "sha256:mock".into(),
    });
    let outcome = apply_setup_gc_candidate(&engine, &actor, "/work".into(), token, gate).await;
    let observed = calls(&log);
    drop(task);
    (outcome, observed)
}

fn runtime() -> kernal_api::async_engine::Runtime {
    kernal_api::async_engine::RuntimeBuilder::current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn a_running_retired_sandbox_is_stopped_before_it_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let (result, observed) = runtime().run(apply(dir.path(), "true", IdleGate::disabled()));
    let result = result.expect("apply succeeds against a running candidate");
    assert!(
        result.removed,
        "a running retired sandbox must be removable"
    );
    assert!(!result.reconciled_missing);

    let stop = observed
        .iter()
        .position(|call| call.starts_with("container stop"))
        .expect("a stop call");
    let remove = observed
        .iter()
        .position(|call| call.starts_with("container rm"))
        .expect("a remove call");
    assert!(
        stop < remove,
        "removing a live container without stopping it first is the bug this change fixes: {observed:?}"
    );
    assert_eq!(
        observed[stop], "container stop --time 1 bosn-setup-mock",
        "a plain setup sandbox takes the short grace"
    );
}

#[test]
fn an_already_stopped_sandbox_is_removed_without_a_redundant_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (result, observed) = runtime().run(apply(dir.path(), "false", IdleGate::disabled()));
    assert!(result.expect("apply succeeds").removed);
    assert!(
        !observed
            .iter()
            .any(|call| call.starts_with("container stop")),
        "stopping an already-stopped container is a pointless mutation: {observed:?}"
    );
    assert!(observed.iter().any(|call| call.starts_with("container rm")));
}

#[test]
fn a_container_that_vanished_before_the_stop_is_reconciled_not_removed() {
    let dir = tempfile::tempdir().unwrap();
    // The script reports absence from the very first inspect.
    std::fs::write(dir.path().join("calls.log.gone"), "").unwrap();
    let (result, observed) = runtime().run(apply(dir.path(), "true", IdleGate::disabled()));
    let result = result.expect("an absent container is not an error");
    assert!(
        result.reconciled_missing && !result.removed,
        "an absent container reconciles the registry row without a removal: {result:?}"
    );
    assert!(
        !observed.iter().any(|call| call.starts_with("container rm")),
        "nothing may be removed when Docker already lost it: {observed:?}"
    );
}

#[test]
fn a_guest_candidate_keeps_the_long_stop_that_lets_qemu_flush() {
    // A macOS guest holds a live VM disk. The short 1s grace would truncate
    // QEMU's flush, so this is a correctness property, not a latency choice.
    let (stop_seconds, stop_deadline) = crate::gc_apply::stop_shape_for_test("manifest-guest:demo");
    assert_eq!(stop_seconds, "120");
    assert_eq!(stop_deadline, std::time::Duration::from_secs(150));

    let (seconds, deadline) = crate::gc_apply::stop_shape_for_test("setup-container:demo");
    assert_eq!(seconds, "1");
    assert_eq!(deadline, std::time::Duration::from_secs(5));
}
