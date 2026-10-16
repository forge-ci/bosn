use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::*;
use crate::{
    LABEL_CREATED, LABEL_GENERATION, LABEL_KIND, LABEL_REGISTRY, LABEL_RETENTION, LABEL_SCOPE,
    LABEL_STACK, LABEL_WORKSPACE, REQUIRED_LABELS, Signals,
};

const REGISTRY: &str = "11111111-2222-3333-4444-555555555555";

fn labels(overrides: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for key in REQUIRED_LABELS {
        map.insert(key.to_string(), "v".to_string());
    }
    map.insert(LABEL_REGISTRY.to_string(), REGISTRY.to_string());
    for (key, value) in overrides {
        map.insert((*key).to_string(), (*value).to_string());
    }
    map
}

fn artifact(
    id: &str,
    kind: ResourceKind,
    age: Option<f64>,
    in_use: bool,
    overrides: &[(&str, &str)],
) -> ObservedArtifact {
    ObservedArtifact {
        id: id.to_string(),
        kind,
        labels: labels(overrides),
        signals: Signals {
            in_use,
            dangling: false,
            anonymous: false,
        },
        bytes: Some(1024),
        age_seconds: age,
    }
}

fn old_container() -> ObservedArtifact {
    artifact(
        "c-old",
        ResourceKind::Container,
        Some(DEFAULT_CONTAINER_TTL.as_secs_f64() + 1.0),
        false,
        &[],
    )
}

#[test]
fn an_old_stopped_owned_container_is_reclaimable() {
    let verdict = classify_managed(&old_container(), Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(
        verdict.hold, None,
        "an idle owned container past its gate is reclaimable"
    );
    assert!(verdict.is_reclaimable());
}

#[test]
fn a_container_within_its_gate_is_held() {
    let fresh = artifact("c-new", ResourceKind::Container, Some(60.0), false, &[]);
    let verdict = classify_managed(&fresh, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::WithinTtl));
}

#[test]
fn an_in_use_container_is_held_even_when_old() {
    // The leak being fixed: a running engine must never be reaped by age.
    let running = artifact(
        "c-run",
        ResourceKind::Container,
        Some(DEFAULT_CONTAINER_TTL.as_secs_f64() * 10.0),
        true,
        &[],
    );
    let verdict = classify_managed(&running, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::InUse));
}

#[test]
fn an_in_use_volume_is_held_even_when_old() {
    // The volume a live container still mounts must survive its own age gate.
    let mounted = artifact(
        "v-live",
        ResourceKind::Volume,
        Some(DEFAULT_VOLUME_TTL.as_secs_f64() * 2.0),
        true,
        &[],
    );
    let verdict = classify_managed(&mounted, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::InUse));
}

#[test]
fn pinned_is_never_overridden_by_age() {
    let pinned = artifact(
        "v-pinned",
        ResourceKind::Volume,
        Some(DEFAULT_VOLUME_TTL.as_secs_f64() * 100.0),
        false,
        &[(LABEL_RETENTION, "pinned")],
    );
    let verdict = classify_managed(&pinned, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::Pinned));
}

#[test]
fn a_missing_retention_label_does_not_pin_but_does_not_reclaim_either() {
    // An absent label is not a pin, and must not be read as consent either: the volume is
    // reclaimable only because it is also within its own much longer gate.
    let unlabeled = artifact(
        "v-nolabel",
        ResourceKind::Volume,
        Some(DEFAULT_VOLUME_TTL.as_secs_f64() + 1.0),
        false,
        &[],
    );
    let verdict = classify_managed(&unlabeled, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, None, "a missing retention label must not pin");
}

#[test]
fn an_unmeasured_age_fails_closed() {
    let unknown = artifact("c-unknown", ResourceKind::Container, None, false, &[]);
    let verdict = classify_managed(&unknown, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::AgeUnknown));
}

#[test]
fn incomplete_labels_are_never_reclaimed() {
    let mut partial = BTreeMap::new();
    partial.insert(LABEL_REGISTRY.to_string(), REGISTRY.to_string());
    partial.insert(LABEL_CREATED.to_string(), "v".to_string());
    let artifact = ObservedArtifact {
        id: "c-partial".into(),
        kind: ResourceKind::Container,
        labels: partial,
        signals: Signals {
            in_use: false,
            dangling: false,
            anonymous: false,
        },
        bytes: Some(1),
        age_seconds: Some(1e12),
    };
    let verdict = classify_managed(&artifact, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::IncompleteLabels));
}

#[test]
fn another_registry_is_never_reclaimed() {
    let foreign = artifact(
        "c-foreign",
        ResourceKind::Container,
        Some(1e12),
        false,
        &[(LABEL_REGISTRY, "99999999-9999-9999-9999-999999999999")],
    );
    let verdict = classify_managed(&foreign, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::ForeignRegistry));
}

#[test]
fn an_unlabelled_object_is_never_ours_to_reclaim() {
    let artifact = ObservedArtifact {
        id: "foreign".into(),
        kind: ResourceKind::Container,
        labels: BTreeMap::new(),
        signals: Signals {
            in_use: false,
            dangling: false,
            anonymous: false,
        },
        bytes: Some(1),
        age_seconds: Some(1e12),
    };
    let verdict = classify_managed(&artifact, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::NotBosnOwned));
}

#[test]
fn networks_and_builders_are_out_of_scope() {
    let network = artifact("n", ResourceKind::Network, Some(1e12), false, &[]);
    let verdict = classify_managed(&network, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(verdict.hold, Some(HoldReason::UnsupportedKind));
}

#[test]
fn an_unknown_registry_proves_nothing_and_reclaims_nothing() {
    // Without our own registry id, "ours" cannot be established for any object.
    let verdict = classify_managed(&old_container(), None, RetentionPolicy::default());
    assert!(
        verdict.hold.is_some(),
        "an unknown registry id must never authorize a removal"
    );
}

#[test]
fn the_plan_orders_containers_before_volumes_before_images() {
    let artifacts = vec![
        artifact(
            "img",
            ResourceKind::Image,
            Some(DEFAULT_IMAGE_TTL.as_secs_f64() + 1.0),
            false,
            &[],
        ),
        artifact(
            "vol",
            ResourceKind::Volume,
            Some(DEFAULT_VOLUME_TTL.as_secs_f64() + 1.0),
            false,
            &[],
        ),
        old_container(),
    ];
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    let ids: Vec<&str> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        ["c-old", "vol", "img"],
        "removal order must unblock volumes first"
    );
}

#[test]
fn within_a_kind_the_oldest_goes_first() {
    // Both are past the container gate; the older one must be taken first so a capped pass
    // spends its budget on the bytes that have been idle longest.
    let gate = DEFAULT_CONTAINER_TTL.as_secs_f64();
    let artifacts = vec![
        artifact(
            "c-young",
            ResourceKind::Container,
            Some(gate + 20_000.0),
            false,
            &[],
        ),
        artifact(
            "c-ancient",
            ResourceKind::Container,
            Some(gate + 90_000.0),
            false,
            &[],
        ),
    ];
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    let ids: Vec<&str> = plan.candidates.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["c-ancient", "c-young"]);
}

#[test]
fn held_objects_are_reported_with_their_reason() {
    let artifacts = vec![
        old_container(),
        artifact("c-live", ResourceKind::Container, Some(1e12), true, &[]),
    ];
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(plan.candidates.len(), 1);
    let held = plan.held.iter().find(|h| h.id == "c-live").expect("held");
    assert_eq!(held.hold, Some(HoldReason::InUse));
}

#[test]
fn a_byte_ceiling_defers_rather_than_failing() {
    let gate = DEFAULT_CONTAINER_TTL.as_secs_f64();
    let mut artifacts = Vec::new();
    for index in 0..5 {
        let mut item = artifact(
            &format!("c-{index}"),
            ResourceKind::Container,
            Some(gate + 20_000.0 + f64::from(index)),
            false,
            &[],
        );
        item.bytes = Some(1000);
        artifacts.push(item);
    }
    let policy = RetentionPolicy {
        max_bytes: Some(2500),
        ..RetentionPolicy::default()
    };
    let plan = plan_managed(&artifacts, Some(REGISTRY), policy);
    assert_eq!(
        plan.candidates.len(),
        2,
        "2500 bytes fits two 1000-byte objects"
    );
    assert_eq!(plan.deferred, 3, "the rest is deferred, not lost");
    assert_eq!(plan.bytes, 2000);
}

#[test]
fn the_object_cap_bounds_one_pass() {
    let gate = DEFAULT_CONTAINER_TTL.as_secs_f64();
    let artifacts: Vec<ObservedArtifact> = (0..MAX_MANAGED_REMOVALS + 10)
        .map(|index| {
            artifact(
                &format!("c-{index}"),
                ResourceKind::Container,
                Some(gate + 20_000.0),
                false,
                &[],
            )
        })
        .collect();
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    assert_eq!(plan.candidates.len(), MAX_MANAGED_REMOVALS);
    assert_eq!(plan.deferred, 10);
}

#[test]
fn an_unmeasured_size_cannot_escape_the_byte_ceiling() {
    let mut unknown = old_container();
    unknown.bytes = None;
    let policy = RetentionPolicy {
        max_bytes: Some(0),
        ..RetentionPolicy::default()
    };
    let plan = plan_managed(&[unknown], Some(REGISTRY), policy);
    assert!(
        plan.candidates.is_empty(),
        "unknown size must not bypass a ceiling"
    );
}

#[test]
fn a_zero_ttl_policy_reclaims_everything_past_the_gate() {
    let policy = RetentionPolicy {
        container_ttl: Duration::ZERO,
        volume_ttl: Duration::ZERO,
        image_ttl: Duration::ZERO,
        max_bytes: None,
        idle_volume_budget: None,
        idle_volume_floor: Duration::ZERO,
    };
    let fresh = artifact("c", ResourceKind::Container, Some(1.0), false, &[]);
    let plan = plan_managed(&[fresh], Some(REGISTRY), policy);
    assert_eq!(plan.candidates.len(), 1);
}

#[test]
fn age_seconds_rejects_a_clock_before_the_epoch() {
    let before = UNIX_EPOCH - Duration::from_secs(10);
    assert_eq!(age_seconds(before), None);
    let after = UNIX_EPOCH + Duration::from_secs(10);
    assert_eq!(age_seconds(after), Some(10.0));
}

#[test]
fn labels_and_scope_constants_used_by_the_policy_are_real() {
    // Guards against a rename silently making every object IncompleteLabels.
    let map = labels(&[
        (LABEL_KIND, "container"),
        (LABEL_SCOPE, "machine"),
        (LABEL_STACK, "s"),
    ]);
    assert_eq!(
        classify_ownership(&map, Some(REGISTRY)),
        crate::OwnershipClass::Ours
    );
    assert_eq!(map.get(LABEL_WORKSPACE).map(String::as_str), Some("v"));
    assert_eq!(map.get(LABEL_GENERATION).map(String::as_str), Some("v"));
    assert!(SystemTime::now().duration_since(UNIX_EPOCH).is_ok());
}

const GIB: i128 = 1024 * 1024 * 1024;

fn idle_volume(id: &str, hours: f64, gib: i128, in_use: bool, pin: bool) -> ObservedArtifact {
    let overrides: &[(&str, &str)] = if pin {
        &[(LABEL_RETENTION, "pinned")]
    } else {
        &[]
    };
    let mut item = artifact(
        id,
        ResourceKind::Volume,
        Some(hours * 3600.0),
        in_use,
        overrides,
    );
    item.bytes = Some(gib * GIB);
    item
}

/// Live-machine regression: 145 abandoned setup volumes (~283 GB) sat behind the 14-day gate
/// and the disk filled. Past the idle budget, the oldest idle volumes go first; pinned, mounted
/// and too-young volumes never do.
#[test]
fn idle_volumes_over_the_budget_are_reclaimed_oldest_first() {
    let artifacts = vec![
        idle_volume("v-2h", 2.0, 20, false, false),
        idle_volume("v-3h", 3.0, 20, false, false),
        idle_volume("v-4h", 4.0, 20, false, false),
        idle_volume("v-5h", 5.0, 20, false, false),
        idle_volume("v-6h", 6.0, 20, false, false),
        idle_volume("v-young", 0.5, 500, false, false),
        idle_volume("v-pinned", 100.0, 500, false, true),
        idle_volume("v-mounted", 100.0, 500, true, false),
    ];
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    let ids: Vec<&str> = plan.candidates.iter().map(|v| v.id.as_str()).collect();
    // 600 GiB idle within the gate; only the 100 GiB past the floor can go, oldest first.
    assert_eq!(ids, ["v-6h", "v-5h", "v-4h", "v-3h", "v-2h"]);
    let held = plan.held_counts();
    assert_eq!(held.get(&HoldReason::Pinned), Some(&1));
    assert_eq!(held.get(&HoldReason::InUse), Some(&1));
    assert_eq!(
        held.get(&HoldReason::WithinTtl),
        Some(&1),
        "the young volume stays"
    );
}

#[test]
fn the_idle_budget_stops_once_the_remainder_fits() {
    let artifacts: Vec<ObservedArtifact> = (1..=5)
        .map(|hour| {
            idle_volume(
                &format!("v-{hour}h"),
                f64::from(hour) + 1.0,
                20,
                false,
                false,
            )
        })
        .collect();
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    let ids: Vec<&str> = plan.candidates.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(
        ids,
        ["v-5h", "v-4h"],
        "100 GiB down to 60 GiB, under 64 GiB"
    );
    assert_eq!(plan.bytes, 40 * GIB);
}

#[test]
fn idle_volumes_within_the_budget_or_without_one_wait_for_their_gate() {
    let artifacts = vec![idle_volume("v", 48.0, 10, false, false)];
    let plan = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    assert!(plan.candidates.is_empty(), "10 GiB fits the default budget");

    let big = vec![idle_volume("v", 48.0, 500, false, false)];
    let off = RetentionPolicy {
        idle_volume_budget: None,
        ..RetentionPolicy::default()
    };
    assert!(
        plan_managed(&big, Some(REGISTRY), off)
            .candidates
            .is_empty()
    );
}

#[test]
fn a_promoted_volume_passes_the_recheck_but_a_young_one_does_not() {
    let policy = RetentionPolicy::default().recheck_gates();
    let old = idle_volume("v", 2.0, 500, false, false);
    assert_eq!(classify_managed(&old, Some(REGISTRY), policy).hold, None);
    let young = idle_volume("v", 0.5, 500, false, false);
    assert_eq!(
        classify_managed(&young, Some(REGISTRY), policy).hold,
        Some(HoldReason::WithinTtl)
    );
    let mounted = idle_volume("v", 2.0, 500, true, false);
    assert_eq!(
        classify_managed(&mounted, Some(REGISTRY), policy).hold,
        Some(HoldReason::InUse)
    );
}

fn disk(free_gib: u64, total_gib: u64) -> DiskSpace {
    let gib = 1024 * 1024 * 1024;
    DiskSpace {
        free_bytes: free_gib * gib,
        total_bytes: total_gib * gib,
    }
}

/// #659: the development host at 96% full (83 GB free of 1.8 TB) is under pressure; a roomy
/// disk is not; either threshold alone is enough; an empty report proves nothing.
#[test]
fn disk_pressure_is_low_fraction_or_low_bytes() {
    assert!(disk(77, 1676).under_pressure(), "the 96%-full host");
    assert!(!disk(800, 1676).under_pressure());
    assert!(disk(150, 2048).under_pressure(), "under 15%");
    assert!(disk(90, 200).under_pressure(), "under 100 GiB");
    assert!(!disk(120, 200).under_pressure());
    assert!(!disk(0, 0).under_pressure());
    assert!((disk(15, 100).free_percent() - 15.0).abs() < 1e-9);
}

#[test]
fn without_pressure_the_policy_is_unchanged() {
    let policy = RetentionPolicy::default();
    assert_eq!(policy.for_disk(None), policy);
    assert_eq!(policy.for_disk(Some(disk(800, 1676))), policy);
}

/// #659: on a full disk the idle budget is zero, so all idle volumes past the 1 h floor go,
/// while mounted, pinned and too-young ones still stay.
#[test]
fn under_pressure_every_idle_volume_past_the_floor_is_reclaimed() {
    let artifacts = vec![
        idle_volume("v-2h", 2.0, 1, false, false),
        idle_volume("v-3h", 3.0, 1, false, false),
        idle_volume("v-young", 0.5, 1, false, false),
        idle_volume("v-pinned", 100.0, 1, false, true),
        idle_volume("v-mounted", 100.0, 1, true, false),
    ];
    let calm = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    assert!(calm.candidates.is_empty(), "2 GiB fits the default budget");

    let policy = RetentionPolicy::default().for_disk(Some(disk(77, 1676)));
    assert_eq!(policy.idle_volume_budget, Some(0));
    let plan = plan_managed(&artifacts, Some(REGISTRY), policy);
    let ids: Vec<&str> = plan.candidates.iter().map(|v| v.id.as_str()).collect();
    assert_eq!(ids, ["v-3h", "v-2h"]);
    let held = plan.held_counts();
    assert_eq!(held.get(&HoldReason::Pinned), Some(&1));
    assert_eq!(held.get(&HoldReason::InUse), Some(&1));
    assert_eq!(held.get(&HoldReason::WithinTtl), Some(&1));

    let recheck = policy.recheck_gates();
    let young = idle_volume("v", 0.5, 1, false, false);
    assert_eq!(
        classify_managed(&young, Some(REGISTRY), recheck).hold,
        Some(HoldReason::WithinTtl)
    );
}

#[test]
fn under_pressure_stopped_containers_use_the_shorter_gate() {
    let two_hours = artifact("c", ResourceKind::Container, Some(7200.0), false, &[]);
    let running = artifact("r", ResourceKind::Container, Some(7200.0), true, &[]);
    let calm = RetentionPolicy::default();
    assert_eq!(
        classify_managed(&two_hours, Some(REGISTRY), calm).hold,
        Some(HoldReason::WithinTtl)
    );
    let pressured = calm.under_disk_pressure();
    assert_eq!(pressured.container_ttl, PRESSURE_CONTAINER_TTL);
    assert_eq!(
        classify_managed(&two_hours, Some(REGISTRY), pressured).hold,
        None
    );
    assert_eq!(
        classify_managed(&running, Some(REGISTRY), pressured).hold,
        Some(HoldReason::InUse)
    );
}

fn facts(entries: &[(&str, bool, Option<&str>)]) -> EagerFacts {
    entries
        .iter()
        .map(|(id, gone, family)| {
            (
                (*id).to_owned(),
                VolumeFacts {
                    workspace_gone: *gone,
                    family: family.map(str::to_owned),
                },
            )
        })
        .collect()
}

fn eager_of(plan: &RetentionPlan) -> Vec<(&str, Option<EagerReason>)> {
    plan.candidates
        .iter()
        .map(|v| (v.id.as_str(), v.eager))
        .collect()
}

/// #659 rule 1: a gone workspace's idle volume goes at once, whatever the budget; mounted,
/// pinned and too-young ones stay.
#[test]
fn a_volume_whose_workspace_is_gone_is_reclaimed_eagerly() {
    let artifacts = vec![
        idle_volume("gone", 2.0, 1, false, false),
        idle_volume("gone-young", 0.5, 1, false, false),
        idle_volume("gone-mounted", 5.0, 1, true, false),
        idle_volume("gone-pinned", 5.0, 1, false, true),
        idle_volume("present", 5.0, 1, false, false),
    ];
    let facts = facts(&[
        ("gone", true, None),
        ("gone-young", true, None),
        ("gone-mounted", true, None),
        ("gone-pinned", true, None),
        ("present", false, None),
    ]);
    for policy in [
        RetentionPolicy::default(),
        RetentionPolicy::default().under_disk_pressure(),
    ] {
        let plan = plan_managed_with(&artifacts, Some(REGISTRY), policy, &facts);
        let mut got = eager_of(&plan);
        got.sort_unstable();
        if policy.idle_volume_budget == Some(0) {
            assert_eq!(
                got,
                [
                    ("gone", Some(EagerReason::WorkspaceGone)),
                    ("present", Some(EagerReason::DiskPressure))
                ]
            );
        } else {
            assert_eq!(got, [("gone", Some(EagerReason::WorkspaceGone))]);
        }
        assert_eq!(plan.held_counts().get(&HoldReason::InUse), Some(&1));
        assert_eq!(plan.held_counts().get(&HoldReason::Pinned), Some(&1));
    }
    let without = plan_managed(&artifacts, Some(REGISTRY), RetentionPolicy::default());
    assert!(without.candidates.is_empty(), "no facts, no eager removal");
}

/// #659 rule 3: per family keep the newest three idle volumes; older ones past the floor go.
/// Volumes without a family are never grouped.
#[test]
fn a_family_keeps_its_newest_three_idle_volumes() {
    let artifacts = vec![
        idle_volume("a-young", 0.5, 1, false, false),
        idle_volume("a-2h", 2.0, 1, false, false),
        idle_volume("a-3h", 3.0, 1, false, false),
        idle_volume("a-4h", 4.0, 1, false, false),
        idle_volume("a-5h", 5.0, 1, false, false),
        idle_volume("a-mounted", 9.0, 1, true, false),
        idle_volume("b-6h", 6.0, 1, false, false),
        idle_volume("none-1", 7.0, 1, false, false),
        idle_volume("none-2", 8.0, 1, false, false),
        idle_volume("none-3", 9.0, 1, false, false),
        idle_volume("none-4", 10.0, 1, false, false),
    ];
    let facts = facts(&[
        ("a-young", false, Some("repo\0cook\0target")),
        ("a-2h", false, Some("repo\0cook\0target")),
        ("a-3h", false, Some("repo\0cook\0target")),
        ("a-4h", false, Some("repo\0cook\0target")),
        ("a-5h", false, Some("repo\0cook\0target")),
        ("a-mounted", false, Some("repo\0cook\0target")),
        ("b-6h", false, Some("repo\0cook\0home")),
    ]);
    let plan = plan_managed_with(
        &artifacts,
        Some(REGISTRY),
        RetentionPolicy::default(),
        &facts,
    );
    let mut got = eager_of(&plan);
    got.sort_unstable();
    assert_eq!(
        got,
        [
            ("a-4h", Some(EagerReason::FamilyCap)),
            ("a-5h", Some(EagerReason::FamilyCap))
        ]
    );
    assert_eq!(plan.eager_counts().get(&EagerReason::FamilyCap), Some(&2));

    let pressured = plan_managed_with(
        &artifacts,
        Some(REGISTRY),
        RetentionPolicy::default().under_disk_pressure(),
        &facts,
    );
    let counts = pressured.eager_counts();
    assert_eq!(counts.get(&EagerReason::FamilyCap), Some(&2));
    // Under pressure the rest past the floor go too; the young one and the mounted one stay.
    assert_eq!(counts.get(&EagerReason::DiskPressure), Some(&7));
    assert_eq!(
        pressured.held_counts().get(&HoldReason::WithinTtl),
        Some(&1)
    );
}

#[test]
fn eager_reasons_round_trip() {
    for reason in EagerReason::ALL {
        assert_eq!(EagerReason::parse(reason.as_str()), Some(reason));
    }
}
