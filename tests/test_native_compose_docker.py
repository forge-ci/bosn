"""Opt-in live-Docker proof of `bosn compose` (#931): one project, end to end.

Everything goes through the installed `bosn` command. Docker is used directly only to look at
what is left behind, always by the ownership labels of this test's own registry.
"""

from __future__ import annotations

import os
import shutil
import signal
import subprocess
import time
from collections.abc import Callable, Iterator
from pathlib import Path

import pytest

from native_binary import native_binary

LIVE = os.environ.get("BOSN_RUN_LIVE_DOCKER") == "1"
pytestmark = [
    pytest.mark.docker,
    pytest.mark.slow,
    pytest.mark.skipif(
        not LIVE, reason="set BOSN_RUN_LIVE_DOCKER=1 to run the real Docker acceptance"
    ),
]

# Runs until stopped, and stops at once when asked.
LINGER = "trap 'exit 0' TERM; sleep 300 & wait"
FIXTURE = Path(__file__).parent / "fixtures" / "compose_project"
KIND = "com.zackees.bosn.kind"
WORKSPACE = "com.zackees.bosn.workspace"
PROJECT = "com.zackees.bosn.compose.project"
LISTS = {
    "container": ["ps", "-a", "-q"],
    "network": ["network", "ls", "-q"],
    "volume": ["volume", "ls", "-q"],
}


def docker(*arguments: str) -> str:
    result = subprocess.run(
        ["docker", *arguments],
        check=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        capture_output=True,
        timeout=60,
    )
    return result.stdout.strip()


def wait_until(what: str, ready: Callable[[], bool], seconds: float = 60) -> None:
    deadline = time.monotonic() + seconds
    while not ready():
        assert time.monotonic() < deadline, f"timed out waiting until {what}"
        time.sleep(0.2)


class Checkout:
    """A private copy of the fixture with its own daemon state directory."""

    def __init__(self, root: Path) -> None:
        self.directory = root / "checkout"
        self.state = root / "state"
        shutil.copytree(FIXTURE, self.directory)

    def command(self, verb: str, *arguments: str) -> list[str]:
        file = str(self.directory / "compose.yaml")
        state = ["--state-dir", str(self.state)]
        return [str(native_binary()), "compose", verb, "--file", file, *state, *arguments]

    def bosn(self, verb: str, *arguments: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            self.command(verb, *arguments),
            text=True,
            encoding="utf-8",
            errors="replace",
            capture_output=True,
            timeout=300,
        )

    def start(self, verb: str, *arguments: str) -> subprocess.Popen[bytes]:
        return subprocess.Popen(
            self.command(verb, *arguments),
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def objects(self, kind: str, *filters: str) -> list[str]:
        """This checkout's objects of one kind, found by ownership labels alone."""
        labels = [f"label={KIND}={kind}", f"label={WORKSPACE}={self.directory.resolve()}"]
        arguments = [part for value in [*labels, *filters] for part in ("--filter", value)]
        return docker(*LISTS[kind], *arguments).split()

    def running(self, service: str) -> bool:
        member = f"label=com.zackees.bosn.compose.member={service}"
        return bool(self.objects("container", member, "status=running"))

    def daemon_pid(self) -> int:
        needle = str(self.state / "daemon" / "bosn-daemon")
        for entry in Path("/proc").iterdir():
            if entry.name.isdigit():
                try:
                    command = (entry / "cmdline").read_bytes().split(b"\0")
                except OSError:
                    continue
                if command[0].decode() == needle:
                    return int(entry.name)
        raise AssertionError("no daemon is running for this checkout")

    def assert_clean(self) -> None:
        assert self.objects("container") == []
        assert self.objects("network") == []


@pytest.fixture
def checkout(tmp_path: Path) -> Iterator[Checkout]:
    project = Checkout(tmp_path)
    yield project
    for name in ("one", "two", "checkout"):
        project.bosn("down", "--project", name, "--volumes")
    stop = [str(native_binary()), "daemon", "stop", "--state-dir", str(project.state)]
    subprocess.run(stop, capture_output=True, timeout=60)
    leftovers = {kind: project.objects(kind) for kind in LISTS}
    assert leftovers == {"container": [], "network": [], "volume": []}


def test_a_run_returns_the_service_status_and_leaves_only_volumes(checkout: Checkout) -> None:
    passed = checkout.bosn("run", "tests")
    assert passed.returncode == 0, passed.stderr
    assert passed.stdout == "both services answered\n"
    checkout.assert_clean()
    (volume,) = checkout.objects("volume")

    failed = checkout.bosn("run", "tests", "--", "echo to-stdout; exit 7")
    assert failed.returncode == 7, failed.stderr
    assert failed.stdout == "to-stdout\n"
    checkout.assert_clean()
    assert checkout.objects("volume") == [volume], "a named volume is reused"

    down = checkout.bosn("down", "--volumes")
    assert down.returncode == 0, down.stderr
    assert checkout.objects("volume") == []


def test_every_container_yields_the_cpu(checkout: Checkout) -> None:
    up = checkout.bosn("up", "--detach")
    assert up.returncode == 0, up.stderr
    # The one-off service is part of the project too, so it ran and may have exited.
    containers = checkout.objects("container")
    assert len(containers) == 3
    weights = docker("inspect", "--format", "{{.HostConfig.CpuShares}}", *containers)
    assert weights.split() == ["256"] * 3
    refused = checkout.bosn("run", "tests")
    assert refused.returncode == 1 and "is up" in refused.stderr
    assert checkout.running("db"), "a refused run leaves the project alone"
    assert checkout.bosn("down").returncode == 0
    checkout.assert_clean()
    assert len(checkout.objects("volume")) == 1


@pytest.mark.parametrize("during", ["db", "tests"])
def test_a_killed_client_leaves_nothing_running(checkout: Checkout, during: str) -> None:
    client = checkout.start("run", "tests", "--", LINGER)
    wait_until(f"{during} runs", lambda: checkout.running(during))
    client.send_signal(signal.SIGKILL)
    client.wait()
    wait_until("the project is gone", lambda: checkout.objects("container") == [])
    wait_until("its network is gone", lambda: checkout.objects("network") == [])


def test_a_killed_daemon_is_cleaned_up_by_the_next(checkout: Checkout) -> None:
    client = checkout.start("run", "tests", "--", LINGER)
    wait_until("db runs", lambda: checkout.running("db"))
    os.kill(checkout.daemon_pid(), signal.SIGKILL)
    client.kill()
    client.wait()
    assert checkout.objects("container") and checkout.objects("network")
    # Any command starts the next daemon; this one touches a different project.
    assert checkout.bosn("down", "--project", "two").returncode == 0
    wait_until("the project is gone", lambda: checkout.objects("container") == [])
    wait_until("its network is gone", lambda: checkout.objects("network") == [])


def test_two_projects_of_one_file_share_nothing(checkout: Checkout) -> None:
    assert checkout.bosn("up", "--detach", "--project", "one").returncode == 0
    ran = checkout.bosn("run", "--project", "two", "tests")
    assert ran.returncode == 0, ran.stderr
    template = "{{index .Config.Labels " + f'"{PROJECT}"' + "}}"
    left = docker("inspect", "--format", template, *checkout.objects("container")).split()
    assert len(left) == 3 and len(set(left)) == 1
    assert len(checkout.objects("network")) == 1
    assert len(checkout.objects("volume")) == 2
    assert checkout.running("db") and checkout.running("app")


def test_a_manifest_task_runs_a_compose_service(checkout: Checkout) -> None:
    manifest = checkout.directory / "bosn.toml"
    manifest.write_text("[task.e2e]\ncompose = 'compose.yaml'\nservice = 'tests'\n")
    state = ["--state-dir", str(checkout.state)]
    command = [str(native_binary()), "run", "--task", "e2e", "--manifest", str(manifest), *state]
    ran = subprocess.run(
        command, text=True, encoding="utf-8", errors="replace", capture_output=True, timeout=300
    )
    assert ran.returncode == 0, ran.stderr
    assert ran.stdout == "both services answered\n"
    ran = subprocess.run([*command, "--", "exit 9"], capture_output=True, timeout=300)
    assert ran.returncode == 9
    checkout.assert_clean()
