"""Keep the dashboard's terminal-output rendering of CI logs stable."""

import subprocess
import unittest
from pathlib import Path


class CiUiAnsiTests(unittest.TestCase):
    def test_ansi_log_rendering(self) -> None:
        subprocess.run(
            ["node", "ci/test_ci_ui_ansi.js"],
            cwd=Path(__file__).resolve().parents[1],
            check=True,
        )


if __name__ == "__main__":
    unittest.main()
