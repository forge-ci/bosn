"""Unit tests for the unified `soldr lint` + `zccache fp` driver (`ci/lint.py`)."""

from __future__ import annotations

import importlib.util
import json
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent


def _load_lint():
    spec = importlib.util.spec_from_file_location("bosn_lint_driver", ROOT / "ci" / "lint.py")
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


lint = _load_lint()


def test_lint_driver_has_no_standalone_linters() -> None:
    """All Rust and Python linting runs exclusively through `soldr lint` (#775)."""
    for check in lint.CHECKS:
        assert check[0] == "soldr", check
        assert check[1] in ("lint", "cargo"), check
        if check[1] == "cargo":
            assert check[2] == "metadata", check
    for guard in lint.guard_checks():
        joined = " ".join(guard)
        for forbidden in ("ruff", "basedpyright", "pyrighter", "clippy", "cargo fmt", "soldr"):
            assert forbidden not in joined, (forbidden, guard)
    settings = json.loads((ROOT / ".clud" / "settings.json").read_text(encoding="utf-8"))
    for command in settings["pr_checks"]["commands"]:
        for forbidden in ("ruff", "basedpyright", "pyrighter", "cargo clippy", "cargo fmt"):
            assert forbidden not in command, (forbidden, command)


def test_fp_cache_hit_skips_lint_commands(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    called: list[list[str]] = []
    marked: list[bool] = []
    monkeypatch.setattr(lint, "fp_check", lambda: 1)
    monkeypatch.setattr(lint, "fp_mark", lambda success: marked.append(success))
    monkeypatch.setattr(lint, "run", lambda cmd: called.append(cmd) or 0)

    assert lint.main([]) == 0
    assert called == []
    assert marked == []
    assert "cache hit" in capsys.readouterr().out


def test_fp_cache_miss_runs_checks_and_marks_success_or_failure(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    marked: list[bool] = []
    ran: list[list[str]] = []
    monkeypatch.setattr(lint, "fp_check", lambda: 0)
    monkeypatch.setattr(lint, "fp_mark", lambda success: marked.append(success))
    monkeypatch.setattr(lint, "run", lambda cmd: ran.append(cmd) or 0)

    assert lint.main([]) == 0
    assert ran == lint.CHECKS
    assert marked == [True]

    marked.clear()
    ran.clear()
    monkeypatch.setattr(lint, "run", lambda cmd: ran.append(cmd) or 1)
    assert lint.main([]) == 1
    assert marked == [False]


def test_no_cache_flag_bypasses_zccache_fp(monkeypatch: pytest.MonkeyPatch) -> None:
    fp_checked = False
    ran: list[list[str]] = []

    def fail_if_called() -> int:
        nonlocal fp_checked
        fp_checked = True
        return 1

    monkeypatch.setattr(lint, "fp_check", fail_if_called)
    monkeypatch.setattr(lint, "run", lambda cmd: ran.append(cmd) or 0)

    assert lint.main(["--no-cache"]) == 0
    assert not fp_checked
    assert ran == lint.CHECKS


def test_no_soldr_mode_runs_only_repo_guards_without_fp(monkeypatch: pytest.MonkeyPatch) -> None:
    fp_checked = False
    ran: list[list[str]] = []

    def fail_if_called() -> int:
        nonlocal fp_checked
        fp_checked = True
        return 1

    monkeypatch.setattr(lint, "fp_check", fail_if_called)
    monkeypatch.setattr(lint, "run", lambda cmd: ran.append(cmd) or 0)

    assert lint.main(["--no-soldr"]) == 0
    assert not fp_checked
    assert ran == lint.guard_checks()
