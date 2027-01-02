"""Unified lint driver for bosn (forge-ci/ci.yml#775).

All Rust and Python linting runs exclusively through `soldr lint` (configured in
`Cargo.toml` `[workspace.metadata.soldr.lint]` with `steps = ["fmt", "clippy", "python", "shell"]`).
Client-side `zccache fp` fingerprint caching skips unchanged local invocations in <1s;
pass `--no-cache` to bypass the fingerprint cache.

Modes:
- default (`./lint` / `python3 ci/lint.py`): checks `zccache fp`, then runs workspace
  `soldr lint` (which executes rustfmt, Clippy, Ruff, pyrighter, kernal-api boundary,
  and `--no-soldr` repository guards), widget rustfmt via `soldr lint --only fmt`, and
  widget locked metadata resolution.
- `--no-rust`: runs Python linting via `soldr lint python --check` plus repository guards.
- `--no-soldr`: runs repository policy guards only (invoked as a `soldr lint` extra,
  where re-entering `soldr` is forbidden by `SOLDR_REENTRANCY_GUARD`).
"""

from __future__ import annotations

import importlib.util
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FP_CACHE_FILE = ROOT / ".cache" / "soldr-lint-fp.json"
FP_EXCLUDES: tuple[str, ...] = (
    ".cache",
    ".git",
    "target",
    ".venv",
    ".ruff_cache",
    ".pytest_cache",
    "__pycache__",
    ".bosn-build",
    "dist",
    "build",
    ".clud",
    "_vender",
)

SOLDR_LINT_WORKSPACE: list[str] = [
    "soldr",
    "lint",
    "--check",
    "--locked",
    "--features",
    "bosn-python/embedded-python-tests",
]

# Excluded widget workspace: format-only via `soldr lint --only fmt` (no WebKitGTK
# headers required on headless hosts) plus full locked graph resolution.
SOLDR_LINT_WIDGET_FMT: list[str] = [
    "soldr",
    "lint",
    "rust",
    "--check",
    "--only",
    "fmt",
    "--manifest-path",
    "crates/bosn-widget/Cargo.toml",
]

WIDGET_METADATA_CHECK: list[str] = [
    "soldr",
    "cargo",
    "metadata",
    "--locked",
    "--format-version",
    "1",
    "--manifest-path",
    "crates/bosn-widget/Cargo.toml",
]

SOLDR_LINT_PYTHON: list[str] = ["soldr", "lint", "python", "--check"]


def _guard_python(*, needs_yaml: bool = False) -> list[str]:
    if not needs_yaml or importlib.util.find_spec("yaml") is not None:
        return [sys.executable]
    return ["uv", "run", "--no-project", "--with", "pyyaml==6.0.2", "python"]


def guard_checks() -> list[list[str]]:
    """Repository policy guards executed as a `soldr lint` extra (`--no-soldr`)."""
    std_py = _guard_python(needs_yaml=False)
    yaml_py = _guard_python(needs_yaml=True)
    return [
        # Ctrl-C correctness: ruff's BLE001 flags blind excepts but cannot see the
        # *missing* KeyboardInterrupt sibling handler, which is the actual defect.
        [*std_py, str(ROOT / "ci" / "lint_kbi.py")],
        [*yaml_py, str(ROOT / "ci" / "lint_no_macos_runners.py")],
        [*yaml_py, str(ROOT / "ci" / "lint_no_vcpkg_bootstrap.py")],
        # The CLI/daemon/wheels never link a webview toolkit (the widget builds alone).
        [*std_py, str(ROOT / "ci" / "lint_no_webview_in_core.py")],
        # Hard gate: every Rust/Python/shell source file stays under 1,000 lines.
        [*std_py, str(ROOT / "ci" / "lint_file_length.py")],
        # DRY: an embedded file's directory is written once per file (one base macro).
        [*std_py, str(ROOT / "ci" / "lint_include_base.py")],
        # Anti-hazard guards (forge-ci/ci.yml#766, bosn#930):
        # shrink-only raw env ratchet + docs/env.json lockstep, canonical bool
        # env-flag boundary, and Python stringly/dictly regression guard.
        [*std_py, str(ROOT / "ci" / "env_access_ratchet.py")],
        [*std_py, str(ROOT / "ci" / "env_flag_boundary.py")],
        [*std_py, str(ROOT / "ci" / "lint_stringly.py")],
    ]


# Canonical full check list (inspected by test_rustfmt_coverage.py and
# test_widget_lock_check.py). `SOLDR_LINT_WORKSPACE` runs Rust + Python + extras.
CHECKS: list[list[str]] = [
    SOLDR_LINT_WORKSPACE,
    SOLDR_LINT_WIDGET_FMT,
    WIDGET_METADATA_CHECK,
]


def _fp_base_cmd(cache_file: Path = FP_CACHE_FILE) -> list[str]:
    return ["zccache", "fp", "--cache-file", str(cache_file)]


def fp_check(cache_file: Path = FP_CACHE_FILE, root: Path = ROOT) -> int | None:
    """Return 1 on cache hit (skip), 0 on miss (run), or None if zccache is unavailable."""
    if shutil.which("zccache") is None:
        return None
    cache_file.parent.mkdir(parents=True, exist_ok=True)
    cmd = [*_fp_base_cmd(cache_file), "check", "--root", str(root)]
    for pattern in FP_EXCLUDES:
        cmd.extend(["--exclude", pattern])
    result = subprocess.run(
        cmd, cwd=root, capture_output=True, text=True, encoding="utf-8", errors="replace"
    )
    if result.returncode in (0, 1):
        return result.returncode
    return None


def fp_mark(success: bool, cache_file: Path = FP_CACHE_FILE, root: Path = ROOT) -> None:
    """Record the lint outcome in the client-side `zccache fp` cache."""
    if shutil.which("zccache") is None:
        return
    cache_file.parent.mkdir(parents=True, exist_ok=True)
    action = "mark-success" if success else "mark-failure"
    subprocess.run(
        [*_fp_base_cmd(cache_file), action],
        cwd=root,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )


def run(cmd: list[str]) -> int:
    print(f"\n>>> {shlex.join(cmd)}", flush=True)
    return subprocess.run(cmd, cwd=ROOT).returncode


def _parse_mode(argv: list[str]) -> tuple[list[list[str]], list[str], bool]:
    """Return `(checks, passthrough_args, use_fp)` for the requested CLI flags."""
    remaining = list(argv)
    no_rust = "--no-rust" in remaining
    if no_rust:
        remaining.remove("--no-rust")
    no_soldr = "--no-soldr" in remaining
    if no_soldr:
        remaining.remove("--no-soldr")
    no_cache = "--no-cache" in remaining
    if no_cache:
        remaining.remove("--no-cache")

    if no_soldr:
        return guard_checks(), remaining, False
    if no_rust:
        return [SOLDR_LINT_PYTHON, *guard_checks()], remaining, False
    return CHECKS, remaining, not no_cache and not remaining


def main(argv: list[str] | None = None) -> int:
    raw = sys.argv[1:] if argv is None else list(argv)
    checks, passthrough, use_fp = _parse_mode(raw)

    fp_active = False
    if use_fp:
        status = fp_check()
        if status == 1:
            print("LINT OK (zccache fp cache hit)")
            return 0
        fp_active = status == 0

    failed: list[str] = []
    for check in checks:
        cmd = check + passthrough if passthrough else check
        if run(cmd) != 0:
            failed.append(" ".join(Path(part).name for part in cmd[:2]))

    if fp_active:
        fp_mark(success=not failed)

    if failed:
        print(f"\nLINT FAILED: {', '.join(failed)}", file=sys.stderr)
        return 1
    print("\nLINT OK")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
