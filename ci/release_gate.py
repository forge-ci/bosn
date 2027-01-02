#!/usr/bin/env python3
# pyright: strict
"""The pretag release gate: nothing tags or publishes before full CI passed on the SHA.

A release is requested by dispatching ``auto-release.yml`` with an exact candidate
SHA on ``main`` and the ID of a successful full CI run of that same SHA (the fleet
pattern of forge-ci/soldr#3343, forge-ci/soldr#3345). An optional release-request
issue names the same SHA and tag, and the release posts its result there.

``resolve`` runs in the release workflow's guard job, on a checkout of the
candidate, and refuses unless:

  - the candidate is a full 40-character lowercase SHA, is what is checked out,
    and is reachable from ``origin/main``;
  - the release tag ``v<[workspace.package].version>`` does not exist yet, or
    already names the candidate (a resumed attempt), never another commit;
  - the CI run is an explicit ``workflow_dispatch`` of ``ci.yml`` from ``main``
    whose run name is ``CI full <candidate>`` (ci.yml's ``run-name``), completed
    successfully, with every full-tier cell (``verify_full_coverage.REQUIRED``)
    and the ``Full CI coverage`` job itself successful;
  - a named issue is open and its body carries ``candidate_sha: <candidate>``
    and ``tag: <tag>`` lines.

Only then does it write a typed JSON ``plan`` (``ReleasePlan``) to
``$GITHUB_OUTPUT``. The tag itself is created later by the publishing jobs,
which all depend on this one.

The publishing jobs go GitHub, then PyPI, then promotion, and ask this module
what is left to do, so that the same attempt can be resumed after any failure:

  - ``plan-publication``: create the pre-release, finish a draft that an
    interrupted upload left, or accept the release that already holds these bytes;
  - ``check-pypi``: the wheels are the release's own, and PyPI holds no other bytes;
  - ``gate-finalize``: PyPI is done, or switched off;
  - ``plan-finalize``: turn the pre-release into a full one, and into "latest"
    unless a newer version already is.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import TypedDict, cast

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _env as env
from _env import EnvKey
from verify_full_coverage import REQUIRED
from verify_release import release_version

SHA = re.compile(r"^[0-9a-f]{40}$")
CI_WORKFLOW = ".github/workflows/ci.yml"
COVERAGE_JOB = "Full CI coverage (exact candidate SHA)"
# A release-request issue's directive lines: `candidate_sha: <SHA>`, `tag: vX.Y.Z`.
DIRECTIVE = re.compile(r"^\s*(candidate_sha|tag)\s*:\s*`?([^`\s]+)`?\s*$", re.M)


class GateError(RuntimeError):
    """The candidate has no acceptable release request or full-CI proof."""


class WorkflowEvent(Enum):
    WORKFLOW_DISPATCH = "workflow_dispatch"
    PUSH = "push"
    PULL_REQUEST = "pull_request"
    SCHEDULE = "schedule"
    MERGE_GROUP = "merge_group"
    OTHER = "other"


class RunStatus(Enum):
    COMPLETED = "completed"
    IN_PROGRESS = "in_progress"
    QUEUED = "queued"
    OTHER = "other"


class RunConclusion(Enum):
    SUCCESS = "success"
    FAILURE = "failure"
    CANCELLED = "cancelled"
    SKIPPED = "skipped"
    NONE = ""
    OTHER = "other"


class IssueState(Enum):
    OPEN = "open"
    CLOSED = "closed"
    OTHER = "other"


class ApiRunPayload(TypedDict, total=False):
    id: int
    event: str
    path: str
    head_branch: str
    display_title: str
    status: str
    conclusion: str | None
    html_url: str


class ApiJobPayload(TypedDict, total=False):
    id: int
    name: str
    status: str
    conclusion: str | None


class ApiIssuePayload(TypedDict, total=False):
    number: int
    state: str
    body: str


def _parse_event(raw: str) -> WorkflowEvent:  # stringly: edge
    for member in WorkflowEvent:
        if member.value == raw:
            return member
    return WorkflowEvent.OTHER


def _parse_status(raw: str) -> RunStatus:  # stringly: edge
    for member in RunStatus:
        if member.value == raw:
            return member
    return RunStatus.OTHER


def _parse_conclusion(raw: str) -> RunConclusion:  # stringly: edge
    for member in RunConclusion:
        if member.value == raw:
            return member
    return RunConclusion.OTHER


def _parse_issue_state(raw: str) -> IssueState:  # stringly: edge
    for member in IssueState:
        if member.value == raw:
            return member
    return IssueState.OTHER


@dataclass(frozen=True)
class CiJob:
    job_id: int
    name: str
    status: RunStatus
    raw_status: str  # stringly-ok: verbatim GitHub API status for error diagnostic
    conclusion: RunConclusion
    raw_conclusion: str


@dataclass(frozen=True)
class CiRun:
    run_id: int
    event: WorkflowEvent
    path: str
    head_branch: str
    display_title: str
    status: RunStatus
    raw_status: str  # stringly-ok: verbatim GitHub API status for error diagnostic
    conclusion: RunConclusion
    raw_conclusion: str
    html_url: str
    jobs: tuple[CiJob, ...]


@dataclass(frozen=True)
class ReleaseIssue:
    number: int
    state: IssueState
    raw_state: str  # stringly-ok: verbatim GitHub API state for error diagnostic
    body: str


@dataclass(frozen=True)
class Decision:
    tag: str
    sha: str
    dry_run: bool


class ReleasePlanWire(TypedDict):
    dry_run: bool
    full_ci_run_id: str
    issue: str
    publish_github: bool
    publish_pypi: bool
    release: bool
    report_issue: bool
    sha: str
    tag: str


class FinalizeGatePlanWire(TypedDict):
    allow_finalize: bool
    issue: str
    pypi_skipped: bool
    report_issue: bool
    sha: str
    tag: str


@dataclass(frozen=True)
class ReleasePlan:
    """Typed Stage-1 release plan for `.github/workflows/auto-release.yml` (`# ci-plan:`)."""

    release: bool
    tag: str
    sha: str
    dry_run: bool
    publish_github: bool
    publish_pypi: bool
    full_ci_run_id: str
    issue: str
    report_issue: bool

    def to_json(self) -> str:  # stringly: edge
        payload: ReleasePlanWire = {
            "dry_run": self.dry_run,
            "full_ci_run_id": self.full_ci_run_id,
            "issue": self.issue,
            "publish_github": self.publish_github,
            "publish_pypi": self.publish_pypi,
            "release": self.release,
            "report_issue": self.report_issue,
            "sha": self.sha,
            "tag": self.tag,
        }
        return json.dumps(payload, separators=(",", ":"), sort_keys=True)


@dataclass(frozen=True)
class FinalizeGatePlan:
    """Typed gate plan: may `finalize` promote the release and report it (`# ci-plan:`)?"""

    allow_finalize: bool
    pypi_skipped: bool
    tag: str
    sha: str
    issue: str
    report_issue: bool

    def to_json(self) -> str:  # stringly: edge
        payload: FinalizeGatePlanWire = {
            "allow_finalize": self.allow_finalize,
            "issue": self.issue,
            "pypi_skipped": self.pypi_skipped,
            "report_issue": self.report_issue,
            "sha": self.sha,
            "tag": self.tag,
        }
        return json.dumps(payload, separators=(",", ":"), sort_keys=True)


@dataclass(frozen=True)
class NeedSnapshot:
    """Typed projection of one `toJSON(needs)` job entry."""

    job_id: str
    result: RunConclusion
    plan_json: str


def _bool(document: Mapping[str, object], key: str) -> bool:  # stringly: edge
    value = document.get(key)
    return value if isinstance(value, bool) else False


def parse_release_plan_json(raw: str) -> ReleasePlan | None:  # stringly: edge
    """Parse a serialized `ReleasePlan` JSON string, returning None if absent/invalid."""
    text = raw.strip()
    if not text:
        return None
    try:
        parsed: object = json.loads(text)
    except ValueError:
        return None
    if not isinstance(parsed, Mapping):
        return None
    doc = cast("Mapping[str, object]", parsed)
    return ReleasePlan(
        release=_bool(doc, "release"),
        tag=_text(doc, "tag"),
        sha=_text(doc, "sha"),
        dry_run=_bool(doc, "dry_run"),
        publish_github=_bool(doc, "publish_github"),
        publish_pypi=_bool(doc, "publish_pypi"),
        full_ci_run_id=_text(doc, "full_ci_run_id"),
        issue=_text(doc, "issue"),
        report_issue=_bool(doc, "report_issue"),
    )


def parse_needs_json(raw: str) -> tuple[NeedSnapshot, ...]:  # stringly: edge
    """Parse GitHub Actions `toJSON(needs)` into typed `NeedSnapshot` entries."""
    text = raw.strip()
    if not text:
        return ()
    try:
        parsed: object = json.loads(text)
    except ValueError:
        return ()
    if not isinstance(parsed, Mapping):
        return ()
    doc = cast("Mapping[str, object]", parsed)
    entries: list[NeedSnapshot] = []
    for job_id, raw_entry in doc.items():
        if not isinstance(raw_entry, Mapping):
            continue
        entry_map = cast("Mapping[str, object]", raw_entry)
        result = _parse_conclusion(_text(entry_map, "result"))
        raw_outputs = entry_map.get("outputs")
        plan_json = (
            _text(cast("Mapping[str, object]", raw_outputs), "plan")
            if isinstance(raw_outputs, Mapping)
            else ""
        )
        entries.append(NeedSnapshot(job_id=job_id, result=result, plan_json=plan_json))
    return tuple(entries)


def _need_entry(entries: tuple[NeedSnapshot, ...], job_id: str) -> NeedSnapshot | None:
    for entry in entries:
        if entry.job_id == job_id:
            return entry
    return None


def evaluate_finalize_gate(raw_needs: str) -> FinalizeGatePlan:
    """Decide whether `finalize` may run after `guard`, `github-release` and `publish-pypi`.

    A skipped PyPI job counts only if PyPI publishing is switched off. GitHub also
    skips a job when one it needs failed.
    """
    entries = parse_needs_json(raw_needs)
    guard = _need_entry(entries, "guard")
    github = _need_entry(entries, "github-release")
    pypi = _need_entry(entries, "publish-pypi")
    plan = parse_release_plan_json(guard.plan_json) if guard is not None else None
    guard_ok = (
        guard is not None
        and guard.result is RunConclusion.SUCCESS
        and plan is not None
        and plan.publish_github
    )
    github_ok = github is not None and github.result is RunConclusion.SUCCESS
    pypi_wanted = plan is not None and plan.publish_pypi
    expected = RunConclusion.SUCCESS if pypi_wanted else RunConclusion.SKIPPED
    pypi_ok = pypi is not None and pypi.result is expected
    return FinalizeGatePlan(
        allow_finalize=guard_ok and github_ok and pypi_ok,
        pypi_skipped=not pypi_wanted,
        tag=plan.tag if plan is not None else "",
        sha=plan.sha if plan is not None else "",
        issue=plan.issue if plan is not None else "",
        report_issue=plan.report_issue if plan is not None else False,
    )


def build_release_plan(
    decision: Decision,
    *,
    full_ci_run_id: str,
    issue: str = "",
    publish_pypi_enabled: bool = False,
) -> ReleasePlan:
    """Build the typed `ReleasePlan` emitted by the `guard` job."""
    cleaned_issue = issue.strip()
    return ReleasePlan(
        release=True,
        tag=decision.tag,
        sha=decision.sha,
        dry_run=decision.dry_run,
        publish_github=not decision.dry_run,
        publish_pypi=(not decision.dry_run) and publish_pypi_enabled,
        full_ci_run_id=full_ci_run_id.strip(),
        issue=cleaned_issue,
        report_issue=bool(cleaned_issue),
    )


def _text(document: Mapping[str, object], key: str) -> str:  # stringly: edge
    value = document.get(key)
    return value if isinstance(value, str) else ""


def _int(document: Mapping[str, object], key: str) -> int:  # stringly: edge
    value = document.get(key)
    return value if isinstance(value, int) else 0


def parse_run(  # stringly: edge
    run: Mapping[str, object], jobs: Sequence[Mapping[str, object]]
) -> CiRun:
    raw_status = _text(run, "status")
    raw_conclusion = _text(run, "conclusion")
    parsed_jobs: list[CiJob] = []
    for job in jobs:
        job_status = _text(job, "status")
        job_conclusion = _text(job, "conclusion")
        parsed_jobs.append(
            CiJob(
                job_id=_int(job, "id"),
                name=_text(job, "name"),
                status=_parse_status(job_status),
                raw_status=job_status,
                conclusion=_parse_conclusion(job_conclusion),
                raw_conclusion=job_conclusion,
            )
        )
    return CiRun(
        run_id=_int(run, "id"),
        event=_parse_event(_text(run, "event")),
        path=_text(run, "path").split("@", 1)[0],
        head_branch=_text(run, "head_branch"),
        display_title=_text(run, "display_title"),
        status=_parse_status(raw_status),
        raw_status=raw_status,
        conclusion=_parse_conclusion(raw_conclusion),
        raw_conclusion=raw_conclusion,
        html_url=_text(run, "html_url"),
        jobs=tuple(parsed_jobs),
    )


def parse_issue(issue: Mapping[str, object]) -> ReleaseIssue:  # stringly: edge
    raw_state = _text(issue, "state")
    return ReleaseIssue(
        number=_int(issue, "number"),
        state=_parse_issue_state(raw_state),
        raw_state=raw_state,
        body=_text(issue, "body"),
    )


def ci_title(sha: str) -> str:
    """The run name ci.yml gives a full-tier dispatch of ``sha``."""
    return f"CI full {sha}"


def check_ci_run(run: CiRun, sha: str) -> None:
    """The run is a green, explicit full CI of exactly ``sha``, every cell included."""
    if run.event is not WorkflowEvent.WORKFLOW_DISPATCH or run.path != CI_WORKFLOW:
        raise GateError(f"CI run {run.run_id} is not an explicit dispatch of {CI_WORKFLOW}")
    if run.head_branch != "main":  # stringly-ok: default git branch name
        raise GateError(f"CI run {run.run_id} ran ci.yml from {run.head_branch!r}, not main")
    # A dispatch checks out inputs.commit_sha, not the branch tip, so the run's
    # head_sha is main's tip; the run name is what records the candidate.
    if run.display_title != ci_title(sha):
        raise GateError(
            f"CI run {run.run_id} is {run.display_title!r}, not a full run of {sha} "
            f"(dispatch: gh workflow run ci.yml -f tier=full -f commit_sha={sha})"
        )
    if run.status is not RunStatus.COMPLETED or run.conclusion is not RunConclusion.SUCCESS:
        raise GateError(
            f"CI run {run.run_id} is {run.raw_status}/{run.raw_conclusion or 'pending'}"
        )
    latest: dict[str, CiJob] = {}
    for job in run.jobs:
        if job.name not in latest or job.job_id > latest[job.name].job_id:
            latest[job.name] = job
    for name in (*REQUIRED, COVERAGE_JOB):
        job = latest.get(name)
        if (
            job is None
            or job.status is not RunStatus.COMPLETED
            or job.conclusion is not RunConclusion.SUCCESS
        ):
            state = "missing" if job is None else (job.raw_conclusion or job.raw_status)
            raise GateError(f"CI run {run.run_id}: required job {name!r} is {state}")


def check_issue(issue: ReleaseIssue, sha: str, tag: str) -> None:
    """The release-request issue is open and names exactly this candidate and tag."""
    if issue.state is not IssueState.OPEN:
        raise GateError(f"release request #{issue.number} is {issue.raw_state}, not open")
    directive = {match.group(1): match.group(2) for match in DIRECTIVE.finditer(issue.body)}
    candidate_sha = directive.get("candidate_sha")  # stringly-ok: issue directive regex group
    issue_tag = directive.get("tag")  # stringly-ok: issue directive regex group
    if candidate_sha != sha or issue_tag != tag:
        raise GateError(
            f"release request #{issue.number} names candidate_sha="
            f"{candidate_sha} tag={issue_tag}, "
            f"not candidate_sha={sha} tag={tag}"
        )


@dataclass(frozen=True)
class GitResult:
    returncode: int
    stdout: str


def _git(*args: str) -> GitResult:
    # Output goes to a file, never a pipe the parent waits on (forge-ci/ci.yml PY-003).
    with tempfile.TemporaryFile("w+", encoding="utf-8") as out:
        code = subprocess.run(["git", *args], stdout=out, check=False).returncode
        out.seek(0)
        return GitResult(returncode=code, stdout=out.read())


def check_candidate(sha: str) -> None:
    """``sha`` is well-formed, checked out, and reachable from origin/main."""
    if not SHA.fullmatch(sha):
        raise GateError(f"candidate_sha {sha!r} is not a full 40-character lowercase SHA")
    head = _git("rev-parse", "HEAD").stdout.strip()
    if head != sha:
        raise GateError(f"checkout is {head}, not the candidate {sha}")
    if _git("merge-base", "--is-ancestor", sha, "origin/main").returncode != 0:
        raise GateError(f"candidate {sha} is not reachable from origin/main")


def check_tag(tag: str, sha: str) -> None:
    """The tag is new, or already names the candidate (resuming an attempt)."""
    tagged = _git("rev-parse", "-q", "--verify", f"refs/tags/{tag}^{{commit}}")
    if tagged.returncode == 0 and tagged.stdout.strip() != sha:
        raise GateError(f"tag {tag} already names {tagged.stdout.strip()}, not {sha}")


def _get(url: str, token: str) -> object:  # stringly: edge
    request = urllib.request.Request(
        url,
        headers={"Authorization": f"Bearer {token}", "Accept": "application/vnd.github+json"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)
    except urllib.error.HTTPError as error:
        hint = " (no such run or issue in this repository?)" if error.code == 404 else ""
        raise GateError(f"GitHub API {url}: HTTP {error.code} {error.reason}{hint}") from error
    except (OSError, ValueError) as error:
        # OSError covers URLError, timeouts and dropped connections; ValueError a bad body.
        raise GateError(f"GitHub API {url}: {error}") from error


def _object(value: object) -> dict[str, object]:  # stringly: edge
    if not isinstance(value, dict):
        raise GateError("GitHub API returned a non-object document")
    raw_dict = cast("dict[object, object]", value)
    return {str(key): item for key, item in raw_dict.items()}


def fetch_run(repo: str, run_id: int, token: str) -> CiRun:  # stringly: edge
    base = f"https://api.github.com/repos/{repo}/actions/runs/{run_id}"
    run = _object(_get(base, token))
    jobs: list[dict[str, object]] = []
    page = 1
    while True:
        batch = _object(_get(f"{base}/jobs?filter=all&per_page=100&page={page}", token)).get("jobs")
        raw_list = cast("list[object]", batch) if isinstance(batch, list) else []
        items = [_object(job) for job in raw_list]
        jobs.extend(items)
        if len(items) < 100:
            return parse_run(run, jobs)
        page += 1


def fetch_issue(repo: str, number: int, token: str) -> ReleaseIssue:  # stringly: edge
    return parse_issue(_object(_get(f"https://api.github.com/repos/{repo}/issues/{number}", token)))


@dataclass(frozen=True)
class GithubRelease:
    """One GitHub release, drafts included, with its assets' SHA-256 by name.

    A digest is empty while GitHub still waits for the file's content.
    """

    tag: str
    target: str
    draft: bool
    prerelease: bool
    assets: Mapping[str, str]


class PublicationPlanWire(TypedDict):
    create: bool
    resume_draft: bool


@dataclass(frozen=True)
class PublicationPlan:
    """What `github-release` has left to do; nothing if the release is complete (`# ci-plan:`)."""

    create: bool
    resume_draft: bool

    def to_json(self) -> str:  # stringly: edge
        payload: PublicationPlanWire = {"create": self.create, "resume_draft": self.resume_draft}
        return json.dumps(payload, separators=(",", ":"), sort_keys=True)


class PromotionPlanWire(TypedDict):
    latest: bool
    promote: bool


@dataclass(frozen=True)
class PromotionPlan:
    """Whether `finalize` still has to promote the release, and to "latest" (`# ci-plan:`)."""

    promote: bool
    latest: bool

    def to_json(self) -> str:  # stringly: edge
        payload: PromotionPlanWire = {"latest": self.latest, "promote": self.promote}
        return json.dumps(payload, separators=(",", ":"), sort_keys=True)


def sha256_of(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _published(releases: Sequence[GithubRelease], tag: str) -> GithubRelease | None:
    for release in releases:
        if release.tag == tag and not release.draft:
            return release
    return None


def _differences(release: GithubRelease, assets: Mapping[str, str]) -> list[str]:
    names = sorted({*release.assets, *assets})
    return [name for name in names if release.assets.get(name) != assets.get(name)]


def plan_publication(
    releases: Sequence[GithubRelease], tag: str, sha: str, assets: Mapping[str, str]
) -> PublicationPlan:
    """Create the release, finish its draft, or accept it; never replace published bytes."""
    published = _published(releases, tag)
    if published is not None:
        different = _differences(published, assets)
        if different:
            raise GateError(
                f"release {tag} is published with other files than this build: "
                f"{', '.join(different)}. A new dispatch builds new wheels; use "
                "'Re-run failed jobs' on the run that created the release"
            )
        return PublicationPlan(create=False, resume_draft=False)
    drafts = [release for release in releases if release.tag == tag]
    if not drafts:
        return PublicationPlan(create=True, resume_draft=False)
    if len(drafts) > 1:
        raise GateError(f"{len(drafts)} drafts exist for {tag}; delete all but one")
    draft = drafts[0]
    if draft.target != sha:
        raise GateError(f"the draft for {tag} targets {draft.target}, not {sha}")
    unknown = sorted(set(draft.assets) - set(assets))
    if unknown:
        raise GateError(f"the draft for {tag} holds unexpected files: {', '.join(unknown)}")
    return PublicationPlan(create=False, resume_draft=True)


def _version_key(tag: str) -> tuple[int, ...]:
    """Sortable version of a `vX.Y.Z` tag; empty, so oldest, for any other tag."""
    match = re.fullmatch(r"v(\d+)\.(\d+)\.(\d+)", tag)
    return tuple(int(part) for part in match.groups()) if match else ()


def plan_promotion(releases: Sequence[GithubRelease], tag: str) -> PromotionPlan:
    """Promote a pre-release, but never move "latest" back to an older version."""
    release = _published(releases, tag)
    if release is None:
        raise GateError(f"release {tag} is not published on GitHub")
    newer = any(
        _version_key(other.tag) > _version_key(tag)
        for other in releases
        if not other.draft and not other.prerelease
    )
    return PromotionPlan(promote=release.prerelease, latest=release.prerelease and not newer)


def parse_sums(text: str) -> dict[str, str]:  # stringly: edge
    """`SHA256SUMS` lines (`<digest>  <name>`) as digests by file name."""
    sums: dict[str, str] = {}
    for line in text.splitlines():
        digest, _, name = line.partition("  ")
        if name:
            sums[name] = digest
    return sums


def missing_from_pypi(
    wheels: Mapping[str, str], sums: Mapping[str, str], on_pypi: Mapping[str, str]
) -> list[str]:
    """The wheels PyPI lacks; refuses wheels that are not the release's or differ on PyPI.

    PyPI never lets a file name be replaced, so a resumed upload must prove that
    every file PyPI already holds is byte-identical to the released one.
    """
    if not wheels:
        raise GateError("there are no wheels to publish")
    for name, digest in sorted(wheels.items()):
        if sums.get(name) != digest:
            raise GateError(f"{name} is not the file that the release's SHA256SUMS lists")
        if on_pypi.get(name, digest) != digest:
            raise GateError(f"{name} differs from the copy already on PyPI")
    return sorted(set(wheels) - set(on_pypi))


def parse_release(document: Mapping[str, object]) -> GithubRelease:  # stringly: edge
    raw_assets = document.get("assets")
    assets: dict[str, str] = {}
    for raw in cast("list[object]", raw_assets) if isinstance(raw_assets, list) else []:
        asset = _object(raw)
        algorithm, _, digest = _text(asset, "digest").partition(":")
        assets[_text(asset, "name")] = digest if algorithm == "sha256" else ""
    return GithubRelease(
        tag=_text(document, "tag_name"),
        target=_text(document, "target_commitish"),
        draft=_bool(document, "draft"),
        prerelease=_bool(document, "prerelease"),
        assets=assets,
    )


def fetch_releases(repo: str, token: str) -> tuple[GithubRelease, ...]:  # stringly: edge
    """Every release. The token needs `contents: write` to see drafts."""
    base = f"https://api.github.com/repos/{repo}/releases"
    releases: list[GithubRelease] = []
    page = 1
    while True:
        batch = _get(f"{base}?per_page=100&page={page}", token)
        if not isinstance(batch, list):
            raise GateError(f"GitHub API {base}: not a list of releases")
        items = cast("list[object]", batch)
        releases.extend(parse_release(_object(item)) for item in items)
        if len(items) < 100:
            return tuple(releases)
        page += 1


def fetch_pypi(tag: str) -> dict[str, str]:  # stringly: edge
    """SHA-256 by file name for this version on PyPI; empty if PyPI lacks the version."""
    url = f"https://pypi.org/pypi/bosn/{tag.removeprefix('v')}/json"
    try:
        with urllib.request.urlopen(url, timeout=30) as response:
            document = _object(json.load(response))
    except urllib.error.HTTPError as error:
        if error.code == 404:
            return {}
        raise GateError(f"PyPI {url}: HTTP {error.code} {error.reason}") from error
    except (OSError, ValueError) as error:
        raise GateError(f"PyPI {url}: {error}") from error
    urls = document.get("urls")
    if not isinstance(urls, list):
        raise GateError(f"PyPI {url}: no file list")
    files: dict[str, str] = {}
    for raw in cast("list[object]", urls):
        entry = _object(raw)
        digests = _object(entry.get("digests"))
        files[_text(entry, "filename")] = _text(digests, "sha256")
    return files


def resolve(args: argparse.Namespace) -> Decision:
    sha = args.candidate_sha.strip()
    check_candidate(sha)
    tag = f"v{release_version(Path('.'))}"
    check_tag(tag, sha)
    token = _token()
    if not args.ci_run_id.strip().isdigit():
        raise GateError(f"full_ci_run_id {args.ci_run_id!r} is not a run ID")
    check_ci_run(fetch_run(args.repo, int(args.ci_run_id), token), sha)
    if args.issue.strip():
        if not args.issue.strip().isdigit():
            raise GateError(f"issue {args.issue!r} is not an issue number")
        check_issue(fetch_issue(args.repo, int(args.issue), token), sha, tag)
    return Decision(tag=tag, sha=sha, dry_run=not env.is_off_value(args.dry_run))


def _append(path: Path | None, text: str) -> None:
    if path is not None:
        with path.open("a", encoding="utf-8") as output:
            output.write(text + "\n")


def _token() -> str:
    return env.get(EnvKey.GH_TOKEN) or env.get(EnvKey.GITHUB_TOKEN) or ""


def _run_resolve(args: argparse.Namespace) -> str:
    plan = build_release_plan(
        resolve(args),
        full_ci_run_id=args.ci_run_id,
        issue=args.issue,
        publish_pypi_enabled=env.flag_value(args.publish_pypi),
    )
    line = (
        f"Releasing {plan.tag} from {plan.sha}: full CI run {plan.full_ci_run_id} is green "
        f"on that exact SHA (dry run: {str(plan.dry_run).lower()})"
    )
    _append(args.output, f"plan={plan.to_json()}")
    _append(args.summary, line)
    return line


def _run_plan_publication(args: argparse.Namespace) -> str:
    assets = {path.name: sha256_of(path) for path in args.assets.iterdir()}
    plan = plan_publication(fetch_releases(args.repo, _token()), args.tag, args.sha, assets)
    _append(args.output, f"plan={plan.to_json()}")
    return f"{args.tag} on GitHub: {plan.to_json()}"


def _run_check_pypi(args: argparse.Namespace) -> str:
    wheels = {path.name: sha256_of(path) for path in args.dist.iterdir()}
    sums = parse_sums(args.sums.read_text(encoding="utf-8"))
    missing = missing_from_pypi(wheels, sums, fetch_pypi(args.tag))
    return f"PyPI lacks {len(missing)} of {len(wheels)} wheels: {', '.join(missing) or 'none'}"


def _is_dry_run(raw_needs: str) -> bool:
    guard = _need_entry(parse_needs_json(raw_needs), "guard")
    plan = parse_release_plan_json(guard.plan_json) if guard is not None else None
    return plan is not None and plan.dry_run


def _run_gate_finalize(args: argparse.Namespace) -> str:
    plan = evaluate_finalize_gate(args.needs_json)
    _append(args.output, f"plan={plan.to_json()}")
    if _is_dry_run(args.needs_json):
        line = f"Dry run of {plan.tag}: nothing was published"
    elif plan.allow_finalize:
        line = f"{plan.tag} may be promoted (PyPI skipped: {str(plan.pypi_skipped).lower()})"
    else:
        line = (
            f"{plan.tag or 'The release'} is not promoted: a publishing job did not succeed. "
            "A release that is already on GitHub stays a pre-release and is not latest. "
            "Use 'Re-run failed jobs' on this run"
        )
    _append(args.summary, line)
    return line


def _run_plan_finalize(args: argparse.Namespace) -> str:
    plan = plan_promotion(fetch_releases(args.repo, _token()), args.tag)
    _append(args.output, f"plan={plan.to_json()}")
    return f"{args.tag}: {plan.to_json()}"


def _parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    def add(name: str, run: Callable[[argparse.Namespace], str]) -> argparse.ArgumentParser:
        command = sub.add_parser(name)
        command.set_defaults(run=run)
        command.add_argument("--repo", default=env.get(EnvKey.GITHUB_REPOSITORY, "forge-ci/bosn"))
        command.add_argument("--output", type=Path)
        command.add_argument("--summary", type=Path)
        return command

    cmd = add("resolve", _run_resolve)
    cmd.add_argument("--candidate-sha", required=True)
    cmd.add_argument("--ci-run-id", required=True)
    cmd.add_argument("--issue", default="")
    cmd.add_argument("--dry-run", default="true", choices=("true", "false"))
    cmd.add_argument("--publish-pypi", default="")

    cmd = add("plan-publication", _run_plan_publication)
    cmd.add_argument("--tag", required=True)
    cmd.add_argument("--sha", required=True)
    cmd.add_argument("--assets", type=Path, required=True)

    cmd = add("check-pypi", _run_check_pypi)
    cmd.add_argument("--tag", required=True)
    cmd.add_argument("--dist", type=Path, required=True)
    cmd.add_argument("--sums", type=Path, required=True)

    cmd = add("gate-finalize", _run_gate_finalize)
    cmd.add_argument("--needs-json", required=True)

    cmd = add("plan-finalize", _run_plan_finalize)
    cmd.add_argument("--tag", required=True)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    args = _parser().parse_args(argv)
    run = cast("Callable[[argparse.Namespace], str]", args.run)
    try:
        print(run(args))
    except GateError as error:
        print(f"::error::release gate: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
