#!/bin/sh
# Cargo runs every test binary through this runner (.cargo/config.toml;
# forge-ci/ci.yml GATE-005, bosn#361). A test binary (one under
# target/*/deps/) runs in test mode: BOSN_TESTING=1, inherited by everything
# it starts. Unit tests then run anywhere, the developer host included. The
# dangerous paths (a daemon, the CLI, the real Docker client) refuse test
# mode unless the runtime is CI (CI=true: GitHub runners and act), a Docker
# container (a bosn task) or the isolated test image (BOSN_TEST_ISOLATED);
# see crates/bosn-engine/src/test_runtime.rs. `cargo run` is unaffected.
case "$1" in
  */deps/*)
    BOSN_TESTING=1
    export BOSN_TESTING
    ;;
esac
exec "$@"
