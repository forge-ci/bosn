# Sourced by ./install, ./lint and ./test: the one place the dev/test wheel
# profile default is written (AGENTS.md, "Test install profile").
# SOLDR_PEP517_PROFILE selects the Cargo profile soldr's PEP 517 backend builds
# the extension and the bundled `bosn` CLI with, and it is a uv cache key
# (pyproject.toml), so every `uv sync` and `uv run` of a dev checkout must see
# the same value. Without it a bare `uv run` in ./lint saw the key change and
# rebuilt bosn in release profile (about 5 minutes per gate, bosn#503).
export SOLDR_PEP517_PROFILE="${SOLDR_PEP517_PROFILE:-dev}"
