//! Probe a workspace's git identity when a stack is ensured in it (#659).
//!
//! Managed retention groups idle stack volumes by repository, so it needs to know which clone
//! a workspace belongs to. Every failure is "no identity", never a guess: a workspace that is not
//! a git checkout, or a git that will not answer, is simply left out of family grouping.

use std::path::Path;
use std::time::Duration;

use bosn_registry::WorkspaceRepo;
use kernal_api::{SpawnSpec, StreamMode, async_engine};

const GIT_DEADLINE: Duration = Duration::from_secs(10);
const GIT_OUTPUT_LIMIT: usize = 64 * 1024;

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let spec = SpawnSpec::new("git")
        .current_dir(dir)
        .stdin(StreamMode::Null)
        .stdout(StreamMode::Piped)
        .stderr(StreamMode::Piped)
        .env("GIT_OPTIONAL_LOCKS", "0");
    let spec = args.iter().fold(spec, |spec, arg| spec.arg(*arg));
    let output = kernal_api::run_bounded_command(spec, GIT_DEADLINE, GIT_OUTPUT_LIMIT).ok()?;
    if output.exit.raw_code() != 0 {
        return None;
    }
    String::from_utf8(output.stdout)
        .ok()
        .map(|text| text.trim().to_owned())
}

/// The workspace's repository identity, or `None` when it is not a git checkout.
pub(crate) fn probe(workspace: &Path, now: f64) -> Option<WorkspaceRepo> {
    let common = git(workspace, &["rev-parse", "--git-common-dir"])?;
    let common = canonical_common_dir(workspace, &common)?;
    Some(WorkspaceRepo {
        workspace: workspace.to_string_lossy().into_owned(),
        origin_url: git(workspace, &["config", "--get", "remote.origin.url"]).unwrap_or_default(),
        git_common_dir: common,
        head: git(workspace, &["rev-parse", "HEAD"]).unwrap_or_default(),
        branch: branch(git(workspace, &["rev-parse", "--abbrev-ref", "HEAD"])),
        recorded_at: now,
    })
}

/// [`probe`] off the async executor, only when the ensure has volumes to group.
pub(crate) async fn probe_async(
    volumes: &[crate::ManifestVolumeResource],
    workspace: &Path,
) -> Option<WorkspaceRepo> {
    if volumes.is_empty() {
        return None;
    }
    let workspace = workspace.to_path_buf();
    let now = crate::managed_retention::now_seconds();
    async_engine::launch_blocking(move || probe(&workspace, now))
        .await
        .ok()
        .flatten()
}

/// `--git-common-dir` is relative to the workspace for a plain clone (`.git`) and absolute for a
/// worktree; canonicalize both so a clone and its worktrees agree.
fn canonical_common_dir(workspace: &Path, reported: &str) -> Option<String> {
    if reported.is_empty() {
        return None;
    }
    let path = workspace.join(reported);
    let path = std::fs::canonicalize(&path).ok()?;
    Some(path.to_string_lossy().into_owned())
}

/// A detached HEAD reports `HEAD`, which names no branch.
fn branch(reported: Option<String>) -> String {
    reported.filter(|name| name != "HEAD").unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_detached_head_names_no_branch() {
        assert_eq!(branch(Some("HEAD".into())), "");
        assert_eq!(branch(Some("main".into())), "main");
        assert_eq!(branch(None), "");
    }

    #[test]
    fn a_relative_common_dir_resolves_against_the_workspace() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(".git")).unwrap();
        let expected = std::fs::canonicalize(root.path().join(".git")).unwrap();
        assert_eq!(
            canonical_common_dir(root.path(), ".git").as_deref(),
            Some(expected.to_string_lossy().as_ref())
        );
        assert_eq!(canonical_common_dir(root.path(), ""), None);
        assert_eq!(canonical_common_dir(root.path(), "missing"), None);
    }

    #[test]
    fn a_directory_outside_git_has_no_identity() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(probe(&root.path().join("absent"), 1.0), None);
    }
}
