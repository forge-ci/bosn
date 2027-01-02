"""Publishing order and recovery: GitHub pre-release, then PyPI, then promotion (REL-016)."""

from __future__ import annotations

import io
import json
import urllib.error
from email.message import Message
from pathlib import Path
from typing import Any

import pytest
import yaml

import release_gate as gate

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = ROOT / ".github/workflows/auto-release.yml"
TAG = "v0.1.34"
SHA = "a" * 40
BUILT = {"bosn-a.whl": "1" * 64, "bosn-b.whl": "2" * 64, "SHA256SUMS": "3" * 64}
WHEELS = {name: digest for name, digest in BUILT.items() if name.endswith(".whl")}


def release(
    tag: str = TAG,
    *,
    target: str = SHA,
    draft: bool = False,
    prerelease: bool = True,
    assets: dict[str, str] | None = None,
) -> gate.GithubRelease:
    return gate.GithubRelease(
        tag=tag,
        target=target,
        draft=draft,
        prerelease=prerelease,
        assets=BUILT if assets is None else assets,
    )


def jobs() -> Any:
    return yaml.safe_load(WORKFLOW.read_text(encoding="utf-8"))["jobs"]


def commands(job_id: str) -> str:
    return "\n".join(step.get("run", "") for step in jobs()[job_id]["steps"])


# --- the order ----------------------------------------------------------------------


def test_pypi_waits_for_the_github_release_and_promotion_waits_for_pypi() -> None:
    workflow = jobs()
    assert set(workflow["github-release"]["needs"]) == {"guard", "collect"}
    assert set(workflow["publish-pypi"]["needs"]) == {"guard", "github-release"}
    assert set(workflow["finalize-gate"]["needs"]) == {"guard", "github-release", "publish-pypi"}
    assert workflow["finalize"]["needs"] == ["finalize-gate"]


def test_pypi_gets_the_checked_wheels_of_the_github_release() -> None:
    steps = jobs()["publish-pypi"]["steps"]
    assert not [s for s in steps if s.get("uses", "").startswith("actions/download-artifact@")]
    text = commands("publish-pypi")
    order = [
        text.index("gh release download"),
        text.index("sha256sum --check --strict"),
        text.index("cp released/*.whl dist/"),
        text.index("ci/release_gate.py check-pypi"),
    ]
    assert order == sorted(order)
    assert steps[-1]["uses"].startswith("pypa/gh-action-pypi-publish@")
    assert steps[-1]["with"] == {"packages-dir": "dist", "skip-existing": True}


def test_pypi_keeps_trusted_publishing() -> None:
    job = jobs()["publish-pypi"]
    assert job["environment"] == "pypi"
    assert job["permissions"] == {"contents": "read", "id-token": "write"}


def test_only_finalize_makes_a_full_release_and_reports_it() -> None:
    assert "--prerelease\n" in commands("github-release") + "\n"
    assert "--prerelease=false" in commands("finalize")
    assert "gh issue close" in commands("finalize")
    for job_id in set(jobs()) - {"finalize"}:
        text = commands(job_id)
        assert "--prerelease=false" not in text and "--latest" not in text, job_id
        assert "gh issue" not in text, job_id


# --- recovery: GitHub ---------------------------------------------------------------


def test_a_new_release_is_created() -> None:
    plan = gate.plan_publication([release("v0.1.33")], TAG, SHA, BUILT)
    assert plan == gate.PublicationPlan(create=True, resume_draft=False)


@pytest.mark.parametrize("prerelease", [True, False])
def test_a_release_with_the_same_files_is_accepted(prerelease: bool) -> None:
    plan = gate.plan_publication([release(prerelease=prerelease)], TAG, SHA, BUILT)
    assert plan == gate.PublicationPlan(create=False, resume_draft=False)


@pytest.mark.parametrize(
    ("assets", "named"),
    [
        ({**BUILT, "bosn-a.whl": "9" * 64}, "bosn-a.whl"),
        ({"bosn-a.whl": BUILT["bosn-a.whl"], "SHA256SUMS": BUILT["SHA256SUMS"]}, "bosn-b.whl"),
        ({**BUILT, "extra.whl": "4" * 64}, "extra.whl"),
        ({**BUILT, "bosn-b.whl": ""}, "bosn-b.whl"),
    ],
    ids=["other-bytes", "missing", "extra", "no-digest"],
)
def test_a_published_release_with_other_files_is_refused(
    assets: dict[str, str], named: str
) -> None:
    with pytest.raises(gate.GateError, match=rf"{named}\..*Re-run failed jobs"):
        gate.plan_publication([release(assets=assets)], TAG, SHA, BUILT)


def test_an_interrupted_draft_is_finished_even_with_a_partial_file() -> None:
    draft = release(draft=True, assets={"bosn-a.whl": ""})
    plan = gate.plan_publication([draft], TAG, SHA, BUILT)
    assert plan == gate.PublicationPlan(create=False, resume_draft=True)


@pytest.mark.parametrize(
    ("drafts", "expected"),
    [
        ([release(draft=True), release(draft=True)], "2 drafts"),
        ([release(draft=True, target="b" * 40)], "targets b+"),
        ([release(draft=True, assets={"other.zip": "5" * 64})], "other.zip"),
    ],
    ids=["two", "other-commit", "unknown-file"],
)
def test_an_unclear_draft_is_refused(drafts: list[gate.GithubRelease], expected: str) -> None:
    with pytest.raises(gate.GateError, match=expected):
        gate.plan_publication(drafts, TAG, SHA, BUILT)


# --- recovery: PyPI -----------------------------------------------------------------


def test_pypi_gets_only_the_wheels_it_lacks() -> None:
    assert gate.missing_from_pypi(WHEELS, BUILT, {}) == ["bosn-a.whl", "bosn-b.whl"]
    partial = {"bosn-a.whl": WHEELS["bosn-a.whl"]}
    assert gate.missing_from_pypi(WHEELS, BUILT, partial) == ["bosn-b.whl"]
    assert gate.missing_from_pypi(WHEELS, BUILT, WHEELS) == []


def test_other_bytes_on_pypi_are_refused() -> None:
    with pytest.raises(gate.GateError, match="bosn-b.whl differs"):
        gate.missing_from_pypi(WHEELS, BUILT, {"bosn-b.whl": "9" * 64})


def test_a_wheel_outside_sha256sums_is_refused() -> None:
    with pytest.raises(gate.GateError, match="bosn-b.whl is not the file"):
        gate.missing_from_pypi(WHEELS, {"bosn-a.whl": WHEELS["bosn-a.whl"]}, {})
    with pytest.raises(gate.GateError, match="no wheels"):
        gate.missing_from_pypi({}, BUILT, {})


# --- promotion ----------------------------------------------------------------------


def test_a_prerelease_is_promoted_to_latest() -> None:
    releases = [release(), release("v0.1.33", prerelease=False)]
    assert gate.plan_promotion(releases, TAG) == gate.PromotionPlan(promote=True, latest=True)


def test_a_late_retry_does_not_take_latest_from_a_newer_version() -> None:
    releases = [release("v0.1.100", prerelease=False), release()]
    assert gate.plan_promotion(releases, TAG) == gate.PromotionPlan(promote=True, latest=False)


@pytest.mark.parametrize("draft", [True, False])
def test_an_unfinished_newer_version_does_not_hold_latest(draft: bool) -> None:
    releases = [release("v0.2.0", draft=draft, prerelease=not draft), release()]
    assert gate.plan_promotion(releases, TAG).latest is True


def test_a_rerun_after_success_changes_nothing() -> None:
    plan = gate.plan_promotion([release(prerelease=False)], TAG)
    assert plan == gate.PromotionPlan(promote=False, latest=False)


def test_a_release_that_is_not_published_cannot_be_promoted() -> None:
    with pytest.raises(gate.GateError, match="not published"):
        gate.plan_promotion([release(draft=True)], TAG)


# --- the commands, against a fake GitHub and PyPI -----------------------------------


def answer(monkeypatch: pytest.MonkeyPatch, replies: dict[str, object]) -> None:
    def urlopen(request: Any, **_kwargs: object) -> io.BytesIO:
        url = request if isinstance(request, str) else request.full_url
        for part, reply in replies.items():
            if part in url:
                if isinstance(reply, Exception):
                    raise reply
                return io.BytesIO(json.dumps(reply).encode())
        raise AssertionError(url)

    monkeypatch.setattr(gate.urllib.request, "urlopen", urlopen)


def api_release(assets: dict[str, str], *, prerelease: bool = True) -> dict[str, object]:
    return {
        "tag_name": TAG,
        "target_commitish": SHA,
        "draft": False,
        "prerelease": prerelease,
        "assets": [{"name": n, "digest": f"sha256:{d}"} for n, d in assets.items()]
        + [{"name": "pending.zip", "digest": None}],
    }


def test_a_github_release_document_is_read_with_its_digests() -> None:
    parsed = gate.parse_release(api_release(BUILT))
    assert parsed == release(assets={**BUILT, "pending.zip": ""})


def test_plan_publication_writes_its_plan(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    assets = tmp_path / "assets"
    assets.mkdir()
    (assets / "SHA256SUMS").write_text("x", encoding="utf-8")
    output = tmp_path / "out"
    args = ["plan-publication", "--tag", TAG, "--sha", SHA]
    args += ["--assets", str(assets), "--output", str(output)]

    answer(monkeypatch, {"/releases?": []})
    assert gate.main(args) == 0
    assert output.read_text() == 'plan={"create":true,"resume_draft":false}\n'

    answer(monkeypatch, {"/releases?": [api_release(BUILT)]})
    assert gate.main(args) == 1


def test_an_unreachable_github_is_never_read_as_no_release(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    answer(monkeypatch, {"/releases?": TimeoutError("timed out")})
    args = ["plan-publication", "--tag", TAG, "--sha", SHA, "--assets", str(tmp_path)]
    assert gate.main(args) == 1
    assert "timed out" in capsys.readouterr().err


def test_check_pypi_compares_the_files_on_disk(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    dist = tmp_path / "dist"
    dist.mkdir()
    wheel = dist / "bosn-a.whl"
    wheel.write_bytes(b"wheel")
    digest = gate.sha256_of(wheel)
    sums = tmp_path / "SHA256SUMS"
    sums.write_text(f"{digest}  bosn-a.whl\n", encoding="utf-8")
    args = ["check-pypi", "--tag", TAG, "--dist", str(dist), "--sums", str(sums)]

    absent = urllib.error.HTTPError("https://pypi.org", 404, "Not Found", Message(), None)
    answer(monkeypatch, {"/pypi/bosn/0.1.34/json": absent})
    assert gate.main(args) == 0
    assert "PyPI lacks 1 of 1 wheels" in capsys.readouterr().out

    same = {"urls": [{"filename": "bosn-a.whl", "digests": {"sha256": digest}}]}
    answer(monkeypatch, {"/pypi/bosn/0.1.34/json": same})
    assert gate.main(args) == 0
    assert "PyPI lacks 0 of 1 wheels" in capsys.readouterr().out

    other = {"urls": [{"filename": "bosn-a.whl", "digests": {"sha256": "9" * 64}}]}
    answer(monkeypatch, {"/pypi/bosn/0.1.34/json": other})
    assert gate.main(args) == 1

    down = urllib.error.HTTPError("https://pypi.org", 503, "Unavailable", Message(), None)
    answer(monkeypatch, {"/pypi/bosn/0.1.34/json": down})
    assert gate.main(args) == 1
    assert "503" in capsys.readouterr().err


@pytest.mark.parametrize(
    ("dry_run", "pypi_result", "expected"),
    [
        (False, "success", "may be promoted"),
        (False, "failure", "stays a pre-release"),
        (True, "skipped", "nothing was published"),
    ],
)
def test_the_summary_says_where_the_release_stands(
    dry_run: bool, pypi_result: str, expected: str, tmp_path: Path
) -> None:
    plan = gate.build_release_plan(
        gate.Decision(tag=TAG, sha=SHA, dry_run=dry_run),
        full_ci_run_id="1",
        publish_pypi_enabled=True,
    )
    needs = {
        "guard": {"result": "success", "outputs": {"plan": plan.to_json()}},
        "github-release": {"result": "skipped" if dry_run else "success", "outputs": {}},
        "publish-pypi": {"result": pypi_result, "outputs": {}},
    }
    summary = tmp_path / "summary"
    args = ["gate-finalize", "--needs-json", json.dumps(needs), "--summary", str(summary)]
    assert gate.main(args) == 0
    assert expected in summary.read_text()
