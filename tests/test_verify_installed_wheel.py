"""Regression coverage for the native wheel ABI3 archive contract."""

from __future__ import annotations

import sys
import zipfile
from pathlib import Path

import pytest

from elf_fixture import elf64

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ci"))
import verify_installed_wheel as verifier


def write_windows_wheel(path: Path, *, tag: str) -> None:
    with zipfile.ZipFile(path, "w") as wheel:
        wheel.writestr("bosn/_native.pyd", b"native-dll")
        wheel.writestr("bosn-0.1.3.data/scripts/bosn.exe", b"MZnative-cli")
        wheel.writestr("bosn-0.1.3.dist-info/WHEEL", f"Wheel-Version: 1.0\nTag: {tag}\n")


def test_windows_pyd_is_accepted_only_when_the_wheel_tag_is_abi3(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    wheel = tmp_path / "bosn-0.1.3-cp310-abi3-win_amd64.whl"
    write_windows_wheel(wheel, tag="cp310-abi3-win_amd64")
    monkeypatch.setattr(verifier.os, "name", "nt")

    verifier.assert_platform_wheel_contents(wheel)


def test_windows_pyd_rejects_non_abi3_wheel_tag(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    wheel = tmp_path / "bosn-0.1.3-cp311-cp311-win_amd64.whl"
    write_windows_wheel(wheel, tag="cp311-cp311-win_amd64")
    monkeypatch.setattr(verifier.os, "name", "nt")

    with pytest.raises(AssertionError, match="cp310-abi3"):
        verifier.assert_platform_wheel_contents(wheel)


def test_pip_installer_is_offline_and_targets_the_venv_interpreter(tmp_path: Path) -> None:
    """The Recovery guest has no uv and no network; pip must install from the payload only."""

    python = tmp_path / "environment" / "bin" / "python"
    wheel = tmp_path / "bosn-0.1.3-cp310-abi3-macosx_10_12_x86_64.whl"
    command = verifier.install_command("pip", python=python, wheel=wheel)
    assert command[:3] == [sys.executable, "-m", "pip"]
    assert "--no-index" in command and "--no-deps" in command
    assert command[command.index("--python") + 1] == str(python)
    # --python is a global option: it must come before the install subcommand,
    # or pip refuses it.
    assert command.index("--python") < command.index("install")
    assert command[-1] == str(wheel)


def test_uv_installer_requires_uv_on_path(monkeypatch: pytest.MonkeyPatch, tmp_path: Path) -> None:
    monkeypatch.setattr(verifier.shutil, "which", lambda _name: None)
    with pytest.raises(AssertionError, match="uv is required"):
        verifier.install_command("uv", python=tmp_path / "python", wheel=tmp_path / "w.whl")


@pytest.mark.parametrize(
    ("os_name", "expected_extension"),
    [("nt", "_native.pyd"), ("posix", "_native.abi3.so")],
)
def test_inline_smoke_script_uses_the_platform_extension_contract(
    monkeypatch: pytest.MonkeyPatch, os_name: str, expected_extension: str
) -> None:
    monkeypatch.setattr(verifier.os, "name", os_name)

    script = verifier.installed_extension_smoke_script()

    assert f'assert origin.name == "{expected_extension}"' in script


def test_doctor_smoke_allows_the_bounded_census_deadline(
    monkeypatch: pytest.MonkeyPatch, tmp_path: Path
) -> None:
    calls: list[dict[str, object]] = []

    def fake_json_output(command: list[str], **kwargs: object) -> dict[str, object]:
        calls.append({"command": command, **kwargs})
        return {"action": "doctor"}

    monkeypatch.setattr(verifier, "json_output", fake_json_output)
    command = ["bosn", "doctor", "--json"]

    assert verifier.doctor_json_output(command, cwd=tmp_path, env={}) == {"action": "doctor"}
    assert calls == [
        {
            "command": command,
            "cwd": tmp_path,
            "env": {},
            "state": None,
            "daemon": None,
            "daemon_log": None,
            "timeout": verifier.DOCTOR_TIMEOUT_SECONDS,
        }
    ]
    assert verifier.DOCTOR_TIMEOUT_SECONDS > 30


@pytest.mark.parametrize(
    ("member", "content", "message"),
    [
        ("bosn-0.1.3.data/scripts/bosn.exe", b"#!python\n", "native binary"),
        ("bosn.libs/libssl.so.3", b"ssl", "shared OpenSSL"),
        ("bosn-0.1.3.data/scripts/libcrypto.so.3", b"crypto", "shared OpenSSL"),
    ],
)
def test_windows_archive_rejects_launchers_and_openssl(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, member: str, content: bytes, message: str
) -> None:
    wheel = tmp_path / "bosn-0.1.3-cp310-abi3-win_amd64.whl"
    write_windows_wheel(wheel, tag="cp310-abi3-win_amd64")
    # Replace rather than duplicate ZIP members so the fixture is unambiguous.
    with zipfile.ZipFile(wheel) as archive:
        entries = {name: archive.read(name) for name in archive.namelist()}
    entries[member] = content
    with zipfile.ZipFile(wheel, "w") as archive:
        for name, data in entries.items():
            archive.writestr(name, data)
    monkeypatch.setattr(verifier.os, "name", "nt")
    with pytest.raises(AssertionError, match=message):
        verifier.assert_platform_wheel_contents(wheel)


def write_linux_wheel(path: Path, cli: bytes) -> None:
    with zipfile.ZipFile(path, "w") as wheel:
        wheel.writestr("bosn/_native.abi3.so", b"\x7fELF-extension")
        wheel.writestr("bosn-0.1.3.data/scripts/bosn", cli)
        wheel.writestr(
            "bosn-0.1.3.dist-info/WHEEL",
            "Wheel-Version: 1.0\nTag: cp310-abi3-manylinux_2_39_x86_64\n",
        )


@pytest.mark.parametrize(
    ("cli", "message"),
    [
        (elf64(), None),
        (elf64(interpreter=b"/lib64/ld-linux-x86-64.so.2"), "dynamically linked"),
        (elf64(needed=True), "needs a shared library"),
    ],
    ids=["static", "interpreter", "needed"],
)
def test_linux_wheel_cli_must_be_static(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch, cli: bytes, message: str | None
) -> None:
    wheel = tmp_path / "bosn-0.1.3-cp310-abi3-manylinux_2_39_x86_64.whl"
    write_linux_wheel(wheel, cli)
    monkeypatch.setattr(verifier.os, "name", "posix")
    monkeypatch.setattr(verifier.sys, "platform", "linux")
    if message is None:
        verifier.assert_platform_wheel_contents(wheel)
    else:
        with pytest.raises(AssertionError, match=message):
            verifier.assert_platform_wheel_contents(wheel)
