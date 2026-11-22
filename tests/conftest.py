"""Shared test isolation for the native Bosn boundary."""

from __future__ import annotations

import os

import pytest

# forge-ci/ci.yml GATE-005 (bosn#361): the suite runs in test mode
# (BOSN_TESTING=1, inherited by every process a test starts). Unit tests run
# anywhere, the developer host included. Anything that starts the bosn CLI, a
# daemon or Docker runs only in CI (CI=true: GitHub runners and act), a Docker
# container (a bosn task) or the isolated image (docker/test.Dockerfile sets
# BOSN_TEST_ISOLATED); the native code enforces it (bosn_engine::test_runtime)
# and `require_isolated_runtime` does for tests that call Docker directly. The
# Rust suite runs the same way through ci/test_guard.sh.
TESTING_ENV = "BOSN_TESTING"
ISOLATION_MARKER = "BOSN_TEST_ISOLATED"
os.environ[TESTING_ENV] = "1"


def isolated_runtime() -> bool:
    """CI, a container, or the isolated test image."""

    return (
        os.environ.get("CI", "").lower() == "true"
        or bool(os.environ.get(ISOLATION_MARKER))
        or os.path.exists("/.dockerenv")
        or os.path.exists("/run/.containerenv")
    )


def require_isolated_runtime(what: str) -> None:
    """Fail a test that would `what` (run Docker, the CLI) on a bare host."""

    if not isolated_runtime():
        pytest.fail(
            f"this test tried to {what} outside CI, Docker or a bosn task; run it "
            "with `bosn run --task test` (or ci-lint local-gate run). Unit tests run "
            "anywhere.",
            pytrace=False,
        )


@pytest.fixture(autouse=True)
def isolated_state_dir(
    tmp_path_factory: pytest.TempPathFactory, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Never let a client test select the developer's Bosn state directory."""

    state_dir = tmp_path_factory.mktemp("bosn-state")
    monkeypatch.setenv("BOSN_STATE_DIR", str(state_dir))
    monkeypatch.delenv("BOSN_PORT", raising=False)
