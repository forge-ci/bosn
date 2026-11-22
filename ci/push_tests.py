"""Build the push test payload on the host and run it in a Bosn task."""

from __future__ import annotations

import os
import subprocess
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent.parent


def main() -> int:
    artifacts_root = ROOT / ".local-gate-artifacts"
    artifacts_root.mkdir(exist_ok=True)
    env = {**os.environ, "PYO3_PYTHON": sys.executable, "BOSN_WHEEL_PROFILE": "dev"}
    with TemporaryDirectory(dir=artifacts_root) as scratch:
        artifacts = Path(scratch).relative_to(ROOT)
        commands = (
            [
                "soldr",
                "cargo",
                "nextest",
                "archive",
                "--workspace",
                "--all-targets",
                "--locked",
                "--features",
                "bosn-python/embedded-python-tests",
                "--archive-file",
                str(artifacts / "rust.tar.zst"),
            ],
            ["uv", "build", "--wheel", "--out-dir", str(artifacts)],
            ["bosn", "run", "--task", "push-tests", "--", artifacts.as_posix()],
        )
        for command in commands:
            print(f">>> {' '.join(command)}", flush=True)
            result = subprocess.run(command, cwd=ROOT, env=env, check=False)
            if result.returncode:
                return result.returncode
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
