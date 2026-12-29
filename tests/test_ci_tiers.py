"""The expensive CI lanes are selected only by explicit tier requests."""

import os
import subprocess
import sys
from pathlib import Path

import pytest
import tomllib
import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ci"))
import select_ci_tier

ROOT = Path(__file__).resolve().parents[1]
CI = yaml.safe_load((ROOT / ".github/workflows/ci.yml").read_text())


def test_expensive_jobs_require_selector() -> None:
    jobs = CI["jobs"]
    for name, field in {"darwin-cross-wheel": "run_full"}.items():
        assert "select-tier" in jobs[name]["needs"]
        assert f"fromJSON(needs.select-tier.outputs.plan || '{{}}').{field}" in str(
            jobs[name]["steps"]
        )


def test_required_tiered_jobs_fail_closed_when_selector_fails() -> None:
    for name in ("linux", "native-wheel", "darwin-cross-wheel"):
        job = CI["jobs"][name]
        # Fail closed when the selector fails, but a superseded (cancelled)
        # run must never leave FAILURE required checks behind (#373).
        # Main pushes and the nightly schedule run them at the full tier.
        assert job["if"] == "${{ !cancelled() }}"
        assert "select-tier" in job["needs"]
        verify = job["steps"][0]
        assert verify["name"] == "Verify selected CI tier"
        assert verify["shell"] == "bash"
        assert verify["if"] == "always()"
        assert verify["env"]["SELECT_RESULT"] == "${{ needs.select-tier.result }}"
        assert (
            verify["env"]["CI_TIER"]
            == "${{ fromJSON(needs.select-tier.outputs.plan || '{}').tier }}"
        )
        assert (
            verify["env"]["RUN_TESTS"]
            == "${{ fromJSON(needs.select-tier.outputs.plan || '{}').run_tests }}"
        )
        assert (
            verify["env"]["RUN_FULL"]
            == "${{ fromJSON(needs.select-tier.outputs.plan || '{}').run_full }}"
        )
        assert "minimal:false:false|test:true:false|full:true:true" in verify["run"]
    linux = CI["jobs"]["linux"]
    assert linux["steps"][1]["name"] == "Minimal tier required-check placeholder"
    assert (
        linux["steps"][1]["if"]
        == "${{ !fromJSON(needs.select-tier.outputs.plan || '{}').run_tests }}"
    )
    for step in linux["steps"][2:]:
        assert step["if"] == "${{ fromJSON(needs.select-tier.outputs.plan || '{}').run_tests }}", (
            step
        )


@pytest.mark.parametrize(
    ("result", "tier", "test", "full", "expected"),
    [
        ("success", "minimal", "false", "false", 0),
        ("success", "test", "true", "false", 0),
        ("success", "full", "true", "true", 0),
        ("failure", "minimal", "false", "false", 1),
        ("success", "", "", "", 1),
        ("success", "full", "false", "true", 1),
    ],
)
def test_required_check_tier_guard(
    result: str, tier: str, test: str, full: str, expected: int
) -> None:
    guard = CI["jobs"]["linux"]["steps"][0]["run"]
    env = os.environ | {
        "SELECT_RESULT": result,
        "CI_TIER": tier,
        "RUN_TESTS": test,
        "RUN_FULL": full,
    }
    outcome = subprocess.run(["bash", "-e", "-c", guard], env=env, capture_output=True)
    assert outcome.returncode == expected


def test_required_wheel_matrix_cells_exist_on_every_tier() -> None:
    jobs = CI["jobs"]
    for name, expected_cells in {
        "native-wheel": {"ubuntu-latest", "windows-latest"},
        "darwin-cross-wheel": {"x86_64-apple-darwin", "aarch64-apple-darwin"},
    }.items():
        job = jobs[name]
        assert "select-tier" in job["needs"]
        # The matrix still expands after a selector failure on PR, queue and
        # dispatch events (#373); main pushes and the schedule run full.
        assert job["if"] == "${{ !cancelled() }}"
        matrix = job["strategy"]["matrix"]
        cells = set(matrix.get("os", [])) or {cell["target"] for cell in matrix["include"]}
        assert cells == expected_cells
        assert job["steps"][1]["name"] == "Minimal tier required-check placeholder"
        assert (
            job["steps"][1]["if"]
            == "${{ !fromJSON(needs.select-tier.outputs.plan || '{}').run_full }}"
        )
        for step in job["steps"][2:]:
            assert "fromJSON(needs.select-tier.outputs.plan || '{}').run_full" in step.get(
                "if", ""
            ), step


def test_required_status_names_remain() -> None:
    jobs = CI["jobs"]
    assert "lint-no-macos-runners" not in jobs  # folded into `lint` (ci/lint.py)
    assert jobs["rust"]["name"] == "Rust workspace (locked tests)"
    # It always runs on PR, queue and dispatch events: tests are never
    # attested at ./push (GATE-019). A main push skips it too -- the merge
    # queue proved the tree (forge-ci/ci.yml#432) -- and its remote cache save
    # moved to the push-only cache-writer job.
    # !cancelled() lets it run hosted when the forge pool selector is skipped
    # (routing off) or failed; verify must still pass.
    assert jobs["rust"]["if"] == ("${{ !cancelled() && needs.verify.result == 'success' }}")


def test_native_backend_and_compiler_fixtures_have_provisioned_tools() -> None:
    release = yaml.safe_load((ROOT / ".github/workflows/auto-release.yml").read_text())
    wheel_jobs = [CI["jobs"]["native-wheel"]]
    wheel_jobs.extend(
        job
        for job in release["jobs"].values()
        if any(step.get("run") == "uv build --wheel --out-dir dist" for step in job["steps"])
        and "os" in job.get("strategy", {}).get("matrix", {})
    )
    assert len(wheel_jobs) == 2
    for job in [CI["jobs"]["rust"], *wheel_jobs]:
        steps = job["steps"]
        soldr = next(
            index
            for index, step in enumerate(steps)
            if step.get("uses", "").startswith("forge-ci/setup-soldr@")
        )
        uv = next(
            index
            for index, step in enumerate(steps)
            if step.get("uses", "").startswith("astral-sh/setup-uv@")
        )
        consumers = [
            index
            for index, step in enumerate(steps)
            if "soldr cargo" in step.get("run", "") or "uv build --wheel" in step.get("run", "")
        ]
        assert consumers and max(soldr, uv) < min(consumers)
        # The only soldr pin is setup-soldr's own default (soldr pin policy):
        # a call-site `version:` downgrades every run once soldr releases.
        assert "version" not in steps[soldr]["with"]
        declared = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]
        assert steps[soldr]["with"].get("toolchain", declared["channel"]) == "1.95.0"
        if job is CI["jobs"]["rust"]:
            assert {"rustfmt", "clippy"} <= set(declared["components"])


def test_label_changes_reselect_same_sha() -> None:
    payload = {"pull_request": {"head": {"sha": "fixed"}, "labels": []}}
    assert select_ci_tier.select("pull_request", payload) == "minimal"
    payload["pull_request"]["labels"] = [{"name": "ci-test"}]
    assert select_ci_tier.select("pull_request", payload) == "test"
    payload["pull_request"]["labels"].append({"name": "ci-full"})
    assert select_ci_tier.select("pull_request", payload) == "full"
    payload["pull_request"]["labels"] = []
    assert select_ci_tier.select("pull_request", payload) == "minimal"


def test_manual_and_main_tiers() -> None:
    # The expensive tier is reached automatically: every main push and the
    # nightly schedule run it, so no hand `tier=full` dispatch is needed.
    assert select_ci_tier.select("push", {}) == "full"
    assert select_ci_tier.select("schedule", {}) == "full"
    # The merge queue runs the default tier against the merge result (#734).
    queued = {"merge_group": {"base_sha": "b" * 40, "head_sha": "c" * 40}}
    assert select_ci_tier.select("merge_group", queued) == "minimal"
    assert select_ci_tier.diff_base("merge_group", queued) == "b" * 40
    assert select_ci_tier.select("workflow_dispatch", {}, "full", "a" * 40) == "full"
    with pytest.raises(ValueError, match="40-character"):
        select_ci_tier.select("workflow_dispatch", {}, "full", "not-a-sha")


def test_every_job_checks_out_exact_candidate() -> None:
    # Pool selectors read broker metadata without checking out the candidate.
    selectors = {"pool", "reserve-pool"}
    stage1_jobs = {"cancel-superseded", "verify", "select-tier"}
    raw_ref = "${{ inputs.commit_sha || github.event.pull_request.head.sha || github.sha }}"
    plan_ref = "${{ fromJSON(needs.select-tier.outputs.plan || '{}').candidate_sha || github.sha }}"
    for name, job in CI["jobs"].items():
        if name in selectors:
            assert not any("actions/checkout@" in step.get("uses", "") for step in job["steps"])
            continue
        if "uses" in job:
            continue
        checkout = next(
            step for step in job["steps"] if step.get("uses", "").startswith("actions/checkout@")
        )
        expected = raw_ref if name in stage1_jobs else plan_ref
        assert checkout["with"]["ref"] == expected, name


def test_full_coverage_sentinel_waits_for_every_lane() -> None:
    job = CI["jobs"]["full-coverage"]
    assert "!cancelled()" in job["if"]
    assert "fromJSON(needs.select-tier.outputs.plan || '{}').run_full" in job["if"]
    assert set(job["needs"]) >= {
        "select-tier",
        "lint",
        "rust",
        "linux",
        "native-wheel",
        "darwin-cross-wheel",
    }
    assert any("ci/verify_full_coverage.py" in step.get("run", "") for step in job["steps"])
    timing = CI["jobs"]["ci-queue-timing"]
    assert timing["if"] == "${{ !cancelled() }}"
    assert "full-coverage" in timing["needs"]


def test_main_push_and_schedule_run_the_full_tier() -> None:
    # The expensive tier must be reachable without a hand dispatch: main
    # pushes and a nightly cron both run every validation lane (selector
    # returns full), while PR runs stay minimal. Pushes also refresh both
    # remote cache families through the build-only, push-only writer jobs.
    jobs = CI["jobs"]
    on = CI.get("on") or CI[True]
    assert on["schedule"] and on["schedule"][0]["cron"]
    assert on["push"]["branches"] == ["main"]
    validation = (
        "lint",
        "rust",
        "linux",
        "native-wheel",
        "darwin-cross-wheel",
        "widget",
        "full-coverage",
        "ci-queue-timing",
        "ci-summary",
    )
    for name in validation:
        assert "event_name != 'push'" not in str(jobs[name].get("if", "")), name
    for name in ("cache-writer", "cache-writer-linux"):
        job = jobs[name]
        assert (
            job["if"] == "${{ fromJSON(needs.select-tier.outputs.plan || '{}').run_cache_writer }}"
        )
        assert job.get("needs") == ["verify", "select-tier"]
        assert "timeout-minutes" in job, "writers are bounded like every other job"
        assert "CI_REMOTE_ONLY" not in job.get("env", {})


def test_only_run_introspection_jobs_are_remote_only() -> None:
    # GATE-012 (#400): a job that asks the GitHub API about its own run
    # (github.run_id) cannot run under act, whose run ID GitHub answers with
    # 404. It declares CI_REMOTE_ONLY, so a local `bosn ci run` reports it
    # remote_only with the reason instead of failing. No other job may: that
    # would silently drop local coverage.
    def asks_github_about_this_run(job: dict) -> bool:
        return any("github.run_id" in step.get("run", "") for step in job.get("steps", []))

    remote_only = {
        name for name, job in CI["jobs"].items() if "CI_REMOTE_ONLY" in job.get("env", {})
    }
    assert remote_only == {
        name for name, job in CI["jobs"].items() if asks_github_about_this_run(job)
    }
    assert remote_only == {"full-coverage", "ci-queue-timing", "ci-summary"}
    for name in remote_only:
        assert CI["jobs"][name]["env"]["CI_REMOTE_ONLY"].strip(), name


def test_remote_only_declaration_leaves_the_required_check_unchanged_on_github() -> None:
    # Branch protection requires this check by name; on GitHub the marker is
    # an unused variable, so the job still verifies every cell and fails
    # closed exactly as before.
    job = CI["jobs"]["full-coverage"]
    assert job["name"] == "Full CI coverage (exact candidate SHA)"
    assert set(job["env"]) == {"CI_REMOTE_ONLY"}
    verify = next(step for step in job["steps"] if "verify_full_coverage.py" in step.get("run", ""))
    assert verify["env"]["GITHUB_TOKEN"] == "${{ github.token }}"
    assert "continue-on-error" not in job and "continue-on-error" not in verify


def test_no_job_runs_unconditionally_under_a_cancelled_run() -> None:
    # A bare always() job still starts when its run is cancelled and then
    # fails, leaving a FAILURE required check on the head that blocks the
    # merge even though the live run is green (#373).
    # The one exception is GEN-022's end-of-queue cache janitor
    # (forge-ci/ci.yml#405): it must sweep even after a failed job, runs only
    # on merge_group, and is not a required check, so it cannot block a merge.
    for name, job in CI["jobs"].items():
        if name == "queue-cache-janitor":
            expected_janitor = (
                "${{ always() && needs.select-tier.result == 'success' "
                "&& fromJSON(needs.select-tier.outputs.plan).run_queue_janitor }}"
            )
            assert job["if"] == expected_janitor
            continue
        # The aggregate required check must report after a failed lane, or a
        # skipped required check would pass. A cancelled run's stale FAILURE is
        # superseded by the next run's check of the same name.
        if name == "ci-summary":
            assert job["if"] == "${{ always() }}"
            continue
        assert "always()" not in str(job.get("if", "")), name


def test_widget_lane_is_path_selected() -> None:
    # bosn-widget is its own workspace; no routine lane tests it, so a change
    # under it selects the required WebKitGTK job by path (#484, #581).
    job = CI["jobs"]["widget"]
    assert "fromJSON(needs.select-tier.outputs.plan || '{}').run_widget" in job["if"]
    assert CI["jobs"]["select-tier"]["steps"][0]["with"]["fetch-depth"] == 0
    assert select_ci_tier.touches_widget(["crates/bosn-widget/src/placement.rs"])
    assert not select_ci_tier.touches_widget(["crates/bosn-core/src/lib.rs", "docs/ci.md"])
    pr = {"pull_request": {"base": {"sha": "b" * 40}}}
    assert select_ci_tier.diff_base("pull_request", pr) == "b" * 40
    assert select_ci_tier.diff_base("push", {"before": "a" * 40}) == "a" * 40
    assert select_ci_tier.diff_base("push", {"before": "0" * 40}) == ""
    assert select_ci_tier.diff_base("workflow_dispatch", {}) == ""


def test_an_unreachable_diff_base_selects_the_widget_lane(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    import json

    missing = "1" * 40
    payload = tmp_path / "payload.json"
    payload.write_text(f'{{"merge_group": {{"base_sha": "{missing}"}}}}')
    output = tmp_path / "output.txt"
    argv = ["select_ci_tier.py", "--event", "merge_group", "--payload", str(payload)]
    monkeypatch.setattr(sys, "argv", [*argv, "--output", str(output)])
    monkeypatch.chdir(ROOT)

    select_ci_tier.main()

    written = output.read_text().splitlines()
    assert len(written) == 1 and written[0].startswith("plan=")
    plan = json.loads(written[0].removeprefix("plan="))
    assert plan["tier"] == "minimal"
    assert plan["run_widget"] is True
    assert missing in capsys.readouterr().out
