"""prooft's `tests` lane: the full local gate (`ci-lint local-gate run`).

The gate amends HEAD's message with the tree-bound `Local-Gate:` trailer and
the per-gate `Ci-Attestation:` trailers that CI's verify job checks
(GATE-003/GATE-010); prooft accepts a message-only amend. The ci-lint pin is
ci.toml's `linter`, the same one CI checks out. Set CI_LINT_GATE_REMOTE to
run the lanes on a fleet host.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parents[1]


def ci_lint_argv() -> list[str]:
    linter = tomllib.loads((ROOT / "ci.toml").read_text(encoding="utf-8"))["linter"]
    repo, sha = linter.split("@", 1)
    return ["uvx", "--with", "pyyaml", "--from", f"git+https://github.com/{repo}@{sha}", "ci-lint"]


def main() -> None:
    argv = ci_lint_argv()
    os.chdir(ROOT)
    os.execvp(argv[0], [*argv, "local-gate", "run", *sys.argv[1:]])


if __name__ == "__main__":
    main()
