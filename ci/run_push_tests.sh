#!/bin/sh
# Run the host-built payload. This task must not compile the workspace.
set -eu

if [ "${BOSN_TEST_ISOLATED:-}" != "1" ]; then
    echo "Run the push tests through the isolated Bosn task." >&2
    exit 2
fi

artifacts=$1
python=$(uv python find 3.13)
python_lib=$("$python" -c 'import sysconfig; print(sysconfig.get_config_var("LIBDIR"))')
export LD_LIBRARY_PATH="$python_lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

soldr cargo nextest run --archive-file "$artifacts/rust.tar.zst" \
    --workspace-remap /repo

UV_PROJECT_ENVIRONMENT=$(mktemp -d)
export UV_PROJECT_ENVIRONMENT
uv sync --python "$python" --frozen --all-groups --no-install-project
uv pip install --python "$UV_PROJECT_ENVIRONMENT/bin/python" --no-deps "$artifacts"/*.whl
uv run --no-sync pytest -q -m 'not docker' -p no:cacheprovider
