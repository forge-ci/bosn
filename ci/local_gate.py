"""Legacy diagnostic commands, excluded from the attestation protocol.

Use the pinned shared `ci-lint local-gate run` in local-gate.toml to create
attestations from source-bound Bosn workflow receipts. This helper only runs
individual diagnostic commands and never proves or stamps a gate pass.

- lint: the attested host soldr lanes `lint` and `lint-widget`. Lint never
  runs under bosn; `soldr lint` only: rustfmt, Clippy, Ruff, and pyrighter
  (`steps = ["fmt", "clippy", "python", "shell"]`), plus Cargo.toml extras (kernal-api
  boundary and repository guards).
- py-static: Python linting via `soldr lint python --check`.
- guards: the repository lints (CI policy, Ctrl-C handlers, vcpkg) and the
  local-gate definition itself.
- tests: the Python and Rust suites, isolated in bosn (GATE-005): bosn's
  tests start bosn daemons and touch bosn state roots, so they never run on
  the developer's host.
"""

from __future__ import annotations

import argparse
import shlex
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _env as env
from _env import EnvKey

ROOT = Path(__file__).resolve().parent.parent

# The forge-ci/ci.yml commit whose ci-lint this repository's gate is checked by.
CI_LINT = "git+https://github.com/forge-ci/ci.yml@df1c431ca20ce882d9106e03b62f4fb8d7e33819"

PY = ["uv", "run", "--no-project", "--python", "3.13", "--with", "pyyaml==6.0.2", "python"]

# `soldr lint` on the host (soldr#3958): rustfmt, Clippy over every workspace
# target (soldr adds --workspace --all-targets) with the test build's
# features (steps: Cargo.toml's [workspace.metadata.soldr.lint]). `--check`
# verifies; it never rewrites the tree it attests.
SOLDR_LINT = [
    "soldr",
    "lint",
    "--check",
    "--locked",
    "--features",
    "bosn-python/embedded-python-tests",
]
# The widget crate the workspace excludes; `--locked` Clippy resolves its full
# graph, so a stale widget lockfile fails here (tests/test_widget_lock_check.py).
WIDGET_LINT = [
    "soldr",
    "lint",
    "rust",
    "--check",
    "--locked",
    "--manifest-path",
    "crates/bosn-widget/Cargo.toml",
]

LANES: dict[str, list[list[str]]] = {
    # The local gate's host soldr lanes `lint` and `lint-widget` (local-gate.toml).
    "lint": [SOLDR_LINT, WIDGET_LINT],
    "py-static": [
        ["soldr", "lint", "python", "--check"],
    ],
    "guards": [
        [*PY, "ci/lint_kbi.py"],
        [*PY, "ci/lint_no_macos_runners.py"],
        [*PY, "ci/lint_no_vcpkg_bootstrap.py"],
        ["uvx", "--from", CI_LINT, "--with", "pyyaml==6.0.2", "ci-lint", "local-gate", "lint"],
    ],
    "tests": [
        ["bosn", "run", "--task", "test"],
        ["bosn", "run", "--task", "rust-test"],
    ],
}


def run_lane(name: str) -> int:
    commands = LANES[name]
    if name == "tests" and not (env.foreign_flag(EnvKey.CI) or env.flag(EnvKey.BOSN_TEST_ISOLATED)):
        print("Test diagnostics require an isolated Bosn runner", file=sys.stderr)
        return 1
    for command in commands:
        print(f"\n>>> [{name}] {shlex.join(command)}", flush=True)
        started = time.monotonic()
        code = subprocess.run(command, cwd=ROOT).returncode
        print(f"<<< [{name}] exit {code} in {time.monotonic() - started:.1f}s", flush=True)
        if code != 0:
            return code
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lane", choices=sorted(LANES), help="run one lane (default: every lane)")
    args = parser.parse_args(argv)
    for name in [args.lane] if args.lane else list(LANES):
        code = run_lane(name)
        if code != 0:
            print(f"\nLOCAL GATE FAILED: lane {name}", file=sys.stderr)
            return code
    print("\nDIAGNOSTIC COMMANDS OK (no attestation)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
