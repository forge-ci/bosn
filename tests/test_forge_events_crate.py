"""forge-events stays self-contained (forge-ci/bosn#907).

It is consumed outside bosn (node agent, control plane, browsers through
wasm32-unknown-unknown), so it may depend on no workspace crate and only on
the pure-Rust serialization crates that build for that target.
"""

from __future__ import annotations

from pathlib import Path

import tomllib

ROOT = Path(__file__).resolve().parents[1]
MANIFEST = ROOT / "crates" / "forge-events" / "Cargo.toml"
WASM_SAFE = {"serde", "serde_json", "schemars"}


def test_forge_events_depends_on_no_bosn_crate() -> None:
    manifest = tomllib.loads(MANIFEST.read_text(encoding="utf-8"))
    for table in ("dependencies", "dev-dependencies", "build-dependencies"):
        for name, spec in manifest.get(table, {}).items():
            is_path = isinstance(spec, dict) and "path" in spec
            assert not is_path, f"{table}.{name} is a path dependency"
            assert not name.startswith("bosn"), f"{table}.{name} is a bosn crate"
    assert set(manifest["dependencies"]) <= WASM_SAFE
    assert "target" not in manifest
