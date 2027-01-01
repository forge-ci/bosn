//! Prove an image `bosn pull` brought in by its registry record (#955).
//!
//! The record id names the image and a fingerprint of the state Bosn left it in. Once anyone
//! else tags, pulls or replaces the image the fingerprint differs, nothing is proven, and the
//! image is held as not Bosn's.

use std::collections::{BTreeMap, BTreeSet};

use bosn_core::{ResourceKind, ResourceLabels, Retention};

use super::{Normalized, RegisteredOwnership};
use crate::image_pull::records;
use crate::managed_retention::ImageDetail;

impl RegisteredOwnership {
    /// Ids of every image with a pull record, whether or not it still proves ownership.
    pub(in crate::managed_retention) fn pulled_images(&self) -> BTreeSet<String> {
        self.resources
            .iter()
            .filter(|resource| records::is_record(resource))
            .map(|resource| resource.generation.clone())
            .collect()
    }

    /// The proof for a pulled image, or `None` when its record is missing or out of date.
    ///
    /// Any setup or manifest record of the same image counts as use, so a base a stack still
    /// runs on ages from that use rather than from the pull.
    pub(in crate::managed_retention) fn normalize_pulled(
        &self,
        image: &ImageDetail,
        now: f64,
    ) -> Option<Normalized> {
        let labels = image.labels();
        if labels.contains_key(bosn_core::LABEL_REGISTRY)
            || labels.contains_key(bosn_core::LABEL_KIND)
        {
            return None;
        }
        let id = records::record_id(image);
        let record = self
            .resources
            .iter()
            .find(|resource| records::is_record(resource) && resource.id == id)?;
        let uses: Vec<_> = self
            .resources
            .iter()
            .filter(|resource| {
                resource.kind == ResourceKind::Image && resource.generation == image.id
            })
            .collect();
        if uses.iter().any(|resource| !resource.last_used.is_finite()) {
            return None;
        }
        let last_used = uses
            .iter()
            .map(|resource| resource.last_used)
            .fold(record.last_used, f64::max);
        let pinned = labels.get(bosn_core::LABEL_RETENTION).map(String::as_str) == Some("pinned");
        // The image's own labels are its publisher's words, so none of them is carried over.
        let labels: BTreeMap<String, String> = ResourceLabels::new(
            &self.owner,
            ResourceKind::Image,
            &record.stack,
            &record.generation,
            record.scope,
            &record.workspace,
            &record.created_at.to_string(),
            Some(if pinned {
                Retention::Pinned
            } else {
                Retention::Warm
            }),
        )
        .ok()?
        .to_map()
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect();
        Some(Normalized {
            labels,
            idle_seconds: (now - last_used).max(0.0),
            protected: uses.iter().any(|resource| {
                self.protected.contains(&resource.id) || self.protected.contains(&resource.name)
            }),
        })
    }
}
