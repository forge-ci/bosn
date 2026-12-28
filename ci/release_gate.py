#!/usr/bin/env python3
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

Only then does it write ``release=true``, ``tag``, ``sha`` and ``dry_run`` to
``$GITHUB_OUTPUT``. The tag itself is created later by the publishing jobs,
which all depend on this one.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import TypedDict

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
    return {str(key): item for key, item in value.items()}


def fetch_run(repo: str, run_id: int, token: str) -> CiRun:  # stringly: edge
    base = f"https://api.github.com/repos/{repo}/actions/runs/{run_id}"
    run = _object(_get(base, token))
    jobs: list[dict[str, object]] = []
    page = 1
    while True:
        batch = _object(_get(f"{base}/jobs?filter=all&per_page=100&page={page}", token)).get("jobs")
        items = [_object(job) for job in batch] if isinstance(batch, list) else []
        jobs.extend(items)
        if len(items) < 100:
            return parse_run(run, jobs)
        page += 1


def fetch_issue(repo: str, number: int, token: str) -> ReleaseIssue:  # stringly: edge
    return parse_issue(_object(_get(f"https://api.github.com/repos/{repo}/issues/{number}", token)))


def resolve(args: argparse.Namespace) -> Decision:
    sha = args.candidate_sha.strip()
    check_candidate(sha)
    tag = f"v{release_version(Path('.'))}"
    check_tag(tag, sha)
    token = env.get(EnvKey.GH_TOKEN) or env.get(EnvKey.GITHUB_TOKEN) or ""
    if not args.ci_run_id.strip().isdigit():
        raise GateError(f"full_ci_run_id {args.ci_run_id!r} is not a run ID")
    check_ci_run(fetch_run(args.repo, int(args.ci_run_id), token), sha)
    if args.issue.strip():
        if not args.issue.strip().isdigit():
            raise GateError(f"issue {args.issue!r} is not an issue number")
        check_issue(fetch_issue(args.repo, int(args.issue), token), sha, tag)
    return Decision(tag=tag, sha=sha, dry_run=not env.is_off_value(args.dry_run))


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    cmd = sub.add_parser("resolve")
    cmd.add_argument("--candidate-sha", required=True)
    cmd.add_argument("--ci-run-id", required=True)
    cmd.add_argument("--issue", default="")
    cmd.add_argument("--dry-run", default="true", choices=("true", "false"))
    cmd.add_argument("--repo", default=env.get(EnvKey.GITHUB_REPOSITORY, "forge-ci/bosn"))
    cmd.add_argument("--output", type=Path)
    cmd.add_argument("--summary", type=Path)
    args = parser.parse_args(argv)
    try:
        decision = resolve(args)
    except GateError as error:
        print(f"::error::release gate: {error}", file=sys.stderr)
        return 1
    line = (
        f"Releasing {decision.tag} from {decision.sha}: full CI run {args.ci_run_id} is green "
        f"on that exact SHA (dry run: {str(decision.dry_run).lower()})"
    )
    print(line)
    if args.output:
        with args.output.open("a", encoding="utf-8") as output:
            output.write(
                f"release=true\ntag={decision.tag}\nsha={decision.sha}\n"
                f"dry_run={str(decision.dry_run).lower()}\n"
            )
    if args.summary:
        with args.summary.open("a", encoding="utf-8") as summary:
            summary.write(line + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
