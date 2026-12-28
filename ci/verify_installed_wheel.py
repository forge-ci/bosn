#!/usr/bin/env python3
"""Install one Bosn wheel in an isolated venv and exercise its native surface.

This deliberately runs the installed entry point from outside the checkout.
It is suitable for a locally built wheel as well as the Linux, macOS, and
Windows native-wheel CI lanes:

    python ci/verify_installed_wheel.py dist/bosn-*.whl
"""

from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import textwrap
import time
import zipfile
from enum import Enum
from pathlib import Path
from typing import BinaryIO, NoReturn

sys.path.insert(0, str(Path(__file__).resolve().parent))
import _env as env
from _env import EnvKey

OPENSSL_LIBRARIES = ("libssl", "libcrypto")


class Installer(Enum):
    UV = "uv"
    PIP = "pip"


class SmokePhase(Enum):
    INSPECT_WHEEL = "inspect wheel archive"
    CREATE_VENV = "create isolated virtual environment"
    INSTALL_WHEEL = "install wheel"
    IMPORT_EXTENSION = "import installed extension"
    VERIFY_CLI_VERSION = "verify installed CLI version"
    VERIFY_OFFLINE_DOCTOR = "verify offline doctor"
    START_DAEMON = "start daemon"
    WAIT_FOR_DAEMON = "wait for daemon readiness"
    VERIFY_ONLINE_DOCTOR = "verify online doctor"
    STOP_DAEMON = "stop daemon"
    FORCE_REAP_DAEMON = "force-reap daemon"
    COMPLETE = "complete"


class CliAction(Enum):
    DAEMON_STATUS = "daemon_status"
    DOCTOR = "doctor"
    DAEMON_STOP = "daemon_stop"


class DaemonState(Enum):
    ONLINE = "online"
    READY = "ready"
    UNAVAILABLE = "unavailable"


def parse_installer(raw: Installer | str) -> Installer:  # stringly: edge
    if isinstance(raw, Installer):
        return raw
    for member in Installer:
        if member.value == raw:
            return member
    fail(f"unsupported wheel installer: {raw!r}")


def _parse_action(raw: object) -> CliAction | None:  # stringly: edge
    if not isinstance(raw, str):
        return None
    for member in CliAction:
        if member.value == raw:
            return member
    return None


def _parse_daemon_state(raw: object) -> DaemonState | None:  # stringly: edge
    if not isinstance(raw, str):
        return None
    for member in DaemonState:
        if member.value == raw:
            return member
    return None


def _phase_wire(step: SmokePhase) -> str:  # stringly: edge
    return step.value


# The smoke lane must fail diagnostically rather than leave a platform runner
# occupied forever when a child process or its local IPC transport wedges.
CLI_TIMEOUT_SECONDS = 10
# Doctor prints its report before scanning Docker for unmanaged artifacts. One
# census read may legitimately use its 30-second deadline on Windows.
DOCTOR_TIMEOUT_SECONDS = 45
INSTALL_TIMEOUT_SECONDS = 120
REAP_TIMEOUT_SECONDS = 10


def fail(message: str) -> NoReturn:
    raise AssertionError(message)


def phase(step: SmokePhase) -> None:
    """Emit an immediate, compact CI progress marker."""

    print(f"[wheel-smoke] {_phase_wire(step)}", flush=True)


def tail(value: str | bytes | None, limit: int = 2048) -> str:
    if value is None:
        return ""
    if isinstance(value, bytes):
        value = value.decode(errors="replace")
    return value[-limit:]


def read_output(stream: BinaryIO | None) -> str:
    """Read a temporary binary stream without relying on a child pipe closing."""

    # ``TemporaryFile`` is intentionally passed directly to child processes.
    # On Windows a spawned descendant may retain a pipe handle after the
    # daemon parent exits, which makes ``communicate()`` wait forever.  A
    # regular file lets us inspect diagnostics without that lifecycle edge.
    if stream is None:
        return ""
    stream.seek(0)
    value = stream.read()
    return value.decode(errors="replace") if isinstance(value, bytes) else str(value)


def daemon_detail(
    daemon: subprocess.Popen[bytes] | None,
    daemon_log: BinaryIO | None = None,
) -> str:
    if daemon is None:
        return "not started"
    if daemon.poll() is None:
        return f"still running; log={tail(read_output(daemon_log))!r}"
    return f"exited={daemon.returncode}; log={tail(read_output(daemon_log))!r}"


def timeout_detail(
    error: subprocess.TimeoutExpired,
    *,
    state: Path | None = None,
    daemon: subprocess.Popen[bytes] | None = None,
    daemon_log: BinaryIO | None = None,
) -> str:
    detail = (
        f"command={error.cmd!r}; timeout={error.timeout}s; "
        f"stdout={tail(error.output)!r}; stderr={tail(error.stderr)!r}"
    )
    if state is not None:
        socket_candidate = state / "bosn-rs.sock"
        detail += (
            f"; state={state}; state_exists={state.exists()}; "
            f"state_socket_candidate_length={len(os.fsencode(socket_candidate))}"
        )
    if daemon is not None:
        detail += f"; daemon={daemon_detail(daemon, daemon_log)}"
    return detail


def platform_executable_suffix() -> str:
    return ".exe" if os.name == "nt" else ""


def platform_extension_suffix() -> str:
    """The one extension suffix ABI3 promises across supported Python hosts."""

    # Windows deliberately has no ABI tag in the extension filename: CPython
    # recognizes ``.pyd`` there.  ABI3 is expressed by the wheel tag instead.
    return ".pyd" if os.name == "nt" else ".abi3.so"


def assert_abi3_wheel_tag(wheel: Path, archive: zipfile.ZipFile) -> None:
    """Require both filename and WHEEL metadata to declare cp310-abi3."""

    if wheel.suffix != ".whl":
        fail(f"not a wheel: {wheel}")
    try:
        _distribution, _version, python_tag, abi_tag, platform_tag = wheel.stem.rsplit("-", 4)
    except ValueError:
        fail(f"wheel filename has no Python/ABI/platform tags: {wheel.name}")
    expected = f"cp310-abi3-{platform_tag}"
    if (python_tag, abi_tag) != ("cp310", "abi3") or platform_tag == "any":
        fail(f"wheel filename must declare {expected!r}, got {wheel.name!r}")
    wheel_metadata = [name for name in archive.namelist() if name.endswith(".dist-info/WHEEL")]
    if len(wheel_metadata) != 1:
        fail(f"wheel must contain exactly one dist-info/WHEEL, got {wheel_metadata}")
    tags = {
        line.removeprefix("Tag: ").strip()
        for line in archive.read(wheel_metadata[0]).decode("utf-8").splitlines()
        if line.startswith("Tag: ")
    }
    if expected not in tags:
        fail(f"wheel metadata must declare {expected!r}, got {sorted(tags)}")


def wheel_from_argument(argument: str) -> Path:
    candidates = (
        sorted(Path().glob(argument))
        if any(char in argument for char in "*?[")
        else [Path(argument)]
    )
    if len(candidates) != 1 or not candidates[0].is_file():
        fail(f"expected exactly one wheel, got: {candidates}")
    return candidates[0].resolve()


def assert_platform_wheel_contents(wheel: Path) -> None:
    extension = f"bosn/_native{platform_extension_suffix()}"
    # The CLI is the native binary itself, staged into the wheel's scripts tree
    # (installed onto PATH as `bosn`), not a package-local file behind a Python
    # launcher.
    executable = f".data/scripts/bosn{platform_executable_suffix()}"
    with zipfile.ZipFile(wheel) as archive:
        names = archive.namelist()
        assert_abi3_wheel_tag(wheel, archive)
        cli = next((name for name in names if name.endswith(executable)), None)
        if cli is None:
            fail(f"wheel is missing this platform executable {executable!r}: {names}")
        magic = archive.read(cli)[:4]
        expected_magic = (
            (b"MZ",)
            if os.name == "nt"
            else (b"\xcf\xfa\xed\xfe",)
            if sys.platform == "darwin"
            else (b"\x7fELF",)
        )
        if not magic.startswith(expected_magic):
            fail(f"wheel CLI must be a native binary, got {cli}: {magic!r}")
    # OpenSSL is vendored and statically linked on Linux (#265); macOS and
    # Windows use the system TLS stack.  No wheel ships a shared OpenSSL.
    # Kept in lockstep with ci/verify_cross_wheel.py.
    bundled_openssl = [name for name in names if Path(name).name.startswith(OPENSSL_LIBRARIES)]
    if bundled_openssl:
        fail(f"wheel bundles a shared OpenSSL: {bundled_openssl}")
    if extension not in names:
        fail(f"wheel is missing this platform extension {extension!r}: {names}")


def installed_extension_smoke_script() -> str:
    """Return the isolated interpreter probe for the native extension."""

    expected_extension = "_native" + platform_extension_suffix()
    return textwrap.dedent(
        """
        import importlib.metadata
        import importlib.util
        import json
        import pathlib
        import sys

        import bosn

        origin = pathlib.Path(importlib.util.find_spec("bosn._native").origin)
        assert pathlib.Path(bosn.__file__).resolve().is_relative_to(
            pathlib.Path(sys.prefix).resolve()
        )
        assert origin.name == "__BOSN_EXPECTED_EXTENSION__"
        # The wheel's metadata version (maturin's, from Cargo) against the binary's own.
        # `bosn.__version__` is derived from the binary, so it must agree with both.
        versions = {
            "package_version": importlib.metadata.version("bosn"),
            "native_version": bosn.native_version(),
            "module_version": bosn.__version__,
        }
        print(json.dumps(versions))
        """
    ).replace("__BOSN_EXPECTED_EXTENSION__", expected_extension)


def child_environment(scripts: Path) -> env.EnvMap:
    """Remove checkout/toolchain imports while retaining OS runtime programs."""

    if os.name == "nt":
        system_root = env.get(EnvKey.SYSTEMROOT, r"C:\\Windows")
        runtime_paths = [str(scripts), str(Path(system_root) / "System32"), system_root]
    else:
        runtime_paths = [str(scripts), "/usr/local/bin", "/usr/bin", "/bin"]
    # A reachable Docker engine is neither required nor permitted by this
    # smoke test.  Doctor reports the resulting unavailable engine state.
    return env.child_env(
        remove=(
            EnvKey.PYTHONHOME,
            EnvKey.PYTHONPATH,
            EnvKey.VIRTUAL_ENV,
            EnvKey.CONDA_PREFIX,
            EnvKey.CARGO_HOME,
            EnvKey.RUSTUP_HOME,
        ),
        values={
            EnvKey.PYTHONNOUSERSITE: "1",
            EnvKey.PATH: os.pathsep.join(runtime_paths),
            EnvKey.DOCKER_HOST: "tcp://127.0.0.1:1",
        },
    )


def bootstrap_environment() -> env.EnvMap:
    """Keep venv and uv isolated from a caller's Python environment too."""

    return env.child_env(
        remove=(
            EnvKey.PYTHONHOME,
            EnvKey.PYTHONPATH,
            EnvKey.VIRTUAL_ENV,
            EnvKey.CONDA_PREFIX,
        ),
        values={EnvKey.PYTHONNOUSERSITE: "1"},
    )


def run(
    command: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    check: bool = True,
    timeout: int = CLI_TIMEOUT_SECONDS,
    state: Path | None = None,
    daemon: subprocess.Popen[bytes] | None = None,
    daemon_log: BinaryIO | None = None,
) -> subprocess.CompletedProcess[str]:
    # Native doctor/daemon paths still spawn processes; keep Windows waits bounded.
    # Do not use PIPE here.  A process which launches another process can
    # leave a pipe write handle alive on Windows after its own exit, defeating
    # subprocess.run(timeout=...) during its implicit communicate() cleanup.
    # File-backed output gives the same diagnostics while wait() remains
    # bounded by the direct child alone.
    with tempfile.TemporaryFile(mode="w+b") as stdout, tempfile.TemporaryFile(mode="w+b") as stderr:
        process = subprocess.Popen(
            command,
            cwd=cwd,
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=stdout,
            stderr=stderr,
        )
        try:
            returncode = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                process.kill()
            except ProcessLookupError:
                # A process may win the race between wait's timeout and kill.
                pass
            try:
                process.wait(timeout=REAP_TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired:
                fail(
                    "installed-wheel command could not be reaped: "
                    f"command={command!r}; timeout={timeout}s; "
                    f"stdout={tail(read_output(stdout))!r}; stderr={tail(read_output(stderr))!r}; "
                    f"daemon={daemon_detail(daemon, daemon_log)}"
                )
            error = subprocess.TimeoutExpired(
                command, timeout, read_output(stdout), read_output(stderr)
            )
            fail(
                "installed-wheel command timed out: "
                f"{timeout_detail(error, state=state, daemon=daemon, daemon_log=daemon_log)}"
            )
        output = read_output(stdout)
        error_output = read_output(stderr)
    completed = subprocess.CompletedProcess(command, returncode, output, error_output)
    if check and returncode != 0:
        fail(
            "installed-wheel command failed: "
            f"command={command!r}; exit={returncode}; "
            f"stdout={tail(output)!r}; stderr={tail(error_output)!r}"
        )
    return completed


def json_output(  # stringly: edge
    command: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    state: Path | None = None,
    daemon: subprocess.Popen[bytes] | None = None,
    daemon_log: BinaryIO | None = None,
    timeout: int = CLI_TIMEOUT_SECONDS,
) -> dict[str, object]:
    result = run(
        command,
        cwd=cwd,
        env=env,
        state=state,
        daemon=daemon,
        daemon_log=daemon_log,
        timeout=timeout,
    )
    try:
        value = json.loads(result.stdout)
    except json.JSONDecodeError as error:
        fail(f"{command!r} did not emit JSON: {result.stdout!r} ({error})")
    if not isinstance(value, dict):
        fail(f"{command!r} emitted a non-object JSON value: {value!r}")
    return value


def doctor_json_output(  # stringly: edge
    command: list[str],
    *,
    cwd: Path,
    env: dict[str, str],
    state: Path | None = None,
    daemon: subprocess.Popen[bytes] | None = None,
    daemon_log: BinaryIO | None = None,
) -> dict[str, object]:
    return json_output(
        command,
        cwd=cwd,
        env=env,
        state=state,
        daemon=daemon,
        daemon_log=daemon_log,
        timeout=DOCTOR_TIMEOUT_SECONDS,
    )


def wait_for_daemon(
    cli: Path,
    state: Path,
    *,
    cwd: Path,
    env: dict[str, str],
    daemon: subprocess.Popen[bytes],
    daemon_log: BinaryIO,
) -> None:
    deadline = time.monotonic() + 10
    last_status = "no status request was attempted"
    while time.monotonic() < deadline:
        if daemon.poll() is not None:
            fail(
                f"installed daemon exited early ({daemon.returncode}): "
                f"{daemon_detail(daemon, daemon_log)}"
            )
        try:
            status = run(
                [str(cli), "daemon", "status", "--state-dir", str(state), "--json"],
                cwd=cwd,
                env=env,
                check=False,
                state=state,
                daemon=daemon,
                daemon_log=daemon_log,
            )
        except AssertionError as error:
            fail(f"installed daemon readiness probe failed: {error}")
        last_status = (
            f"exit={status.returncode}, stdout={status.stdout[-512:]!r}, "
            f"stderr={status.stderr[-512:]!r}"
        )
        if status.returncode == 0:
            value = json.loads(status.stdout)
            if (
                _parse_action(value.get("action")) is CliAction.DAEMON_STATUS
                and _parse_daemon_state(value.get("daemon")) is DaemonState.ONLINE
            ):
                return
        time.sleep(0.05)
    detail = daemon_detail(daemon, daemon_log)
    socket_candidate = state / "bosn-rs.sock"
    fail(
        "installed daemon did not become ready; "
        f"daemon={detail}; "
        f"state_socket_candidate_length={len(os.fsencode(socket_candidate))}; "
        f"last_status={last_status}"
    )


def install_command(installer: Installer | str, *, python: Path, wheel: Path) -> list[str]:
    """Build the wheel install command for the selected installer.

    ``uv`` is the normal path.  ``pip`` exists for the macOS Recovery guest
    (issue #252), which has neither uv nor network: the running interpreter's
    own pip installs into the venv offline, so the wheel in the payload is the
    only thing that can be installed.
    """

    selected = parse_installer(installer)
    if selected is Installer.PIP:
        # ``--python`` is a global pip option and must precede the ``install``
        # subcommand; placed after it, pip exits with "The --python option must
        # be placed before the pip subcommand name".
        return [
            sys.executable,
            "-m",
            "pip",
            "--python",
            str(python),
            "install",
            "--no-index",
            "--no-deps",
            str(wheel),
        ]
    uv = shutil.which("uv")
    if uv is None:
        fail("uv is required to install the wheel")
    return [uv, "pip", "install", "--python", str(python), "--no-deps", str(wheel)]


def verify_installed_wheel(wheel: Path, installer: Installer | str = Installer.UV) -> None:  # noqa: C901
    selected = parse_installer(installer)
    phase(SmokePhase.INSPECT_WHEEL)
    assert_platform_wheel_contents(wheel)

    with tempfile.TemporaryDirectory(prefix="bosn-wheel-smoke-") as temporary:
        root = Path(temporary)
        environment = root / "environment"
        workdir = root / "outside-checkout"
        # Native transport::socket_path handles long state paths with a private hashed endpoint.
        state = root / "state"
        workdir.mkdir()
        phase(SmokePhase.CREATE_VENV)
        # pip mode installs with the outer interpreter's pip, so the venv does
        # not need ensurepip (Recovery has no network for a bootstrap either).
        venv_command = [sys.executable, "-m", "venv", str(environment)]
        if selected is Installer.PIP:
            venv_command.append("--without-pip")
        run(
            venv_command,
            cwd=root,
            env=bootstrap_environment(),
            timeout=INSTALL_TIMEOUT_SECONDS,
        )
        python = environment / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        scripts = environment / ("Scripts" if os.name == "nt" else "bin")
        child_env = child_environment(scripts)
        phase(SmokePhase.INSTALL_WHEEL)
        run(
            install_command(selected, python=python, wheel=wheel),
            cwd=root,
            env=child_env,
            timeout=INSTALL_TIMEOUT_SECONDS,
        )
        phase(SmokePhase.IMPORT_EXTENSION)
        imported = run(
            [
                str(python),
                "-c",
                installed_extension_smoke_script(),
            ],
            cwd=workdir,
            env=child_env,
        )
        versions = json.loads(imported.stdout)
        if len(set(versions.values())) != 1:
            fail(f"Python and native versions differ: {versions}")

        cli = scripts / f"bosn{platform_executable_suffix()}"
        phase(SmokePhase.VERIFY_CLI_VERSION)
        version = run([str(cli), "--version"], cwd=workdir, env=child_env)
        if version.stdout != f"bosn {versions['package_version']}\n":
            fail(f"installed CLI reported an unexpected version: {version.stdout!r}")

        phase(SmokePhase.VERIFY_OFFLINE_DOCTOR)
        offline_doctor = doctor_json_output(
            [str(cli), "doctor", "--state-dir", str(state), "--json"], cwd=workdir, env=child_env
        )
        if (
            _parse_action(offline_doctor.get("action")) is not CliAction.DOCTOR
            or _parse_daemon_state(offline_doctor.get("daemon")) is not DaemonState.UNAVAILABLE
        ):
            fail(f"doctor did not report a missing daemon: {offline_doctor}")
        if state.exists():
            fail("doctor initialized daemon state")

        phase(SmokePhase.START_DAEMON)
        # Keep daemon diagnostics in a real file rather than a PIPE.  See
        # ``run``: inherited Windows pipe handles can otherwise make the
        # verifier's final communicate() wait unbounded.
        with tempfile.TemporaryFile(mode="w+b") as daemon_log:
            daemon = subprocess.Popen(
                [str(cli), "daemon", "serve", "--state-dir", str(state)],
                cwd=workdir,
                env=child_env,
                stdin=subprocess.DEVNULL,
                stdout=daemon_log,
                stderr=subprocess.STDOUT,
            )
            try:
                phase(SmokePhase.WAIT_FOR_DAEMON)
                wait_for_daemon(
                    cli,
                    state,
                    cwd=workdir,
                    env=child_env,
                    daemon=daemon,
                    daemon_log=daemon_log,
                )
                phase(SmokePhase.VERIFY_ONLINE_DOCTOR)
                doctor = doctor_json_output(
                    [str(cli), "doctor", "--state-dir", str(state), "--json"],
                    cwd=workdir,
                    env=child_env,
                    state=state,
                    daemon=daemon,
                    daemon_log=daemon_log,
                )
                if (
                    _parse_action(doctor.get("action")) is not CliAction.DOCTOR
                    or _parse_daemon_state(doctor.get("daemon")) is not DaemonState.READY
                ):
                    fail(f"doctor did not inspect the installed daemon: {doctor}")
                phase(SmokePhase.STOP_DAEMON)
                stopped = json_output(
                    [str(cli), "daemon", "stop", "--state-dir", str(state), "--json"],
                    cwd=workdir,
                    env=child_env,
                    state=state,
                    daemon=daemon,
                    daemon_log=daemon_log,
                )
                if (
                    _parse_action(stopped.get("action")) is not CliAction.DAEMON_STOP
                    or stopped.get("stopped") is not True
                ):
                    fail(f"installed daemon did not stop cleanly: {stopped}")
                # Reap the real native daemon started by this smoke, including on Windows.
                try:
                    daemon_exit = daemon.wait(timeout=REAP_TIMEOUT_SECONDS)
                except subprocess.TimeoutExpired:
                    fail(
                        "installed daemon did not exit after a successful stop request: "
                        f"{daemon_detail(daemon, daemon_log)}"
                    )
                if daemon_exit != 0:
                    fail(
                        "installed daemon failed while stopping: "
                        f"{daemon_detail(daemon, daemon_log)}"
                    )
            finally:
                # A failed smoke must also stop and reap its native daemon before venv cleanup.
                if daemon.poll() is None:
                    phase(SmokePhase.FORCE_REAP_DAEMON)
                    try:
                        daemon.kill()
                    except ProcessLookupError:
                        pass
                    try:
                        daemon.wait(timeout=REAP_TIMEOUT_SECONDS)
                    except subprocess.TimeoutExpired:
                        fail(
                            "installed daemon could not be reaped: "
                            f"{daemon_detail(daemon, daemon_log)}"
                        )
        phase(SmokePhase.COMPLETE)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "wheel", help="wheel path, or a shell-style path relative to the current directory"
    )
    parser.add_argument(
        "--installer",
        choices=("uv", "pip"),
        default="uv",
        help="uv (default) or the running interpreter's pip, offline (Recovery guest)",
    )
    arguments = parser.parse_args()
    verify_installed_wheel(wheel_from_argument(arguments.wheel), installer=arguments.installer)


if __name__ == "__main__":
    main()
