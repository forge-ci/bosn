#!/usr/bin/env python3
"""Enforce the canonical boolean environment-flag boundary (ENV-05, bosn#930).

All boolean environment-variable parsing must route through:
- Rust: ``crates/bosn-core/src/env_flag.rs`` (``flag``, ``foreign_flag``, ``flag_value``,
  ``is_off_value``, ``parse_strict_bool``)
- Python: ``ci/_env.py`` (``flag``, ``foreign_flag``, ``flag_value``, ``is_off_value``)

Hand-rolled boolean string checks on environment variables (such as
``os.environ.get("X") == "1"``, ``os.environ.get("X") == "true"``, or Rust
``"1" | "true" | "on" | "yes"`` / ``"0" | "false" | "off" | "no"``) are
rejected outside the canonical owners and tests.
"""

from __future__ import annotations

import ast
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
EXEMPT = frozenset(
    {
        "crates/bosn-core/src/env_flag.rs",
        "ci/_env.py",
        "ci/env_flag_boundary.py",
    }
)
EXCLUDED_DIR_NAMES = {"target", ".venv", "__pycache__", "_vender", ".bosn-build"}

RUST_HAND_ROLLED_BOOL_RE = re.compile(
    r'"(?:1|true|on|yes)"\s*\|\s*"(?:1|true|on|yes)"\s*\|\s*"(?:1|true|on|yes)"'
    r'|"(?:0|false|off|no)"\s*\|\s*"(?:0|false|off|no)"\s*\|\s*"(?:0|false|off|no)"'
)
BOOL_LITERALS = frozenset({"0", "1", "true", "false", "yes", "no", "on", "off"})


def _is_env_lookup(node: ast.AST) -> bool:
    if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute):
        if node.func.attr in {"lower", "upper", "strip"}:
            return _is_env_lookup(node.func.value)
        if (
            node.func.attr == "get"
            and isinstance(node.func.value, ast.Attribute)
            and node.func.value.attr == "environ"
        ):
            return True
        if (
            node.func.attr == "getenv"
            and isinstance(node.func.value, ast.Name)
            and node.func.value.id == "os"
        ):
            return True
    if (
        isinstance(node, ast.Subscript)
        and isinstance(node.value, ast.Attribute)
        and node.value.attr == "environ"
    ):
        return True
    return False


def _is_bool_literal(node: ast.AST) -> bool:
    if isinstance(node, ast.Constant) and isinstance(node.value, str):
        return node.value.lower() in BOOL_LITERALS
    if isinstance(node, ast.Tuple | ast.List | ast.Set):
        return bool(node.elts) and all(
            isinstance(elt, ast.Constant)
            and isinstance(elt.value, str)
            and elt.value.lower() in BOOL_LITERALS
            for elt in node.elts
        )
    return False


def scan_python(source: str) -> list[tuple[int, str]]:
    try:
        tree = ast.parse(source)
    except SyntaxError:
        return []
    hits: list[tuple[int, str]] = []
    for node in ast.walk(tree):
        if not isinstance(node, ast.Compare):
            continue
        left = node.left
        for op, right in zip(node.ops, node.comparators, strict=True):
            if isinstance(op, ast.Eq | ast.NotEq | ast.In | ast.NotIn):
                if (_is_env_lookup(left) and _is_bool_literal(right)) or (
                    _is_env_lookup(right) and _is_bool_literal(left)
                ):
                    hits.append((node.lineno, "hand-rolled Python boolean env comparison"))
            left = right
    return hits


def scan_rust(source: str) -> list[tuple[int, str]]:
    hits: list[tuple[int, str]] = []
    for lineno, line in enumerate(source.splitlines(), start=1):
        stripped = line.lstrip()
        if stripped.startswith("//"):
            continue
        if RUST_HAND_ROLLED_BOOL_RE.search(line):
            hits.append((lineno, "hand-rolled Rust boolean env-flag match"))
    return hits


def _is_production_source(path: str) -> bool:
    posix = PurePosixPath(path)
    if path in EXEMPT:
        return False
    if any(part in EXCLUDED_DIR_NAMES for part in posix.parts[:-1]):
        return False
    if posix.parts[0] == "tests" or "/tests/" in path or path.endswith("_tests.rs"):
        return False
    return posix.suffix in {".rs", ".py"} or path == "push"


def scan_repo(root: Path = ROOT) -> list[str]:
    files = subprocess.run(
        ["git", "ls-files"],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    ).stdout.splitlines()
    findings: list[str] = []
    for path in sorted(files):
        if not _is_production_source(path):
            continue
        try:
            source = (root / path).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        hits = scan_rust(source) if path.endswith(".rs") else scan_python(source)
        for lineno, message in hits:
            findings.append(f"{path}:{lineno}: {message}")
    return findings


def main() -> int:
    findings = scan_repo(ROOT)
    if findings:
        print(
            "env_flag_boundary: FAIL (ENV-05) — use bosn_core::env_flag or ci/_env.py:",
            file=sys.stderr,
        )
        for item in findings:
            print(f"  - {item}", file=sys.stderr)
        return 1
    print("env_flag_boundary: OK (0 hand-rolled boolean env parsers)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
