#!/usr/bin/env python3
"""Ship Bosn's debug symbols as per-target sidecars (REL-009, bosn#906).

Every release wheel carries two native binaries: the ``bosn`` CLI under
``.data/scripts/`` and the ``_native`` PyO3 extension. ``[profile.release]``
builds both with ``debug = "line-tables-only"`` and no build-time strip, so a
panic backtrace or a profile from a released binary can be symbolized. The
wheel must not carry that DWARF, and the sidecar must match the exact bytes
that ship, so this script splits it out *after* the wheel is built:

* **Linux** (``split-debuginfo = "off"``): the post-link carve-out from
  forge-ci/soldr ``stage_release_binaries.py`` on each wheel member --
  ``objcopy --only-keep-debug`` -> ``strip --strip-debug`` ->
  ``objcopy --add-gnu-debuglink`` -- then the wheel's ``RECORD`` is rewritten.
  The carve-out runs on the complete link, so it captures std and every
  ``cc``-built C dependency, which rustc's own split never sees.
* **macOS** (``split-debuginfo = "packed"``, set for Darwin targets by
  ``bosn_build_backend.py``): Cargo's ``dsymutil`` writes a ``.dSYM`` beside
  each artifact. The bundle whose ``LC_UUID`` equals the wheel member's is
  staged, then the member gets ``strip -x``.
* **Windows**: MSVC writes a ``.pdb`` per image. The one whose GUID equals
  the image's CodeView record is staged under the file name the image
  records, so a debugger's symbol lookup finds it. The wheel is unchanged.

Each target's sidecars become ``bosn-v<version>-<triple>-symbols.tar.zst``,
listed in ``SHA256SUMS`` with the wheels. A missing or mismatched sidecar is
an error at every step: a release never ships a binary it cannot symbolize.

Usage (CI):
    python ci/stage_debug_symbols.py stage --wheel "dist/bosn-*.whl" \
        --target x86_64-unknown-linux-gnu --target-dir target --out symbols
    python ci/stage_debug_symbols.py ensure-dsymutil --github-path "$GITHUB_PATH"
    python ci/stage_debug_symbols.py package --symbols symbols --tag v0.1.34 --out dist
    python ci/stage_debug_symbols.py verify --symbols symbols --tag v0.1.34 --out dist
    python ci/stage_debug_symbols.py check-wheels dist/*.whl
    python ci/stage_debug_symbols.py checksums --out dist/SHA256SUMS dist/*.whl dist/*.tar.zst
"""

from __future__ import annotations

import argparse
import glob
import hashlib
import os
import platform
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from collections.abc import Sequence
from dataclasses import dataclass
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import _env as env
import debug_formats as fmt
from _env import EnvKey
from sign_windows_release import read_wheel, record_name, rewrite_record, write_wheel

NAME = "bosn"
TARGETS = (
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
)
TAG = re.compile(r"^v(\d+\.\d+\.\d+)$")
_SCRIPT = re.compile(r"^[^/]+\.data/scripts/bosn(\.exe)?$")
_EXTENSION = re.compile(r"^bosn/_native(\.abi3\.so|\.pyd)$")
_ARCH = {"amd64": "x86_64", "x86_64": "x86_64", "arm64": "aarch64", "aarch64": "aarch64"}


class SymbolsError(RuntimeError):
    """A sidecar is missing, mismatched or cannot be produced."""


@dataclass(frozen=True)
class Member:
    """One native binary inside the wheel and the sidecar it gets."""

    name: str

    @property
    def basename(self) -> str:
        return self.name.rsplit("/", 1)[-1]


@dataclass(frozen=True)
class Binutils:
    objcopy: str
    strip: str


def archive_name(version: str, target: str) -> str:
    return f"{NAME}-v{version}-{target}-symbols.tar.zst"


def native_members(names: Sequence[str]) -> tuple[Member, ...]:
    scripts = [n for n in names if _SCRIPT.match(n)]
    extensions = [n for n in names if _EXTENSION.match(n)]
    if len(scripts) != 1 or len(extensions) != 1:
        raise SymbolsError(
            f"expected one bosn CLI and one _native extension in the wheel, "
            f"found {scripts + extensions}"
        )
    return (Member(scripts[0]), Member(extensions[0]))


def run_tool(arguments: Sequence[str]) -> None:
    print("+ " + " ".join(arguments), flush=True)
    completed = subprocess.run(list(arguments), check=False)
    if completed.returncode:
        raise SymbolsError(f"{arguments[0]} failed with exit {completed.returncode}")


def host_reads_elf_for(target: str) -> bool:
    if sys.platform != "linux" or "-linux-" not in target:
        return False
    return _ARCH.get(platform.machine().lower()) == target.split("-", 1)[0]


def llvm_search_dirs() -> list[Path]:
    """Where a cross-capable LLVM tool may live on a release runner."""
    dirs: list[Path] = []
    soldr_llvm_dir = env.get(EnvKey.SOLDR_LLVM_DIR)
    if soldr_llvm_dir:
        dirs.append(Path(soldr_llvm_dir))
    roots = [Path.home() / ".soldr" / "bin"]
    soldr_cache_dir = env.get(EnvKey.SOLDR_CACHE_DIR)
    if soldr_cache_dir:
        roots.insert(0, Path(soldr_cache_dir) / "bin")
    for root in roots:
        for pattern in ("llvm-*/bin", "llvm-*/hardlinked/bin", "syslib/llvm-tools/*/*/package/bin"):
            dirs.extend(sorted(root.glob(pattern)))
    # Ubuntu runner images ship versioned LLVM trees; prefer the newest.
    dirs.extend(sorted(Path("/usr/lib").glob("llvm-*/bin"), key=_llvm_version, reverse=True))
    rustup = Path(env.get(EnvKey.RUSTUP_HOME) or Path.home() / ".rustup")
    dirs.extend(sorted(rustup.glob("toolchains/*/lib/rustlib/*/bin")))
    return dirs


def _llvm_version(path: Path) -> int:
    match = re.search(r"llvm-(\d+)", str(path))
    return int(match.group(1)) if match else 0


def find_tool(names: Sequence[str]) -> str | None:
    for name in names:
        found = shutil.which(name)
        if found:
            return found
    for directory in llvm_search_dirs():
        for name in names:
            candidate = directory / name
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return str(candidate)
    return None


def select_binutils(target: str) -> Binutils:
    """Tools that can read what this lane built, never a silent skip."""
    if host_reads_elf_for(target):
        return Binutils("objcopy", "strip")
    objcopy = find_tool(["llvm-objcopy"])
    strip = find_tool(["llvm-strip"])
    if objcopy and strip:
        return Binutils(objcopy, strip)
    searched = "\n".join(f"  {d}" for d in llvm_search_dirs()) or "  (none)"
    raise SymbolsError(
        f"no llvm-objcopy/llvm-strip can read {target} artifacts on this host; "
        f"searched PATH plus:\n{searched}"
    )


def carve_elf(binary: Path, debug: Path, tools: Binutils) -> None:
    """soldr#3038's post-link carve-out, applied to ``binary`` in place."""
    run_tool([tools.objcopy, "--only-keep-debug", str(binary), str(debug)])
    run_tool([tools.strip, "--strip-debug", str(binary)])
    # The debuglink records the sidecar's basename; run beside it.
    _add_debuglink(binary, debug, tools)


def _add_debuglink(binary: Path, debug: Path, tools: Binutils) -> None:
    previous = Path.cwd()
    os.chdir(debug.parent)
    try:
        run_tool([tools.objcopy, f"--add-gnu-debuglink={debug.name}", str(binary.resolve())])
    finally:
        os.chdir(previous)


def verify_elf_pair(binary: bytes, debug: Path) -> None:
    shipped = fmt.parse_elf(binary)
    leaked = [s.name for s in shipped.debug_sections()]
    if leaked:
        raise SymbolsError(f"shipped ELF still carries debug sections: {leaked}")
    link = fmt.debug_link(shipped)
    if link is None or link.name != debug.name:
        raise SymbolsError(f"shipped ELF has no .gnu_debuglink naming {debug.name}")
    if link.crc32 != fmt.file_crc32(debug):
        raise SymbolsError(f".gnu_debuglink CRC does not match {debug.name}")
    sidecar = fmt.parse_elf(debug.read_bytes())
    line_tables = sidecar.section(".debug_line")
    if line_tables is None or line_tables not in sidecar.debug_sections():
        raise SymbolsError(
            f"{debug.name} has no DWARF line tables; [profile.release] must set "
            'debug = "line-tables-only" or more and must not strip debuginfo'
        )
    if shipped.build_id() != sidecar.build_id():
        raise SymbolsError(f"build-id differs between the binary and {debug.name}")


def stage_linux(
    members: tuple[Member, ...], contents: dict[str, bytes], out: Path, tools: Binutils
) -> dict[str, bytes]:
    replaced: dict[str, bytes] = {}
    with tempfile.TemporaryDirectory() as temporary:
        for member in members:
            binary = Path(temporary) / member.basename
            binary.write_bytes(contents[member.name])
            debug = out / f"{member.basename}.debug"
            carve_elf(binary, debug, tools)
            stripped = binary.read_bytes()
            verify_elf_pair(stripped, debug)
            replaced[member.name] = stripped
    return replaced


def dsym_dwarf_files(bundle: Path) -> list[Path]:
    return sorted(p for p in (bundle / "Contents/Resources/DWARF").glob("*") if p.is_file())


def _dsym_uuids(bundle: Path) -> list[bytes]:
    uuids = []
    for dwarf in dsym_dwarf_files(bundle):
        try:
            uuids.append(fmt.macho_uuid(dwarf.read_bytes()))
        except fmt.FormatError:
            continue
    return uuids


def dsym_line_tables(bundle: Path) -> int:
    """Bytes of DWARF line tables in a .dSYM: what a backtrace needs."""
    total = 0
    for dwarf in dsym_dwarf_files(bundle):
        try:
            total += fmt.macho_section_size(dwarf.read_bytes(), "__debug_line")
        except fmt.FormatError:
            continue
    return total


def find_dsym(target_dir: Path, target: str, uuid: bytes) -> Path | None:
    """The Cargo-written .dSYM for ``uuid`` anywhere under the target tree."""
    for bundle in sorted(target_dir.rglob("*.dSYM")):
        if uuid in _dsym_uuids(bundle):
            return bundle
    return None


def darwin_dsym(binary: Path, target_dir: Path, target: str, scratch: Path) -> Path:
    """Cargo's packed .dSYM, else ``dsymutil`` run on the shipped binary itself.

    Either way the bundle must carry the binary's UUID and real DWARF, or the
    release fails: a dSYM that cannot symbolize the binary is not a sidecar.
    """
    uuid = fmt.macho_uuid(binary.read_bytes())
    bundle = find_dsym(target_dir, target, uuid)
    if bundle is not None:
        return bundle
    found = {str(b): [u.hex() for u in _dsym_uuids(b)] for b in target_dir.rglob("*.dSYM")}
    print(f"no Cargo .dSYM for UUID {uuid.hex()}; found {found}; running dsymutil", flush=True)
    tool = find_tool(["dsymutil", "llvm-dsymutil"])
    if tool is None:
        raise SymbolsError("no dsymutil found; the Darwin .dSYM sidecar cannot be built")
    bundle = scratch / f"{binary.name}.dSYM"
    run_tool([tool, str(binary), "-o", str(bundle)])
    if uuid not in _dsym_uuids(bundle) or not dsym_line_tables(bundle):
        raise SymbolsError(
            f"no .dSYM with DWARF for UUID {uuid.hex()} under {target_dir}; Darwin builds "
            'must use split-debuginfo = "packed" with dsymutil on PATH'
        )
    return bundle


def stage_darwin(
    members: tuple[Member, ...],
    contents: dict[str, bytes],
    out: Path,
    target_dir: Path,
    target: str,
    tools: Binutils,
) -> dict[str, bytes]:
    replaced: dict[str, bytes] = {}
    with tempfile.TemporaryDirectory() as temporary:
        for member in members:
            data = contents[member.name]
            uuid = fmt.macho_uuid(data)
            original = Path(temporary) / f"original-{member.basename}"
            original.write_bytes(data)
            bundle = darwin_dsym(original, target_dir, target, Path(temporary))
            destination = out / f"{member.basename}.dSYM"
            lines = dsym_line_tables(bundle)
            if not lines:
                raise SymbolsError(f"{bundle} has no DWARF line tables")
            print(f"{member.basename}: {bundle.name} has {lines} bytes of line tables")
            shutil.copytree(bundle, destination)
            (dwarf,) = dsym_dwarf_files(destination)
            dwarf.rename(dwarf.with_name(member.basename))
            binary = Path(temporary) / member.basename
            binary.write_bytes(data)
            run_tool([tools.strip, "-x", str(binary)])
            stripped = binary.read_bytes()
            if fmt.macho_uuid(stripped) != uuid:
                raise SymbolsError(f"strip -x changed the UUID of {member.basename}")
            replaced[member.name] = stripped
    return replaced


# bosn_build_backend.py stashes the CLI's PDB here before maturin overwrites it.
NATIVE_SYMBOLS = Path(".bosn-build/native-symbols")


def find_pdb(target_dir: Path, codeview: fmt.CodeView) -> Path:
    recorded = Path(codeview.pdb_path.replace("\\", os.sep))
    candidates = [recorded] if recorded.is_absolute() else []
    candidates += sorted(NATIVE_SYMBOLS.glob("*.pdb")) + sorted(target_dir.rglob("*.pdb"))
    seen = []
    for candidate in candidates:
        try:
            if candidate.is_file():
                guid = fmt.pdb_guid(candidate.read_bytes())
                if guid == codeview.guid:
                    return candidate
                seen.append(f"{candidate}={guid.hex()}")
        except fmt.FormatError:
            continue
    raise SymbolsError(
        f"no .pdb matches {codeview.pdb_path} GUID {codeview.guid.hex()}; saw {seen}"
    )


def symstore_key(codeview: fmt.CodeView) -> str:
    """The symbol-server directory for a PDB: GUID (as Windows prints it) + age."""
    data1, data2, data3 = struct.unpack_from("<IHH", codeview.guid)
    tail = codeview.guid[8:].hex().upper()
    return f"{data1:08X}{data2:04X}{data3:04X}{tail}{codeview.age:X}"


def stage_windows(
    members: tuple[Member, ...], contents: dict[str, bytes], out: Path, target_dir: Path
) -> None:
    """Lay PDBs out as a symbol store: ``<name>/<GUID><age>/<name>``.

    The CLI and the extension both record ``bosn_native.pdb``, so a flat
    layout would drop one; the store layout is what WinDbg and Visual Studio
    resolve with ``srv*<dir>`` or ``.sympath``.
    """
    for member in members:
        codeview = fmt.pe_codeview(contents[member.name])
        pdb = find_pdb(target_dir, codeview)
        name = re.split(r"[\\/]", codeview.pdb_path)[-1]
        destination = out / name / symstore_key(codeview) / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(pdb, destination)


def windows_pdbs(directory: Path) -> list[str]:
    return sorted(
        p.relative_to(directory).as_posix() for p in directory.rglob("*.pdb") if p.is_file()
    )


def stage(wheel: Path, target: str, target_dir: Path, out: Path) -> Path:
    """Write ``out/<target>/`` sidecars and strip the wheel's binaries to match."""
    if target not in TARGETS:
        raise SymbolsError(f"{target} is not a Bosn release target")
    infos, contents = read_wheel(wheel)
    members = native_members(list(contents))
    directory = out / target
    if directory.exists():
        shutil.rmtree(directory)
    directory.mkdir(parents=True)
    replaced: dict[str, bytes] = {}
    if "-linux-" in target:
        replaced = stage_linux(members, contents, directory, select_binutils(target))
    elif target.endswith("-apple-darwin"):
        tools = select_binutils(target)
        replaced = stage_darwin(members, contents, directory, target_dir, target, tools)
    else:
        stage_windows(members, contents, directory, target_dir)
    if replaced:
        contents.update(replaced)
        record = record_name(list(contents))
        contents[record] = rewrite_record(contents[record], replaced)
        write_wheel(wheel, infos, contents)
    _fail_on(expected_sidecars(target, staged_names(target, directory)))
    for path in sorted(directory.rglob("*")):
        if path.is_file() and ".dSYM/" not in path.relative_to(directory).as_posix():
            print(f"staged {target} sidecar {path.relative_to(directory).as_posix()}")
        elif path.suffix == ".dSYM":
            print(f"staged {target} sidecar {path.name}")
    return directory


def staged_names(target: str, directory: Path) -> list[str]:
    if target.endswith("-windows-msvc"):
        return windows_pdbs(directory)
    return sorted(p.name for p in directory.iterdir())


def expected_sidecars(target: str, names: Sequence[str]) -> list[str]:
    """Problems with one target's staged sidecar names (empty when complete)."""
    if "-linux-" in target:
        wanted = {"bosn.debug", "_native.abi3.so.debug"}
    elif target.endswith("-apple-darwin"):
        wanted = {"bosn.dSYM", "_native.abi3.so.dSYM"}
    else:
        if len(names) == 2 and all(n.endswith(".pdb") for n in names):
            return []
        return [f"{target}: want two .pdb, got {list(names)}"]
    missing = sorted(wanted - set(names))
    extra = sorted(set(names) - wanted)
    problems = [f"{target}: missing sidecar {name}" for name in missing]
    problems += [f"{target}: unexpected sidecar {name}" for name in extra]
    return problems


def version_of(tag: str) -> str:
    match = TAG.match(tag)
    if match is None:
        raise SymbolsError(f"tag {tag!r} is not vMAJOR.MINOR.PATCH")
    return match.group(1)


def verify(symbols: Path, tag: str) -> list[str]:
    """Every release target has a complete sidecar set, or the release fails."""
    problems: list[str] = []
    for target in TARGETS:
        directory = symbols / target
        if not directory.is_dir():
            problems.append(f"{target}: no debug-symbol sidecars were staged")
            continue
        problems += expected_sidecars(target, staged_names(target, directory))
    version_of(tag)
    return problems


def package(symbols: Path, tag: str, out: Path) -> list[Path]:
    problems = verify(symbols, tag)
    if problems:
        raise SymbolsError("\n".join(problems))
    out.mkdir(parents=True, exist_ok=True)
    archives = []
    for target in TARGETS:
        directory = symbols / target
        archive = out / archive_name(version_of(tag), target)
        names = sorted(p.name for p in directory.iterdir())
        run_tool(
            [
                "tar",
                "--sort=name",
                "--mtime=@0",
                "--owner=0",
                "--group=0",
                "--numeric-owner",
                "-I",
                "zstd -19 -T0 -q",
                "-cf",
                str(archive),
                "-C",
                str(directory),
                *names,
            ]
        )
        archives.append(archive)
    return archives


def checksums(paths: Sequence[Path], out: Path) -> str:
    lines = []
    for path in sorted(paths, key=lambda p: p.name):
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        lines.append(f"{digest}  {path.name}\n")
    text = "".join(lines)
    out.write_text(text, encoding="utf-8")
    return text


_SIDECAR = re.compile(r"(\.debug|\.pdb|\.dSYM/.*|\.dSYM|-symbols\.tar\.zst)$")


def wheel_symbol_problems(wheel: Path) -> list[str]:
    """Sidecars ship on the GitHub release only: a wheel carries none of them."""
    _infos, contents = read_wheel(wheel)
    problems = [f"{wheel.name}: sidecar file {n}" for n in contents if _SIDECAR.search(n)]
    for member in native_members(list(contents)):
        data = contents[member.name]
        if data[:4] == fmt.ELF_MAGIC:
            leaked = [s.name for s in fmt.parse_elf(data).debug_sections()]
            if leaked:
                problems.append(f"{wheel.name}: {member.name} carries debug sections {leaked}")
    return problems


def ensure_dsymutil(github_path: Path | None, shim_dir: Path) -> str:
    """Put a ``dsymutil`` on PATH for rustc's packed Darwin split on Linux."""
    found = shutil.which("dsymutil")
    if found:
        return found
    tool = find_tool(["dsymutil", "llvm-dsymutil"])
    if tool is None:
        raise SymbolsError("no dsymutil found; the Darwin .dSYM sidecar cannot be built")
    shim_dir.mkdir(parents=True, exist_ok=True)
    link = shim_dir / "dsymutil"
    link.unlink(missing_ok=True)
    link.symlink_to(tool)
    if github_path is not None:
        with github_path.open("a", encoding="utf-8") as handle:
            handle.write(f"{shim_dir}\n")
    return str(link)


def resolve_one(pattern: str) -> Path:
    matches = sorted(glob.glob(pattern))
    if len(matches) != 1:
        raise SymbolsError(f"expected exactly one wheel for {pattern!r}, found {matches}")
    return Path(matches[0])


def _fail_on(problems: list[str]) -> None:
    if problems:
        raise SymbolsError("\n".join(problems))


def _run_stage(args: argparse.Namespace) -> str:
    stage(resolve_one(args.wheel), args.target, args.target_dir, args.out)
    return ""


def _run_dsymutil(args: argparse.Namespace) -> str:
    return f"dsymutil: {ensure_dsymutil(args.github_path, args.shim_dir.resolve())}\n"


def _run_verify(args: argparse.Namespace) -> str:
    _fail_on(verify(args.symbols, args.tag))
    return f"every {args.tag} release target has its debug-symbol sidecars\n"


def _run_package(args: argparse.Namespace) -> str:
    archives = package(args.symbols, args.tag, args.out)
    return "".join(f"packaged {a.name} ({a.stat().st_size} bytes)\n" for a in archives)


def _run_check_wheels(args: argparse.Namespace) -> str:
    _fail_on([p for wheel in args.wheels for p in wheel_symbol_problems(wheel)])
    return f"{len(args.wheels)} wheel(s) carry no debug symbols or sidecars\n"


def _run_checksums(args: argparse.Namespace) -> str:
    return checksums(args.paths, args.out)


_COMMANDS = {
    "stage": _run_stage,
    "ensure-dsymutil": _run_dsymutil,
    "verify": _run_verify,
    "package": _run_package,
    "check-wheels": _run_check_wheels,
    "checksums": _run_checksums,
}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=(__doc__ or "").split("\n\n", 1)[0])
    commands = parser.add_subparsers(dest="command", required=True)
    staging = commands.add_parser("stage", help="split one wheel's symbols into sidecars")
    staging.add_argument("--wheel", required=True)
    staging.add_argument("--target", required=True)
    staging.add_argument("--target-dir", type=Path, default=Path("target"))
    staging.add_argument("--out", type=Path, required=True)
    dsym = commands.add_parser("ensure-dsymutil", help="expose dsymutil on PATH")
    dsym.add_argument("--github-path", type=Path)
    dsym.add_argument("--shim-dir", type=Path, default=Path("target/dsymutil-shim"))
    for name in ("verify", "package"):
        command = commands.add_parser(name)
        command.add_argument("--symbols", type=Path, required=True)
        command.add_argument("--tag", required=True)
        command.add_argument("--out", type=Path, required=True)
    clean = commands.add_parser("check-wheels", help="refuse wheels carrying symbols")
    clean.add_argument("wheels", type=Path, nargs="+")
    sums = commands.add_parser("checksums", help="write SHA256SUMS")
    sums.add_argument("--out", type=Path, required=True)
    sums.add_argument("paths", type=Path, nargs="+")
    args = parser.parse_args(argv)
    try:
        print(_COMMANDS[args.command](args), end="")
    except (SymbolsError, fmt.FormatError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
