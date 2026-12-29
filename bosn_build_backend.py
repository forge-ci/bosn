"""PEP 517 wrapper that puts Bosn's Rust CLI in every platform wheel.

Maturin's PyO3 bridge builds the extension target but intentionally does not
also package a Cargo binary from the same mixed project.  Build the shared
native CLI first, then let maturin include that artifact in the wheel.
"""

from __future__ import annotations

import json
import os
import stat
import sys
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from dataclasses import dataclass
from enum import Enum
from functools import wraps
from os import X_OK, access, chmod, pathsep, replace
from os import name as os_name
from pathlib import Path
from shutil import copy2, copyfileobj, rmtree, which
from struct import unpack_from
from subprocess import PIPE, CalledProcessError, Popen, TimeoutExpired, run
from sys import platform
from typing import IO, Any, ParamSpec, TypeVar
from uuid import uuid4

import maturin

_ROOT = Path(__file__).resolve().parent
_CI_DIR = str(_ROOT / "ci")
if _CI_DIR not in sys.path:
    sys.path.insert(0, _CI_DIR)

import _env as env  # noqa: E402
from _env import EnvKey  # noqa: E402

_P = ParamSpec("_P")
_R = TypeVar("_R")


def _cargo_target_directory() -> Path:
    directory = Path(env.get(EnvKey.CARGO_TARGET_DIR, "target"))
    return directory if directory.is_absolute() else _ROOT / directory


# Maturin's data path comes from pyproject.toml, independently of Cargo's
# target directory. The managed stack mounts this staging parent writable.
_WHEEL_DATA = _ROOT / ".bosn-build" / "wheel-data"
# The CLI is staged into the wheel's ``.data/scripts`` tree so pip installs it
# as the ``bosn`` command on PATH (like soldr ships its own binary), rather than
# behind a Python launcher.  On Linux OpenSSL is vendored and statically linked
# (crates/bosn-python/Cargo.toml), so the binary needs no sidecars or rpath.
_WHEEL_NATIVE_DIRECTORY = _WHEEL_DATA / "scripts"
_MACHO_64_MAGIC = 0xFEEDFACF
_MAX_ARTIFACT_BYTES = 32 * 1024 * 1024
_MAX_ARTIFACT_RECORD_BYTES = 1024 * 1024


class _DarwinTriple(Enum):
    X86_64 = "x86_64-apple-darwin"
    AARCH64 = "aarch64-apple-darwin"


@dataclass(frozen=True)
class _DarwinTarget:
    kind: _DarwinTriple
    triple: str
    cputype: int
    deployment_target: str


# A target is an explicit release contract, not an arbitrary Cargo string.  In
# particular, accepting an unknown target would let the backend put a host ELF
# executable into a wheel with a Darwin filename (the false-green #252 exists
# to prevent).  Add a target here together with its static verifier contract.
_DARWIN_TARGETS: dict[str, _DarwinTarget] = {
    _DarwinTriple.X86_64.value: _DarwinTarget(
        _DarwinTriple.X86_64, "x86_64-apple-darwin", 0x01000007, "10.12"
    ),
    _DarwinTriple.AARCH64.value: _DarwinTarget(
        _DarwinTriple.AARCH64, "aarch64-apple-darwin", 0x0100000C, "11.0"
    ),
}


def _wheel_target() -> _DarwinTarget | None:
    requested = env.get(EnvKey.BOSN_WHEEL_TARGET)
    if not requested:
        return None
    try:
        return _DARWIN_TARGETS[requested]
    except KeyError as error:
        allowed = ", ".join(sorted(_DARWIN_TARGETS))
        raise RuntimeError(
            f"BOSN_WHEEL_TARGET={requested!r} is not a supported Bosn wheel target; "
            f"allowed values: {allowed}"
        ) from error


class _ProfileName(Enum):
    RELEASE = "release"
    DEV = "dev"


@dataclass(frozen=True)
class _BuildProfile:
    """The Cargo profile both native artifacts in one wheel are built with."""

    kind: _ProfileName
    cargo_arguments: tuple[str, ...]
    # Maturin's PEP 517 path already builds release unless told otherwise.
    maturin_arguments: tuple[str, ...]
    directory: str


# A release wheel is the default and the only kind CI's native-wheel lanes and
# the release ship. `./install` opts into `dev` for the local/test install
# (AGENTS.md, "Test install profile"): the gate checks behaviour, and the
# shipped release wheel is still built and verified by full CI and release.
_BUILD_PROFILES: dict[str, _BuildProfile] = {
    _ProfileName.RELEASE.value: _BuildProfile(_ProfileName.RELEASE, ("--release",), (), "release"),
    _ProfileName.DEV.value: _BuildProfile(
        _ProfileName.DEV, ("--profile", "dev"), ("--profile", "dev"), "debug"
    ),
}


def _build_profile() -> _BuildProfile:
    requested = env.get(EnvKey.BOSN_WHEEL_PROFILE) or _ProfileName.RELEASE.value
    try:
        return _BUILD_PROFILES[requested]
    except KeyError as error:
        allowed = ", ".join(sorted(_BUILD_PROFILES))
        raise RuntimeError(
            f"BOSN_WHEEL_PROFILE={requested!r} is not a supported Bosn build profile; "
            f"allowed values: {allowed}"
        ) from error


# The command installed on PATH.  The Cargo bin stays `bosn-native` (the
# workspace already has a distinct `bosn` bin in bosn-service; a second one
# would collide on `target/<profile>/bosn`), so the backend renames it to the
# command name while staging it into the wheel's scripts tree.
def _command_name() -> str:
    return "bosn.exe" if os_name == "nt" else "bosn"


def _assert_target_magic(binary: Path, target: _DarwinTarget | None) -> None:
    """Refuse a wheel whose staged CLI is not the requested native format."""

    if target is None:
        return
    data = binary.read_bytes()
    if len(data) < 16:
        raise RuntimeError(f"cross-built CLI is too short to be Mach-O: {binary}")
    magic, cputype, _cpusubtype, filetype = unpack_from("<IiiI", data)
    if magic != _MACHO_64_MAGIC or cputype != target.cputype or filetype != 2:
        raise RuntimeError(
            f"cross-built CLI does not match {target.triple}: "
            f"magic={magic:#x}, cputype={cputype:#x}, filetype={filetype}; "
            "refusing to stage a host or wrong-architecture executable"
        )


@contextmanager
def _cross_pyo3_environment(target: _DarwinTarget | None) -> Iterator[None]:
    """Make both the pre-built CLI and maturin's cdylib use the same target."""

    if target is None:
        yield
        return
    # REL-009: Darwin symbols ship as a .dSYM sidecar; Cargo's packed split runs
    # dsymutil. Linux keeps `off` for the post-link carve-out (Cargo.toml).
    with env.scoped_override(
        {
            EnvKey.PYO3_CROSS_PYTHON_VERSION: "3.10",
            EnvKey.CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO: "packed",
        },
        defaults={EnvKey.MACOSX_DEPLOYMENT_TARGET: target.deployment_target},
    ):
        yield


def _soldr_executable() -> str:
    soldr = which("soldr")
    if soldr is None:
        raise RuntimeError("Bosn source builds require preprovisioned Soldr and Rust toolchain")
    return str(Path(soldr).absolute())


@dataclass(frozen=True)
class _ToolchainTool:
    name: str
    shim_path: str
    created: bool
    skip_reason: str | None


@dataclass(frozen=True)
class _ToolchainLinkDocument:
    schema_version: int
    shim_dir: str
    tools: tuple[_ToolchainTool, ...]


def _parse_toolchain_link(raw: object) -> _ToolchainLinkDocument:  # stringly: edge
    if not isinstance(raw, dict):
        raise RuntimeError("Soldr toolchain link returned invalid schema")
    schema_version = raw.get("schema_version")
    shim_dir = raw.get("shim_dir")
    raw_tools = raw.get("tools")
    if (
        type(schema_version) is not int
        or not isinstance(shim_dir, str)
        or not isinstance(raw_tools, list)
    ):
        raise RuntimeError("Soldr toolchain link returned invalid schema")
    parsed_tools: list[_ToolchainTool] = []
    for entry in raw_tools:
        if not isinstance(entry, dict) or not isinstance(entry.get("name"), str):
            raise RuntimeError("Soldr toolchain link returned invalid tool")
        shim_path = entry.get("shim_path")
        created = entry.get("created")
        skip_reason = entry.get("skip_reason")
        if not isinstance(shim_path, str) or type(created) is not bool:
            raise RuntimeError(
                "Soldr toolchain shim missing or differs; refusing untrusted Cargo route."
            )
        parsed_tools.append(
            _ToolchainTool(
                name=entry["name"],
                shim_path=shim_path,
                created=created,
                skip_reason=skip_reason if isinstance(skip_reason, str) else None,
            )
        )
    return _ToolchainLinkDocument(
        schema_version=schema_version,
        shim_dir=shim_dir,
        tools=tuple(parsed_tools),
    )


@contextmanager
def _soldr_toolchain_environment() -> Iterator[None]:
    """Use canonical Soldr shims; trusted builder provisions toolchain first."""
    soldr = _soldr_executable()
    shim_dir = _cargo_target_directory() / "bosn-wheel-toolchain"
    result = run(
        [soldr, "toolchain", "link", "--shim-dir", str(shim_dir), "--json"],
        cwd=_ROOT,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    document = _parse_toolchain_link(json.loads(result.stdout))
    expected = {"cargo", "rustfmt", "clippy-driver", "rustc", "rustdoc"}
    if (
        document.schema_version != 1
        or document.shim_dir != str(shim_dir)
        or len(document.tools) != len(expected)
    ):
        raise RuntimeError("Soldr toolchain link returned invalid schema")
    seen: set[str] = set()
    for tool in document.tools:
        shim = shim_dir / (tool.name + (".exe" if os_name == "nt" else ""))
        if (
            tool.name not in expected
            or tool.name in seen
            or tool.shim_path != str(shim)
            or (tool.created is False and tool.skip_reason != "existing-matches")
            or not shim.is_file()
            or not access(shim, X_OK)
        ):
            raise RuntimeError(
                "Soldr toolchain shim missing or differs; refusing untrusted Cargo route. "
                f"If you trust this Soldr, run: soldr toolchain link --force --shim-dir {shim_dir}"
            )
        seen.add(tool.name)
    updates = {
        EnvKey.PATH: str(shim_dir) + pathsep + env.get(EnvKey.PATH, ""),
        EnvKey.CARGO: str(shim_dir / ("cargo.exe" if os_name == "nt" else "cargo")),
        EnvKey.MATURIN_NO_INSTALL_RUST: "1",
    }
    with env.scoped_override(updates):
        yield


def _build_native_cli() -> None:
    target = _wheel_target()
    command = [
        _soldr_executable(),
        "cargo",
        "build",
        *_build_profile().cargo_arguments,
        "--locked",
        "--package",
        "bosn-python",
        "--bin",
        "bosn-native",
        # The same feature set as maturin's extension build ([tool.maturin]),
        # so the two cargo builds share every dependency unit.
        "--features",
        "wheel",
        "--message-format=json-render-diagnostics",
    ]
    if target is not None:
        command.extend(["--target", target.triple])
    with _cross_pyo3_environment(target):
        # Cargo's machine stream identifies the executable even when Soldr
        # supplies a host target or CARGO_TARGET_DIR redirects build outputs.
        # Compiler diagnostics remain rendered on inherited stderr.
        native_cli = _run_native_build(command)
    _assert_target_magic(native_cli, target)
    _stash_native_pdb(native_cli)
    rmtree(_WHEEL_DATA, ignore_errors=True)
    destination = _WHEEL_NATIVE_DIRECTORY / _command_name()
    destination.parent.mkdir(parents=True, exist_ok=True)
    copy2(native_cli, destination)
    chmod(destination, native_cli.stat().st_mode)


# REL-009: on MSVC the CLI bin and the cdylib both write `bosn_native.pdb`, so
# maturin's extension build overwrites the CLI's PDB. Keep a copy for
# ci/stage_debug_symbols.py, which matches every PDB to its image by GUID.
_NATIVE_SYMBOLS = _ROOT / ".bosn-build" / "native-symbols"


def _stash_native_pdb(native_cli: Path) -> None:
    rmtree(_NATIVE_SYMBOLS, ignore_errors=True)
    pdb = native_cli.with_name(native_cli.stem.replace("-", "_") + ".pdb")
    if pdb.is_file():
        _NATIVE_SYMBOLS.mkdir(parents=True, exist_ok=True)
        copy2(pdb, _NATIVE_SYMBOLS / pdb.name)


def _run_native_build(command: list[str]) -> Path:
    process = Popen(command, cwd=_ROOT, stdout=PIPE)
    assert process.stdout is not None
    try:
        executable = _cargo_native_executable(process.stdout)
        code = process.wait()
        if code:
            raise CalledProcessError(code, command)
        return executable
    except Exception:
        # Cargo's failure record can precede the wrapper's final stderr flush.
        # Preserve that diagnostic, with a bound for malformed producer output.
        try:
            process.wait(timeout=5)
        except TimeoutExpired:
            pass
        raise
    finally:
        process.stdout.close()
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=5)
            except TimeoutExpired:
                process.kill()
                process.wait()


@dataclass(frozen=True)
class _CargoArtifactRecord:
    reason: str
    success: bool | None
    target_name: str | None
    target_kind: tuple[str, ...]
    manifest_path: str | None
    executable: str | None


def _parse_cargo_record(raw: object) -> _CargoArtifactRecord:  # stringly: edge
    if not isinstance(raw, dict):
        raise RuntimeError("Invalid Cargo artifact record")
    reason = raw.get("reason")
    target = raw.get("target")
    target_name: str | None = None
    target_kind: tuple[str, ...] = ()
    if isinstance(target, dict):
        raw_name = target.get("name")
        if isinstance(raw_name, str):
            target_name = raw_name
        raw_kind = target.get("kind")
        if isinstance(raw_kind, list) and all(isinstance(item, str) for item in raw_kind):
            target_kind = tuple(raw_kind)
    raw_manifest = raw.get("manifest_path")
    raw_executable = raw.get("executable")
    raw_success = raw.get("success")
    return _CargoArtifactRecord(
        reason=reason if isinstance(reason, str) else "",
        success=raw_success if isinstance(raw_success, bool) else None,
        target_name=target_name,
        target_kind=target_kind,
        manifest_path=raw_manifest if isinstance(raw_manifest, str) else None,
        executable=raw_executable if isinstance(raw_executable, str) else None,
    )


def _matching_native_binary(record: _CargoArtifactRecord, manifest: Path) -> Path | None:
    if (
        record.target_name != "bosn-native"  # stringly-ok: cargo target name
        or record.target_kind != ("bin",)  # stringly-ok: cargo target kind
        or record.manifest_path is None
        or Path(record.manifest_path).resolve() != manifest
    ):
        return None
    if not record.executable:
        raise RuntimeError("Cargo omitted the native executable path")
    binary = Path(record.executable)
    if not binary.is_absolute() or not binary.is_file():
        raise RuntimeError("Cargo native executable is missing or not absolute")
    return binary


def _cargo_native_executable(artifacts: IO[bytes]) -> Path:
    manifest = (_ROOT / "crates/bosn-python/Cargo.toml").resolve()
    matches: list[Path] = []
    finished = False
    total_bytes = 0
    for line in iter(lambda: artifacts.readline(_MAX_ARTIFACT_RECORD_BYTES + 1), b""):
        total_bytes += len(line)
        if total_bytes > _MAX_ARTIFACT_BYTES:
            raise RuntimeError("Cargo artifact stream exceeds its size bound")
        if len(line) > _MAX_ARTIFACT_RECORD_BYTES:
            raise RuntimeError("Cargo artifact record exceeds its size bound")
        if not line.lstrip().startswith(b"{"):
            # Proc macros may write ordinary stdout alongside Cargo records.
            print(line.decode("utf-8", errors="replace"), end="")
            continue
        record = _parse_cargo_record(json.loads(line))
        if record.reason == "build-finished":  # stringly-ok: cargo json protocol
            if finished or record.success is not True:
                raise RuntimeError("Cargo build did not finish successfully")
            finished = True
        elif record.reason == "compiler-artifact":  # stringly-ok: cargo json protocol
            binary = _matching_native_binary(record, manifest)
            if binary is not None:
                matches.append(binary)
    if not finished or len(matches) != 1:
        raise RuntimeError("Cargo must report one completed native executable")
    return matches[0]


def _wheel_config(config_settings: Mapping[str, Any] | None) -> dict[str, Any]:  # stringly: edge
    """Request an audited, platform-tagged wheel from maturin's PEP 517 path."""

    settings = dict(config_settings or {})
    arguments = settings.get("maturin.build-args", settings.get("build-args", []))
    if isinstance(arguments, str):
        arguments = arguments.split()
    else:
        arguments = list(arguments)
    if "--release" not in arguments and "--profile" not in arguments:
        arguments.extend(_build_profile().maturin_arguments)
    if "--compatibility" not in arguments and "--manylinux" not in arguments:
        arguments.extend(["--compatibility", "pypi"])
    target = _wheel_target()
    if target is not None:
        # Maturin receives an explicit target too; otherwise it may compile the
        # extension for the Linux builder while the backend stages a Mach-O CLI.
        if "--target" not in arguments:
            arguments.extend(["--target", target.triple])
        if "--interpreter" not in arguments and "-i" not in arguments:
            arguments.extend(["--interpreter", "python3.11"])
    settings["maturin.build-args"] = arguments
    return settings


@contextmanager
def _wheel_cache_copy_environment() -> Iterator[None]:
    """Wheel repair rewrites ELF bytes: never let it mutate a cache hardlink."""
    with env.scoped_override({EnvKey.SOLDR_ZCCACHE_MODE: "copy"}):
        yield


def _detach_repaired_cargo_aliases(target: _DarwinTarget | None) -> None:  # noqa: C901
    """Maturin restores a pristine primary, but Cargo deps may alias its stage.

    Replace only proven same-inode deps aliases with independent pristine bytes.
    Never reverse guessed SONAMEs or rewrite the repaired wheel artifact/cache.
    """
    if target is not None or not platform.startswith("linux"):
        return
    base = _cargo_target_directory()
    profile = _build_profile().directory
    staged = base / "maturin" / "libbosn_native.so"
    if not staged.exists():
        return
    if staged.is_symlink() or not staged.is_file():
        raise RuntimeError("unsafe maturin extension artifact")
    aliases = [
        path
        for path in (base / profile / "deps").glob("libbosn_native*.so")
        if path.is_file() and path.samefile(staged)
    ]
    if not aliases:
        return
    pristine = base / profile / staged.name
    if pristine.is_symlink() or not pristine.is_file() or pristine.samefile(staged):
        raise RuntimeError("pristine Cargo extension unavailable; use a fresh owned target tree")
    for alias in aliases:
        if alias.is_symlink() or not alias.samefile(staged):
            raise RuntimeError("Cargo extension alias changed during detachment")
        temporary = alias.with_name(f".bosn-wheel-detached-{uuid4()}")
        created = False
        try:
            source_fd = os.open(pristine, os.O_RDONLY | os.O_NOFOLLOW)
            with os.fdopen(source_fd, "rb") as source:
                before = os.fstat(source.fileno())
                if not stat.S_ISREG(before.st_mode):
                    raise RuntimeError("pristine Cargo extension is not regular")
                destination_fd = os.open(
                    temporary, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600
                )
                created = True
                with os.fdopen(destination_fd, "wb") as destination:
                    copyfileobj(source, destination, length=65536)
                    destination.flush()
                    after = os.fstat(source.fileno())
                    if any(
                        getattr(before, key) != getattr(after, key)
                        for key in ("st_dev", "st_ino", "st_size", "st_mtime_ns", "st_ctime_ns")
                    ):
                        raise RuntimeError("pristine Cargo extension changed during copy")
                    os.fchmod(destination.fileno(), stat.S_IMODE(before.st_mode))
                    os.utime(destination.fileno(), ns=(before.st_atime_ns, before.st_mtime_ns))
                    os.fsync(destination.fileno())
            if not alias.samefile(staged):
                raise RuntimeError("Cargo extension alias changed during detachment")
            replace(temporary, alias)
        except BaseException as original:
            if created:
                raise original from RuntimeError(f"retained owned temporary: {temporary}")
            raise


def build_wheel(  # stringly: edge
    wheel_directory: str,
    config_settings: Mapping[str, Any] | None = None,
    metadata_directory: str | None = None,
) -> str:
    target = _wheel_target()
    with (
        _soldr_toolchain_environment(),
        _cross_pyo3_environment(target),
        _wheel_cache_copy_environment(),
    ):
        _build_native_cli()
        try:
            result = maturin.build_wheel(
                wheel_directory, _wheel_config(config_settings), metadata_directory
            )
        except BaseException as original:
            try:
                _detach_repaired_cargo_aliases(target)
            except Exception as cleanup:
                raise original from cleanup
            raise
        _detach_repaired_cargo_aliases(target)
        return result


def build_editable(  # stringly: edge
    wheel_directory: str,
    config_settings: Mapping[str, Any] | None = None,
    metadata_directory: str | None = None,
) -> str:
    target = _wheel_target()
    if target is not None:
        raise RuntimeError("cross-target editable wheels are unsupported; build a wheel instead")
    with _soldr_toolchain_environment():
        _build_native_cli()
        return maturin.build_editable(
            wheel_directory, _wheel_config(config_settings), metadata_directory
        )


def _routed_hook(hook: Callable[_P, _R]) -> Callable[_P, _R]:
    @wraps(hook)
    def routed(*args: _P.args, **kwargs: _P.kwargs) -> _R:
        with _soldr_toolchain_environment():
            return hook(*args, **kwargs)

    return routed


get_requires_for_build_wheel = _routed_hook(maturin.get_requires_for_build_wheel)
get_requires_for_build_editable = _routed_hook(maturin.get_requires_for_build_editable)
get_requires_for_build_sdist = _routed_hook(maturin.get_requires_for_build_sdist)
prepare_metadata_for_build_wheel = _routed_hook(maturin.prepare_metadata_for_build_wheel)
prepare_metadata_for_build_editable = _routed_hook(maturin.prepare_metadata_for_build_editable)
build_sdist = _routed_hook(maturin.build_sdist)
