//! Repository identity of a workspace and the logical name of each manifest volume (#659).
//!
//! Managed retention groups idle stack volumes into families (repository + stack + logical
//! volume) so it can keep the newest few and reclaim older checkouts' copies. These two tables
//! are **additive**: an older reader ignores them, so they are not a schema-version bump (the
//! same rule as additive wire fields). A writer creates them on open; a reader of a registry no
//! writer has opened since sees them as empty.

use super::*;

/// Created on every writer open and by `create_writer`. `IF NOT EXISTS` makes it idempotent.
pub(crate) const ADDITIVE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS workspace_repos (
 workspace TEXT PRIMARY KEY, origin_url TEXT NOT NULL, git_common_dir TEXT NOT NULL,
 head TEXT NOT NULL, branch TEXT NOT NULL, recorded_at REAL NOT NULL);
CREATE TABLE IF NOT EXISTS volume_families (name TEXT PRIMARY KEY, volume TEXT NOT NULL);
"#;

/// What git said about a workspace when Bosn last ensured a stack in it. Empty strings are
/// facts git did not report (no origin remote, detached HEAD), never guesses.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspaceRepo {
    pub workspace: String,
    pub origin_url: String,
    /// Canonical `git rev-parse --git-common-dir`: one value for a clone and all its worktrees.
    pub git_common_dir: String,
    pub head: String,
    pub branch: String,
    pub recorded_at: f64,
}

impl WorkspaceRepo {
    /// The repository this workspace belongs to, or `None` when git reported nothing that
    /// identifies one. The common git dir is preferred: it ties worktrees to their clone even
    /// without a remote.
    #[must_use]
    pub fn repository(&self) -> Option<&str> {
        [&self.git_common_dir, &self.origin_url]
            .into_iter()
            .find(|value| !value.is_empty())
            .map(String::as_str)
    }
}

/// The logical manifest volume a Docker volume was created for.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeFamily {
    /// The Docker volume name (`bosn-v-<scope>-<identity>`).
    pub name: String,
    /// The stack's volume name, stable across workspaces.
    pub volume: String,
}

pub(crate) fn create_additive(transaction: &mut Transaction<'_>) -> Result<(), Error> {
    for statement in ADDITIVE_SCHEMA
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        transaction.execute(statement, &[])?;
    }
    Ok(())
}

fn has_table(connection: &Connection, name: &str) -> Result<bool, Error> {
    let rows = connection.query(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?",
        &[Value::Text(name.into())],
        QueryLimits {
            max_rows: 2,
            max_bytes: 1024,
        },
    )?;
    Ok(!rows.is_empty())
}

fn workspace_repo(r: &Row) -> Result<WorkspaceRepo, Error> {
    Ok(WorkspaceRepo {
        workspace: text(r, 0)?,
        origin_url: text(r, 1)?,
        git_common_dir: text(r, 2)?,
        head: text(r, 3)?,
        branch: text(r, 4)?,
        recorded_at: real(r, 5)?,
    })
}

fn volume_family(r: &Row) -> Result<VolumeFamily, Error> {
    Ok(VolumeFamily {
        name: text(r, 0)?,
        volume: text(r, 1)?,
    })
}

impl ReadOnlyRegistry {
    pub fn workspace_repos(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Page<WorkspaceRepo>, Error> {
        if !has_table(&self.connection, "workspace_repos")? {
            return Ok(Page {
                items: Vec::new(),
                next_offset: None,
            });
        }
        page(
            &self.connection,
            "SELECT workspace,origin_url,git_common_dir,head,branch,recorded_at FROM workspace_repos ORDER BY workspace LIMIT ? OFFSET ?",
            offset,
            limit,
            workspace_repo,
        )
    }
    pub fn volume_families(
        &self,
        offset: usize,
        limit: usize,
    ) -> Result<Page<VolumeFamily>, Error> {
        if !has_table(&self.connection, "volume_families")? {
            return Ok(Page {
                items: Vec::new(),
                next_offset: None,
            });
        }
        page(
            &self.connection,
            "SELECT name,volume FROM volume_families ORDER BY name LIMIT ? OFFSET ?",
            offset,
            limit,
            volume_family,
        )
    }
}

impl Immediate<'_> {
    pub fn put_workspace_repo(&mut self, v: &WorkspaceRepo) -> Result<(), Error> {
        if !v.recorded_at.is_finite() {
            return Err(Error::BadRow("recorded_at"));
        }
        self.transaction.execute("INSERT INTO workspace_repos(workspace,origin_url,git_common_dir,head,branch,recorded_at) VALUES(?,?,?,?,?,?) ON CONFLICT(workspace) DO UPDATE SET origin_url=excluded.origin_url,git_common_dir=excluded.git_common_dir,head=excluded.head,branch=excluded.branch,recorded_at=excluded.recorded_at", &[Value::Text(v.workspace.clone()),Value::Text(v.origin_url.clone()),Value::Text(v.git_common_dir.clone()),Value::Text(v.head.clone()),Value::Text(v.branch.clone()),Value::Real(v.recorded_at)])?;
        Ok(())
    }
    pub fn put_volume_family(&mut self, v: &VolumeFamily) -> Result<(), Error> {
        self.transaction.execute(
            "INSERT INTO volume_families(name,volume) VALUES(?,?) ON CONFLICT(name) DO UPDATE SET volume=excluded.volume",
            &[Value::Text(v.name.clone()), Value::Text(v.volume.clone())],
        )?;
        Ok(())
    }
}
