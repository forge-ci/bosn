//! Engine reads and removal for the images Bosn owns (#545).

use std::borrow::Cow;

use bosn_engine::{CensusRead, CommandError, DockerEngine, RunOptions};

use bosn_core::ResourceKind;
use serde::Deserialize;

use super::authority::Authority;
use super::registered::images::{BUILT_IMAGE_REPOSITORY, only_built_tags};
use super::{
    INSPECT_CHUNK, LabelledConfig, RETENTION_OUTPUT_LIMIT, RETENTION_READ_DEADLINE,
    image_is_unused, labeled_union, now_seconds, parse_docker_time, parse_inspect, parse_read,
    signals,
};

/// The listing probe that stands for "every `bosn-setup` tag" rather than a label key.
pub(super) const BUILT_REFERENCE_PROBE: &str = "reference:bosn-setup";

/// List image ids for one probe: a label key, or [`BUILT_REFERENCE_PROBE`].
pub(super) fn image_ids(
    engine: &DockerEngine,
    probe: &str,
    options: RunOptions,
) -> Result<CensusRead, CommandError> {
    if probe == BUILT_REFERENCE_PROBE {
        engine.image_ids_with_reference(BUILT_IMAGE_REPOSITORY, options)
    } else {
        engine.image_ids_with_label(probe, options)
    }
}

/// The `docker rmi` argv for one image.
///
/// One content can carry several `bosn-setup:` tags (two documents with one Dockerfile), and a
/// plain `rmi <id>` refuses such an image. Removing exactly its Bosn tags deletes it when they
/// are all it has; a tag someone adds in the meantime survives and keeps the image. Never `-f`.
pub(super) fn removal_argv<'a>(engine: &DockerEngine, id: &'a str) -> Vec<Cow<'a, str>> {
    let options = RunOptions::bounded(RETENTION_READ_DEADLINE, RETENTION_OUTPUT_LIMIT);
    let tags = parse_read::<ImageDetail>(engine.inspect_images(&[id.to_owned()], options))
        .and_then(|entries| entries.into_iter().next())
        .filter(|entry| entry.id == id && entry.repo_tags.len() > 1)
        .map(|entry| entry.repo_tags)
        .filter(|tags| only_built_tags(tags));
    let mut argv = vec![Cow::Borrowed("rmi")];
    match tags {
        Some(tags) => argv.extend(tags.into_iter().map(Cow::Owned)),
        None => argv.push(Cow::Borrowed(id)),
    }
    argv
}

/// Observe every Bosn-labeled image.
///
/// An image any container was created from is still in use, so it is held. `bosn-setup:*`
/// images are content-addressed by tag, so an unreferenced one is rebuilt rather than lost.
pub(super) fn observe(
    engine: &DockerEngine,
    options: RunOptions,
    probe: &str,
    authority: &Authority,
    artifacts: &mut Vec<bosn_core::ObservedArtifact>,
    unreadable: &mut Vec<String>,
) {
    // #545: Bosn-built setup and manifest images carry no labels; they are found by their
    // `bosn-setup` tag and proven by this registry's record of building them.
    let Some(ids) = labeled_union(
        &[probe, BUILT_REFERENCE_PROBE],
        |probe| image_ids(engine, probe, options),
        "docker image ls",
        unreadable,
    ) else {
        return;
    };
    for chunk in ids.chunks(INSPECT_CHUNK) {
        let Some(entries) = parse_inspect::<ImageDetail>(
            engine.inspect_images(chunk, options),
            "docker image inspect",
            unreadable,
        ) else {
            continue;
        };
        for entry in entries {
            // An image with no parseable creation time contributes no age gate, so observing it
            // could only ever produce an `AgeUnknown` hold. Skipping it keeps the report honest
            // instead of listing an object the policy can never act on.
            let Some(age) = entry.created_age(now_seconds()) else {
                continue;
            };
            let proven = authority.prove_image(
                &entry.id,
                &entry.repo_tags,
                entry.labels(),
                age,
                !image_is_unused(engine, &entry.id, options),
            );
            artifacts.push(bosn_core::ObservedArtifact {
                id: entry.id.clone(),
                kind: ResourceKind::Image,
                labels: proven.labels,
                signals: signals(proven.in_use),
                bytes: entry.size_bytes(),
                age_seconds: Some(proven.age),
            });
        }
    }
}

#[derive(Debug, serde::Deserialize)]
pub(super) struct ImageDetail {
    #[serde(rename = "Id")]
    pub(super) id: String,
    #[serde(rename = "Created")]
    created: String,
    #[serde(rename = "Size", default)]
    size: Option<i128>,
    #[serde(rename = "Config", default)]
    config: Option<LabelledConfig>,
    #[serde(rename = "RepoTags", default, deserialize_with = "null_as_empty_vec")]
    pub(super) repo_tags: Vec<String>,
}

fn null_as_empty_vec<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

impl ImageDetail {
    pub(super) fn labels(&self) -> std::collections::BTreeMap<String, String> {
        self.config
            .as_ref()
            .map(|config| config.labels.clone())
            .unwrap_or_default()
    }
    pub(super) fn created_age(&self, now: f64) -> Option<f64> {
        parse_docker_time(&self.created).map(|created| (now - created).max(0.0))
    }
    pub(super) fn size_bytes(&self) -> Option<i128> {
        self.size
    }
}

#[cfg(test)]
mod tests {
    use super::only_built_tags;

    #[test]
    fn only_content_addressed_bosn_setup_tags_prove_a_built_image() {
        let built = format!("bosn-setup:{}", "a".repeat(64));
        assert!(only_built_tags(std::slice::from_ref(&built)));
        assert!(only_built_tags(&[
            built.clone(),
            format!("bosn-setup:{}", "b".repeat(64))
        ]));
        assert!(!only_built_tags(&[]));
        assert!(!only_built_tags(&[built.clone(), "python:3.12".into()]));
        assert!(!only_built_tags(&["bosn-setup:latest".into()]));
        assert!(!only_built_tags(&[format!(
            "bosn-setup:{}",
            "A".repeat(64)
        )]));
        assert!(!only_built_tags(&[format!(
            "example/bosn-setup:{}",
            "a".repeat(64)
        )]));
    }
}
