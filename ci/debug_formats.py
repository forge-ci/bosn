"""Read the identity that binds a shipped binary to its debug-symbol sidecar.

Standard library only. Each reader parses just enough of one object format to
answer "is this sidecar the one this binary was built with?":

* ELF: section names, the ``.gnu_debuglink`` name and CRC32, the GNU build-id,
  and whether real (non-``NOBITS``) DWARF line tables are present.
* Mach-O: the ``LC_UUID`` that ``dsymutil`` copies into the ``.dSYM``.
* PE: the CodeView ``RSDS`` record (PDB GUID, age and path).
* PDB (MSF 7.00): the GUID in the PDB info stream.

A reader raises :class:`FormatError` on anything it does not understand rather
than guessing, because a guessed match would let a release ship a sidecar that
cannot symbolize its binary.
"""

from __future__ import annotations

import struct
import zlib
from dataclasses import dataclass
from pathlib import Path


class FormatError(ValueError):
    """The bytes are not the object format the caller expected."""


ELF_MAGIC = b"\x7fELF"
MACHO_64_MAGIC = 0xFEEDFACF
LC_UUID = 0x1B
PDB_MAGIC = b"Microsoft C/C++ MSF 7.00\r\n\x1aDS\x00\x00\x00"
_SHT_NOBITS = 8
_SHF_ALLOC = 0x2


@dataclass(frozen=True)
class ElfSection:
    name: str
    kind: int
    # Loaded at run time (e.g. Rust's .debug_gdb_scripts): not DWARF to carve.
    allocated: bool
    offset: int
    size: int


@dataclass(frozen=True)
class ElfImage:
    sections: tuple[ElfSection, ...]
    data: bytes

    def section(self, name: str) -> ElfSection | None:
        return next((s for s in self.sections if s.name == name), None)

    def contents(self, section: ElfSection) -> bytes:
        if section.kind == _SHT_NOBITS:
            return b""
        return self.data[section.offset : section.offset + section.size]

    def debug_sections(self) -> tuple[ElfSection, ...]:
        """Sections that actually carry DWARF bytes in this file."""
        return tuple(
            s
            for s in self.sections
            if s.name.startswith((".debug_", ".zdebug_"))
            and s.kind != _SHT_NOBITS
            and s.size
            and not s.allocated
        )

    def build_id(self) -> bytes | None:
        note = self.section(".note.gnu.build-id")
        if note is None:
            return None
        raw = self.contents(note)
        if len(raw) < 12:
            raise FormatError("truncated .note.gnu.build-id")
        namesz, descsz, _kind = struct.unpack_from("<III", raw)
        start = 12 + ((namesz + 3) & ~3)
        return raw[start : start + descsz]


@dataclass(frozen=True)
class DebugLink:
    name: str
    crc32: int


def parse_elf(data: bytes) -> ElfImage:
    if data[:4] != ELF_MAGIC:
        raise FormatError("not an ELF file")
    if data[4] != 2 or data[5] != 1:
        raise FormatError("only little-endian ELF64 is supported")
    (shoff,) = struct.unpack_from("<Q", data, 0x28)
    shentsize, shnum, shstrndx = struct.unpack_from("<HHH", data, 0x3A)
    if shoff == 0 or shentsize < 0x40 or shstrndx >= shnum:
        raise FormatError("ELF file has no usable section table")
    raw: list[tuple[int, int, bool, int, int]] = []
    for index in range(shnum):
        base = shoff + index * shentsize
        if base + 0x40 > len(data):
            raise FormatError("truncated ELF section table")
        name, kind, flags = struct.unpack_from("<IIQ", data, base)
        offset, size = struct.unpack_from("<QQ", data, base + 0x18)
        raw.append((name, kind, bool(flags & _SHF_ALLOC), offset, size))
    _, _, _, names_offset, names_size = raw[shstrndx]
    names = data[names_offset : names_offset + names_size]

    def name_at(position: int) -> str:
        end = names.find(b"\x00", position)
        return names[position : end if end >= 0 else len(names)].decode("utf-8", "replace")

    sections = tuple(ElfSection(name_at(n), k, a, o, s) for n, k, a, o, s in raw)
    return ElfImage(sections, data)


def debug_link(image: ElfImage) -> DebugLink | None:
    section = image.section(".gnu_debuglink")
    if section is None:
        return None
    raw = image.contents(section)
    end = raw.find(b"\x00")
    if end < 0:
        raise FormatError(".gnu_debuglink has no terminated file name")
    crc_at = (end + 4) & ~3
    if crc_at + 4 > len(raw):
        raise FormatError(".gnu_debuglink is truncated")
    (crc,) = struct.unpack_from("<I", raw, crc_at)
    return DebugLink(raw[:end].decode("utf-8"), crc)


def file_crc32(path: Path) -> int:
    """The CRC32 GNU tools record in ``.gnu_debuglink`` (zlib's polynomial)."""
    crc = 0
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            crc = zlib.crc32(chunk, crc)
    return crc & 0xFFFFFFFF


def macho_uuid(data: bytes) -> bytes:
    if len(data) < 32:
        raise FormatError("truncated Mach-O header")
    magic, _cpu, _sub, _filetype, ncmds, _sizeofcmds = struct.unpack_from("<IiiIII", data)
    if magic != MACHO_64_MAGIC:
        raise FormatError("not a 64-bit little-endian Mach-O file")
    offset = 32
    for _ in range(ncmds):
        if offset + 8 > len(data):
            raise FormatError("truncated Mach-O load commands")
        command, size = struct.unpack_from("<II", data, offset)
        if command == LC_UUID:
            return data[offset + 8 : offset + 24]
        if size < 8:
            raise FormatError("malformed Mach-O load command")
        offset += size
    raise FormatError("Mach-O file has no LC_UUID")


@dataclass(frozen=True)
class CodeView:
    guid: bytes
    age: int
    pdb_path: str


def _pe_offset(data: bytes, rva: int, sections: list[tuple[int, int, int, int]]) -> int:
    for virtual_address, virtual_size, raw_offset, raw_size in sections:
        if virtual_address <= rva < virtual_address + max(virtual_size, raw_size):
            return raw_offset + (rva - virtual_address)
    raise FormatError(f"RVA {rva:#x} is outside every PE section")


def pe_codeview(data: bytes) -> CodeView:
    if data[:2] != b"MZ":
        raise FormatError("not a PE file")
    (pe,) = struct.unpack_from("<I", data, 0x3C)
    if data[pe : pe + 4] != b"PE\x00\x00":
        raise FormatError("missing PE signature")
    coff = pe + 4
    (nsections,) = struct.unpack_from("<H", data, coff + 2)
    (opt_size,) = struct.unpack_from("<H", data, coff + 16)
    optional = coff + 20
    (magic,) = struct.unpack_from("<H", data, optional)
    if magic != 0x20B:
        raise FormatError("only PE32+ images are supported")
    debug_rva, debug_size = struct.unpack_from("<II", data, optional + 112 + 6 * 8)
    table = optional + opt_size
    sections = []
    for index in range(nsections):
        base = table + index * 40
        vsize, vaddr, rsize, roffset = struct.unpack_from("<IIII", data, base + 8)
        sections.append((vaddr, vsize, roffset, rsize))
    if not debug_rva:
        raise FormatError("PE image has no debug directory")
    start = _pe_offset(data, debug_rva, sections)
    for entry in range(debug_size // 28):
        base = start + entry * 28
        kind, size, _rva, pointer = struct.unpack_from("<IIII", data, base + 12)
        if kind == 2 and data[pointer : pointer + 4] == b"RSDS":
            guid = data[pointer + 4 : pointer + 20]
            (age,) = struct.unpack_from("<I", data, pointer + 20)
            raw = data[pointer + 24 : pointer + size]
            path = raw.split(b"\x00", 1)[0].decode("utf-8", "replace")
            return CodeView(guid, age, path)
    raise FormatError("PE image has no CodeView RSDS record")


def pdb_guid(data: bytes) -> bytes:
    if not data.startswith(PDB_MAGIC):
        raise FormatError("not an MSF 7.00 PDB")
    block_size, _free, _blocks, directory_bytes, _unknown, block_map = struct.unpack_from(
        "<IIIIII", data, len(PDB_MAGIC)
    )
    if block_size not in (512, 1024, 2048, 4096):
        raise FormatError(f"unexpected PDB block size {block_size}")

    def blocks_for(size: int) -> int:
        return (size + block_size - 1) // block_size

    count = blocks_for(directory_bytes)
    map_at = block_map * block_size
    directory_blocks = struct.unpack_from(f"<{count}I", data, map_at)
    directory = b"".join(data[b * block_size : (b + 1) * block_size] for b in directory_blocks)[
        :directory_bytes
    ]
    (streams,) = struct.unpack_from("<I", directory)
    if streams < 2:
        raise FormatError("PDB has no info stream")
    sizes = struct.unpack_from(f"<{streams}I", directory, 4)
    cursor = 4 + 4 * streams
    cursor += 4 * blocks_for(sizes[0] if sizes[0] != 0xFFFFFFFF else 0)
    info_blocks = struct.unpack_from(f"<{blocks_for(sizes[1])}I", directory, cursor)
    info = b"".join(data[b * block_size : (b + 1) * block_size] for b in info_blocks)
    if len(info) < 28:
        raise FormatError("truncated PDB info stream")
    return info[12:28]


LC_SEGMENT_64 = 0x19


def macho_section_size(data: bytes, name: str) -> int:
    """Total size of every Mach-O section called ``name`` (0 when absent)."""
    macho_uuid(data)  # validates the header
    (ncmds,) = struct.unpack_from("<I", data, 16)
    offset, total = 32, 0
    for _ in range(ncmds):
        command, size = struct.unpack_from("<II", data, offset)
        if command == LC_SEGMENT_64:
            (nsects,) = struct.unpack_from("<I", data, offset + 64)
            for index in range(nsects):
                base = offset + 72 + index * 80
                sectname = data[base : base + 16].rstrip(b"\x00").decode("ascii", "replace")
                if sectname == name:
                    total += struct.unpack_from("<Q", data, base + 40)[0]
        offset += size
    return total
