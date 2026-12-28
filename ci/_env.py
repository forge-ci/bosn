"""Typed environment access and canonical boolean env-flag parsing for Bosn Python tools.

Generated key inventory mirrors ``docs/env.json`` and ``crates/bosn-core/src/env_key.rs``
(GEN-035, ENV-01..06, forge-ci/bosn#930).

This module is the reviewed Python environment adapter: raw ``os.environ`` access
lives exclusively here so all CI, build-backend, and launcher scripts use ``EnvKey``.
"""

from __future__ import annotations

import os
from collections.abc import Iterable, Iterator, Mapping
from contextlib import contextmanager
from enum import Enum
from typing import TypeVar, overload

_T = TypeVar("_T")

# Canonical boolean environment-flag spellings, matching
# ``crates/bosn-core/src/env_flag.rs`` (ENV-05).
_OWNED_ON: frozenset[str] = frozenset({"1", "true", "yes", "on"})
_EXPLICIT_OFF: frozenset[str] = frozenset({"0", "false", "no", "off"})


class EnvKey(Enum):
    """Every environment variable known to Bosn (owned and foreign)."""

    ACT_DISABLE_VERSION_CHECK = "ACT_DISABLE_VERSION_CHECK"
    AZURE_SIGNING_ACCOUNT = "AZURE_SIGNING_ACCOUNT"
    AZURE_SIGNING_ENDPOINT = "AZURE_SIGNING_ENDPOINT"
    AZURE_SIGNING_PROFILE = "AZURE_SIGNING_PROFILE"
    AZURE_SIGN_PUBLISHER = "AZURE_SIGN_PUBLISHER"
    BOSN_ACT_IMPORT_SOURCE_TAR = "BOSN_ACT_IMPORT_SOURCE_TAR"
    BOSN_ACT_PROBE_INPUT_DIR = "BOSN_ACT_PROBE_INPUT_DIR"
    BOSN_ACT_RECOVERY_DIR = "BOSN_ACT_RECOVERY_DIR"
    BOSN_ACT_RECOVERY_OWNER = "BOSN_ACT_RECOVERY_OWNER"
    BOSN_ACT_RECOVERY_RUN = "BOSN_ACT_RECOVERY_RUN"
    BOSN_ACT_RETENTION_TEST_BINARY = "BOSN_ACT_RETENTION_TEST_BINARY"
    BOSN_AZURE_SIGNING_TOKEN = "BOSN_AZURE_SIGNING_TOKEN"
    BOSN_CI_ACTOR = "BOSN_CI_ACTOR"
    BOSN_CLEANUP_READY = "BOSN_CLEANUP_READY"
    BOSN_CONTROL_SLOTS = "BOSN_CONTROL_SLOTS"
    BOSN_DAEMON_IDLE_EXIT_SECS = "BOSN_DAEMON_IDLE_EXIT_SECS"
    BOSN_DOCKER_BACKING_IMAGE = "BOSN_DOCKER_BACKING_IMAGE"
    BOSN_DOCKER_PROXY = "BOSN_DOCKER_PROXY"
    BOSN_DOCKER_SELF_HEAL = "BOSN_DOCKER_SELF_HEAL"
    BOSN_ENDPOINT = "BOSN_ENDPOINT"
    BOSN_ENGINE_TEST_ENV = "BOSN_ENGINE_TEST_ENV"
    BOSN_ENROLLMENT_ENGINE_ID = "BOSN_ENROLLMENT_ENGINE_ID"
    BOSN_ENROLLMENT_RESULT = "BOSN_ENROLLMENT_RESULT"
    BOSN_FAKE_ACT_MODE = "BOSN_FAKE_ACT_MODE"
    BOSN_FAKE_DOCKER_MODE_FILE = "BOSN_FAKE_DOCKER_MODE_FILE"
    BOSN_GITHUB_PROXY_PORT = "BOSN_GITHUB_PROXY_PORT"
    BOSN_HERMES_ACCEPTANCE = "BOSN_HERMES_ACCEPTANCE"
    BOSN_JOB_ID = "BOSN_JOB_ID"
    BOSN_LIVE_TEST_ROOT = "BOSN_LIVE_TEST_ROOT"
    BOSN_MAX_TASK_CPUS = "BOSN_MAX_TASK_CPUS"
    BOSN_NATIVE_ADMISSION_FIXTURE = "BOSN_NATIVE_ADMISSION_FIXTURE"
    BOSN_ORPHAN_SOURCE_FIXTURE = "BOSN_ORPHAN_SOURCE_FIXTURE"
    BOSN_PORT = "BOSN_PORT"
    BOSN_PYTHON_SUBMIT_TEST_PARENT = "BOSN_PYTHON_SUBMIT_TEST_PARENT"
    BOSN_RECOVERY_LIVE_FIXTURE = "BOSN_RECOVERY_LIVE_FIXTURE"
    BOSN_RECOVERY_PROFILE_FIXTURE = "BOSN_RECOVERY_PROFILE_FIXTURE"
    BOSN_RESOLVER_LOG = "BOSN_RESOLVER_LOG"
    BOSN_RESOLVER_SCENARIO = "BOSN_RESOLVER_SCENARIO"
    BOSN_RUN = "BOSN_RUN"
    BOSN_RUNNER_CPUS = "BOSN_RUNNER_CPUS"
    BOSN_RUNNER_MEMORY = "BOSN_RUNNER_MEMORY"
    BOSN_RUNNER_SLOT = "BOSN_RUNNER_SLOT"
    BOSN_RUNNER_SLOTS = "BOSN_RUNNER_SLOTS"
    BOSN_RUN_LIVE_DOCKER = "BOSN_RUN_LIVE_DOCKER"
    BOSN_SKIP_DOCKER_TESTS = "BOSN_SKIP_DOCKER_TESTS"
    BOSN_SOURCE_CONTEXT_LIVE_REPORT = "BOSN_SOURCE_CONTEXT_LIVE_REPORT"
    BOSN_SOURCE_DISCOVERY_FIXTURE = "BOSN_SOURCE_DISCOVERY_FIXTURE"
    BOSN_STALL_SECONDS = "BOSN_STALL_SECONDS"
    BOSN_STATE_DIR = "BOSN_STATE_DIR"
    BOSN_TASK_TOKEN = "BOSN_TASK_TOKEN"
    BOSN_TEST_ISOLATED = "BOSN_TEST_ISOLATED"
    BOSN_UPDATE_SCHEMA = "BOSN_UPDATE_SCHEMA"
    BOSN_V6_TEST_BINARY = "BOSN_V6_TEST_BINARY"
    BOSN_WHEEL_PROFILE = "BOSN_WHEEL_PROFILE"
    BOSN_WHEEL_TARGET = "BOSN_WHEEL_TARGET"
    BOSN_WIDGET_SOURCE_SHA = "BOSN_WIDGET_SOURCE_SHA"
    CARGO = "CARGO"
    CARGO_BUILD_JOBS = "CARGO_BUILD_JOBS"
    CARGO_BUILD_TARGET = "CARGO_BUILD_TARGET"
    CARGO_ENCODED_RUSTFLAGS = "CARGO_ENCODED_RUSTFLAGS"
    CARGO_FEATURE_EMBEDDED_PYTHON_TESTS = "CARGO_FEATURE_EMBEDDED_PYTHON_TESTS"
    CARGO_HOME = "CARGO_HOME"
    CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO = "CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO"
    CARGO_TARGET_DIR = "CARGO_TARGET_DIR"
    CI = "CI"
    CLAUDECODE = "CLAUDECODE"
    CLAUDE_SESSION_ID = "CLAUDE_SESSION_ID"
    CLUD = "CLUD"
    CLUD_SESSION_ID = "CLUD_SESSION_ID"
    CODEX_SESSION_ID = "CODEX_SESSION_ID"
    CODEX_THREAD_ID = "CODEX_THREAD_ID"
    CONDA_PREFIX = "CONDA_PREFIX"
    DISPLAY = "DISPLAY"
    DOCKER_HOST = "DOCKER_HOST"
    GH_PROMPT_DISABLED = "GH_PROMPT_DISABLED"
    GH_TOKEN = "GH_TOKEN"
    GITHUB_ACTIONS = "GITHUB_ACTIONS"
    GITHUB_API_URL = "GITHUB_API_URL"
    GITHUB_REPOSITORY = "GITHUB_REPOSITORY"
    GITHUB_RUN_ID = "GITHUB_RUN_ID"
    GITHUB_TOKEN = "GITHUB_TOKEN"
    GIT_AUTHOR_EMAIL = "GIT_AUTHOR_EMAIL"
    GIT_AUTHOR_NAME = "GIT_AUTHOR_NAME"
    GIT_COMMITTER_EMAIL = "GIT_COMMITTER_EMAIL"
    GIT_COMMITTER_NAME = "GIT_COMMITTER_NAME"
    GIT_CONFIG_GLOBAL = "GIT_CONFIG_GLOBAL"
    GIT_CONFIG_NOSYSTEM = "GIT_CONFIG_NOSYSTEM"
    GIT_OPTIONAL_LOCKS = "GIT_OPTIONAL_LOCKS"
    HERMES_HOME = "HERMES_HOME"
    HOME = "HOME"
    LC_ALL = "LC_ALL"
    LD_LIBRARY_PATH = "LD_LIBRARY_PATH"
    LOCALAPPDATA = "LOCALAPPDATA"
    MACOSX_DEPLOYMENT_TARGET = "MACOSX_DEPLOYMENT_TARGET"
    MATURIN_NO_INSTALL_RUST = "MATURIN_NO_INSTALL_RUST"
    NO_COLOR = "NO_COLOR"
    NO_PROXY = "NO_PROXY"
    PATH = "PATH"
    PATHEXT = "PATHEXT"
    PSMODULEPATH = "PSMODULEPATH"
    PYO3_CROSS_PYTHON_VERSION = "PYO3_CROSS_PYTHON_VERSION"
    PYTHONHOME = "PYTHONHOME"
    PYTHONNOUSERSITE = "PYTHONNOUSERSITE"
    PYTHONPATH = "PYTHONPATH"
    RUNNING_PROCESS_ORIGINATOR = "RUNNING_PROCESS_ORIGINATOR"
    RUSTFLAGS = "RUSTFLAGS"
    RUSTUP_HOME = "RUSTUP_HOME"
    RUSTUP_TOOLCHAIN = "RUSTUP_TOOLCHAIN"
    SOLDR_CACHE_DIR = "SOLDR_CACHE_DIR"
    SOLDR_HOME = "SOLDR_HOME"
    SOLDR_LLVM_DIR = "SOLDR_LLVM_DIR"
    SOLDR_PORCELAIN = "SOLDR_PORCELAIN"
    SOLDR_PUSH_LOCAL = "SOLDR_PUSH_LOCAL"
    SOLDR_REMOTE_BUILD = "SOLDR_REMOTE_BUILD"
    SOLDR_REMOTE_GATE = "SOLDR_REMOTE_GATE"
    SOLDR_ZCCACHE_MODE = "SOLDR_ZCCACHE_MODE"
    SSL_CERT_FILE = "SSL_CERT_FILE"
    SYSTEMROOT = "SystemRoot"
    TARGET = "TARGET"
    TEMP = "TEMP"
    TERM = "TERM"
    TMP = "TMP"
    TMPDIR = "TMPDIR"
    USER = "USER"
    USERPROFILE = "USERPROFILE"
    VIRTUAL_ENV = "VIRTUAL_ENV"
    WAYLAND_DISPLAY = "WAYLAND_DISPLAY"
    WINDIR = "WINDIR"
    XDG_CONFIG_HOME = "XDG_CONFIG_HOME"
    XDG_CURRENT_DESKTOP = "XDG_CURRENT_DESKTOP"
    XDG_DATA_HOME = "XDG_DATA_HOME"
    XDG_SESSION_ID = "XDG_SESSION_ID"
    XDG_STATE_HOME = "XDG_STATE_HOME"


def key_name(key: EnvKey) -> str:
    """Transport-edge spelling of an :class:`EnvKey`."""
    return key.value


@overload
def get(key: EnvKey) -> str | None: ...


@overload
def get(key: EnvKey, default: str) -> str: ...


@overload
def get(key: EnvKey, default: None) -> str | None: ...


@overload
def get(key: EnvKey, default: _T) -> str | _T: ...


def get(key: EnvKey, default: object = None) -> object:
    """``os.environ.get(key, default)``."""
    return os.environ.get(key.value, default)


def require(key: EnvKey) -> str:
    """``os.environ[key]``: raises ``KeyError`` when unset."""
    return os.environ[key.value]


def is_set(key: EnvKey) -> bool:
    """``key in os.environ``."""
    return key.value in os.environ


def flag_value(value: str) -> bool:
    """True iff ``value`` is an owned-switch 'on' spelling (ENV-05).

    Mirrors ``bosn_core::env_flag::flag_value``: trimmed, case-insensitive,
    allowlist of ``{"1", "true", "yes", "on"}``. Unrecognized values default off.
    """
    return value.strip().lower() in _OWNED_ON


def is_off_value(value: str) -> bool:
    """True iff ``value`` is an explicit 'off' spelling (ENV-05).

    Mirrors ``bosn_core::env_flag::is_off_value``: trimmed, case-insensitive,
    ``{"0", "false", "no", "off"}``. Empty is absent, not explicitly off.
    """
    return value.strip().lower() in _EXPLICIT_OFF


def foreign_flag_value(value: str) -> bool:
    """True iff ``value`` enables a foreign env var (ENV-05).

    Mirrors ``bosn_core::env_flag::foreign_flag_value``: non-empty and not an
    explicit off spelling.
    """
    return bool(value.strip()) and not is_off_value(value)


def flag(key: EnvKey, env: Mapping[str, str] | None = None) -> bool:
    """Read an owned boolean switch (absent or unrecognized is off)."""
    raw = os.environ.get(key.value) if env is None else env.get(key.value)
    return raw is not None and flag_value(raw)


def foreign_flag(key: EnvKey, env: Mapping[str, str] | None = None) -> bool:
    """Read a foreign boolean switch (absent is off; unrecognized is on)."""
    raw = os.environ.get(key.value) if env is None else env.get(key.value)
    return raw is not None and foreign_flag_value(raw)


def set_value(key: EnvKey, value: str) -> None:
    """``os.environ[key] = value``."""
    os.environ[key.value] = value


def set_default(key: EnvKey, value: str) -> str:
    """``os.environ.setdefault(key, value)``."""
    return os.environ.setdefault(key.value, value)


def unset(key: EnvKey) -> str | None:
    """``os.environ.pop(key, None)``."""
    return os.environ.pop(key.value, None)


def delete(key: EnvKey) -> None:
    """``del os.environ[key]``."""
    del os.environ[key.value]


class EnvMap(dict[str, str]):
    """Mutable process-environment mapping with typed :class:`EnvKey` access."""

    @overload
    def get_key(self, key: EnvKey) -> str | None: ...

    @overload
    def get_key(self, key: EnvKey, default: str) -> str: ...

    @overload
    def get_key(self, key: EnvKey, default: None) -> str | None: ...

    @overload
    def get_key(self, key: EnvKey, default: _T) -> str | _T: ...

    def get_key(self, key: EnvKey, default: object = None) -> object:
        return self.get(key.value, default)

    def set_key(self, key: EnvKey, value: str) -> None:
        self[key.value] = value

    def pop_key(self, key: EnvKey) -> str | None:
        return self.pop(key.value, None)

    def flag(self, key: EnvKey) -> bool:
        return flag(key, self)

    def foreign_flag(self, key: EnvKey) -> bool:
        return foreign_flag(key, self)


def snapshot() -> EnvMap:
    """Return a mutable snapshot of the current process environment."""
    return EnvMap(os.environ)


def child_env(
    base: Mapping[str, str] | None = None,
    *,
    values: Mapping[EnvKey, str] | None = None,
    remove: Iterable[EnvKey] = (),
    remove_case_insensitive: Iterable[EnvKey] = (),
) -> EnvMap:
    """Build a detached child-process environment with typed updates/removals."""
    env = EnvMap(os.environ if base is None else base)
    for key in remove:
        env.pop(key.value, None)
    ci_names = {key.value.upper() for key in remove_case_insensitive}
    if ci_names:
        for existing in [name for name in env if name.upper() in ci_names]:
            env.pop(existing, None)
    for key, value in (values or {}).items():
        env[key.value] = value
    return env


@contextmanager
def scoped_override(
    values: Mapping[EnvKey, str] | None = None,
    *,
    defaults: Mapping[EnvKey, str] | None = None,
) -> Iterator[None]:
    """Temporarily override/default typed env keys, restoring exact prior state."""
    touched: list[EnvKey] = []
    for key in (*(values or ()), *(defaults or ())):
        if key not in touched:
            touched.append(key)
    previous = {key: os.environ.get(key.value) for key in touched}
    for key, value in (values or {}).items():
        os.environ[key.value] = value
    for key, value in (defaults or {}).items():
        os.environ.setdefault(key.value, value)
    try:
        yield
    finally:
        for key, old in previous.items():
            if old is None:
                os.environ.pop(key.value, None)
            else:
                os.environ[key.value] = old
