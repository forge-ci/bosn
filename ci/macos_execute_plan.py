#!/usr/bin/env python3
# pyright: strict
"""Typed Stage-1 workflow planner for `.github/workflows/macos-x64-execute.yml`."""

from __future__ import annotations

import argparse
import json
from collections.abc import Sequence
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import TypedDict

DEFAULT_RUN_TIMEOUT = "1500"


class PoolEvent(Enum):
    PULL_REQUEST = "pull_request"
    PULL_REQUEST_TARGET = "pull_request_target"
    SCHEDULE = "schedule"
    WORKFLOW_DISPATCH = "workflow_dispatch"
    OTHER = "other"


class PoolMode(Enum):
    HOSTED = "hosted"
    AUTO = "auto"


class MacosExecutePlanWire(TypedDict):
    pool_unavailable: bool
    run_timeout: str


@dataclass(frozen=True)
class MacosExecutePlan:
    """Typed Stage-1 plan for `.github/workflows/macos-x64-execute.yml` (`# ci-plan:`)."""

    pool_unavailable: bool
    run_timeout: str

    def to_json(self) -> str:  # stringly: edge
        payload: MacosExecutePlanWire = {
            "pool_unavailable": self.pool_unavailable,
            "run_timeout": self.run_timeout,
        }
        return json.dumps(payload, separators=(",", ":"), sort_keys=True)


def parse_pool_event(raw: str) -> PoolEvent:  # stringly: edge
    cleaned = raw.strip().lower()
    for member in PoolEvent:
        if member is not PoolEvent.OTHER and member.value == cleaned:
            return member
    return PoolEvent.OTHER


def parse_pool_mode(raw: str) -> PoolMode:  # stringly: edge
    cleaned = raw.strip().lower()
    if cleaned == PoolMode.HOSTED.value:
        return PoolMode.HOSTED
    return PoolMode.AUTO


def parse_bool_output(raw: str) -> bool:  # stringly: edge
    """Parse a GitHub step output boolean (`'true'` vs empty/`'false'`)."""
    return raw.strip().lower() == "true"


def should_probe_pool(
    *,
    pool_labels: str,
    pool_mode: str,
    event_name: str,
    head_repo: str,
    repository: str,
) -> bool:
    """Decide whether the Dell pool outage probe should run."""
    if not pool_labels.strip():
        return False
    if parse_pool_mode(pool_mode) is PoolMode.HOSTED:
        return False
    event = parse_pool_event(event_name)
    if event is PoolEvent.PULL_REQUEST_TARGET:
        return False
    if event is PoolEvent.PULL_REQUEST and head_repo.strip() != repository.strip():
        return False
    return True


def resolve_run_timeout(raw: str) -> str:
    """Validate and default the guest run-timeout seconds string."""
    cleaned = raw.strip()
    if not cleaned:
        return DEFAULT_RUN_TIMEOUT
    if not cleaned.isdigit() or int(cleaned) <= 0:
        raise ValueError(f"run-timeout must be a positive integer, got {raw!r}")
    return str(int(cleaned))


def build_plan(*, pool_unavailable: str = "", run_timeout: str = "") -> MacosExecutePlan:
    """Build the typed `MacosExecutePlan` from probe output and workflow inputs."""
    return MacosExecutePlan(
        pool_unavailable=parse_bool_output(pool_unavailable),
        run_timeout=resolve_run_timeout(run_timeout),
    )


def main(argv: Sequence[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    probe_cmd = sub.add_parser("probe")
    probe_cmd.add_argument("--pool-labels", default="")
    probe_cmd.add_argument("--pool-mode", default="")
    probe_cmd.add_argument("--event-name", default="")
    probe_cmd.add_argument("--head-repo", default="")
    probe_cmd.add_argument("--repository", default="")
    probe_cmd.add_argument("--output", type=Path, required=True)

    plan_cmd = sub.add_parser("plan")
    plan_cmd.add_argument("--pool-unavailable", default="")
    plan_cmd.add_argument("--run-timeout", default="")
    plan_cmd.add_argument("--output", type=Path, required=True)

    args = parser.parse_args(argv)
    if args.command == "probe":
        check = should_probe_pool(
            pool_labels=args.pool_labels,
            pool_mode=args.pool_mode,
            event_name=args.event_name,
            head_repo=args.head_repo,
            repository=args.repository,
        )
        with args.output.open("a", encoding="utf-8") as output:
            output.write(f"check={'true' if check else 'false'}\n")
        print(f"macos-x64-execute pool probe: {check}")
        return 0

    plan = build_plan(
        pool_unavailable=args.pool_unavailable,
        run_timeout=args.run_timeout,
    )
    with args.output.open("a", encoding="utf-8") as output:
        output.write(f"plan={plan.to_json()}\n")
    print(
        f"macos-x64-execute plan: pool_unavailable={plan.pool_unavailable}, "
        f"run_timeout={plan.run_timeout}"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
