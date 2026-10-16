//! Measure the facts the eager retention rules read (#659), outside the pure planner.
//!
//! - **Workspace gone.** A stack or spec volume's identity hashes its workspace path
//!   (`manifest_runtime::manifest_named_volumes`), so once that directory is gone no ensure can
//!   ever mount it again. Only a definite "not found" counts; any other error is not evidence.
//! - **Family.** The repository identity recorded at ensure time, the stack and the logical
//!   volume name. A volume without a recorded identity has no family: it is never grouped by
//!   guessing.

use std::collections::BTreeMap;
use std::path::Path;

use bosn_core::retention::{EagerFacts, VolumeFacts};
use bosn_core::{LABEL_SCOPE, LABEL_STACK, LABEL_WORKSPACE, ObservedArtifact, ResourceKind};

const PAGE: usize = 256;

/// The registry's repository and family records, or empty when they cannot be read (then only
/// the workspace-gone rule, which needs no record, applies).
struct Records {
    repositories: BTreeMap<String, String>,
    families: BTreeMap<String, String>,
}

impl Records {
    fn load(state_dir: &Path) -> Self {
        let empty = Self {
            repositories: BTreeMap::new(),
            families: BTreeMap::new(),
        };
        let Ok(registry) =
            bosn_registry::Registry::open_read_only(state_dir.join("registry.sqlite3"))
        else {
            return empty;
        };
        let (Ok(repos), Ok(families)) = (
            super::registered::read_all(|offset| registry.workspace_repos(offset, PAGE)),
            super::registered::read_all(|offset| registry.volume_families(offset, PAGE)),
        ) else {
            return empty;
        };
        Self {
            repositories: repos
                .into_iter()
                .filter_map(|repo| {
                    let repository = repo.repository()?.to_owned();
                    Some((repo.workspace, repository))
                })
                .collect(),
            families: families
                .into_iter()
                .map(|family| (family.name, family.volume))
                .collect(),
        }
    }
}

pub(super) fn load(state_dir: &Path, artifacts: &[ObservedArtifact]) -> EagerFacts {
    let records = Records::load(state_dir);
    facts_for(artifacts, &records, workspace_is_gone)
}

fn facts_for(
    artifacts: &[ObservedArtifact],
    records: &Records,
    gone: impl Fn(&Path) -> bool,
) -> EagerFacts {
    let mut facts = EagerFacts::new();
    for artifact in artifacts {
        if artifact.kind != ResourceKind::Volume {
            continue;
        }
        let (Some(workspace), Some(stack), Some(scope)) = (
            artifact.labels.get(LABEL_WORKSPACE),
            artifact.labels.get(LABEL_STACK),
            artifact.labels.get(LABEL_SCOPE),
        ) else {
            continue;
        };
        if !matches!(scope.as_str(), "stack" | "spec") {
            continue;
        }
        let path = Path::new(workspace);
        let family = records
            .repositories
            .get(workspace)
            .zip(records.families.get(&artifact.id))
            .map(|(repository, volume)| format!("{repository}\0{stack}\0{scope}\0{volume}"));
        let entry = VolumeFacts {
            workspace_gone: path.is_absolute() && gone(path),
            family,
        };
        if entry != VolumeFacts::default() {
            facts.insert(artifact.id.clone(), entry);
        }
    }
    facts
}

/// Only a definite "not found" is proof; a permission error or an unmounted path is not.
fn workspace_is_gone(path: &Path) -> bool {
    matches!(
        std::fs::symlink_metadata(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bosn_core::Signals;

    fn volume(id: &str, workspace: &str, scope: &str) -> ObservedArtifact {
        ObservedArtifact {
            id: id.into(),
            kind: ResourceKind::Volume,
            labels: BTreeMap::from([
                (LABEL_WORKSPACE.to_owned(), workspace.to_owned()),
                (LABEL_STACK.to_owned(), "cook".to_owned()),
                (LABEL_SCOPE.to_owned(), scope.to_owned()),
            ]),
            signals: Signals {
                in_use: false,
                dangling: false,
                anonymous: false,
            },
            bytes: Some(1),
            age_seconds: Some(7200.0),
        }
    }

    #[test]
    fn gone_workspaces_and_recorded_families_become_facts() {
        let records = Records {
            repositories: BTreeMap::from([("/w/a".to_owned(), "/r/.git".to_owned())]),
            families: BTreeMap::from([
                ("v-a".to_owned(), "target".to_owned()),
                ("v-gone".to_owned(), "target".to_owned()),
            ]),
        };
        let artifacts = vec![
            volume("v-a", "/w/a", "stack"),
            volume("v-gone", "/w/gone", "stack"),
            volume("v-machine", "/w/gone", "machine"),
            volume("v-relative", "gone", "spec"),
        ];
        let facts = facts_for(&artifacts, &records, |path| {
            path == Path::new("/w/gone") || path == Path::new("gone")
        });
        assert_eq!(
            facts.get("v-a"),
            Some(&VolumeFacts {
                workspace_gone: false,
                family: Some("/r/.git\0cook\0stack\0target".into()),
            })
        );
        assert_eq!(
            facts.get("v-gone"),
            Some(&VolumeFacts {
                workspace_gone: true,
                family: None,
            }),
            "no recorded repository: gone, but never grouped"
        );
        assert!(
            !facts.contains_key("v-machine"),
            "machine scope has no workspace"
        );
        assert!(
            !facts.contains_key("v-relative"),
            "a relative path proves nothing"
        );
    }

    #[test]
    fn only_not_found_is_gone() {
        let root = tempfile::tempdir().unwrap();
        assert!(!workspace_is_gone(root.path()));
        assert!(workspace_is_gone(&root.path().join("absent")));
    }
}
