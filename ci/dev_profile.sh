# Shared by ./install, ./lint, ./test and manifest tasks: the one place the
# dev/test wheel profile default is written (AGENTS.md, "Test install profile").
# SOLDR_PEP517_PROFILE selects the Cargo profile soldr's PEP 517 backend builds
# the extension and the bundled `bosn` CLI with; it beats pyproject's release
# default and is a uv cache key (pyproject.toml), so every `uv sync` and
# `uv run` of a dev checkout must see the same value. Without it a bare
# `uv run` in ./lint saw the key change and rebuilt bosn in release profile
# (about 5 minutes per gate, bosn#503), which ./test then reused.
export SOLDR_PEP517_PROFILE="${SOLDR_PEP517_PROFILE:-dev}"
