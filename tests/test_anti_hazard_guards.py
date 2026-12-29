"""RED -> GREEN unit tests for bosn anti-hazard guards and typed env (ci.yml#766, bosn#930)."""

from __future__ import annotations

import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "ci"))

import _env as env  # noqa: E402
import env_access_ratchet as ratchet  # noqa: E402
import env_flag_boundary as flag_boundary  # noqa: E402
import lint_stringly  # noqa: E402
import select_ci_tier  # noqa: E402


def test_env_json_and_adapters_are_in_lockstep() -> None:
    assert ratchet.check_registry_lockstep(ROOT) == []


def test_env_access_ratchet_red_then_green_for_rust_and_python() -> None:
    # RED: legacy raw reads are counted.
    assert ratchet.rust_count('let _ = std::env::var("BOSN_STATE_DIR");') == 1
    assert ratchet.rust_count('cmd.env("HOME", "/tmp");') == 1
    assert ratchet.python_count('import os\nx = os.environ.get("GITHUB_TOKEN")\n') == 1
    assert ratchet.python_count('import subprocess\nsubprocess.run(["x"], env={"A": "1"})\n') == 1

    # GREEN: typed EnvKey access and adapter-built child env count as 0.
    assert ratchet.rust_count("let _ = bosn_core::env_key::EnvKey::BosnStateDir.read();") == 0
    assert (
        ratchet.python_count(
            "import _env as env\n"
            "from _env import EnvKey\n"
            "x = env.get(EnvKey.GITHUB_TOKEN)\n"
            "import subprocess\n"
            'subprocess.run(["x"], env=env.child_env(values={EnvKey.CI: "1"}))\n'
        )
        == 0
    )


def test_env_flag_boundary_rejects_hand_rolled_parsers_and_accepts_canonical() -> None:
    # RED: hand-rolled Rust & Python boolean env parsers are flagged.
    assert flag_boundary.scan_rust('matches!(val, "1" | "true" | "on" | "yes")')
    assert flag_boundary.scan_rust('matches!(val, "0" | "false" | "off" | "no")')
    assert flag_boundary.scan_python('import os\nif os.environ.get("CI") == "true": pass\n')
    assert flag_boundary.scan_python('import os\nif os.environ.get("X") == "1": pass\n')

    # GREEN: canonical helpers pass with 0 findings.
    assert flag_boundary.scan_rust("bosn_core::env_flag::flag(EnvKey::BosnDockerProxy)") == []
    assert flag_boundary.scan_python("import _env as env\nif env.flag(EnvKey.CI): pass\n") == []
    assert flag_boundary.scan_repo(ROOT) == []


def test_canonical_python_env_flag_matrix() -> None:
    for on in ("1", "true", "TRUE", "yes", "on", " ON "):
        assert env.flag_value(on)
        assert env.foreign_flag_value(on)
        assert not env.is_off_value(on)
    for off in ("0", "false", "FALSE", "no", "off", " OFF "):
        assert not env.flag_value(off)
        assert not env.foreign_flag_value(off)
        assert env.is_off_value(off)
    for empty in ("", "   "):
        assert not env.flag_value(empty)
        assert not env.foreign_flag_value(empty)
        assert not env.is_off_value(empty)
    for unknown in ("maybe", "enabled", "2"):
        assert not env.flag_value(unknown)
        assert env.foreign_flag_value(unknown)
        assert not env.is_off_value(unknown)


def test_lint_stringly_red_then_green() -> None:
    # RED: StrEnum, multi-string Literal, dict[str, Any], and stringly dataclass field.
    bad = (
        "from dataclasses import dataclass\n"
        "from enum import StrEnum\n"
        "from typing import Any, Literal\n"
        "class Mode(StrEnum):\n"
        "    A = 'a'\n"
        "Kind = Literal['a', 'b']\n"
        "@dataclass(frozen=True)\n"
        "class Snapshot:\n"
        "    state: str\n"
        "def process(bag: dict[str, Any]) -> dict[str, object]:\n"
        "    return bag\n"
    )
    rules = {rule for _, rule in lint_stringly.scan_text(bad)}
    assert {"STR002", "STR004", "STR005", "STR006"} <= rules

    # GREEN: plain Enum, typed dataclass, and explicitly marked transport edge.
    good = (
        "from dataclasses import dataclass\n"
        "from enum import Enum\n"
        "class State(Enum):\n"
        "    OK = 'ok'\n"
        "@dataclass(frozen=True)\n"
        "class Snapshot:\n"
        "    state: State\n"
        "def decode(raw: dict[str, object]) -> Snapshot:  # stringly: edge\n"
        "    return Snapshot(state=State.OK)\n"
    )
    assert lint_stringly.scan_text(good) == []
    assert lint_stringly.scan_repo(ROOT) == {}


def test_ci_widget_label_selects_widget_lane_via_planner(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    import json

    payload = tmp_path / "pr.json"
    payload.write_text(
        '{"pull_request": {"base": {"sha": ""}, "labels": [{"name": "ci-widget"}]}}',
        encoding="utf-8",
    )
    output = tmp_path / "output.txt"
    monkeypatch.setattr(
        sys,
        "argv",
        [
            "select_ci_tier.py",
            "--event",
            "pull_request",
            "--payload",
            str(payload),
            "--output",
            str(output),
        ],
    )
    select_ci_tier.main()
    lines = output.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 1 and lines[0].startswith("plan=")
    plan = json.loads(lines[0].removeprefix("plan="))
    assert plan["tier"] == "minimal"
    assert plan["run_widget"] is True
