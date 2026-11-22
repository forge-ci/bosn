"""Minimal ELF64 images for the static-CLI checks (backend and wheel verifier)."""

from __future__ import annotations

import struct


def elf64(*, interpreter: bytes | None = None, needed: bool = False) -> bytes:
    """A minimal little-endian ELF64 image: a PT_DYNAMIC segment (as static-pie
    keeps), optionally a PT_INTERP and a DT_NEEDED entry."""
    headers = []
    payload = b""
    base = 64 + 56 * (2 if interpreter else 1)
    if interpreter is not None:
        headers.append(struct.pack("<IIQQQQQQ", 3, 4, base, 0, 0, len(interpreter) + 1, 0, 1))
        payload += interpreter + b"\0"
    dynamic = (struct.pack("<qQ", 1, 0) if needed else b"") + struct.pack("<qQ", 0x1E, 0)
    dynamic += struct.pack("<qQ", 0, 0)
    headers.append(struct.pack("<IIQQQQQQ", 2, 6, base + len(payload), 0, 0, len(dynamic), 0, 8))
    payload += dynamic
    ident = b"\x7fELF" + bytes([2, 1, 1]) + bytes(9)
    header = ident + struct.pack(
        "<HHIQQQIHHHHHH", 3, 62, 1, 0, 64, 0, 0, 64, 56, len(headers), 64, 0, 0
    )
    return header + b"".join(headers) + payload
