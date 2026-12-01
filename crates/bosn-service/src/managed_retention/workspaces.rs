//! The workspace observations eager retention needs (#659), read off the filesystem once per
//! pass for each workspace a stack or spec volume names.
//!
//! A workspace is *gone* only when the path is proven absent (`NotFound`); an unreadable path
//! proves nothing and stays held. A present workspace joins a repository family when a `.git`
//! directory or worktree file is found at it or above it; the family is the canonical git
//! common directory, so every worktree of one clone shares it. Nothing is guessed: a workspace
//! outside any repository has no family and is only subject to the gone rule and the age gate.

use crate::git_common_dir::common_dir;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

static ABSENT: OnceLock<Mutex<BTreeSet<String>>> = OnceLock::new();

use bosn_core::retention::EagerFacts;
use bosn_core::{LABEL_SCOPE, LABEL_WORKSPACE, ObservedArtifact, ResourceKind};

pub(super) fn observe(artifacts: &[ObservedArtifact]) -> EagerFacts {
    let Ok(mut absent) = ABSENT.get_or_init(Mutex::default).lock() else {
        return EagerFacts::default();
    };
    observe_with(artifacts, &mut absent)
}

fn observe_with(artifacts: &[ObservedArtifact], absent: &mut BTreeSet<String>) -> EagerFacts {
    let workspaces: BTreeSet<&str> = artifacts
        .iter()
        .filter(|artifact| has_workspace_scope(artifact))
        .filter_map(|artifact| artifact.labels.get(LABEL_WORKSPACE).map(String::as_str))
        .filter(|workspace| Path::new(workspace).is_absolute())
        .collect();
    let mut next_absent = BTreeSet::new();
    let mut facts = EagerFacts::default();
    for workspace in workspaces {
        match std::fs::symlink_metadata(workspace) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if Path::new(workspace).parent().is_some_and(Path::is_dir) {
                    if absent.contains(workspace) {
                        facts.gone_workspaces.insert(workspace.to_owned());
                    }
                    next_absent.insert(workspace.to_owned());
                }
            }
            Ok(_) => {
                if clean_checkout(Path::new(workspace)) {
                    facts.clean_workspaces.insert(workspace.to_owned());
                }
                if let Some(family) = common_dir(Path::new(workspace))
                    .and_then(|path| crate::workspace_identity::observe(&path).ok())
                {
                    facts.families.insert(workspace.to_owned(), family);
                }
            }
            Err(_) => {}
        }
    }
    *absent = next_absent;
    facts
}

fn has_workspace_scope(artifact: &ObservedArtifact) -> bool {
    match artifact.kind {
        ResourceKind::Container | ResourceKind::Image => true,
        ResourceKind::Volume => matches!(
            artifact.labels.get(LABEL_SCOPE).map(String::as_str),
            Some("stack" | "spec")
        ),
        _ => false,
    }
}

/// Uncertainty, detached HEAD, and a missing upstream all keep the workspace.
fn clean_checkout(directory: &Path) -> bool {
    clean_with(|args| super::merged_branches::command("git", directory, args))
}

fn clean_with(mut git: impl FnMut(&[&str]) -> std::io::Result<String>) -> bool {
    let attached = git(&["symbolic-ref", "--quiet", "HEAD"]).is_ok_and(|branch| !branch.is_empty());
    attached
        && git(&[
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ])
        .is_ok_and(|status| status.is_empty())
        && git(&["rev-list", "--count", "@{upstream}..HEAD"]).is_ok_and(|count| count == "0")
}

/// Repeat workspace safety before removal without advancing absence observations.
pub(super) fn recheck(
    artifact: &ObservedArtifact,
    reason: Option<bosn_core::retention::EagerReason>,
) -> bool {
    use bosn_core::retention::EagerReason;
    if !has_workspace_scope(artifact) {
        return reason.is_none();
    }
    let Some(workspace) = artifact.labels.get(LABEL_WORKSPACE) else {
        return reason.is_none();
    };
    let path = Path::new(workspace);
    match reason {
        Some(EagerReason::WorkspaceGone) => {
            path.symlink_metadata()
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                && path.parent().is_some_and(Path::is_dir)
                && ABSENT
                    .get()
                    .and_then(|state| state.lock().ok())
                    .is_some_and(|state| state.contains(workspace))
        }
        Some(EagerReason::BranchMerged) => {
            clean_checkout(path) && super::merged_branches::still_merged(path)
        }
        Some(EagerReason::FamilyCap) => clean_checkout(path),
        None => checkout_safe(workspace),
    }
}

pub(super) fn checkout_safe(workspace: &str) -> bool {
    let path = Path::new(workspace);
    !path.is_absolute() || common_dir(path).is_none() || clean_checkout(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn worktrees_and_their_clone_share_one_family() {
        let root = tempfile::tempdir().unwrap();
        let clone = root.path().join("clone");
        std::fs::create_dir_all(clone.join(".git/worktrees/wt")).unwrap();
        write(&clone.join(".git/worktrees/wt/commondir"), "../..\n");
        let worktree = root.path().join("wt");
        write(
            &worktree.join(".git"),
            &format!("gitdir: {}\n", clone.join(".git/worktrees/wt").display()),
        );
        std::fs::create_dir_all(clone.join("sub")).unwrap();
        let family = clone.join(".git").canonicalize().unwrap();
        assert_eq!(common_dir(&clone), Some(family.clone()));
        assert_eq!(common_dir(&clone.join("sub")), Some(family.clone()));
        assert_eq!(common_dir(&worktree), Some(family));
    }

    #[test]
    fn only_a_missing_workspace_is_gone_and_a_repoless_one_has_no_family() {
        let root = tempfile::tempdir().unwrap();
        let plain = root.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let gone = root.path().join("deleted");
        let volume = |workspace: &Path| ObservedArtifact {
            id: workspace.display().to_string(),
            kind: ResourceKind::Volume,
            labels: [
                (LABEL_SCOPE.to_owned(), "stack".to_owned()),
                (LABEL_WORKSPACE.to_owned(), workspace.display().to_string()),
            ]
            .into(),
            signals: bosn_core::Signals {
                in_use: false,
                dangling: false,
                anonymous: false,
            },
            bytes: None,
            age_seconds: None,
        };
        let mut absent = BTreeSet::new();
        let artifacts = [volume(&plain), volume(&gone)];
        assert!(
            observe_with(&artifacts, &mut absent)
                .gone_workspaces
                .is_empty()
        );
        let facts = observe_with(&artifacts, &mut absent);
        assert_eq!(
            facts.gone_workspaces,
            BTreeSet::from([gone.display().to_string()])
        );
        // The temp dir may itself sit inside a checkout; only assert no family was invented
        // for a path whose ancestors hold no `.git`.
        if common_dir(&plain).is_none() {
            assert!(facts.families.is_empty());
        }
    }
    #[test]
    fn missing_parent_and_interrupted_absence_keep_work() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("unmounted/work");
        let item = ObservedArtifact {
            id: "v".into(),
            kind: ResourceKind::Volume,
            labels: [
                (LABEL_SCOPE.into(), "stack".into()),
                (LABEL_WORKSPACE.into(), missing.display().to_string()),
            ]
            .into(),
            signals: bosn_core::Signals {
                in_use: false,
                dangling: false,
                anonymous: false,
            },
            bytes: None,
            age_seconds: None,
        };
        let mut absent = BTreeSet::new();
        for _ in 0..2 {
            assert!(
                observe_with(std::slice::from_ref(&item), &mut absent)
                    .gone_workspaces
                    .is_empty()
            );
        }
        std::fs::create_dir(missing.parent().unwrap()).unwrap();
        assert!(
            observe_with(std::slice::from_ref(&item), &mut absent)
                .gone_workspaces
                .is_empty()
        );
        assert_eq!(
            observe_with(std::slice::from_ref(&item), &mut absent)
                .gone_workspaces
                .len(),
            1
        );
        std::fs::create_dir(&missing).unwrap();
        assert!(
            observe_with(std::slice::from_ref(&item), &mut absent)
                .gone_workspaces
                .is_empty()
        );
        assert!(absent.is_empty());
    }

    #[test]
    fn clean_checkout_requires_attached_clean_and_pushed() {
        for (attached, status, ahead, expected) in [
            (true, "", "0", true),
            (true, "?? new", "0", false),
            (true, " M tracked", "0", false),
            (true, "", "1", false),
            (false, "", "0", false),
            (true, "", "", false),
        ] {
            assert_eq!(
                clean_with(|args| match args[0] {
                    "symbolic-ref" if attached => Ok("refs/heads/work".into()),
                    "status" => {
                        assert!(args.contains(&"--ignore-submodules=none"));
                        Ok(status.into())
                    }
                    "rev-list" => Ok(ahead.into()),
                    _ => Err(std::io::Error::other("unknown")),
                }),
                expected
            );
        }
    }

    #[test]
    fn apply_rechecks_actual_dirty_and_unpushed_git_work() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let git =
            |args: &[&str]| super::super::merged_branches::command("git", path, args).unwrap();
        git(&["init", "--initial-branch=main"]);
        let source = path.join("tracked");
        write(&source, "original\n");
        git(&["add", "tracked"]);
        let commit = |message: &str| {
            git(&[
                "-c",
                "user.name=Bosn",
                "-c",
                "user.email=bosn@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-am",
                message,
            ])
        };
        commit("initial");
        git(&["branch", "upstream"]);
        git(&["branch", "--set-upstream-to=upstream"]);
        let workspace = path.to_str().unwrap();
        assert!(checkout_safe(workspace));
        write(&source, "local work\n");
        assert!(!checkout_safe(workspace), "dirty worktree");
        commit("local");
        assert!(!checkout_safe(workspace), "unpushed commit");
        git(&["branch", "-f", "upstream", "HEAD"]);
        assert!(checkout_safe(workspace));
    }
}
