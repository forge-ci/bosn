#!/usr/bin/env python3
"""Select the CI tier from the current event payload, including label edits."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from collections.abc import Mapping
from enum import Enum
from pathlib import Path

# The widget is its own Cargo workspace (excluded from the root one), so no
# routine lane builds or tests it. A PR or main push touching it selects the
# WebKitGTK `widget` job by path (AGENTS.md, "CI and release gate").
WIDGET_PATHS = ("crates/bosn-widget/",)


class CiTier(Enum):
    MINIMAL = "minimal"
    TEST = "test"
    FULL = "full"


class GithubEvent(Enum):
    WORKFLOW_DISPATCH = "workflow_dispatch"
    PUSH = "push"
    SCHEDULE = "schedule"
    PULL_REQUEST = "pull_request"
    MERGE_GROUP = "merge_group"
    OTHER = "other"


class TierLabel(Enum):
    CI_FULL = "ci-full"
    CI_TEST = "ci-test"
    CI_WIDGET = "ci-widget"


def parse_tier(raw: str) -> CiTier:  # stringly: edge
    for member in CiTier:
        if member.value == raw:
            return member
    raise ValueError(f"invalid manual CI tier: {raw}")


def tier_wire(tier: CiTier) -> str:  # stringly: edge
    return tier.value


def parse_event(raw: str) -> GithubEvent:  # stringly: edge
    for member in GithubEvent:
        if member.value == raw:
            return member
    return GithubEvent.OTHER


def _extract_pr_labels(payload: Mapping[str, object]) -> frozenset[TierLabel]:  # stringly: edge
    pr = payload.get("pull_request")
    if not isinstance(pr, Mapping):
        return frozenset()
    raw_labels = pr.get("labels")
    if not isinstance(raw_labels, list):
        return frozenset()
    found: set[TierLabel] = set()
    by_wire = {member.value: member for member in TierLabel}
    for entry in raw_labels:
        if isinstance(entry, Mapping):
            name = entry.get("name")
            if isinstance(name, str) and name in by_wire:
                found.add(by_wire[name])
    return frozenset(found)


def select_tier(
    event: GithubEvent,
    labels: frozenset[TierLabel],
    manual_tier: CiTier = CiTier.MINIMAL,
    manual_sha: str = "",
) -> CiTier:
    if event is GithubEvent.WORKFLOW_DISPATCH:
        if manual_tier is CiTier.FULL and not re.fullmatch(r"[0-9a-fA-F]{40}", manual_sha):
            raise ValueError("full manual CI requires a 40-character commit_sha")
        return manual_tier
    # Main pushes and the nightly schedule run the expensive tier, so it is
    # reached without a hand dispatch; PRs and the merge queue stay cheap.
    if event in (GithubEvent.PUSH, GithubEvent.SCHEDULE):
        return CiTier.FULL
    if event is GithubEvent.PULL_REQUEST:
        if TierLabel.CI_FULL in labels:
            return CiTier.FULL
        if TierLabel.CI_TEST in labels:
            return CiTier.TEST
    return CiTier.MINIMAL


def has_widget_label(event: GithubEvent, labels: frozenset[TierLabel]) -> bool:
    return event is GithubEvent.PULL_REQUEST and TierLabel.CI_WIDGET in labels


def select(  # stringly: edge
    event_name: str,
    payload: Mapping[str, object],
    manual_tier: str = "minimal",
    manual_sha: str = "",
) -> str:
    event = parse_event(event_name)
    labels = _extract_pr_labels(payload)
    parsed_manual = (
        parse_tier(manual_tier) if event is GithubEvent.WORKFLOW_DISPATCH else CiTier.MINIMAL
    )
    return tier_wire(select_tier(event, labels, parsed_manual, manual_sha))


def diff_base(event_name: str, payload: Mapping[str, object]) -> str:  # stringly: edge
    """The commit a PR or main push is compared against; empty when none."""
    event = parse_event(event_name)
    if event is GithubEvent.PULL_REQUEST:
        pr = payload["pull_request"]
        assert isinstance(pr, Mapping)
        base = pr["base"]
        assert isinstance(base, Mapping)
        return str(base["sha"])
    if event is GithubEvent.MERGE_GROUP:
        mg = payload["merge_group"]
        assert isinstance(mg, Mapping)
        return str(mg["base_sha"])
    if event is GithubEvent.PUSH:
        before = str(payload.get("before") or "")
        return "" if not before or set(before) == {"0"} else before
    return ""


def touches_widget(changed: list[str]) -> bool:
    return any(path.startswith(WIDGET_PATHS) for path in changed)


def changed_files(base: str) -> list[str] | None:
    """Paths changed since `base`; None when the diff cannot be computed."""
    diff = subprocess.run(
        ["git", "diff", "--name-only", f"{base}...HEAD"],
        check=False,
        capture_output=True,
        text=True,
    )
    if diff.returncode != 0:
        return None
    return diff.stdout.splitlines()


def selects_widget(base: str) -> bool:
    """An unknown diff runs the widget lane: skipping could pass an untested change."""
    changed = changed_files(base)
    if changed is None:
        print(f"::notice::cannot diff against {base}; selecting the widget lane")
        return True
    return touches_widget(changed)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--event", required=True)
    parser.add_argument("--payload", type=Path, required=True)
    parser.add_argument("--manual-tier", default="minimal")
    parser.add_argument("--manual-sha", default="")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    payload = json.loads(args.payload.read_text())
    event = parse_event(args.event)
    labels = _extract_pr_labels(payload)
    parsed_manual = (
        parse_tier(args.manual_tier) if event is GithubEvent.WORKFLOW_DISPATCH else CiTier.MINIMAL
    )
    tier = select_tier(event, labels, parsed_manual, args.manual_sha)
    base = diff_base(args.event, payload)
    widget = (
        tier is CiTier.FULL
        or has_widget_label(event, labels)
        or (bool(base) and selects_widget(base))
    )
    tier_name = tier_wire(tier)
    with args.output.open("a") as output:
        output.write(f"tier={tier_name}\n")
        output.write(f"test={'true' if tier in (CiTier.TEST, CiTier.FULL) else 'false'}\n")
        output.write(f"full={'true' if tier is CiTier.FULL else 'false'}\n")
        output.write(f"widget={'true' if widget else 'false'}\n")
    print(f"Bosn CI tier: {tier_name}; widget lane: {widget}")


if __name__ == "__main__":
    main()
