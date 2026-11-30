"""ci/push_gate.py runs the lint-only gate and leaves its lane to prooft."""

from __future__ import annotations

import importlib.util
import sys
from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parent.parent
SPEC = importlib.util.spec_from_file_location("bosn_push_gate", ROOT / "ci" / "push_gate.py")
assert SPEC is not None and SPEC.loader is not None
push_gate = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = push_gate
SPEC.loader.exec_module(push_gate)


def test_runs_the_local_gate_at_the_ci_toml_pin() -> None:
    argv = push_gate.gate_argv()
    assert argv[-3:] == ["ci-lint", "local-gate", "run"]
    sha = tomllib.loads((ROOT / "ci.toml").read_text(encoding="utf-8"))["linter"].split("@")[1]
    assert any(sha in part for part in argv)


def test_drops_only_the_prooft_lane_records() -> None:
    own = 'Ci-Attestation: {"gate":"rust/all/fmt","lane":"lint"}'
    widget = (
        'Ci-Attestation: {"gate":"rust/x86_64-unknown-linux-gnu/widget-lint","lane":"lint-widget"}'
    )
    trimmed = push_gate.without_lane(f"subject\n\nLocal-Gate: v1 tree=abc\n{own}\n{widget}\n")
    assert own not in trimmed
    assert widget in trimmed and "Local-Gate: v1 tree=abc" in trimmed
