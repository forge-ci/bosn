//! The idle-retention gate, exercised as a policy rather than as a query.
//!
//! Every case here is a *circumstance* a real machine produces -- an idle
//! superseded sandbox, a freshly-used one, a leased one, a session-pinned one,
//! an active one -- and the assertion is which bucket it lands in. The point is
//! that the correct strategy is a function of the circumstances, not a constant,
//! so a regression that widened or dropped the gate shows up as a named failure
//! rather than as a machine quietly filling up again.

mod common;
use common::*;

use bosn_core::{ResourceKind, ResourceState, Retention, Scope};
use bosn_registry::IdleGate;

/// A retired, owned setup container stamped at `last_used`, with a matching
/// retired use. This is the only shape the GC is ever meant to consider.
fn retired_setup_container_at(
    id: &str,
    name: &str,
    workspace: &str,
    generation: &str,
    last_used: f64,
) -> Resource {
    Resource {
        id: id.into(),
        kind: ResourceKind::Container,
        name: name.into(),
        stack: "setup".into(),
        generation: generation.into(),
        scope: Scope::Machine,
        workspace: workspace.into(),
        created_at: last_used,
        last_used,
        state: ResourceState::Retired,
        retention: Retention::Pinned,
    }
}

fn retired_setup_use_at(
    id: &str,
    workspace: &str,
    generation: &str,
    last_used: f64,
) -> ResourceUse {
    ResourceUse {
        resource_id: id.into(),
        workspace: workspace.into(),
        stack: "setup".into(),
        generation: generation.into(),
        last_used,
        state: ResourceState::Retired,
    }
}

/// Seconds since the epoch, matching the clock the query uses.
fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

const DAY: f64 = 24.0 * 60.0 * 60.0;

#[test]
fn an_idle_retired_sandbox_is_collected_but_a_freshly_used_one_is_protected() {
    let (_directory, path) = database_path();
    let mut registry =
        Registry::create_writer(&path, "11111111-2222-4333-8444-555555555555").unwrap();
    let workspace = "/work";
    let now = now();
    let mut tx = registry.begin_immediate().unwrap();
    for (id, name, generation, age_days) in [
        (
            "setup-container:idle",
            "bosn-setup-idle",
            "sha256:idle",
            30.0,
        ),
        (
            "setup-container:fresh",
            "bosn-setup-fresh",
            "sha256:fresh",
            0.0,
        ),
    ] {
        let last_used = now - age_days * DAY;
        tx.put_resource(&retired_setup_container_at(
            id, name, workspace, generation, last_used,
        ))
        .unwrap();
        tx.put_resource_use(&retired_setup_use_at(id, workspace, generation, last_used))
            .unwrap();
    }
    tx.commit().unwrap();

    let ttl = 7.0 * DAY;
    let preview = registry
        .setup_gc_preview(workspace, 0, 16, IdleGate::after(ttl))
        .unwrap();

    let ids: Vec<_> = preview
        .candidates
        .items
        .iter()
        .map(|candidate| candidate.id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["setup-container:idle"],
        "only the sandbox past its idle gate may be a candidate"
    );
    assert_eq!(
        preview.counts.protected_idle, 1,
        "the fresh sandbox must be reported as idle-protected, not silently dropped"
    );
    assert_eq!(preview.idle_ttl_seconds, Some(ttl));
}

#[test]
fn a_disabled_gate_makes_every_retired_candidate_collectable() {
    let (_directory, path) = database_path();
    let mut registry =
        Registry::create_writer(&path, "11111111-2222-4333-8444-555555555555").unwrap();
    let workspace = "/work";
    let now = now();
    let mut tx = registry.begin_immediate().unwrap();
    for (id, name, generation) in [
        ("setup-container:idle", "bosn-setup-idle", "sha256:idle"),
        ("setup-container:fresh", "bosn-setup-fresh", "sha256:fresh"),
    ] {
        let last_used = now - 1.0;
        tx.put_resource(&retired_setup_container_at(
            id, name, workspace, generation, last_used,
        ))
        .unwrap();
        tx.put_resource_use(&retired_setup_use_at(id, workspace, generation, last_used))
            .unwrap();
    }
    tx.commit().unwrap();

    let preview = registry
        .setup_gc_preview(workspace, 0, 16, IdleGate::disabled())
        .unwrap();
    assert_eq!(
        preview.candidates.items.len(),
        2,
        "disabling the gate must reproduce the previous collect-anything-retired rule"
    );
    assert_eq!(
        preview.counts.protected_idle, 0,
        "with no gate in force there is nothing to be idle-protected by"
    );
    assert_eq!(preview.idle_ttl_seconds, None);
}

#[test]
fn the_gate_never_widens_protection_beyond_idleness() {
    // A leased, session-pinned, or still-active sandbox must stay protected
    // whatever its age. This is the invariant that makes an aggressive TTL
    // safe: age is a necessary condition for collection, never a sufficient one.
    let (_directory, path) = database_path();
    let mut registry =
        Registry::create_writer(&path, "11111111-2222-4333-8444-555555555555").unwrap();
    let workspace = "/work";
    let now = now();
    let ancient = now - 365.0 * DAY;

    let mut tx = registry.begin_immediate().unwrap();
    tx.put_resource(&retired_setup_container_at(
        "setup-container:leased",
        "bosn-setup-leased",
        workspace,
        "sha256:leased",
        ancient,
    ))
    .unwrap();
    tx.put_resource_use(&retired_setup_use_at(
        "setup-container:leased",
        workspace,
        "sha256:leased",
        ancient,
    ))
    .unwrap();
    tx.put_lease(&Lease {
        id: "lease-1".into(),
        resource_id: "setup-container:leased".into(),
        pid: 4242,
        proc_start: None,
        acquired_at: ancient,
        heartbeat_at: now,
        ttl_seconds: 3600.0,
    })
    .unwrap();
    tx.put_resource(&retired_setup_container_at(
        "setup-container:active",
        "bosn-setup-active",
        workspace,
        "sha256:active",
        ancient,
    ))
    .unwrap();
    tx.put_resource_use(&ResourceUse {
        resource_id: "setup-container:active".into(),
        workspace: workspace.into(),
        stack: "setup".into(),
        generation: "sha256:active".into(),
        last_used: ancient,
        state: ResourceState::Active,
    })
    .unwrap();
    tx.commit().unwrap();

    let preview = registry
        .setup_gc_preview(workspace, 0, 16, IdleGate::after(DAY))
        .unwrap();
    assert!(
        preview.candidates.items.is_empty(),
        "a lease and an active use protect a sandbox no matter how old"
    );
    assert_eq!(preview.counts.protected_lease, 1);
    assert_eq!(preview.counts.protected_ambiguous_use, 1);
}

#[test]
fn preview_and_apply_agree_on_the_gate_that_produced_a_token() {
    // The exact invariant the token protocol depends on: a candidate admitted
    // by a preview under a given gate is still admitted when the registry is
    // re-asked through the revalidation path with that same gate. If these two
    // ever disagreed, an operator could confirm a removal that then refuses.
    let (_directory, path) = database_path();
    let mut registry =
        Registry::create_writer(&path, "11111111-2222-4333-8444-555555555555").unwrap();
    let workspace = "/work";
    let now = now();
    let last_used = now - 30.0 * DAY;
    let mut tx = registry.begin_immediate().unwrap();
    tx.put_resource(&retired_setup_container_at(
        "setup-container:idle",
        "bosn-setup-idle",
        workspace,
        "sha256:idle",
        last_used,
    ))
    .unwrap();
    tx.put_resource_use(&retired_setup_use_at(
        "setup-container:idle",
        workspace,
        "sha256:idle",
        last_used,
    ))
    .unwrap();
    tx.commit().unwrap();

    let ttl = 7.0 * DAY;
    let preview = registry
        .setup_gc_preview(workspace, 0, 16, IdleGate::after(ttl))
        .unwrap();
    let candidate = preview.candidates.items.first().expect("one candidate");
    assert!(
        registry
            .setup_gc_candidate(
                workspace,
                &candidate.id,
                &candidate.name,
                &candidate.generation,
                IdleGate::after(ttl)
            )
            .unwrap()
            .is_some(),
        "revalidation under the preview's own gate must admit the candidate"
    );
    assert!(
        registry
            .setup_gc_candidate(
                workspace,
                &candidate.id,
                &candidate.name,
                &candidate.generation,
                IdleGate::after(0.0)
            )
            .unwrap()
            .is_some(),
        "a shorter gate is a subset, so it must still admit the candidate"
    );
}
