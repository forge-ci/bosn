#!/usr/bin/env python3
"""Shrink-only raw environment-access ratchet and docs/env.json lockstep check (ENV-01..06).

Verifies:
1. ``docs/env.json`` is valid, sorted, and in 1:1 lockstep with both
   ``crates/bosn-core/src/env_key.rs`` (Rust ``EnvKey``) and ``ci/_env.py`` (Python ``EnvKey``).
2. No tracked Rust (``*.rs``) or Python (``*.py``, ``push``) file outside the
   reviewed adapters exceeds its shrink-only ceiling in ``ci/env_access_baseline.json``,
   and no migrated file (absent from the baseline) re-introduces raw environment access.

Usage:
    python3 ci/env_access_ratchet.py [--list] [--write-baseline]
"""

from __future__ import annotations

import argparse
import ast
import json
import re
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
ENV_JSON = ROOT / "docs" / "env.json"
RUST_ENV_KEY = ROOT / "crates" / "bosn-core" / "src" / "env_key.rs"
PY_ENV_KEY = ROOT / "ci" / "_env.py"
BASELINE_PATH = ROOT / "ci" / "env_access_baseline.json"

ADAPTERS = frozenset(
    {
        "crates/bosn-core/src/env_key.rs",
        "crates/bosn-core/src/env_flag.rs",
        "ci/_env.py",
    }
)
EXCLUDED_DIR_NAMES = {"target", ".venv", "__pycache__", "_vender", ".bosn-build"}

RUST_PROCESS_ENV_RE = re.compile(
    r"\benv\s*::\s*(?:var|var_os|vars|vars_os|set_var|remove_var)\s*\("
)
RUST_CHILD_ENV_RE = re.compile(r"\.\s*(?:env|envs|env_remove|env_clear)\s*\(")
RUST_MASK_RE = re.compile(
    r'//[^\n]*|/\*.*?\*/|b?r(#*)".*?"\1|b?"(?:\\.|[^"\\])*"|b?\'(?:\\.|[^\'\\])\'',
    re.DOTALL,
)
PY_OS_ENV_NAMES = frozenset({"environ", "getenv", "putenv", "unsetenv"})


def mask_rust(source: str) -> str:
    """Blank comments and string/char literals while preserving newlines."""
    return RUST_MASK_RE.sub(lambda match: re.sub(r"[^\n]", " ", match.group(0)), source)


def rust_count(source: str) -> int:
    masked = mask_rust(source)
    return len(RUST_PROCESS_ENV_RE.findall(masked)) + len(RUST_CHILD_ENV_RE.findall(masked))


def _adapter_env_call(value: ast.AST, adapters: set[str]) -> bool:
    if isinstance(value, ast.Call):
        func = value.func
        if (
            isinstance(func, ast.Attribute)
            and func.attr in {"snapshot", "child_env"}
            and isinstance(func.value, ast.Name)
            and func.value.id in adapters
        ):
            return True
        if isinstance(func, ast.Attribute) and func.attr in {
            "_environment",
            "child_environment",
            "bootstrap_environment",
            "windows_powershell_env",
        }:
            return True
        if isinstance(func, ast.Name) and func.id in {
            "child_environment",
            "bootstrap_environment",
            "windows_powershell_env",
        }:
            return True
    return False


def _local_from_adapter(
    value: ast.AST, parents: dict[ast.AST, ast.AST], adapters: set[str]
) -> bool:
    if not isinstance(value, ast.Name):
        return False
    scope: ast.AST = value
    while not isinstance(scope, ast.FunctionDef | ast.AsyncFunctionDef):
        if isinstance(scope, ast.Module | ast.Lambda | ast.ClassDef):
            return False
        scope = parents[scope]
    for node in ast.walk(scope):
        if isinstance(node, ast.arg) and node.arg == value.id:
            return True
        if (
            isinstance(node, ast.Assign)
            and len(node.targets) == 1
            and isinstance(node.targets[0], ast.Name)
            and node.targets[0].id == value.id
            and _adapter_env_call(node.value, adapters)
        ):
            return True
    return False


def _collect_imports(tree: ast.AST) -> tuple[set[str], set[str]]:
    imported: set[str] = set()
    adapters: set[str] = set()
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom) and node.module == "os":
            imported.update(a.asname or a.name for a in node.names if a.name in PY_OS_ENV_NAMES)
        elif isinstance(node, ast.Import):
            adapters.update(a.asname or a.name for a in node.names if a.name in {"_env", "ci._env"})
        elif isinstance(node, ast.ImportFrom) and node.module in {"ci", "ci._env", "_env"}:
            adapters.update(a.asname or a.name for a in node.names if a.name == "_env")
    return imported, adapters


def _is_raw_python_env_node(
    node: ast.AST,
    imported: set[str],
    adapters: set[str],
    parents: dict[ast.AST, ast.AST],
) -> bool:
    if (
        isinstance(node, ast.Attribute)
        and node.attr in PY_OS_ENV_NAMES
        and isinstance(node.value, ast.Name)
        and node.value.id == "os"
    ):
        return True
    if isinstance(node, ast.Name) and node.id in imported and isinstance(node.ctx, ast.Load):
        return True
    if isinstance(node, ast.keyword) and node.arg == "env":
        return not _adapter_env_call(node.value, adapters) and not _local_from_adapter(
            node.value, parents, adapters
        )
    return False


def python_count(source: str) -> int:
    try:
        tree = ast.parse(source)
    except (SyntaxError, ValueError):
        return 0
    imported, adapters = _collect_imports(tree)
    parents = {child: node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}
    return sum(
        1 for node in ast.walk(tree) if _is_raw_python_env_node(node, imported, adapters, parents)
    )


def is_scanned(path: str) -> bool:
    posix = PurePosixPath(path)
    if any(part in EXCLUDED_DIR_NAMES for part in posix.parts[:-1]):
        return False
    return posix.suffix in {".rs", ".py"} or path == "push"


def count_file(path: str, source: str | None) -> int:
    if source is None or path in ADAPTERS:
        return 0
    if path.endswith(".rs"):
        return rust_count(source)
    if path.endswith(".py") or path == "push":
        return python_count(source)
    return 0


def tracked_files(root: Path = ROOT) -> list[str]:
    stdout = subprocess.run(
        ["git", "ls-files"],
        cwd=root,
        check=True,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    ).stdout
    return [path for path in stdout.splitlines() if is_scanned(path)]


def check_registry_lockstep(root: Path = ROOT) -> list[str]:
    """Verify docs/env.json, Rust EnvKey, and Python EnvKey carry identical keys."""
    errors: list[str] = []
    env_json = root / "docs" / "env.json"
    if not env_json.is_file():
        return ["docs/env.json is missing (GEN-035)"]
    doc = json.loads(env_json.read_text(encoding="utf-8"))
    keys = doc.get("keys")
    if doc.get("schema_version") != 1 or not isinstance(keys, list) or not keys:
        return ["docs/env.json: expected schema_version=1 and non-empty keys list"]
    names = [entry["name"] for entry in keys]
    if names != sorted(set(names)):
        errors.append("docs/env.json: keys must be unique and sorted by name")
    json_set = set(names)

    rust_src = (root / "crates" / "bosn-core" / "src" / "env_key.rs").read_text(encoding="utf-8")
    rust_names = set(re.findall(r'Self::[A-Za-z0-9_]+\s*=>\s*"([^"]+)"', rust_src))
    if rust_names != json_set:
        missing = sorted(json_set - rust_names)
        extra = sorted(rust_names - json_set)
        errors.append(
            f"crates/bosn-core/src/env_key.rs out of sync with docs/env.json "
            f"(missing={missing[:5]}, extra={extra[:5]})"
        )

    py_src = (root / "ci" / "_env.py").read_text(encoding="utf-8")
    tree = ast.parse(py_src)
    py_names: set[str] = set()
    for node in tree.body:
        if isinstance(node, ast.ClassDef) and node.name == "EnvKey":
            for stmt in node.body:
                if (
                    isinstance(stmt, ast.Assign)
                    and isinstance(stmt.value, ast.Constant)
                    and isinstance(stmt.value.value, str)
                ):
                    py_names.add(stmt.value.value)
    if py_names != json_set:
        missing = sorted(json_set - py_names)
        extra = sorted(py_names - json_set)
        errors.append(
            f"ci/_env.py out of sync with docs/env.json (missing={missing[:5]}, extra={extra[:5]})"
        )
    return errors


def inventory(root: Path = ROOT) -> dict[str, int]:
    counts: dict[str, int] = {}
    for path in tracked_files(root):
        try:
            source = (root / path).read_text(encoding="utf-8", errors="replace")
        except OSError:
            continue
        found = count_file(path, source)
        if found:
            counts[path] = found
    return dict(sorted(counts.items()))


def _check_against_baseline(counts: dict[str, int]) -> list[str]:
    if not BASELINE_PATH.is_file():
        return ["ci/env_access_baseline.json is missing"]
    failures: list[str] = []
    baseline: dict[str, int] = json.loads(BASELINE_PATH.read_text(encoding="utf-8"))
    for path, found in counts.items():
        allowed = baseline.get(path, 0)
        if found > allowed:
            failures.append(
                f"{path}: raw env access grew {allowed} -> {found} "
                "(use bosn_core::env_key::EnvKey or ci/_env.py)"
            )
    for path, allowed in sorted(baseline.items()):
        if not (ROOT / path).is_file():
            failures.append(f"{path}: stale entry in ci/env_access_baseline.json")
        elif counts.get(path, 0) < allowed:
            print(
                f"env_access_ratchet: notice: {path} shrank {allowed} -> {counts.get(path, 0)} "
                "(shrink ci/env_access_baseline.json to lock in the win)"
            )
    return failures


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--list", dest="list_all", action="store_true")
    parser.add_argument("--write-baseline", action="store_true")
    args = parser.parse_args(argv)

    lockstep_errors = check_registry_lockstep(ROOT)
    counts = inventory(ROOT)

    if args.write_baseline:
        BASELINE_PATH.write_text(
            json.dumps(counts, indent=2, sort_keys=True) + "\n", encoding="utf-8"
        )
        print(
            f"env_access_ratchet: wrote baseline with {sum(counts.values())} sites "
            f"across {len(counts)} files"
        )
        return 1 if lockstep_errors else 0

    if args.list_all:
        print(f"env_access_ratchet: {sum(counts.values())} raw sites in {len(counts)} files")
        for path, found in sorted(counts.items(), key=lambda row: (-row[1], row[0])):
            print(f"  {found:5d} {path}")
        return 0

    failures = [*lockstep_errors, *_check_against_baseline(counts)]
    if failures:
        print("env_access_ratchet: FAIL (ENV-01..06, bosn#930)", file=sys.stderr)
        for item in failures:
            print(f"  - {item}", file=sys.stderr)
        return 1
    print(
        f"env_access_ratchet: OK ({sum(counts.values())} baselined raw sites across "
        f"{len(counts)} files; 0 regressions; docs/env.json in lockstep)"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
