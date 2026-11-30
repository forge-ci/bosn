"""Compatibility entry point; the shared CI tool owns execution proof."""

from __future__ import annotations

import subprocess
import sys
from pathlib import Path

CI_LINT = "git+https://github.com/forge-ci/ci.yml@8774959be58a4cc1cd1c1dd006616a50103ff8ba"
ROOT = Path(__file__).resolve().parent.parent


def main(argv: list[str] | None = None) -> int:
    arguments = sys.argv[1:] if argv is None else argv
    command = ["uvx", "--from", CI_LINT, "--with", "pyyaml==6.0.2", "ci-lint", "local-gate", "run"]
    return subprocess.run([*command, *arguments], cwd=ROOT).returncode


if __name__ == "__main__":
    raise SystemExit(main())
