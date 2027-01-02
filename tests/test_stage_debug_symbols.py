"""REL-009 (bosn#906): release binaries ship debug symbols as sidecars only."""

from __future__ import annotations

import base64
import hashlib
import shutil
import struct
import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import tomllib

import debug_formats as fmt
import stage_debug_symbols as symbols
from stage_debug_symbols import Member

ROOT = Path(__file__).resolve().parents[1]

LINUX = "x86_64-unknown-linux-gnu"
HAVE_TOOLS = all(shutil.which(t) for t in ("cc", "objcopy", "strip"))
# Rust embeds an allocated .debug_gdb_scripts section; it is not DWARF and
# survives `strip --strip-debug` (full CI run 46186968594 tripped on it).
SOURCE = (
    '__attribute__((used, section(".debug_gdb_scripts"))) static const char gdb[] = "x";\n'
    "int answer(void) { return 42; }\nint main(void) { return answer(); }\n"
)


def record_line(name: str, data: bytes) -> str:
    digest = base64.urlsafe_b64encode(hashlib.sha256(data).digest()).rstrip(b"=").decode()
    return f"{name},sha256={digest},{len(data)}\n"


def compile_elf(directory: Path, name: str, *flags: str) -> bytes:
    source = directory / f"{name}.c"
    source.write_text(SOURCE)
    output = directory / name
    subprocess.run(["cc", *flags, "-Wl,--build-id", "-o", str(output), str(source)], check=True)
    return output.read_bytes()


def make_wheel(path: Path, cli: bytes, extension: bytes) -> Path:
    members = {
        "bosn-0.1.0.data/scripts/bosn": cli,
        "bosn/_native.abi3.so": extension,
        "bosn/__init__.py": b"",
    }
    record = "".join(record_line(n, d) for n, d in members.items())
    record += "bosn-0.1.0.dist-info/RECORD,,\n"
    with zipfile.ZipFile(path, "w") as archive:
        for name, data in members.items():
            archive.writestr(name, data)
        archive.writestr("bosn-0.1.0.dist-info/RECORD", record)
    return path


class ReleaseProfileTests(unittest.TestCase):
    def test_release_profile_keeps_line_tables_and_does_not_strip(self):
        profile = tomllib.loads((ROOT / "Cargo.toml").read_text())["profile"]["release"]
        self.assertIn(profile.get("debug"), ("line-tables-only", "limited", "full", 1, 2, True))
        self.assertIn(profile.get("strip"), ("none", False))
        self.assertEqual(profile.get("split-debuginfo"), "off")

    def test_darwin_wheels_ask_cargo_for_a_packed_dsym(self):
        backend = (ROOT / "bosn_build_backend.py").read_text()
        self.assertIn("EnvKey.CARGO_PROFILE_RELEASE_SPLIT_DEBUGINFO", backend)
        self.assertIn('"packed"', backend)


@unittest.skipUnless(HAVE_TOOLS and sys.platform == "linux", "needs cc and GNU binutils")
class LinuxCarveTests(unittest.TestCase):
    def test_stage_strips_the_wheel_and_writes_matching_sidecars(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cli = compile_elf(root, "cli", "-g")
            ext = compile_elf(root, "ext", "-g")
            wheel = make_wheel(root / "bosn-0.1.0-cp310-abi3-manylinux_2_39_x86_64.whl", cli, ext)
            self.assertTrue(symbols.wheel_symbol_problems(wheel))
            out = symbols.stage(wheel, LINUX, root / "target", root / "symbols")
            self.assertEqual(
                sorted(p.name for p in out.iterdir()), ["_native.abi3.so.debug", "bosn.debug"]
            )
            self.assertEqual(symbols.wheel_symbol_problems(wheel), [])
            with zipfile.ZipFile(wheel) as archive:
                shipped = archive.read("bosn-0.1.0.data/scripts/bosn")
                record = archive.read("bosn-0.1.0.dist-info/RECORD").decode()
            self.assertLess(len(shipped), len(cli))
            self.assertIn(record_line("bosn-0.1.0.data/scripts/bosn", shipped), record)
            symbols.verify_elf_pair(shipped, out / "bosn.debug")
            image = fmt.parse_elf(shipped)
            self.assertEqual(image.build_id(), fmt.parse_elf(cli).build_id())

    def test_a_build_without_line_tables_fails_the_stage(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            cli = compile_elf(root, "cli")
            wheel = make_wheel(root / "bosn.whl", cli, cli)
            with self.assertRaisesRegex(symbols.SymbolsError, "line tables"):
                symbols.stage(wheel, LINUX, root / "target", root / "symbols")


class ReleaseSetTests(unittest.TestCase):
    def test_a_missing_sidecar_fails_the_release(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for target in symbols.TARGETS:
                (root / target).mkdir()
            (root / LINUX / "bosn.debug").write_bytes(b"x")
            problems = symbols.verify(root, "v0.1.0")
            self.assertIn(f"{LINUX}: missing sidecar _native.abi3.so.debug", problems)
            self.assertTrue(any("x86_64-apple-darwin" in p for p in problems))
            with self.assertRaises(symbols.SymbolsError):
                symbols.package(root, "v0.1.0", root / "dist")

    def test_windows_pdbs_with_one_recorded_name_both_ship(self):
        # Run 46189555400: the CLI and the extension both record
        # bosn_native.pdb, and a flat layout shipped only one of them.
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            views = {
                b"cli": fmt.CodeView(bytes(range(16)), 1, "bosn_native.pdb"),
                b"ext": fmt.CodeView(bytes(range(1, 17)), 2, "bosn_native.pdb"),
            }
            (root / "a.pdb").write_bytes(b"a")
            members = (Member("bosn-0.1.0.data/scripts/bosn.exe"), Member("bosn/_native.pyd"))
            contents = {members[0].name: b"cli", members[1].name: b"ext"}
            out = root / "symbols" / "x86_64-pc-windows-msvc"
            out.mkdir(parents=True)
            with (
                patch.object(fmt, "pe_codeview", side_effect=lambda data: views[data]),
                patch.object(symbols, "find_pdb", return_value=root / "a.pdb"),
            ):
                symbols.stage_windows(members, contents, out, root)
            self.assertEqual(
                symbols.windows_pdbs(out),
                [
                    "bosn_native.pdb/030201000504070608090A0B0C0D0E0F1/bosn_native.pdb",
                    "bosn_native.pdb/0403020106050807090A0B0C0D0E0F102/bosn_native.pdb",
                ],
            )
            self.assertEqual(
                symbols.expected_sidecars("x86_64-pc-windows-msvc", symbols.windows_pdbs(out)), []
            )

    def test_a_wheel_carrying_a_sidecar_is_refused(self):
        with tempfile.TemporaryDirectory() as temporary:
            wheel = Path(temporary) / "bosn.whl"
            with zipfile.ZipFile(wheel, "w") as archive:
                archive.writestr("bosn-0.1.0.data/scripts/bosn.exe", b"MZ")
                archive.writestr("bosn/_native.pyd", b"MZ")
                archive.writestr("bosn/_native.pdb", b"")
            self.assertEqual(
                symbols.wheel_symbol_problems(wheel), ["bosn.whl: sidecar file bosn/_native.pdb"]
            )

    def test_checksums_list_every_asset(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            asset = root / symbols.archive_name("0.1.0", LINUX)
            asset.write_bytes(b"symbols")
            text = symbols.checksums([asset], root / "SHA256SUMS")
            self.assertEqual(
                text,
                f"{hashlib.sha256(b'symbols').hexdigest()}  bosn-v0.1.0-{LINUX}-symbols.tar.zst\n",
            )


class ReleaseWiringTests(unittest.TestCase):
    def test_release_checks_wheels_packages_sidecars_and_attaches_them(self):
        workflow = (ROOT / ".github/workflows/auto-release.yml").read_text()
        self.assertEqual(workflow.count("ci/stage_debug_symbols.py stage"), 2)
        self.assertIn("ci/stage_debug_symbols.py check-wheels dist/*.whl", workflow)
        self.assertIn("ci/stage_debug_symbols.py package --symbols symbols", workflow)
        self.assertIn("--out symbols-dist/SHA256SUMS", workflow)
        # The symbols artifact is unpacked into `assets` and released from there.
        self.assertIn(
            "name: bosn-symbols-release-${{ env.RELEASE_TAG }}\n          path: assets\n", workflow
        )
        self.assertIn('gh release create "$RELEASE_TAG" assets/*', workflow)

    def test_full_ci_wheel_lanes_split_symbols_the_same_way(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertEqual(workflow.count("ci/stage_debug_symbols.py stage"), 2)
        self.assertEqual(workflow.count("ci/stage_debug_symbols.py check-wheels"), 2)


class FormatTests(unittest.TestCase):
    def test_macho_uuid(self):
        uuid = bytes(range(16))
        command = struct.pack("<II", fmt.LC_UUID, 24) + uuid
        header = struct.pack("<IiiIIIII", fmt.MACHO_64_MAGIC, 0, 0, 2, 1, len(command), 0, 0)
        self.assertEqual(fmt.macho_uuid(header + command), uuid)

    def test_macho_line_table_size(self):
        uuid = bytes(range(16))
        uuid_command = struct.pack("<II", fmt.LC_UUID, 24) + uuid
        section = b"__debug_line".ljust(16, b"\0") + b"__DWARF".ljust(16, b"\0")
        section += struct.pack("<QQ", 0, 1234).ljust(48, b"\0")
        segment = struct.pack("<II", fmt.LC_SEGMENT_64, 72 + 80) + b"__DWARF".ljust(16, b"\0")
        segment += bytes(40) + struct.pack("<II", 1, 0) + section
        commands = uuid_command + segment
        header = struct.pack("<IiiIIIII", fmt.MACHO_64_MAGIC, 0, 0, 10, 2, len(commands), 0, 0)
        self.assertEqual(fmt.macho_section_size(header + commands, "__debug_line"), 1234)
        bare = struct.pack("<IiiIIIII", fmt.MACHO_64_MAGIC, 0, 0, 10, 1, 24, 0, 0)
        self.assertEqual(fmt.macho_section_size(bare + uuid_command, "__debug_line"), 0)

    def test_pdb_guid(self):
        block = 512
        guid = bytes(range(16, 32))
        superblock = fmt.PDB_MAGIC + struct.pack("<IIIIII", block, 1, 4, 16, 0, 1)
        block_map = struct.pack("<I", 2)
        directory = struct.pack("<IIII", 2, 0, 28, 3)
        info = struct.pack("<III", 20000404, 0, 1) + guid
        data = b"".join(
            part.ljust(block, b"\0") for part in (superblock, block_map, directory, info)
        )
        self.assertEqual(fmt.pdb_guid(data), guid)


if __name__ == "__main__":
    unittest.main()
