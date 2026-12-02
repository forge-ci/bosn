//! Tool discovery, prerequisite validation, layout calculation, and command
//! construction for the managed user-space rootless Docker fallback.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
};

use sha2::{Digest, Sha256};

/// Maximum `AF_UNIX` socket path length we stay comfortably within so
/// `containerd.sock` and nested runtime sockets never hit `ENAMETOOLONG`.
const MAX_UNIX_SOCKET_PATH_BYTES: usize = 96;

/// Subdirectory under `<state_dir>` owned by the managed rootless Docker daemon.
pub const ROOTLESS_SUBDIR: &str = "rootless-docker";

/// Discovered rootless Docker launcher and any extra `PATH` directories needed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RootlessLauncher {
    /// Wrapper executable (e.g. NixOS `dockerd-rootless`) that configures its own
    /// `PATH` for `rootlesskit`, `slirp4netns`, `iproute2`, `iptables`, and `dockerd`.
    Wrapper(PathBuf),
    /// Upstream `dockerd-rootless.sh` script plus discovered helper tool directories.
    Script {
        script: PathBuf,
        extra_path_dirs: Vec<PathBuf>,
    },
}

impl RootlessLauncher {
    #[must_use]
    pub fn program(&self) -> &Path {
        match self {
            Self::Wrapper(path) => path,
            Self::Script { script, .. } => script,
        }
    }

    #[must_use]
    pub fn extra_path_dirs(&self) -> &[PathBuf] {
        match self {
            Self::Wrapper(_) => &[],
            Self::Script {
                extra_path_dirs, ..
            } => extra_path_dirs,
        }
    }
}

/// Why managed user-space rootless Docker fallback cannot be launched on this host.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RootlessPrereqError {
    #[error("managed rootless Docker fallback is only supported on Linux")]
    UnsupportedPlatform,
    #[error("dockerd-rootless cannot run as root (uid 0)")]
    RunningAsRoot,
    #[error(
        "could not locate 'dockerd-rootless' or 'dockerd-rootless.sh' in PATH or system directories"
    )]
    MissingLauncher,
    #[error("required rootless Docker helper '{tool}' was not found")]
    MissingTool { tool: &'static str },
    #[error("{file} has no subordinate ID range configured for user '{user}'")]
    MissingSubIdMapping { file: &'static str, user: String },
}

/// Filesystem layout for a state-directory-scoped managed rootless Docker daemon.
///
/// Persistent data (`data/`, `state.json`, `rootless.log`) always lives under
/// `<state_dir>/rootless-docker/`. Runtime sockets (`docker.sock`, `exec/`,
/// `rootlesskit/`, `runtime/`) live there too when the resulting containerd
/// socket path fits comfortably inside Linux's `sun_path` limit; otherwise they
/// use a short owner-private `/tmp/bosn-rd-<uid>-<hash>/` directory.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootlessLayout {
    pub root_dir: PathBuf,
    pub data_dir: PathBuf,
    pub state_file: PathBuf,
    pub log_file: PathBuf,
    pub runtime_base: PathBuf,
    pub xdg_runtime_dir: PathBuf,
    pub rootlesskit_state_dir: PathBuf,
    pub containerd_rootless_dir: PathBuf,
    pub exec_dir: PathBuf,
    pub socket_path: PathBuf,
    pub pid_file: PathBuf,
}

impl RootlessLayout {
    /// Compute the deterministic layout for `state_dir` and `uid`.
    #[must_use]
    pub fn for_state_dir(state_dir: &Path, uid: &str) -> Self {
        let root_dir = state_dir.join(ROOTLESS_SUBDIR);
        let candidate_containerd_sock = root_dir
            .join("exec")
            .join("containerd")
            .join("containerd.sock");
        let runtime_base =
            if candidate_containerd_sock.as_os_str().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
                root_dir.clone()
            } else {
                short_runtime_dir(state_dir, uid)
            };
        Self {
            data_dir: root_dir.join("data"),
            state_file: root_dir.join("state.json"),
            log_file: root_dir.join("rootless.log"),
            xdg_runtime_dir: runtime_base.join("runtime"),
            rootlesskit_state_dir: runtime_base.join("rootlesskit"),
            containerd_rootless_dir: runtime_base.join("containerd-rootless"),
            exec_dir: runtime_base.join("exec"),
            socket_path: runtime_base.join("docker.sock"),
            pid_file: runtime_base.join("docker.pid"),
            root_dir,
            runtime_base,
        }
    }

    #[must_use]
    pub fn docker_host(&self) -> String {
        format!("unix://{}", self.socket_path.display())
    }
}

/// Complete command specification for spawning the managed rootless Docker daemon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootlessCommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// Build the exact command line and isolated environment for launching
/// `dockerd-rootless` / `dockerd-rootless.sh`.
#[must_use]
pub fn build_rootless_command(
    launcher: &RootlessLauncher,
    layout: &RootlessLayout,
    base_path: Option<&OsString>,
    extra_dirs: &[PathBuf],
) -> RootlessCommandSpec {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut push_dir = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
            dirs.push(dir);
        }
    };
    for dir in launcher.extra_path_dirs() {
        push_dir(dir.clone());
    }
    for dir in extra_dirs {
        push_dir(dir.clone());
    }
    if let Some(existing) = base_path {
        for dir in std::env::split_paths(existing) {
            push_dir(dir);
        }
    }
    let joined_path = std::env::join_paths(&dirs).unwrap_or_default();
    let args = vec![
        OsString::from(format!("--host={}", layout.docker_host())),
        OsString::from(format!("--data-root={}", layout.data_dir.display())),
        OsString::from(format!("--exec-root={}", layout.exec_dir.display())),
        OsString::from(format!("--pidfile={}", layout.pid_file.display())),
    ];
    let env = vec![
        (
            OsString::from("XDG_RUNTIME_DIR"),
            layout.xdg_runtime_dir.clone().into_os_string(),
        ),
        (
            OsString::from("DOCKERD_ROOTLESS_ROOTLESSKIT_STATE_DIR"),
            layout.rootlesskit_state_dir.clone().into_os_string(),
        ),
        (
            OsString::from("CONTAINERD_ROOTLESS_ROOTLESSKIT_STATE_DIR"),
            layout.containerd_rootless_dir.clone().into_os_string(),
        ),
        (OsString::from("PATH"), joined_path),
    ];
    RootlessCommandSpec {
        program: launcher.program().to_path_buf(),
        args,
        env,
    }
}

/// Search environment for discovering rootless Docker binaries (injectable for tests).
#[derive(Clone, Debug)]
pub struct ToolSearchContext {
    pub path_dirs: Vec<PathBuf>,
    pub system_dirs: Vec<PathBuf>,
    pub nix_store_dir: Option<PathBuf>,
}

impl ToolSearchContext {
    #[must_use]
    pub fn host_default() -> Self {
        let path_dirs = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).collect())
            .unwrap_or_default();
        let system_dirs = [
            "/run/wrappers/bin",
            "/run/current-system/sw/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect();
        let nix_store_dir = Path::new("/nix/store")
            .is_dir()
            .then(|| PathBuf::from("/nix/store"));
        Self {
            path_dirs,
            system_dirs,
            nix_store_dir,
        }
    }
}

/// Discover `dockerd-rootless` (preferred NixOS wrapper) or `dockerd-rootless.sh`
/// plus required helpers (`rootlesskit`, network driver, `newuidmap`, `newgidmap`).
pub fn discover_rootless_tools(
    ctx: &ToolSearchContext,
) -> Result<(RootlessLauncher, Vec<PathBuf>), RootlessPrereqError> {
    let newuidmap = find_binary(ctx, "newuidmap", None)
        .ok_or(RootlessPrereqError::MissingTool { tool: "newuidmap" })?;
    let newgidmap = find_binary(ctx, "newgidmap", None)
        .ok_or(RootlessPrereqError::MissingTool { tool: "newgidmap" })?;
    let mut extra_dirs = Vec::new();
    for path in [&newuidmap, &newgidmap] {
        if let Some(parent) = path.parent() {
            extra_dirs.push(parent.to_path_buf());
        }
    }
    if let Some(wrapper) = find_wrapper(ctx) {
        return Ok((RootlessLauncher::Wrapper(wrapper), extra_dirs));
    }
    let script = find_script(ctx).ok_or(RootlessPrereqError::MissingLauncher)?;
    let rootlesskit = find_binary(ctx, "docker-rootlesskit", None)
        .or_else(|| find_binary(ctx, "rootlesskit", Some("rootlesskit")))
        .ok_or(RootlessPrereqError::MissingTool {
            tool: "rootlesskit",
        })?;
    let net_driver = find_binary(ctx, "slirp4netns", Some("slirp4netns"))
        .or_else(|| find_binary(ctx, "pasta", Some("passt")))
        .or_else(|| find_binary(ctx, "vpnkit", Some("vpnkit")))
        .ok_or(RootlessPrereqError::MissingTool {
            tool: "slirp4netns",
        })?;
    let mut script_dirs = Vec::new();
    for binary in [
        Some(&rootlesskit),
        Some(&net_driver),
        find_binary(ctx, "dockerd", Some("docker")).as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(parent) = binary.parent() {
            script_dirs.push(parent.to_path_buf());
        }
    }
    Ok((
        RootlessLauncher::Script {
            script,
            extra_path_dirs: script_dirs,
        },
        extra_dirs,
    ))
}

/// Validate `/etc/subuid` or `/etc/subgid` contents for `user` or numeric `uid`.
#[must_use]
pub fn has_subid_entry(contents: &str, user: Option<&str>, uid: &str) -> bool {
    for raw_line in contents.lines() {
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split(':');
        let (Some(name), Some(start), Some(count)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let matches_user = user.is_some_and(|u| name == u) || name == uid;
        if matches_user
            && start.trim().parse::<u64>().is_ok()
            && count.trim().parse::<u64>().is_ok_and(|n| n > 0)
        {
            return true;
        }
    }
    false
}

/// Validate host prerequisites on Linux (non-root, subuid/subgid mappings, tools).
pub fn validate_host_prerequisites(
    ctx: &ToolSearchContext,
) -> Result<(RootlessLauncher, Vec<PathBuf>, String), RootlessPrereqError> {
    if !cfg!(target_os = "linux") {
        return Err(RootlessPrereqError::UnsupportedPlatform);
    }
    let uid = kernal_api::platform::ipc::current_user_id()
        .map_err(|_| RootlessPrereqError::UnsupportedPlatform)?;
    if uid == "0" {
        return Err(RootlessPrereqError::RunningAsRoot);
    }
    let user = current_username(&uid);
    for (file, label) in [
        ("/etc/subuid", "/etc/subuid"),
        ("/etc/subgid", "/etc/subgid"),
    ] {
        let contents = std::fs::read_to_string(file).unwrap_or_default();
        if !has_subid_entry(&contents, user.as_deref(), &uid) {
            return Err(RootlessPrereqError::MissingSubIdMapping {
                file: label,
                user: user.clone().unwrap_or_else(|| uid.clone()),
            });
        }
    }
    let (launcher, extra_dirs) = discover_rootless_tools(ctx)?;
    Ok((launcher, extra_dirs, uid))
}

fn current_username(uid: &str) -> Option<String> {
    if let Ok(passwd) = std::fs::read_to_string("/etc/passwd") {
        for line in passwd.lines() {
            let mut fields = line.split(':');
            if let (Some(name), Some(_), Some(entry_uid)) =
                (fields.next(), fields.next(), fields.next())
                && entry_uid == uid
                && !name.is_empty()
            {
                return Some(name.to_owned());
            }
        }
    }
    std::env::var("USER").ok().filter(|v| !v.is_empty())
}

fn find_wrapper(ctx: &ToolSearchContext) -> Option<PathBuf> {
    find_binary(ctx, "dockerd-rootless", Some("docker"))
        .or_else(|| sibling_of_dockerd(ctx, "dockerd-rootless"))
}

fn find_script(ctx: &ToolSearchContext) -> Option<PathBuf> {
    find_binary(ctx, "dockerd-rootless.sh", None)
        .or_else(|| sibling_of_dockerd(ctx, "dockerd-rootless.sh"))
        .or_else(|| {
            find_in_nix_store(
                ctx.nix_store_dir.as_deref(),
                "moby",
                "libexec/docker/dockerd-rootless.sh",
            )
        })
}

fn sibling_of_dockerd(ctx: &ToolSearchContext, name: &str) -> Option<PathBuf> {
    let dockerd = find_binary(ctx, "dockerd", Some("docker"))?;
    let resolved = std::fs::canonicalize(&dockerd).unwrap_or(dockerd);
    let candidate = resolved.parent()?.join(name);
    is_executable_file(&candidate).then_some(candidate)
}

fn find_binary(ctx: &ToolSearchContext, name: &str, nix_hint: Option<&str>) -> Option<PathBuf> {
    for dir in ctx.path_dirs.iter().chain(ctx.system_dirs.iter()) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    if let Some(hint) = nix_hint {
        let rel = format!("bin/{name}");
        if let Some(found) = find_in_nix_store(ctx.nix_store_dir.as_deref(), hint, &rel) {
            return Some(found);
        }
    }
    None
}

fn find_in_nix_store(store: Option<&Path>, package_hint: &str, relative: &str) -> Option<PathBuf> {
    let store = store?;
    let mut matches: Vec<PathBuf> = std::fs::read_dir(store)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let text = name.to_str()?;
            if !text.contains(package_hint) {
                return None;
            }
            let candidate = entry.path().join(relative);
            is_executable_file(&candidate).then_some(candidate)
        })
        .collect();
    matches.sort();
    matches.pop()
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn short_runtime_dir(state_dir: &Path, uid: &str) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(state_dir.as_os_str().as_encoded_bytes());
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    PathBuf::from(format!("/tmp/bosn-rd-{uid}-{hex}"))
}
