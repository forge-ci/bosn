"""The local gate uses the shared CI tool and source workflow checks. Isolation guards
refuse a bare host and the isolated image sets the marker, and every CI job
waits for the verify job."""

from __future__ import annotations

import re
import shlex
from pathlib import Path

import tomllib
import yaml

ROOT = Path(__file__).resolve().parent.parent

GATE = tomllib.loads((ROOT / "local-gate.toml").read_text(encoding="utf-8"))["gate"]
WORKFLOW = yaml.safe_load((ROOT / ".github" / "workflows" / "ci.yml").read_text(encoding="utf-8"))


LINT_WORDS = (
    "clippy",
    "cargo fmt",
    "dylint",
    "ruff",
    "basedpyright",
    "pyrighter",
    "soldr lint",
    "./lint",
    "ci/lint.py",
)


def test_lint_never_runs_under_bosn() -> None:
    """Lint never runs under bosn; soldr lint only.

    The host lint and compile lanes use soldr. No bosn task lints.
    """
    for name, lane in GATE["lanes"].items():
        command = lane["run"]
        tool, action = command[1:3]
        if tool == "lint":
            assert "--check" in command, name
            if name == "lint":
                # Unified workspace lint must NOT pass `rust` subcommand, which
                # skips `[workspace.metadata.soldr.lint]` `python` steps (#775).
                assert action != "rust", name
        else:
            assert tool == "cargo" and action in ("check", "test"), name
            if action == "test":
                assert "--no-run" in command, name
        assert "bosn" not in lane["tools"] and command[0] == "soldr", name
    assert GATE["run"] == GATE["lanes"]["lint"]["run"]
    bosn = tomllib.loads((ROOT / "bosn.toml").read_text(encoding="utf-8"))
    for name, task in bosn["task"].items():
        assert "lint" not in name, name
        assert not any(word in task["cmd"] for word in LINT_WORDS), name


def test_soldr_manages_task_and_ci_parallelism_and_caching() -> None:
    tasks = tomllib.loads((ROOT / "bosn.toml").read_text(encoding="utf-8"))["task"]
    assert "soldr cargo test -p bosn-engine --test native_process" in tasks["daemon-test"]["cmd"]
    commands = {name: task["cmd"] for name, task in tasks.items()}
    commands["ci"] = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
    override = re.compile(
        r"\b(?:NEXTEST_TEST_THREADS|RUST_TEST_THREADS|CARGO_BUILD_JOBS)\b"
        r"|\bsoldr\s+[^&;|]*?(?<!\S)(?:--jobs\b|-j\d*\b|--test-threads\b|--no-cache\b)"
        r"|-Z\s*threads\b"
    )
    for name, command in commands.items():
        for line in command.splitlines():
            if not line.lstrip().startswith("#"):
                assert not override.search(line), (name, line)


def test_the_push_attests_validation_without_test_execution() -> None:
    """GATE-019: no test gate, no test lane, no replay; CI runs the tests."""
    assert "replay" not in GATE
    definition = yaml.safe_load((ROOT / "ci-attestations.yml").read_text(encoding="utf-8"))
    assert all(not path.endswith("/test") for path in definition["gates"])
    assert list(definition["jobs"]) == ["ci.yml:lint"]
    assert definition["lanes"] == {"lint": {"stage": "lint", "run": ["python3", "ci/push_gate.py"]}}
    push = (ROOT / "push").read_text(encoding="utf-8")
    assert '"prooft", "--push", *forwarded' in push
    for flag in ("--test", "--no-lint"):
        assert flag not in push, flag


def test_the_remote_lint_job_runs_the_host_lint_lanes() -> None:
    """GATE-001: the remote `lint` job runs each host lint lane's command, and
    the root `soldr lint` extras carry the Python guards."""
    lint = WORKFLOW["jobs"]["lint"]
    commands = " ".join(" ".join(step.get("run", "").split()) for step in lint["steps"])
    for name, lane in GATE["lanes"].items():
        assert shlex.join(lane["run"]) in commands, name
    root = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
    lint_meta = root["workspace"]["metadata"]["soldr"]["lint"]
    assert {"fmt", "clippy", "python"} <= set(lint_meta["steps"])
    extra = [shlex.join(cmd) for cmd in lint_meta["extra"]]
    assert any("ci/lint.py --no-soldr" in cmd for cmd in extra)
    # `ci-lint local-gate run` checks the shared policy itself.
    assert not any("ci-lint" in cmd for cmd in extra)
    assert not any(cmd.startswith("soldr") for cmd in extra), "an extra may not re-enter soldr"
    # Standalone ruff/basedpyright/clippy must never appear outside `soldr lint` (#775).
    for forbidden in ("ruff", "basedpyright", "clippy"):
        assert not any(forbidden in cmd for cmd in extra), forbidden
    linux = [step.get("run", "") for step in WORKFLOW["jobs"]["linux"]["steps"]]
    assert "./test" in linux
    definition = yaml.safe_load((ROOT / "ci-attestations.yml").read_text(encoding="utf-8"))
    assert set(definition["jobs"]["ci.yml:lint"]) == {
        path for path, gate in definition["gates"].items() if gate["lane"] in GATE["lanes"]
    }


def test_the_isolation_guards_refuse_a_bare_host_and_the_image_lifts_them() -> None:
    assert "isolation" not in GATE, "the lint-only gate runs no tests (GATE-019)"
    marker = "BOSN_TEST_ISOLATED"
    for guard in (ROOT / "tests" / "conftest.py", ROOT / "ci" / "test_guard.sh"):
        text = guard.read_text(encoding="utf-8")
        assert marker in text and ('"CI"' in text or "CI:-" in text), guard
    assert f"ENV {marker}=1" in (ROOT / "docker" / "test.Dockerfile").read_text(encoding="utf-8")
    assert 'runner = "ci/test_guard.sh"' in (ROOT / ".cargo" / "config.toml").read_text(
        encoding="utf-8"
    )
    bosn = tomllib.loads((ROOT / "bosn.toml").read_text(encoding="utf-8"))
    for task in ("test", "rust-test"):
        assert bosn["task"][task]["stack"] == "test", task


def test_every_ci_job_waits_for_the_verify_job() -> None:
    jobs = WORKFLOW["jobs"]
    assert "if" not in jobs["verify"], "the verify job always runs (GATE-002)"

    def needs(job: str) -> list[str]:
        value = jobs[job].get("needs", [])
        return [value] if isinstance(value, str) else list(value)

    def reaches_verify(job: str) -> bool:
        return job == "verify" or any(reaches_verify(parent) for parent in needs(job))

    exempt = set(GATE.get("verify-exempt", []))
    assert [job for job in jobs if job not in exempt and not reaches_verify(job)] == []
    assert all("needs" not in jobs[job] for job in exempt), "exempt jobs wait on nothing"


def test_every_trusted_skip_maps_to_attested_gates_and_is_wired() -> None:
    definition = yaml.safe_load((ROOT / "ci-attestations.yml").read_text(encoding="utf-8"))
    lanes = set(GATE["lanes"])
    assert {gate["lane"] for gate in definition["gates"].values()} <= lanes
    skip = GATE["trust"]["skip"]
    assert sorted(definition["jobs"]) == sorted(skip), "skip exactly the mapped jobs"
    for ref in skip:
        gates = definition["jobs"][ref]
        assert gates and set(gates) <= set(definition["gates"]), ref
        covered = set(GATE["trust"]["covered-by"][ref])
        assert {definition["gates"][gate]["lane"] for gate in gates} <= covered, ref
        job = WORKFLOW["jobs"][ref.split(":", 1)[1]]
        assert f"needs.verify.outputs.skip_{ref.split(':', 1)[1]} != 'true'" in job["if"], ref


def test_ci_verifies_with_the_ci_lint_the_gate_runs() -> None:
    pin = next(
        step["with"]["ref"]
        for step in WORKFLOW["jobs"]["verify"]["steps"]
        if step.get("with", {}).get("repository") == "forge-ci/ci.yml"
    )
    checkout = next(
        step
        for step in WORKFLOW["jobs"]["verify"]["steps"]
        if step.get("with", {}).get("repository") == "forge-ci/ci.yml"
    )
    assert checkout["with"]["ref"] == pin
    assert pin in (ROOT / "local-gate.toml").read_text(encoding="utf-8")


def test_every_build_carries_tokio_unstable() -> None:
    """Fleet rule RUST-042: Cargo does not merge rustflags sources, so each one
    this repository sets starts with `--cfg tokio_unstable`."""
    config = tomllib.loads((ROOT / ".cargo" / "config.toml").read_text(encoding="utf-8"))
    lead = ["--cfg", "tokio_unstable"]
    assert config["build"]["rustflags"][:2] == lead
    for name, table in config.get("target", {}).items():
        if "rustflags" in table:
            assert table["rustflags"][:2] == lead, name
