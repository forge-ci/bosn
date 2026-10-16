//! Eager reclamation of idle owned volumes that can never be reused (#659).
//!
//! Each rule only moves a volume that classification already held *solely* by its age gate
//! (`WithinTtl`, reached after the ownership, liveness and pin checks) and that has been idle
//! for at least the policy's floor. The pre-removal re-check repeats every gate.

use std::collections::BTreeMap;

use super::{HoldReason, RetentionPlan, RetentionPolicy, RetentionVerdict};
use crate::ResourceKind;

/// Idle volumes kept per family (repository + stack + logical volume); older ones go.
pub const FAMILY_KEEP: usize = 3;

/// Why a volume was reclaimed before its age gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum EagerReason {
    /// Its workspace directory no longer exists, and its identity hashes that path.
    WorkspaceGone,
    /// Older than the newest [`FAMILY_KEEP`] idle volumes of its family.
    FamilyCap,
    /// Over the idle volume byte budget.
    IdleBudget,
    /// Over the zero budget a disk under pressure uses.
    DiskPressure,
}

impl EagerReason {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WorkspaceGone => "workspace-gone",
            Self::FamilyCap => "family-cap",
            Self::IdleBudget => "idle-budget",
            Self::DiskPressure => "disk-pressure",
        }
    }

    /// Every reason, in report order.
    pub const ALL: [Self; 4] = [
        Self::WorkspaceGone,
        Self::FamilyCap,
        Self::IdleBudget,
        Self::DiskPressure,
    ];

    /// The inverse of [`Self::as_str`].
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|reason| reason.as_str() == value)
    }
}

/// What the caller measured about one owned volume. Absent facts are never evidence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VolumeFacts {
    /// The recorded workspace is a stack/spec scope path that provably no longer exists.
    pub workspace_gone: bool,
    /// The family key, when the workspace's repository identity was recorded.
    pub family: Option<String>,
}

/// Facts by volume id.
pub type EagerFacts = BTreeMap<String, VolumeFacts>;

fn idle(verdict: &RetentionVerdict) -> bool {
    verdict.kind == ResourceKind::Volume && verdict.hold == Some(HoldReason::WithinTtl)
}

fn past_floor(verdict: &RetentionVerdict, policy: RetentionPolicy) -> bool {
    let floor = policy.idle_volume_floor.as_secs_f64();
    verdict.age_seconds.is_some_and(|age| age >= floor)
}

/// Move the held verdicts at `indexes` to candidates with `reason`.
fn promote(plan: &mut RetentionPlan, mut indexes: Vec<usize>, reason: EagerReason) {
    indexes.sort_unstable_by(|left, right| right.cmp(left));
    indexes.dedup();
    let mut moved: Vec<RetentionVerdict> = indexes
        .into_iter()
        .map(|index| {
            let mut verdict = plan.held.remove(index);
            verdict.hold = None;
            verdict.eager = Some(reason);
            verdict
        })
        .collect();
    moved.reverse();
    plan.candidates.extend(moved);
}

/// Rule 1: an idle volume whose workspace is gone can never be mounted again.
pub(super) fn promote_workspace_gone(
    plan: &mut RetentionPlan,
    policy: RetentionPolicy,
    facts: &EagerFacts,
) {
    let indexes = (0..plan.held.len())
        .filter(|&index| {
            let verdict = &plan.held[index];
            idle(verdict)
                && past_floor(verdict, policy)
                && facts.get(&verdict.id).is_some_and(|f| f.workspace_gone)
        })
        .collect();
    promote(plan, indexes, EagerReason::WorkspaceGone);
}

/// Rule 3: per family, keep the newest [`FAMILY_KEEP`] idle volumes (by idle age, which the
/// service bounds by the registry's `last_used`) and reclaim the older ones past the floor.
/// A young volume still counts toward the kept few, so a fresh checkout pushes the oldest out.
pub(super) fn promote_over_family_cap(
    plan: &mut RetentionPlan,
    policy: RetentionPolicy,
    facts: &EagerFacts,
) {
    let mut families: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (index, verdict) in plan.held.iter().enumerate() {
        if !idle(verdict) || verdict.age_seconds.is_none() {
            continue;
        }
        if let Some(family) = facts.get(&verdict.id).and_then(|f| f.family.as_deref()) {
            families.entry(family).or_default().push(index);
        }
    }
    let mut indexes = Vec::new();
    for members in families.values_mut() {
        members.sort_by(|&left, &right| {
            let (left, right) = (&plan.held[left], &plan.held[right]);
            left.age_seconds
                .unwrap_or(f64::MAX)
                .total_cmp(&right.age_seconds.unwrap_or(f64::MAX))
                .then_with(|| left.id.cmp(&right.id))
        });
        indexes.extend(
            members
                .iter()
                .skip(FAMILY_KEEP)
                .copied()
                .filter(|&index| past_floor(&plan.held[index], policy)),
        );
    }
    promote(plan, indexes, EagerReason::FamilyCap);
}
