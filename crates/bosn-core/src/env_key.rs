//! Typed environment-variable registry generated from `docs/env.json` (GEN-035, bosn#930).
//!
//! This module is the reviewed adapter for process and child-process
//! environment access. Application code reads and writes environment keys
//! through [`EnvKey`] and [`CommandEnvExt`] instead of raw string literals.

use std::ffi::{OsStr, OsString};
use std::process::Command;

/// Every environment variable known to Bosn (owned and foreign), matching `docs/env.json`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum EnvKey {
    ActDisableVersionCheck,
    AzureSigningAccount,
    AzureSigningEndpoint,
    AzureSigningProfile,
    AzureSignPublisher,
    BosnActImportSourceTar,
    BosnActProbeInputDir,
    BosnActRecoveryDir,
    BosnActRecoveryOwner,
    BosnActRecoveryRun,
    BosnActRetentionTestBinary,
    BosnAzureSigningToken,
    BosnCiActor,
    BosnCleanupReady,
    BosnControlSlots,
    BosnDaemonIdleExitSecs,
    BosnDockerBackingImage,
    BosnDockerProxy,
    BosnDockerSelfHeal,
    BosnEndpoint,
    BosnEngineTestEnv,
    BosnEnrollmentEngineId,
    BosnEnrollmentResult,
    BosnFakeActMode,
    BosnFakeDockerModeFile,
    BosnGithubProxyPort,
    BosnHermesAcceptance,
    BosnJobId,
    BosnLiveTestRoot,
    BosnMaxTaskCpus,
    BosnNativeAdmissionFixture,
    BosnOrphanSourceFixture,
    BosnPort,
    BosnPythonSubmitTestParent,
    BosnRecoveryLiveFixture,
    BosnRecoveryProfileFixture,
    BosnResolverLog,
    BosnResolverScenario,
    BosnRun,
    BosnRunnerCpus,
    BosnRunnerMemory,
    BosnRunnerSlot,
    BosnRunnerSlots,
    BosnRunLiveDocker,
    BosnSkipDockerTests,
    BosnSourceContextLiveReport,
    BosnSourceDiscoveryFixture,
    BosnStallSeconds,
    BosnStateDir,
    BosnTaskToken,
    BosnTestIsolated,
    BosnUpdateSchema,
    BosnV6TestBinary,
    BosnWheelProfile,
    BosnWheelTarget,
    BosnWidgetSourceSha,
    Cargo,
    CargoBuildJobs,
    CargoBuildTarget,
    CargoEncodedRustflags,
    CargoFeatureEmbeddedPythonTests,
    CargoHome,
    CargoProfileReleaseSplitDebuginfo,
    CargoTargetDir,
    Ci,
    Claudecode,
    ClaudeSessionId,
    Clud,
    CludSessionId,
    CodexSessionId,
    CodexThreadId,
    CondaPrefix,
    Display,
    DockerHost,
    GhPromptDisabled,
    GhToken,
    GithubActions,
    GithubApiUrl,
    GithubRepository,
    GithubRunId,
    GithubToken,
    GitAuthorEmail,
    GitAuthorName,
    GitCommitterEmail,
    GitCommitterName,
    GitConfigGlobal,
    GitConfigNosystem,
    GitOptionalLocks,
    HermesHome,
    Home,
    LcAll,
    LdLibraryPath,
    Localappdata,
    MacosxDeploymentTarget,
    MaturinNoInstallRust,
    NoColor,
    NoProxy,
    Path,
    Pathext,
    Psmodulepath,
    Pyo3CrossPythonVersion,
    Pythonhome,
    Pythonnousersite,
    Pythonpath,
    RunningProcessOriginator,
    Rustflags,
    RustupHome,
    RustupToolchain,
    SoldrCacheDir,
    SoldrHome,
    SoldrLlvmDir,
    SoldrPorcelain,
    SoldrPushLocal,
    SoldrRemoteBuild,
    SoldrRemoteGate,
    SoldrZccacheMode,
    SslCertFile,
    SystemRoot,
    Target,
    Temp,
    Term,
    Tmp,
    Tmpdir,
    User,
    Userprofile,
    VirtualEnv,
    WaylandDisplay,
    Windir,
    XdgConfigHome,
    XdgCurrentDesktop,
    XdgDataHome,
    XdgSessionId,
    XdgStateHome,
}

impl EnvKey {
    /// All registered keys in lexical order.
    pub const ALL: &'static [Self] = &[
        Self::ActDisableVersionCheck,
        Self::AzureSigningAccount,
        Self::AzureSigningEndpoint,
        Self::AzureSigningProfile,
        Self::AzureSignPublisher,
        Self::BosnActImportSourceTar,
        Self::BosnActProbeInputDir,
        Self::BosnActRecoveryDir,
        Self::BosnActRecoveryOwner,
        Self::BosnActRecoveryRun,
        Self::BosnActRetentionTestBinary,
        Self::BosnAzureSigningToken,
        Self::BosnCiActor,
        Self::BosnCleanupReady,
        Self::BosnControlSlots,
        Self::BosnDaemonIdleExitSecs,
        Self::BosnDockerBackingImage,
        Self::BosnDockerProxy,
        Self::BosnDockerSelfHeal,
        Self::BosnEndpoint,
        Self::BosnEngineTestEnv,
        Self::BosnEnrollmentEngineId,
        Self::BosnEnrollmentResult,
        Self::BosnFakeActMode,
        Self::BosnFakeDockerModeFile,
        Self::BosnGithubProxyPort,
        Self::BosnHermesAcceptance,
        Self::BosnJobId,
        Self::BosnLiveTestRoot,
        Self::BosnMaxTaskCpus,
        Self::BosnNativeAdmissionFixture,
        Self::BosnOrphanSourceFixture,
        Self::BosnPort,
        Self::BosnPythonSubmitTestParent,
        Self::BosnRecoveryLiveFixture,
        Self::BosnRecoveryProfileFixture,
        Self::BosnResolverLog,
        Self::BosnResolverScenario,
        Self::BosnRun,
        Self::BosnRunnerCpus,
        Self::BosnRunnerMemory,
        Self::BosnRunnerSlot,
        Self::BosnRunnerSlots,
        Self::BosnRunLiveDocker,
        Self::BosnSkipDockerTests,
        Self::BosnSourceContextLiveReport,
        Self::BosnSourceDiscoveryFixture,
        Self::BosnStallSeconds,
        Self::BosnStateDir,
        Self::BosnTaskToken,
        Self::BosnTestIsolated,
        Self::BosnUpdateSchema,
        Self::BosnV6TestBinary,
        Self::BosnWheelProfile,
        Self::BosnWheelTarget,
        Self::BosnWidgetSourceSha,
        Self::Cargo,
        Self::CargoBuildJobs,
        Self::CargoBuildTarget,
        Self::CargoEncodedRustflags,
        Self::CargoFeatureEmbeddedPythonTests,
        Self::CargoHome,
        Self::CargoProfileReleaseSplitDebuginfo,
        Self::CargoTargetDir,
        Self::Ci,
        Self::Claudecode,
        Self::ClaudeSessionId,
        Self::Clud,
        Self::CludSessionId,
        Self::CodexSessionId,
        Self::CodexThreadId,
        Self::CondaPrefix,
        Self::Display,
        Self::DockerHost,
        Self::GhPromptDisabled,
        Self::GhToken,
        Self::GithubActions,
        Self::GithubApiUrl,
        Self::GithubRepository,
        Self::GithubRunId,
        Self::GithubToken,
        Self::GitAuthorEmail,
        Self::GitAuthorName,
        Self::GitCommitterEmail,
        Self::GitCommitterName,
        Self::GitConfigGlobal,
        Self::GitConfigNosystem,
        Self::GitOptionalLocks,
        Self::HermesHome,
        Self::Home,
        Self::LcAll,
        Self::LdLibraryPath,
        Self::Localappdata,
        Self::MacosxDeploymentTarget,
        Self::MaturinNoInstallRust,
        Self::NoColor,
        Self::NoProxy,
        Self::Path,
        Self::Pathext,
        Self::Psmodulepath,
        Self::Pyo3CrossPythonVersion,
        Self::Pythonhome,
        Self::Pythonnousersite,
        Self::Pythonpath,
        Self::RunningProcessOriginator,
        Self::Rustflags,
        Self::RustupHome,
        Self::RustupToolchain,
        Self::SoldrCacheDir,
        Self::SoldrHome,
        Self::SoldrLlvmDir,
        Self::SoldrPorcelain,
        Self::SoldrPushLocal,
        Self::SoldrRemoteBuild,
        Self::SoldrRemoteGate,
        Self::SoldrZccacheMode,
        Self::SslCertFile,
        Self::SystemRoot,
        Self::Target,
        Self::Temp,
        Self::Term,
        Self::Tmp,
        Self::Tmpdir,
        Self::User,
        Self::Userprofile,
        Self::VirtualEnv,
        Self::WaylandDisplay,
        Self::Windir,
        Self::XdgConfigHome,
        Self::XdgCurrentDesktop,
        Self::XdgDataHome,
        Self::XdgSessionId,
        Self::XdgStateHome,
    ];

    /// Exact environment-variable spelling.
    #[must_use]
    #[expect(
        clippy::too_many_lines,
        reason = "1:1 registry table matching docs/env.json"
    )]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ActDisableVersionCheck => "ACT_DISABLE_VERSION_CHECK",
            Self::AzureSigningAccount => "AZURE_SIGNING_ACCOUNT",
            Self::AzureSigningEndpoint => "AZURE_SIGNING_ENDPOINT",
            Self::AzureSigningProfile => "AZURE_SIGNING_PROFILE",
            Self::AzureSignPublisher => "AZURE_SIGN_PUBLISHER",
            Self::BosnActImportSourceTar => "BOSN_ACT_IMPORT_SOURCE_TAR",
            Self::BosnActProbeInputDir => "BOSN_ACT_PROBE_INPUT_DIR",
            Self::BosnActRecoveryDir => "BOSN_ACT_RECOVERY_DIR",
            Self::BosnActRecoveryOwner => "BOSN_ACT_RECOVERY_OWNER",
            Self::BosnActRecoveryRun => "BOSN_ACT_RECOVERY_RUN",
            Self::BosnActRetentionTestBinary => "BOSN_ACT_RETENTION_TEST_BINARY",
            Self::BosnAzureSigningToken => "BOSN_AZURE_SIGNING_TOKEN",
            Self::BosnCiActor => "BOSN_CI_ACTOR",
            Self::BosnCleanupReady => "BOSN_CLEANUP_READY",
            Self::BosnControlSlots => "BOSN_CONTROL_SLOTS",
            Self::BosnDaemonIdleExitSecs => "BOSN_DAEMON_IDLE_EXIT_SECS",
            Self::BosnDockerBackingImage => "BOSN_DOCKER_BACKING_IMAGE",
            Self::BosnDockerProxy => "BOSN_DOCKER_PROXY",
            Self::BosnDockerSelfHeal => "BOSN_DOCKER_SELF_HEAL",
            Self::BosnEndpoint => "BOSN_ENDPOINT",
            Self::BosnEngineTestEnv => "BOSN_ENGINE_TEST_ENV",
            Self::BosnEnrollmentEngineId => "BOSN_ENROLLMENT_ENGINE_ID",
            Self::BosnEnrollmentResult => "BOSN_ENROLLMENT_RESULT",
            Self::BosnFakeActMode => "BOSN_FAKE_ACT_MODE",
            Self::BosnFakeDockerModeFile => "BOSN_FAKE_DOCKER_MODE_FILE",
            Self::BosnGithubProxyPort => "BOSN_GITHUB_PROXY_PORT",
            Self::BosnHermesAcceptance => "BOSN_HERMES_ACCEPTANCE",
            Self::BosnJobId => "BOSN_JOB_ID",
            Self::BosnLiveTestRoot => "BOSN_LIVE_TEST_ROOT",
            Self::BosnMaxTaskCpus => "BOSN_MAX_TASK_CPUS",
            Self::BosnNativeAdmissionFixture => "BOSN_NATIVE_ADMISSION_FIXTURE",
            Self::BosnOrphanSourceFixture => "BOSN_ORPHAN_SOURCE_FIXTURE",
            Self::BosnPort => "BOSN_PORT",
            Self::BosnPythonSubmitTestParent => "BOSN_PYTHON_SUBMIT_TEST_PARENT",
            Self::BosnRecoveryLiveFixture => "BOSN_RECOVERY_LIVE_FIXTURE",
            Self::BosnRecoveryProfileFixture => "BOSN_RECOVERY_PROFILE_FIXTURE",
            Self::BosnResolverLog => "BOSN_RESOLVER_LOG",
            Self::BosnResolverScenario => "BOSN_RESOLVER_SCENARIO",
            Self::BosnRun => "BOSN_RUN",
            Self::BosnRunnerCpus => "BOSN_RUNNER_CPUS",
            Self::BosnRunnerMemory => "BOSN_RUNNER_MEMORY",
            Self::BosnRunnerSlot => "BOSN_RUNNER_SLOT",
            Self::BosnRunnerSlots => "BOSN_RUNNER_SLOTS",
            Self::BosnRunLiveDocker => "BOSN_RUN_LIVE_DOCKER",
            Self::BosnSkipDockerTests => "BOSN_SKIP_DOCKER_TESTS",
            Self::BosnSourceContextLiveReport => "BOSN_SOURCE_CONTEXT_LIVE_REPORT",
            Self::BosnSourceDiscoveryFixture => "BOSN_SOURCE_DISCOVERY_FIXTURE",
            Self::BosnStallSeconds => "BOSN_STALL_SECONDS",
            Self::BosnStateDir => "BOSN_STATE_DIR",
            Self::BosnTaskToken => "BOSN_TASK_TOKEN",
            Self::BosnTestIsolated => "BOSN_TEST_ISOLATED",
            Self::BosnUpdateSchema => "BOSN_UPDATE_SCHEMA",
            Self::BosnV6TestBinary => "BOSN_V6_TEST_BINARY",
            Self::BosnWheelProfile => "BOSN_WHEEL_PROFILE",
            Self::BosnWheelTarget => "BOSN_WHEEL_TARGET",
            Self::BosnWidgetSourceSha => "BOSN_WIDGET_SOURCE_SHA",
            Self::Cargo => "CARGO",
            Self::CargoBuildJobs => "CARGO_BUILD_JOBS",
            Self::CargoBuildTarget => "CARGO_BUILD_TARGET",
            Self::CargoEncodedRustflags => "CARGO_ENCODED_RUSTFLAGS",
            Self::CargoFeatureEmbeddedPythonTests => "CARGO_FEATURE_EMBEDDED_PYTHON_TESTS",
            Self::CargoHome => "CARGO_HOME",
            Self::CargoProfileReleaseSplitDebuginfo => "CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO",
            Self::CargoTargetDir => "CARGO_TARGET_DIR",
            Self::Ci => "CI",
            Self::Claudecode => "CLAUDECODE",
            Self::ClaudeSessionId => "CLAUDE_SESSION_ID",
            Self::Clud => "CLUD",
            Self::CludSessionId => "CLUD_SESSION_ID",
            Self::CodexSessionId => "CODEX_SESSION_ID",
            Self::CodexThreadId => "CODEX_THREAD_ID",
            Self::CondaPrefix => "CONDA_PREFIX",
            Self::Display => "DISPLAY",
            Self::DockerHost => "DOCKER_HOST",
            Self::GhPromptDisabled => "GH_PROMPT_DISABLED",
            Self::GhToken => "GH_TOKEN",
            Self::GithubActions => "GITHUB_ACTIONS",
            Self::GithubApiUrl => "GITHUB_API_URL",
            Self::GithubRepository => "GITHUB_REPOSITORY",
            Self::GithubRunId => "GITHUB_RUN_ID",
            Self::GithubToken => "GITHUB_TOKEN",
            Self::GitAuthorEmail => "GIT_AUTHOR_EMAIL",
            Self::GitAuthorName => "GIT_AUTHOR_NAME",
            Self::GitCommitterEmail => "GIT_COMMITTER_EMAIL",
            Self::GitCommitterName => "GIT_COMMITTER_NAME",
            Self::GitConfigGlobal => "GIT_CONFIG_GLOBAL",
            Self::GitConfigNosystem => "GIT_CONFIG_NOSYSTEM",
            Self::GitOptionalLocks => "GIT_OPTIONAL_LOCKS",
            Self::HermesHome => "HERMES_HOME",
            Self::Home => "HOME",
            Self::LcAll => "LC_ALL",
            Self::LdLibraryPath => "LD_LIBRARY_PATH",
            Self::Localappdata => "LOCALAPPDATA",
            Self::MacosxDeploymentTarget => "MACOSX_DEPLOYMENT_TARGET",
            Self::MaturinNoInstallRust => "MATURIN_NO_INSTALL_RUST",
            Self::NoColor => "NO_COLOR",
            Self::NoProxy => "NO_PROXY",
            Self::Path => "PATH",
            Self::Pathext => "PATHEXT",
            Self::Psmodulepath => "PSMODULEPATH",
            Self::Pyo3CrossPythonVersion => "PYO3_CROSS_PYTHON_VERSION",
            Self::Pythonhome => "PYTHONHOME",
            Self::Pythonnousersite => "PYTHONNOUSERSITE",
            Self::Pythonpath => "PYTHONPATH",
            Self::RunningProcessOriginator => "RUNNING_PROCESS_ORIGINATOR",
            Self::Rustflags => "RUSTFLAGS",
            Self::RustupHome => "RUSTUP_HOME",
            Self::RustupToolchain => "RUSTUP_TOOLCHAIN",
            Self::SoldrCacheDir => "SOLDR_CACHE_DIR",
            Self::SoldrHome => "SOLDR_HOME",
            Self::SoldrLlvmDir => "SOLDR_LLVM_DIR",
            Self::SoldrPorcelain => "SOLDR_PORCELAIN",
            Self::SoldrPushLocal => "SOLDR_PUSH_LOCAL",
            Self::SoldrRemoteBuild => "SOLDR_REMOTE_BUILD",
            Self::SoldrRemoteGate => "SOLDR_REMOTE_GATE",
            Self::SoldrZccacheMode => "SOLDR_ZCCACHE_MODE",
            Self::SslCertFile => "SSL_CERT_FILE",
            Self::SystemRoot => "SystemRoot",
            Self::Target => "TARGET",
            Self::Temp => "TEMP",
            Self::Term => "TERM",
            Self::Tmp => "TMP",
            Self::Tmpdir => "TMPDIR",
            Self::User => "USER",
            Self::Userprofile => "USERPROFILE",
            Self::VirtualEnv => "VIRTUAL_ENV",
            Self::WaylandDisplay => "WAYLAND_DISPLAY",
            Self::Windir => "WINDIR",
            Self::XdgConfigHome => "XDG_CONFIG_HOME",
            Self::XdgCurrentDesktop => "XDG_CURRENT_DESKTOP",
            Self::XdgDataHome => "XDG_DATA_HOME",
            Self::XdgSessionId => "XDG_SESSION_ID",
            Self::XdgStateHome => "XDG_STATE_HOME",
        }
    }

    /// Read this variable as UTF-8, returning `None` when unset or non-UTF-8.
    #[must_use]
    pub fn read(self) -> Option<String> {
        std::env::var(self.as_str()).ok()
    }

    /// Read this variable as a trimmed, non-empty UTF-8 string.
    #[must_use]
    pub fn read_non_empty(self) -> Option<String> {
        self.read()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    /// Read this variable as an `OsString`.
    #[must_use]
    pub fn read_os(self) -> Option<OsString> {
        std::env::var_os(self.as_str())
    }

    /// True when this variable is present in the process environment.
    #[must_use]
    pub fn is_set(self) -> bool {
        self.read_os().is_some()
    }

    /// Read an owned boolean switch (allowlist: `1/true/yes/on`; unknown is off).
    #[must_use]
    pub fn flag(self) -> bool {
        crate::env_flag::flag(self)
    }

    /// Read a foreign boolean switch (non-empty and not `0/false/no/off`).
    #[must_use]
    pub fn foreign_flag(self) -> bool {
        crate::env_flag::foreign_flag(self)
    }
}

/// Snapshot iterator over the process environment for reviewed scrubbers.
#[must_use]
pub fn process_vars_os() -> std::env::VarsOs {
    std::env::vars_os()
}

/// Typed child-process environment helpers on [`std::process::Command`].
pub trait CommandEnvExt {
    fn env_clear_all(&mut self) -> &mut Self;
    fn env_key<V: AsRef<OsStr>>(&mut self, key: EnvKey, value: V) -> &mut Self;
    fn env_key_remove(&mut self, key: EnvKey) -> &mut Self;
    fn env_remove_marker(&mut self, key: &OsStr) -> &mut Self;
    fn inherit_env_key(&mut self, key: EnvKey) -> &mut Self;
}

impl CommandEnvExt for Command {
    fn env_clear_all(&mut self) -> &mut Self {
        self.env_clear()
    }

    fn env_key<V: AsRef<OsStr>>(&mut self, key: EnvKey, value: V) -> &mut Self {
        self.env(key.as_str(), value)
    }

    fn env_key_remove(&mut self, key: EnvKey) -> &mut Self {
        self.env_remove(key.as_str())
    }

    fn env_remove_marker(&mut self, key: &OsStr) -> &mut Self {
        self.env_remove(key)
    }

    fn inherit_env_key(&mut self, key: EnvKey) -> &mut Self {
        if let Some(value) = key.read_os() {
            self.env(key.as_str(), value);
        }
        self
    }
}
