use super::*;

fn object(index: u32, git_ref: &str, size_bytes: u64) -> CacheObject {
    CacheObject {
        id: index.to_string(),
        cache_scope: Some(CacheScope {
            tenant: "tenant".into(),
            repo: "repo".into(),
            git_ref: git_ref.into(),
        }),
        kind: CacheObjectKind::Layer,
        size_bytes,
        last_access: u64::from(index),
        created: u64::from(index),
        ..CacheObject::default()
    }
}

#[test]
fn generated_inventories_preserve_references_and_meet_scope_budget_when_possible() {
    for seed in 0..128u64 {
        let mut objects: Vec<_> = (0..32)
            .map(|index| {
                let bits = (seed * 37 + u64::from(index) * 19).rotate_left(index);
                let mut entry = object(index, "refs/pull/1/merge", bits % 50 + 1);
                entry.created = u64::from(index / 4);
                entry.last_access = entry.created;
                entry.pinned = bits % 7 == 0;
                entry.in_use = bits % 11 == 0;
                entry.retained_seed_parent = bits % 13 == 0;
                entry
            })
            .collect();
        let unrelated = object(32, "refs/pull/2/merge", 1);
        objects.push(unrelated.clone());
        let budget = seed + 1;
        let policy = CacheRetentionPolicy {
            defaults: ScopePolicy {
                byte_budget: Some(budget),
                ..ScopePolicy::default()
            },
            ..CacheRetentionPolicy::default()
        };
        let plan = plan_cache_retention(&objects, &policy, 100);
        let evicted = |object: &CacheObject| {
            plan.verdicts
                .iter()
                .any(|verdict| verdict.id == object.id && verdict.evict.is_some())
        };
        assert!(!evicted(&unrelated));
        let mut kept = 0;
        let mut protected = 0;
        for entry in &objects[..32] {
            if entry.pinned || entry.in_use || entry.retained_seed_parent {
                assert!(!evicted(entry));
                protected += entry.size_bytes;
            }
            if !evicted(entry) {
                kept += entry.size_bytes;
            }
        }
        assert!(kept <= budget.max(protected));
        assert_eq!(plan.warnings.is_empty(), protected <= budget);
        objects.reverse();
        assert_eq!(plan, plan_cache_retention(&objects, &policy, 100));
    }
}

#[test]
fn pressure_prefers_evicting_pr_over_default_branch() {
    let mut main = object(0, "refs/heads/main", 10);
    main.default_branch = true;
    let pr = object(1, "refs/pull/1/merge", 10);
    let policy = CacheRetentionPolicy {
        pressure_byte_budget: Some(10),
        ..CacheRetentionPolicy::default()
    };
    let objects = [main, pr];
    let plan = plan_cache_retention(&objects, &policy, 100);
    assert_eq!(plan.verdicts[0].id, "1");
    assert_eq!(plan.verdicts[0].evict, Some(EvictionReason::DiskPressure));
    assert_eq!(plan.verdicts[1].evict, None);

    let policy = CacheRetentionPolicy {
        default_branch_preference: DefaultBranchPreference::Equal,
        ..policy
    };
    let plan = plan_cache_retention(&objects, &policy, 100);
    assert_eq!(plan.verdicts[0].id, "0");
}

#[test]
fn keep_last_per_ref_protects_newest_from_age_and_scope_budget() {
    let policy = CacheRetentionPolicy {
        defaults: ScopePolicy {
            byte_budget: Some(0),
            max_age_secs: Some(10),
            keep_last: 1,
        },
        ..CacheRetentionPolicy::default()
    };
    let old = object(0, "refs/heads/main", 10);
    let newest = object(1, "refs/heads/main", 10);
    let plan = plan_cache_retention(&[newest, old], &policy, 100);
    assert_eq!(plan.verdicts[0].evict, Some(EvictionReason::MaxAge));
    assert_eq!(plan.verdicts[1].evict, None);
    assert_eq!(plan.warnings[0].retained_bytes, 10);
}
