"""GEN-047 (forge-ci/ci.yml#799): no product build on a pull request, merge group or push.

The expected job graph per event is evaluated from the real `ci.yml` job `if:`
expressions against the typed plan, and `CI summary` must accept exactly the
planned skips: a planned job that is missing or skipped blocks the gate.
"""

import re
from dataclasses import replace
from pathlib import Path

import pytest
import tomllib
import yaml

import ci_summary as gate
import select_ci_tier

ROOT = Path(__file__).resolve().parents[1]
CI = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())
JOBS = CI["jobs"]
SHA = "a" * 40

PRODUCT_BUILD = re.compile(r"uv build|\./install\b|soldr cargo build|--target ")
# Compiles the test graph on main pushes to warm the PR rust lane; no product.
CACHE_WRITERS = {"cache-writer"}
PLAN_FLAG = re.compile(r"fromJSON\(needs\.select-tier\.outputs\.plan \|\| '\{\}'\)\.(run_\w+)")

EVERY_LABEL = [{"name": name} for name in ("ci-full", "ci-test", "ci-widget")]
PR = {"pull_request": {"head": {"sha": SHA}, "labels": []}}
LABELLED_PR = {"pull_request": {"head": {"sha": SHA}, "labels": EVERY_LABEL}}


def plan_for(event: str, payload: dict, *, widget: bool = False, tier: str = "minimal"):
    return select_ci_tier.build_plan(
        event,
        payload,
        manual_tier=tier,
        manual_sha=SHA,
        github_sha=SHA,
        widget_selected=widget,
    )


QUEUED_PLANS = [
    plan_for("pull_request", PR),
    plan_for("pull_request", LABELLED_PR, widget=True),
    plan_for("merge_group", {}),
    plan_for("merge_group", {}, widget=True),
    plan_for("push", {}),
    plan_for("push", {}, widget=True),
]


def selected(condition: str, plan) -> bool:
    """Whether the plan flags an `if:` reads are true (an `if:` without one runs)."""
    return all(getattr(plan, flag) for flag in PLAN_FLAG.findall(condition))


def product_steps(plan) -> list[str]:
    """Product-building steps of `ci.yml` that `plan` would execute."""
    found = []
    for key, job in JOBS.items():
        if key in CACHE_WRITERS or not selected(str(job.get("if", "")), plan):
            continue
        for step in job.get("steps", []):
            if PRODUCT_BUILD.search(step.get("run", "")) and selected(
                str(step.get("if", "")), plan
            ):
                found.append(f"{key}: {step['name']}")
    return found


@pytest.mark.parametrize("plan", QUEUED_PLANS)
def test_pr_merge_group_and_push_plan_no_product_build(plan) -> None:
    assert product_steps(plan) == []


@pytest.mark.parametrize("key", ["cross-check", "linux", "native-wheel", "darwin-cross-wheel"])
def test_queued_events_do_not_allocate_a_runner_for_product_jobs(key: str) -> None:
    for plan in QUEUED_PLANS:
        assert not selected(str(JOBS[key]["if"]), plan), key


@pytest.mark.parametrize(
    "plan",
    [
        plan_for("schedule", {}),
        plan_for("workflow_dispatch", {}, tier="full"),
    ],
    ids=["schedule", "release-candidate"],
)
def test_full_events_still_build_every_product(plan) -> None:
    built = {entry.split(":")[0] for entry in product_steps(plan)}
    assert built == {"linux", "native-wheel", "darwin-cross-wheel", "widget"}


def test_lint_covers_every_wheel_target() -> None:
    declared = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["metadata"]["soldr"]
    wheel_targets = {c["target"] for c in JOBS["cross-check"]["strategy"]["matrix"]["include"]}
    assert set(declared.get("targets", [])) == wheel_targets


def cells(key: str) -> list[str]:
    """The GitHub job names a `ci.yml` job expands to."""
    job = JOBS[key]
    matrix = job.get("strategy", {}).get("matrix")
    if matrix is None:
        return [job["name"]]
    if "include" in matrix:
        return [
            job["name"].replace("${{ matrix.target }}", cell["target"])
            for cell in matrix["include"]
        ]
    return [job["name"].replace("${{ matrix.os }}", os_name) for os_name in matrix["os"]]


def run_jobs(plan, *, skip_lint: bool = False) -> list[gate.Job]:
    """The job list GitHub reports for a green run of `plan`."""
    jobs = []
    for key, job in JOBS.items():
        if key in ("ci-pre", "ci-summary"):
            continue
        ran = selected(str(job.get("if", "")), plan) and not (key == "lint" and skip_lint)
        if ran:
            jobs += [gate.Job(name, "completed", "success") for name in cells(key)]
        else:
            jobs.append(gate.Job(job["name"], "completed", "skipped"))
    return jobs


EVENT_PLANS = {
    "pull_request": plan_for("pull_request", PR),
    "pull_request_widget": plan_for("pull_request", PR, widget=True),
    "merge_group": plan_for("merge_group", {}),
    "push": plan_for("push", {}),
    "schedule": plan_for("schedule", {}),
    "release_candidate": plan_for("workflow_dispatch", {}, tier="full"),
}


@pytest.mark.parametrize("plan", EVENT_PLANS.values(), ids=EVENT_PLANS)
def test_summary_accepts_exactly_the_planned_skips(plan) -> None:
    assert gate.unmet(run_jobs(plan), plan, skip_lint=False) == []


@pytest.mark.parametrize("plan", EVENT_PLANS.values(), ids=EVENT_PLANS)
@pytest.mark.parametrize("conclusion", ["skipped", None], ids=["skipped", "missing"])
def test_summary_blocks_a_planned_job_that_did_not_run(plan, conclusion: str | None) -> None:
    jobs = run_jobs(plan)
    for name in gate.required_jobs(plan, skip_lint=False):
        others = [job for job in jobs if job.name != name]
        if conclusion is not None:
            others.append(gate.Job(name, "completed", conclusion))
        assert gate.unmet(others, plan, skip_lint=False) == [
            f"{name}: planned but {conclusion or 'missing'}"
        ]


def test_summary_accepts_lint_skipped_only_when_attested() -> None:
    plan = EVENT_PLANS["pull_request"]
    jobs = run_jobs(plan, skip_lint=True)
    assert gate.unmet(jobs, plan, skip_lint=True) == []
    assert gate.unmet(jobs, plan, skip_lint=False) != []


def test_summary_rejects_an_unreadable_or_inconsistent_plan() -> None:
    for raw in ("", "{}", "not json"):
        with pytest.raises(ValueError):
            select_ci_tier.parse_plan_json(raw)
    plan = EVENT_PLANS["schedule"]
    assert select_ci_tier.parse_plan_json(plan.to_json()) == plan
    for broken in (
        replace(plan, run_tests=False),
        replace(plan, run_product_builds=False),
    ):
        with pytest.raises(ValueError, match="inconsistent"):
            select_ci_tier.parse_plan_json(broken.to_json())


def test_required_job_names_match_the_workflow() -> None:
    plan = replace(EVENT_PLANS["release_candidate"], run_cross_check=True, run_widget=True)
    real = {name for key, job in JOBS.items() if key != "ci-pre" for name in cells(key)}
    assert set(gate.required_jobs(plan, skip_lint=False)) <= real


def test_summary_receives_the_plan_and_the_lint_proof() -> None:
    summary = JOBS["ci-summary"]
    step = summary["steps"][-1]
    assert step["env"]["CI_PLAN"] == "${{ needs.select-tier.outputs.plan }}"
    assert step["env"]["SKIP_LINT"] == "${{ needs.verify.outputs.skip_lint }}"
    assert "ci/select_ci_tier.py" in summary["steps"][0]["with"]["sparse-checkout"]
