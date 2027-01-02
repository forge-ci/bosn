"""Focused unit tests for Stage-1 `# ci-plan:` dataclasses and workflow contract parity."""

from __future__ import annotations

import json
from dataclasses import fields, is_dataclass
from pathlib import Path
from typing import cast

import pytest
import yaml

import macos_execute_plan
import release_gate
import select_ci_tier

ROOT = Path(__file__).resolve().parents[1]

SHA_HEAD = "a" * 40
SHA_PR = "b" * 40
SHA_MANUAL = "c" * 40


def test_ci_plan_dataclass_matrix_and_candidate_sha_resolution() -> None:
    pr_payload: dict[str, object] = {
        "pull_request": {
            "head": {"sha": SHA_PR},
            "base": {"sha": SHA_HEAD},
            "labels": [{"name": "ci-test"}],
        }
    }
    pr_plan = select_ci_tier.build_plan(
        "pull_request", pr_payload, github_sha=SHA_HEAD, widget_selected=False
    )
    replay = select_ci_tier.build_plan(
        "pull_request", pr_payload, widget_selected=False, local_replay=True
    )
    assert replay.tier is select_ci_tier.CiTier.TEST and replay.run_product_builds
    assert bool(is_dataclass(pr_plan))
    assert pr_plan == select_ci_tier.CiPlan(
        tier=select_ci_tier.CiTier.MINIMAL,
        run_tests=False,
        run_full=False,
        run_cross_check=False,
        run_widget=False,
        run_cache_writer=False,
        run_product_builds=False,
        is_pull_request=True,
        run_queue_janitor=False,
        candidate_sha=SHA_PR,
    )
    decoded = cast("dict[str, object]", json.loads(pr_plan.to_json()))
    assert set(decoded) == {f.name for f in fields(select_ci_tier.CiPlan)}
    assert decoded["tier"] == "minimal"
    assert decoded["candidate_sha"] == SHA_PR

    push_plan = select_ci_tier.build_plan("push", {}, github_sha=SHA_HEAD, widget_selected=False)
    assert push_plan.tier is select_ci_tier.CiTier.MINIMAL
    assert push_plan.run_product_builds is False
    assert push_plan.run_cross_check is False
    assert push_plan.run_cache_writer is True
    assert push_plan.is_pull_request is False
    assert push_plan.run_queue_janitor is False
    assert push_plan.candidate_sha == SHA_HEAD

    mq_plan = select_ci_tier.build_plan(
        "merge_group", {}, github_sha=SHA_HEAD, widget_selected=False
    )
    assert mq_plan.tier is select_ci_tier.CiTier.MINIMAL
    assert mq_plan.run_queue_janitor is True
    assert mq_plan.run_cache_writer is False

    dispatch_plan = select_ci_tier.build_plan(
        "workflow_dispatch",
        {},
        manual_tier="full",
        manual_sha=SHA_MANUAL,
        github_sha=SHA_HEAD,
        widget_selected=False,
    )
    assert dispatch_plan.tier is select_ci_tier.CiTier.FULL
    assert dispatch_plan.candidate_sha == SHA_MANUAL


def test_release_plan_and_finalize_gate_matrix() -> None:
    decision = release_gate.Decision(tag="v0.1.34", sha=SHA_HEAD, dry_run=False)
    plan = release_gate.build_release_plan(
        decision, full_ci_run_id="12345", issue="99", publish_pypi_enabled=True
    )
    assert bool(is_dataclass(plan))
    assert plan.publish_github is True
    assert plan.publish_pypi is True
    assert plan.report_issue is True
    assert release_gate.parse_release_plan_json(plan.to_json()) == plan

    dry_plan = release_gate.build_release_plan(
        release_gate.Decision(tag="v0.1.34", sha=SHA_HEAD, dry_run=True),
        full_ci_run_id="12345",
        publish_pypi_enabled=True,
    )
    assert dry_plan.publish_github is False
    assert dry_plan.publish_pypi is False
    assert dry_plan.report_issue is False

    def gate_for(
        *,
        guard_result: str = "success",
        github_result: str = "success",
        pypi_result: str = "success",
        guard_plan: release_gate.ReleasePlan = plan,
    ) -> release_gate.FinalizeGatePlan:
        needs = {
            "guard": {"result": guard_result, "outputs": {"plan": guard_plan.to_json()}},
            "github-release": {"result": github_result, "outputs": {}},
            "publish-pypi": {"result": pypi_result, "outputs": {}},
        }
        return release_gate.evaluate_finalize_gate(json.dumps(needs))

    ok_pypi = gate_for(pypi_result="success")
    assert bool(is_dataclass(ok_pypi))
    assert ok_pypi.allow_finalize is True
    assert ok_pypi.pypi_skipped is False
    assert ok_pypi.tag == "v0.1.34"
    assert ok_pypi.sha == SHA_HEAD
    assert ok_pypi.issue == "99"
    assert ok_pypi.report_issue is True

    github_only = release_gate.build_release_plan(decision, full_ci_run_id="12345")
    switched_off = gate_for(pypi_result="skipped", guard_plan=github_only)
    assert switched_off.allow_finalize is True
    assert switched_off.pypi_skipped is True

    # Skipped although PyPI was wanted: a job before it failed.
    assert gate_for(pypi_result="skipped").allow_finalize is False
    assert gate_for(pypi_result="failure").allow_finalize is False
    assert gate_for(pypi_result="cancelled").allow_finalize is False
    assert gate_for(github_result="failure").allow_finalize is False
    assert gate_for(guard_result="failure").allow_finalize is False
    assert gate_for(guard_plan=dry_plan).allow_finalize is False
    assert release_gate.evaluate_finalize_gate("{}").allow_finalize is False


def test_macos_execute_plan_probe_and_timeout_validation(tmp_path: Path) -> None:
    assert (
        macos_execute_plan.should_probe_pool(
            pool_labels='["self-hosted"]',
            pool_mode="",
            event_name="schedule",
            head_repo="",
            repository="forge-ci/bosn",
        )
        is True
    )
    assert (
        macos_execute_plan.should_probe_pool(
            pool_labels='["self-hosted"]',
            pool_mode="hosted",
            event_name="schedule",
            head_repo="",
            repository="forge-ci/bosn",
        )
        is False
    )
    assert (
        macos_execute_plan.should_probe_pool(
            pool_labels='["self-hosted"]',
            pool_mode="",
            event_name="pull_request",
            head_repo="fork/bosn",
            repository="forge-ci/bosn",
        )
        is False
    )

    default_plan = macos_execute_plan.build_plan()
    assert bool(is_dataclass(default_plan))
    assert default_plan == macos_execute_plan.MacosExecutePlan(
        pool_unavailable=False, run_timeout="1500"
    )
    custom_plan = macos_execute_plan.build_plan(pool_unavailable="true", run_timeout="900")
    assert custom_plan == macos_execute_plan.MacosExecutePlan(
        pool_unavailable=True, run_timeout="900"
    )
    with pytest.raises(ValueError, match="positive integer"):
        macos_execute_plan.resolve_run_timeout("0")
    with pytest.raises(ValueError, match="positive integer"):
        macos_execute_plan.resolve_run_timeout("abc")

    out = tmp_path / "github_output.txt"
    assert (
        macos_execute_plan.main(["plan", "--pool-unavailable", "true", "--output", str(out)]) == 0
    )
    lines = out.read_text(encoding="utf-8").splitlines()
    assert len(lines) == 1 and lines[0].startswith("plan=")
    assert json.loads(lines[0].removeprefix("plan=")) == {
        "pool_unavailable": True,
        "run_timeout": "1500",
    }


def test_workflows_declare_typed_ci_plan_directives_and_lockstep_pins() -> None:
    ci_text = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    release_text = (ROOT / ".github/workflows/auto-release.yml").read_text(encoding="utf-8")
    macos_text = (ROOT / ".github/workflows/macos-x64-execute.yml").read_text(encoding="utf-8")

    assert "# ci-plan: ci/select_ci_tier.py::CiPlan" in ci_text
    assert "# ci-plan: ci/release_gate.py::ReleasePlan" in release_text
    assert "# ci-plan: ci/release_gate.py::FinalizeGatePlan" in release_text
    assert "# ci-plan: ci/macos_execute_plan.py::MacosExecutePlan" in macos_text

    # Verify workflow YAML parses cleanly and every planner emits a single `plan` output.
    ci_doc = cast("dict[str, object]", yaml.safe_load(ci_text))
    release_doc = cast("dict[str, object]", yaml.safe_load(release_text))
    macos_doc = cast("dict[str, object]", yaml.safe_load(macos_text))
    ci_jobs = cast("dict[str, dict[str, object]]", ci_doc["jobs"])
    release_jobs = cast("dict[str, dict[str, object]]", release_doc["jobs"])
    macos_jobs = cast("dict[str, dict[str, object]]", macos_doc["jobs"])

    assert list(cast("dict[str, object]", ci_jobs["select-tier"]["outputs"])) == ["plan"]
    assert list(cast("dict[str, object]", release_jobs["guard"]["outputs"])) == ["plan"]
    assert list(cast("dict[str, object]", release_jobs["finalize-gate"]["outputs"])) == ["plan"]
    assert list(cast("dict[str, object]", macos_jobs["pool"]["outputs"])) == ["plan"]
