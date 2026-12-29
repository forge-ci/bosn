#!/usr/bin/env python3
"""AST anti-hazard guard for Python stringly/dictly regressions (STR-04..06, DCT-01..02).

Checks the refactored Python control-plane modules for:
- STR002: ``str``-annotated closed-set fields on dataclasses (outside ``# stringly-ok:``)
- STR004: ``Literal["a", "b", ...]`` with 2+ string members (use a plain ``Enum``)
- STR005: ``class X(StrEnum)`` or ``(str, Enum)`` (use a plain ``Enum``)
- STR006: untyped ``dict[str, Any]`` / ``dict[str, object]`` bags outside ``# stringly: edge``

Usage:
    python3 ci/lint_stringly.py [--report]
"""

from __future__ import annotations

import ast
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

COVERED_FILES: tuple[str, ...] = (
    "bosn_build_backend.py",
    "ci/_env.py",
    "ci/cancel_superseded.py",
    "ci/ci_queue_timing.py",
    "ci/local_gate.py",
    "ci/macos_execute_plan.py",
    "ci/native_performance_baseline.py",
    "ci/recovery_wheel_result.py",
    "ci/release_gate.py",
    "ci/select_ci_tier.py",
    "ci/sign_windows_release.py",
    "ci/stage_debug_symbols.py",
    "ci/test.py",
    "ci/verify_installed_wheel.py",
)

BAG_CONTAINERS = frozenset({"dict", "Dict", "Mapping", "MutableMapping"})
BAG_VALUES = frozenset({"Any", "object"})
CLOSED_SET_FIELD_RE = re.compile(
    r"(^|_)(mode|kind|state|status|phase|tier|policy|outcome|verdict|trust|severity|action|role)$"
)
EDGE_MARKER = "# stringly: edge"
OK_MARKER_RE = re.compile(r"#\s*stringly-ok:\s*(\S.*)$")
EDGE_FUNC_RE = re.compile(r"^(main|parse_.*)$")

Finding = tuple[int, str]


def _name(node: ast.expr) -> str | None:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        return node.attr
    return None


def _is_dataclass(node: ast.ClassDef) -> bool:
    for dec in node.decorator_list:
        target = dec.func if isinstance(dec, ast.Call) else dec
        if _name(target) == "dataclass":
            return True
    return False


def _is_str_annotation(ann: ast.expr) -> bool:
    if isinstance(ann, ast.Name):
        return ann.id == "str"
    if isinstance(ann, ast.BinOp) and isinstance(ann.op, ast.BitOr):
        names = {_name(ann.left), _name(ann.right)}
        return names <= {"str", None} and "str" in names
    return False


def _is_bag_annotation(ann: ast.expr) -> bool:
    for sub in ast.walk(ann):
        if isinstance(sub, ast.Subscript) and _name(sub.value) in BAG_CONTAINERS:
            args = sub.slice.elts if isinstance(sub.slice, ast.Tuple) else []
            if len(args) == 2 and _name(args[0]) == "str" and _name(args[1]) in BAG_VALUES:
                return True
    return False


class _Scanner(ast.NodeVisitor):
    def __init__(self, lines: list[str]) -> None:
        self.lines = lines
        self.found: list[Finding] = []
        self._edge_depth = 0

    def _add(self, node: ast.AST, rule: str) -> None:
        line = getattr(node, "lineno", 0)
        text = self.lines[line - 1] if 0 < line <= len(self.lines) else ""
        if not OK_MARKER_RE.search(text):
            self.found.append((line, rule))

    def _def_is_edge(self, node: ast.FunctionDef | ast.AsyncFunctionDef) -> bool:
        if EDGE_FUNC_RE.match(node.name):
            return True
        start = min([node.lineno, *(d.lineno for d in node.decorator_list)])
        window = self.lines[max(0, start - 2) : node.lineno]
        return any(EDGE_MARKER in line for line in window)

    def _visit_func(self, node: ast.FunctionDef | ast.AsyncFunctionDef) -> None:
        edge = self._def_is_edge(node)
        self._edge_depth += int(edge)
        if self._edge_depth == 0 and node.returns is not None and _is_bag_annotation(node.returns):
            self._add(node, "STR006")
        self.generic_visit(node)
        self._edge_depth -= int(edge)

    visit_FunctionDef = _visit_func
    visit_AsyncFunctionDef = _visit_func

    def visit_arg(self, node: ast.arg) -> None:
        if (
            self._edge_depth == 0
            and node.annotation is not None
            and _is_bag_annotation(node.annotation)
        ):
            self._add(node, "STR006")
        self.generic_visit(node)

    def visit_ClassDef(self, node: ast.ClassDef) -> None:
        bases = {_name(base) for base in node.bases}
        if "StrEnum" in bases or {"str", "Enum"} <= bases:
            self._add(node, "STR005")
        if _is_dataclass(node):
            for stmt in node.body:
                if (
                    isinstance(stmt, ast.AnnAssign)
                    and isinstance(stmt.target, ast.Name)
                    and _is_str_annotation(stmt.annotation)
                    and CLOSED_SET_FIELD_RE.search(stmt.target.id)
                ):
                    self._add(stmt, "STR002")
        self.generic_visit(node)

    def visit_Subscript(self, node: ast.Subscript) -> None:
        if _name(node.value) == "Literal":
            elts = node.slice.elts if isinstance(node.slice, ast.Tuple) else [node.slice]
            if sum(isinstance(e, ast.Constant) and isinstance(e.value, str) for e in elts) >= 2:
                self._add(node, "STR004")
        self.generic_visit(node)


def scan_text(source: str) -> list[Finding]:
    tree = ast.parse(source)
    scanner = _Scanner(source.splitlines())
    scanner.visit(tree)
    return sorted(scanner.found)


def scan_repo(root: Path = ROOT) -> dict[str, list[Finding]]:
    results: dict[str, list[Finding]] = {}
    for rel in COVERED_FILES:
        path = root / rel
        if not path.is_file():
            continue
        hits = scan_text(path.read_text(encoding="utf-8"))
        if hits:
            results[rel] = hits
    return results


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else list(argv)
    found = scan_repo(ROOT)
    if "--report" in argv:
        for path, hits in sorted(found.items()):
            for lineno, rule in hits:
                print(f"{path}:{lineno} {rule}")
        return 0
    if found:
        print("lint_stringly: FAIL (STR-04..06, DCT-01..02):", file=sys.stderr)
        for path, hits in sorted(found.items()):
            for lineno, rule in hits:
                print(f"  - {path}:{lineno} {rule}", file=sys.stderr)
        return 1
    print(f"lint_stringly: OK ({len(COVERED_FILES)} modules checked)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
