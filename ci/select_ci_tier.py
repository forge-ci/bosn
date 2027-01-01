#!/usr/bin/env python3
# pyright: strict
"""Select the CI tier and typed workflow plan from the current event payload."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from enum import Enum
from pathlib import Path
from typing import TypedDict, cast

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


class CiPlanWire(TypedDict):
    candidate_sha: str
    is_pull_request: bool
    run_cache_writer: bool
    run_cross_check: bool
    run_full: bool
    run_product_builds: bool
    run_queue_janitor: bool
    run_tests: bool
    run_widget: bool
    tier: str


@dataclass(frozen=True)
class EventPayload:
    """Typed projection of the GitHub event payload fields `select_ci_tier` uses."""

    pr_labels: frozenset[TierLabel]
    pr_head_sha: str
    pr_base_sha: str
    merge_group_base_sha: str
    push_before: str


@dataclass(frozen=True)
class CiPlan:
    """Typed Stage-1 workflow plan for `.github/workflows/ci.yml` (`# ci-plan:`)."""

    tier: CiTier
    run_tests: bool
    run_full: bool
    run_cross_check: bool
    run_widget: bool
    run_cache_writer: bool
    run_product_builds: bool
    is_pull_request: bool
    run_queue_janitor: bool
    candidate_sha: str

    def to_json(self) -> str:  # stringly: edge
        payload: CiPlanWire = {
            "candidate_sha": self.candidate_sha,
            "is_pull_request": self.is_pull_request,
            "run_cache_writer": self.run_cache_writer,
            "run_cross_check": self.run_cross_check,
            "run_full": self.run_full,
            "run_product_builds": self.run_product_builds,
            "run_queue_janitor": self.run_queue_janitor,
            "run_tests": self.run_tests,
            "run_widget": self.run_widget,
            "tier": tier_wire(self.tier),
        }
        return json.dumps(payload, separators=(",", ":"), sort_keys=True)


def parse_tier(raw: str) -> CiTier:  # stringly: edge
    for member in CiTier:
        if member.value == raw:
            return member
    raise ValueError(f"invalid manual CI tier: {raw}")


def tier_wire(tier: CiTier) -> str:  # stringly: edge
    return tier.value


def parse_plan_json(raw: str) -> CiPlan:  # stringly: edge
    """Parse the `plan` job output back into a `CiPlan`; fail closed on anything else."""
    parsed: object = json.loads(raw)
    if not isinstance(parsed, Mapping):
        raise ValueError("CI plan must be a JSON object")
    wire = cast("Mapping[str, object]", parsed)

    def flag(key: str) -> bool:
        value = wire.get(key)
        if not isinstance(value, bool):
            raise ValueError(f"CI plan field {key} is not a boolean")
        return value

    plan = CiPlan(
        tier=parse_tier(_str_field(wire, "tier")),
        run_tests=flag("run_tests"),
        run_full=flag("run_full"),
        run_cross_check=flag("run_cross_check"),
        run_widget=flag("run_widget"),
        run_cache_writer=flag("run_cache_writer"),
        run_product_builds=flag("run_product_builds"),
        is_pull_request=flag("is_pull_request"),
        run_queue_janitor=flag("run_queue_janitor"),
        candidate_sha=_str_field(wire, "candidate_sha"),
    )
    if (
        plan.run_tests != (plan.tier is not CiTier.MINIMAL)
        or plan.run_full != (plan.tier is CiTier.FULL)
        or ((plan.run_tests or plan.run_cross_check) and not plan.run_product_builds)
    ):
        raise ValueError(f"inconsistent CI plan: {raw}")
    return plan


def parse_event(raw: str) -> GithubEvent:  # stringly: edge
    for member in GithubEvent:
        if member.value == raw:
            return member
    return GithubEvent.OTHER


def _str_field(mapping: Mapping[str, object], key: str) -> str:  # stringly: edge
    value = mapping.get(key)
    return value if isinstance(value, str) else ""


def parse_event_mapping(payload: Mapping[str, object]) -> EventPayload:  # stringly: edge
    """Parse an event payload mapping into a typed `EventPayload`."""
    raw_pr = payload.get("pull_request")
    labels: set[TierLabel] = set()
    pr_head_sha = ""
    pr_base_sha = ""
    if isinstance(raw_pr, Mapping):
        pr = cast("Mapping[str, object]", raw_pr)
        raw_labels = pr.get("labels")
        if isinstance(raw_labels, list):
            by_wire = {member.value: member for member in TierLabel}
            for entry in cast("list[object]", raw_labels):
                if isinstance(entry, Mapping):
                    name = _str_field(cast("Mapping[str, object]", entry), "name")
                    if name in by_wire:
                        labels.add(by_wire[name])
        raw_head = pr.get("head")
        if isinstance(raw_head, Mapping):
            pr_head_sha = _str_field(cast("Mapping[str, object]", raw_head), "sha").strip()
        raw_base = pr.get("base")
        if isinstance(raw_base, Mapping):
            pr_base_sha = _str_field(cast("Mapping[str, object]", raw_base), "sha").strip()

    raw_mg = payload.get("merge_group")
    merge_group_base_sha = (
        _str_field(cast("Mapping[str, object]", raw_mg), "base_sha").strip()
        if isinstance(raw_mg, Mapping)
        else ""
    )
    push_before = _str_field(payload, "before").strip()
    return EventPayload(
        pr_labels=frozenset(labels),
        pr_head_sha=pr_head_sha,
        pr_base_sha=pr_base_sha,
        merge_group_base_sha=merge_group_base_sha,
        push_before=push_before,
    )


def parse_event_payload_json(raw: str) -> EventPayload:  # stringly: edge
    """Parse a raw GitHub event payload JSON document at the transport edge."""
    parsed: object = json.loads(raw)
    if not isinstance(parsed, Mapping):
        raise ValueError("event payload must be a JSON object")
    return parse_event_mapping(cast("Mapping[str, object]", parsed))


def resolve_candidate_sha(
    event: GithubEvent,
    parsed: EventPayload,
    manual_sha: str = "",
    github_sha: str = "",
) -> str:
    """Resolve the exact candidate SHA once at Stage 1."""
    if manual_sha.strip():
        return manual_sha.strip()
    if event is GithubEvent.PULL_REQUEST and parsed.pr_head_sha:
        return parsed.pr_head_sha
    return github_sha.strip()


def select_tier(
    event: GithubEvent,
    labels: frozenset[TierLabel],
    manual_tier: CiTier = CiTier.MINIMAL,
    manual_sha: str = "",
    local_replay: bool = False,
) -> CiTier:
    if event is GithubEvent.WORKFLOW_DISPATCH:
        if manual_tier is CiTier.FULL and not re.fullmatch(r"[0-9a-fA-F]{40}", manual_sha):
            raise ValueError("full manual CI requires a 40-character commit_sha")
        return manual_tier
    # The nightly schedule runs the expensive tier, so it is reached without a
    # hand dispatch; PRs, the merge queue and main pushes stay cheap (GEN-047).
    if event is GithubEvent.SCHEDULE:
        return CiTier.FULL
    # GEN-047: a hosted PR never builds the product, whatever its labels. The
    # labels raise the tier only in a local act replay (`bosn ci run --mode`).
    if event is GithubEvent.PULL_REQUEST and local_replay:
        if TierLabel.CI_FULL in labels:
            return CiTier.FULL
        if TierLabel.CI_TEST in labels:
            return CiTier.TEST
    return CiTier.MINIMAL


def has_widget_label(event: GithubEvent, labels: frozenset[TierLabel]) -> bool:
    return event is GithubEvent.PULL_REQUEST and bool(
        labels & {TierLabel.CI_WIDGET, TierLabel.CI_FULL}
    )


def selects_product_builds(event: GithubEvent, tier: CiTier) -> bool:
    """GEN-047 (forge-ci/ci.yml#799): no product build on a PR, merge group or push.

    A PR reaches a tier above minimal only in a local act replay.
    """
    if event in (GithubEvent.MERGE_GROUP, GithubEvent.PUSH):
        return False
    return event is not GithubEvent.PULL_REQUEST or tier is not CiTier.MINIMAL


def select(  # stringly: edge
    event_name: str,
    payload: Mapping[str, object],
    manual_tier: str = "minimal",
    manual_sha: str = "",
) -> str:
    event = parse_event(event_name)
    parsed = parse_event_mapping(payload)
    parsed_manual = (
        parse_tier(manual_tier) if event is GithubEvent.WORKFLOW_DISPATCH else CiTier.MINIMAL
    )
    return tier_wire(select_tier(event, parsed.pr_labels, parsed_manual, manual_sha))


def diff_base_from_event(event: GithubEvent, parsed: EventPayload) -> str:
    """The commit a PR, merge group, or main push is compared against; empty when none."""
    if event is GithubEvent.PULL_REQUEST:
        return parsed.pr_base_sha
    if event is GithubEvent.MERGE_GROUP:
        return parsed.merge_group_base_sha
    if event is GithubEvent.PUSH:
        before = parsed.push_before
        return "" if not before or set(before) == {"0"} else before
    return ""


def diff_base(event_name: str, payload: Mapping[str, object]) -> str:  # stringly: edge
    """The commit a PR or main push is compared against; empty when none."""
    return diff_base_from_event(parse_event(event_name), parse_event_mapping(payload))


def touches_widget(changed: list[str]) -> bool:
    return any(path.startswith(WIDGET_PATHS) for path in changed)


def changed_files(base: str) -> list[str] | None:
    """Paths changed since `base`; None when the diff cannot be computed."""
    diff = subprocess.run(
        ["git", "diff", "--name-only", f"{base}...HEAD"],
        check=False,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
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


def build_plan_from_event(
    event: GithubEvent,
    parsed: EventPayload,
    *,
    manual_tier: str = "minimal",
    manual_sha: str = "",
    github_sha: str = "",
    widget_selected: bool | None = None,
    local_replay: bool = False,
) -> CiPlan:
    """Compute the complete typed `CiPlan` from an already-parsed `EventPayload`."""
    parsed_manual = (
        parse_tier(manual_tier) if event is GithubEvent.WORKFLOW_DISPATCH else CiTier.MINIMAL
    )
    tier = select_tier(event, parsed.pr_labels, parsed_manual, manual_sha, local_replay)
    product_builds = selects_product_builds(event, tier)
    if widget_selected is None:
        base = diff_base_from_event(event, parsed)
        widget = (
            tier is CiTier.FULL
            or has_widget_label(event, parsed.pr_labels)
            or (bool(base) and selects_widget(base))
        )
    else:
        widget = tier is CiTier.FULL or has_widget_label(event, parsed.pr_labels) or widget_selected
    candidate_sha = resolve_candidate_sha(event, parsed, manual_sha, github_sha)
    return CiPlan(
        tier=tier,
        run_tests=tier in (CiTier.TEST, CiTier.FULL),
        run_full=tier is CiTier.FULL,
        run_cross_check=tier is not CiTier.FULL and product_builds,
        run_widget=widget,
        run_cache_writer=event is GithubEvent.PUSH,
        run_product_builds=product_builds,
        is_pull_request=event is GithubEvent.PULL_REQUEST,
        run_queue_janitor=event is GithubEvent.MERGE_GROUP,
        candidate_sha=candidate_sha,
    )


def build_plan(  # stringly: edge
    event_name: str,
    payload: Mapping[str, object],
    *,
    manual_tier: str = "minimal",
    manual_sha: str = "",
    github_sha: str = "",
    widget_selected: bool | None = None,
    local_replay: bool = False,
) -> CiPlan:
    """Compute the complete typed `CiPlan` for `.github/workflows/ci.yml`."""
    return build_plan_from_event(
        parse_event(event_name),
        parse_event_mapping(payload),
        manual_tier=manual_tier,
        manual_sha=manual_sha,
        github_sha=github_sha,
        widget_selected=widget_selected,
        local_replay=local_replay,
    )


def main(argv: Sequence[str] | None = None) -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--event", required=True)
    parser.add_argument("--payload", type=Path, required=True)
    parser.add_argument("--manual-tier", default="minimal")
    parser.add_argument("--manual-sha", default="")
    parser.add_argument("--github-sha", default="")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--act", default="", help="$ACT; set only by a local act replay")
    args = parser.parse_args(argv)
    parsed = parse_event_payload_json(args.payload.read_text(encoding="utf-8"))
    plan = build_plan_from_event(
        parse_event(args.event),
        parsed,
        manual_tier=args.manual_tier,
        manual_sha=args.manual_sha,
        github_sha=args.github_sha,
        local_replay=args.act == "true",
    )
    with args.output.open("a", encoding="utf-8") as output:
        output.write(f"plan={plan.to_json()}\n")
    print(f"Bosn CI tier: {tier_wire(plan.tier)}; widget lane: {plan.run_widget}")


if __name__ == "__main__":
    main()
