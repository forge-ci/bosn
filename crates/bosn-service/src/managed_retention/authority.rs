//! Everything one pass may use to prove ownership, beyond an object's own labels (#545).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use bosn_core::ResourceKind;

use super::{ImageDetail, catalog, now_seconds, registered::RegisteredOwnership};

/// This registry, its records, and the abandoned registries any daemon may reclaim for.
pub(super) struct Authority {
    ownership: Option<RegisteredOwnership>,
    our: Option<String>,
    abandoned: BTreeSet<String>,
    pub(super) reclaim_guard: Option<std::sync::Arc<std::fs::File>>,
}

/// One observation after the registry and the catalog had their say.
pub(super) struct Proven {
    pub labels: BTreeMap<String, String>,
    pub age: f64,
    pub in_use: bool,
}

impl Authority {
    /// A fresh read. Unreadable sources prove nothing, so objects they would cover stay held.
    pub(super) fn load(state_dir: &Path, advance: bool) -> Self {
        let our = bosn_registry::Registry::open_read_only(state_dir.join("registry.sqlite3"))
            .ok()
            .and_then(|registry| registry.registry_id().ok());
        let reclaim_guard = advance.then(catalog::reclaim_lock).flatten();
        Self {
            ownership: RegisteredOwnership::load(state_dir).ok(),
            abandoned: if !advance || reclaim_guard.is_some() {
                catalog::abandoned(state_dir, our.as_deref(), advance)
            } else {
                BTreeSet::new()
            },
            reclaim_guard,
            our,
        }
    }

    pub(super) fn our(&self) -> Option<&str> {
        self.our.as_deref()
    }

    pub(super) fn abandoned(&self) -> &BTreeSet<String> {
        &self.abandoned
    }

    /// Ids of the images `bosn pull` recorded, proven or not.
    pub(super) fn pulled_images(&self) -> BTreeSet<String> {
        self.ownership
            .as_ref()
            .map(RegisteredOwnership::pulled_images)
            .unwrap_or_default()
    }

    /// The references to remove an image by when `bosn pull` brought it in and nobody has touched
    /// it since; none for any other image.
    pub(super) fn pulled_references(&self, image: &ImageDetail) -> Vec<String> {
        self.ownership
            .as_ref()
            .and_then(|ownership| ownership.normalize_pulled(image, now_seconds()))
            .map(|_| image.removable_references())
            .unwrap_or_default()
    }

    /// [`Self::prove`] for an image, which its registry record can also prove: together with a
    /// Bosn-built tag, or with the state `bosn pull` left it in.
    pub(super) fn prove_image(&self, image: &ImageDetail, age: f64, in_use: bool) -> Proven {
        let labels = image.labels();
        match self.ownership.as_ref().and_then(|ownership| {
            let now = now_seconds();
            ownership
                .normalize_image(&image.id, &image.repo_tags, &labels, now)
                .or_else(|| ownership.normalize_pulled(image, now))
        }) {
            Some(proof) => Proven {
                labels: proof.labels,
                age: age.min(proof.idle_seconds),
                in_use: in_use || proof.protected,
            },
            None => self.prove(ResourceKind::Image, &image.id, labels, age, in_use),
        }
    }

    /// Apply every proof that applies; otherwise the engine's labels stand as they are.
    ///
    /// A setup-labelled object recorded in this registry gains its canonical labels, and only
    /// becomes *harder* to remove: its age is the shorter of the engine age and the registry's
    /// idle time, and a lease, session or creation intent marks it in use. An object whose
    /// complete labels name an abandoned registry is judged as ours, under the same gates.
    pub(super) fn prove(
        &self,
        kind: ResourceKind,
        name: &str,
        mut labels: BTreeMap<String, String>,
        mut age: f64,
        mut in_use: bool,
    ) -> Proven {
        if let Some(proof) = self
            .ownership
            .as_ref()
            .and_then(|ownership| ownership.normalize(kind, name, &labels, now_seconds()))
        {
            labels = proof.labels;
            age = age.min(proof.idle_seconds);
            in_use |= proof.protected;
        } else if let Some(ours) = self.our.as_deref()
            && labels
                .get(bosn_core::LABEL_REGISTRY)
                .is_some_and(|registry| self.abandoned.contains(registry))
        {
            labels.insert(bosn_core::LABEL_REGISTRY.to_owned(), ours.to_owned());
        } else if let Some((idle, protected)) = self
            .ownership
            .as_ref()
            .and_then(|ownership| ownership.compose_volume_use(kind, name, &labels, now_seconds()))
        {
            age = age.min(idle);
            in_use |= protected;
        }
        Proven {
            labels,
            age,
            in_use,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bosn_core::retention::{HoldReason, RetentionPolicy, classify_managed};

    const OURS: &str = "11111111-2222-4333-8444-555555555555";
    const GONE: &str = "aaaaaaaa-2222-4333-8444-555555555555";
    const LIVE: &str = "bbbbbbbb-2222-4333-8444-555555555555";

    fn labels(registry: &str) -> BTreeMap<String, String> {
        bosn_core::ResourceLabels::new(
            registry,
            ResourceKind::Volume,
            "act",
            "g1",
            bosn_core::Scope::Stack,
            "/tmp/workspace",
            "1",
            None,
        )
        .unwrap()
        .to_map()
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
    }

    fn hold(authority: &Authority, registry: &str, in_use: bool) -> Option<HoldReason> {
        let proven = authority.prove(
            ResourceKind::Volume,
            "v",
            labels(registry),
            30.0 * 86_400.0,
            in_use,
        );
        let artifact = bosn_core::ObservedArtifact {
            id: "v".into(),
            kind: ResourceKind::Volume,
            labels: proven.labels,
            signals: bosn_core::Signals {
                in_use: proven.in_use,
                ..bosn_core::Signals::default()
            },
            bytes: Some(1),
            age_seconds: Some(proven.age),
        };
        classify_managed(&artifact, authority.our(), RetentionPolicy::default()).hold
    }

    #[test]
    fn only_an_abandoned_registrys_objects_are_judged_as_ours() {
        let authority = Authority {
            ownership: None,
            reclaim_guard: None,
            our: Some(OURS.into()),
            abandoned: BTreeSet::from([GONE.to_owned()]),
        };
        assert_eq!(hold(&authority, GONE, false), None);
        assert_eq!(hold(&authority, GONE, true), Some(HoldReason::InUse));
        assert_eq!(
            hold(&authority, LIVE, false),
            Some(HoldReason::ForeignRegistry)
        );
        let no_owner = Authority {
            ownership: None,
            reclaim_guard: None,
            our: None,
            abandoned: BTreeSet::from([GONE.to_owned()]),
        };
        assert_eq!(
            hold(&no_owner, GONE, false),
            Some(HoldReason::ForeignRegistry)
        );
    }
}
