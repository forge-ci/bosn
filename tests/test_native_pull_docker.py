"""Opt-in live-Docker proof of `bosn pull` (#955): bring in, repeat, hand over, evict.

The image is tiny and must be absent when the test starts, so nobody else's copy is touched.
"""

from __future__ import annotations

import json
import subprocess
from collections.abc import Iterator
from pathlib import Path

import pytest

import _env as env
from _env import EnvKey
from native_binary import native_binary

pytestmark = [
    pytest.mark.docker,
    pytest.mark.slow,
    pytest.mark.skipif(
        not env.flag(EnvKey.BOSN_RUN_LIVE_DOCKER),
        reason="set BOSN_RUN_LIVE_DOCKER=1 to run the real Docker acceptance",
    ),
]

IMAGE = "registry.k8s.io/pause:3.9"
EXTRA = "bosn-pull-test:mine"


def run(*command: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command, text=True, encoding="utf-8", errors="replace", capture_output=True, timeout=180
    )


def present(reference: str = IMAGE) -> bool:
    return run("docker", "image", "inspect", reference).returncode == 0


@pytest.fixture
def state(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> Iterator[Path]:
    if present():
        pytest.skip(f"{IMAGE} is already on this machine")
    # An applied pass also reclaims for registries the machine catalog calls abandoned. An empty
    # catalog of our own keeps this test away from everybody else's objects.
    for key in (EnvKey.XDG_STATE_HOME, EnvKey.LOCALAPPDATA):
        monkeypatch.setenv(key.value, str(tmp_path / "machine"))
    state = tmp_path / "state"
    state.mkdir(mode=0o700)
    # The test collects explicitly.
    (state / "retention.toml").write_text("auto_retention = false\n", encoding="utf-8")
    try:
        yield state
    finally:
        run(str(native_binary()), "daemon", "stop", "--state-dir", str(state))
        run("docker", "rmi", EXTRA)
        run("docker", "rmi", IMAGE)


def pull(state: Path) -> str:
    result = run(str(native_binary()), "pull", IMAGE, "--state-dir", str(state), "--json")
    assert result.returncode == 0, result.stderr
    receipt = json.loads(result.stdout)
    assert receipt["reference"] == IMAGE
    assert receipt["digest"].startswith("sha256:")
    return receipt["ownership"]


def collect(state: Path) -> None:
    """One pass over this state directory's images, with their gate at zero."""
    year = str(365 * 24 * 3600)
    gates = ["--container-ttl-secs", year, "--volume-ttl-secs", year, "--image-ttl-secs", "0"]
    scope = ["--state-dir", str(state), *gates, "--apply", "--yes"]
    result = run(str(native_binary()), "gc", "owned", *scope)
    assert result.returncode == 0, result.stdout + result.stderr


def test_an_image_bosn_brought_is_evicted_and_one_it_did_not_is_kept(state: Path) -> None:
    assert pull(state) == "owned"
    assert pull(state) == "owned"
    collect(state)
    assert not present()

    assert run("docker", "pull", IMAGE).returncode == 0
    assert pull(state) == "preexisting"
    collect(state)
    assert present()


def test_a_name_someone_adds_releases_the_image(state: Path) -> None:
    assert pull(state) == "owned"
    assert run("docker", "tag", IMAGE, EXTRA).returncode == 0
    collect(state)
    assert present()
    assert pull(state) == "preexisting"
    assert run("docker", "rmi", EXTRA).returncode == 0
    assert pull(state) == "preexisting"
    collect(state)
    assert present()
