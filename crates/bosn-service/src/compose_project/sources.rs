//! Reading a Compose file and proving every path it names lies inside the project directory.

use super::*;
use bosn_core::compose::{
    BuildSpec, MountSpec, ProjectImage, RelativePath, parse_and_plan_compose_yaml,
};
use std::io::Read as _;

/// A parsed file and who it belongs to.
pub(super) struct ProjectSource {
    pub(super) plan: ComposePlan,
    pub(super) identity: ProjectIdentity,
    root: PathBuf,
}

/// A build's proven directory and Dockerfile.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct BuildPaths {
    pub(super) context: PathBuf,
    pub(super) dockerfile: PathBuf,
}

/// A project plan with every host path resolved.
pub(super) struct Project {
    pub(super) plan: ProjectPlan,
    /// Host path of each bind source, by its spelling in the file.
    pub(super) binds: BTreeMap<String, PathBuf>,
    /// Build paths by the service that declares the build.
    pub(super) builds: BTreeMap<String, BuildPaths>,
}

pub(super) fn load(
    directory: &Path,
    file: &str,
    registry: String,
    name: Option<String>,
) -> Result<ProjectSource, String> {
    let root = directory
        .canonicalize()
        .map_err(|error| format!("compose project directory is unreadable: {error}"))?;
    let workspace = root
        .to_str()
        .ok_or("compose project directory is not UTF-8")?
        .to_owned();
    let mut text = String::new();
    std::fs::File::open(root.join(file))
        .and_then(|opened| {
            opened
                .take(MAX_COMPOSE_FILE_BYTES + 1)
                .read_to_string(&mut text)
        })
        .map_err(|error| format!("compose file {file} is unreadable: {error}"))?;
    if text.len() as u64 > MAX_COMPOSE_FILE_BYTES {
        return Err(format!(
            "compose file {file} exceeds {MAX_COMPOSE_FILE_BYTES} bytes"
        ));
    }
    let plan = parse_and_plan_compose_yaml(&text).map_err(|error| error.to_string())?;
    let workspace_identity = workspace_identity::observe(&root)
        .map_err(|error| format!("compose project identity: {error}"))?;
    Ok(ProjectSource {
        plan,
        identity: ProjectIdentity {
            registry,
            workspace_identity,
            workspace,
            file: file.to_owned(),
            name,
        },
        root,
    })
}

impl ProjectSource {
    pub(super) fn project(&self, target: ProjectTarget<'_>) -> Result<Project, String> {
        let plan = plan_project(&self.plan, self.identity.clone(), target)
            .map_err(|error| error.to_string())?;
        let mut binds = BTreeMap::new();
        let mut builds = BTreeMap::new();
        for service in &plan.services {
            for mount in &service.spec.mounts {
                let (MountSpec::Bind { target, .. }
                | MountSpec::Volume { target, .. }
                | MountSpec::Tmpfs { target }) = mount;
                refuse_mount_syntax(target)?;
                if let MountSpec::Bind { source, .. } = mount {
                    let path = self.inside(source, "bind source")?;
                    refuse_mount_syntax(&path.to_string_lossy())?;
                    binds.insert(source.as_str().to_owned(), path);
                }
            }
            if let ProjectImage::Build { service, spec, .. } = &service.image
                && !builds.contains_key(service)
            {
                builds.insert(service.clone(), self.build_paths(spec)?);
            }
        }
        Ok(Project {
            plan,
            binds,
            builds,
        })
    }

    fn build_paths(&self, spec: &BuildSpec) -> Result<BuildPaths, String> {
        let context = self.inside(&spec.context, "build context")?;
        let dockerfile = context
            .join(spec.dockerfile.as_str())
            .canonicalize()
            .map_err(|error| format!("Dockerfile {}: {error}", spec.dockerfile.as_str()))?;
        if !dockerfile.starts_with(&context) {
            return Err(format!(
                "Dockerfile {} leaves its build context",
                spec.dockerfile.as_str()
            ));
        }
        Ok(BuildPaths {
            context,
            dockerfile,
        })
    }

    /// Resolve symlinks, then require the result to stay inside the project directory.
    /// Unlike Compose, a missing source is an error rather than a new root-owned directory.
    fn inside(&self, path: &RelativePath, what: &str) -> Result<PathBuf, String> {
        let resolved = self
            .root
            .join(path.as_str())
            .canonicalize()
            .map_err(|error| format!("{what} {}: {error}", path.as_str()))?;
        if resolved.starts_with(&self.root) {
            Ok(resolved)
        } else {
            Err(format!(
                "{what} {} leaves the project directory",
                path.as_str()
            ))
        }
    }
}

/// `--mount` is comma-separated, so such a path would be read as further options.
fn refuse_mount_syntax(path: &str) -> Result<(), String> {
    if path.contains([',', '"', '\n']) {
        Err(format!(
            "mount path {path:?} contains a comma, quote or newline"
        ))
    } else {
        Ok(())
    }
}
