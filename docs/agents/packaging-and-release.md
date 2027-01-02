# Packaging, Releases, and macOS Policy

Detailed settled decisions extracted from root [AGENTS.md](../../AGENTS.md) (`GEN-044`).

## Python packaging

- **The extension is `abi3-py310`. Always. Only.** `crates/bosn-python/Cargo.toml`
  declares `pyo3/abi3-py310`; every platform wheel is tagged `cp310-abi3-*` and ships
  `bosn/_native.abi3.so` (`.pyd` on Windows). `requires-python = ">=3.10"`.
  - Do **not** build interpreter-specific wheels (`cp311-cp311`, etc.). One abi3 wheel
    per platform covers CPython 3.10+. This is the fleet-wide policy (soldr, fbuild,
    zccache, running-process all use `abi3-py310`); it is also what lets the macOS
    wheels cross-compile on Linux with no target-side CPython.
  - `ci/verify_installed_wheel.py` and `ci/verify_cross_wheel.py` assert the
    `cp310-abi3` tag and the `_native.abi3.so` / `.pyd` extension name. Keep them in
    lockstep with any change here.

- **Build backend: `bosn_build_backend.py` stays; the bin cannot ride on maturin.**
  Bosn's wheel needs **both** a PyO3 abi3 extension (`bosn._native`, used by
  `import bosn`) **and** the `bosn-native` CLI. maturin builds one artifact kind per
  wheel — a pyo3 extension **or** a `bindings="bin"` binary — and does **not** ship a
  bin alongside a pyo3 extension (verified by building it: bin un-disabled → wheel
  `scripts: []`). soldr is **not** a counterexample: soldr's wheel is `py3-none-*`,
  binary-only, with no extension, so it can be pure `build-backend = "soldr"`. Bosn
  cannot. So a custom PEP 517 backend that builds the CLI and stages it, then lets
  maturin build the extension, is the correct shape — do not "simplify" it away.
  - **The `bosn` command IS the native binary** (#262, done): the backend stages the
    CLI into the wheel's `.data/scripts/` (installed on PATH as `bosn`) — there is no
    `native_cli.py` launcher and no `[project.scripts]`. The Cargo bin stays
    `bosn-native` (bosn-service already owns a `bosn` bin; a second would collide on
    `target/<profile>/bosn`); the backend renames it to `bosn` while staging.
  - **One OpenSSL, statically linked (#265, decided).** Linux TLS comes from
    kernal-api's `http-client` (reqwest `default-tls`, i.e. OpenSSL; macOS uses
    Security.framework, Windows SChannel). `crates/bosn-python` enables
    `openssl-sys/vendored` on Linux, so the extension and the CLI each link OpenSSL
    statically: no `bosn.libs/` OpenSSL, no `.data/scripts/` sidecars, no `$ORIGIN`
    rpath. Both wheel verifiers reject any bundled `libssl`/`libcrypto`. An rpath into
    `bosn.libs/` was rejected (auditwheel hash-renames the sonames and does not repair
    scripts). rustls is the fleet's choice (soldr, zccache, fbuild) and the eventual
    target, but needs a TLS-backend feature in kernal-api first; when it lands, drop the
    vendored dependency (kernal-api#427). Dropping `bosn_build_backend.py` entirely still waits on
    **soldr#3239** (native aux-bin staging).

- **Test install profile (#600, decided 2026-10-09): `./install` builds a `dev`-profile
  wheel.** It exports `BOSN_WHEEL_PROFILE=dev` (unless already set) from
  `ci/dev_profile.sh`, which `./lint` and `./test` source too: the variable is a uv
  cache key, so a bare `uv run` without it rebuilt the wheel in release (#503). Both the
  `bosn-native` CLI and the extension build with Cargo's `dev` profile; the backend
  accepts only `release` (the default) or `dev`. This is the wheel the local gate and
  the `linux` lane test. Release-profile wheels are built **only** by the
  `native-wheel`/Darwin lanes (full CI) and `auto-release.yml`, which run `uv build`
  without the variable and verify the result. Never set `BOSN_WHEEL_PROFILE` in a
  release or native-wheel lane.
  The Linux test lane and its cache writer restore Soldr cook dependencies with
  `--profile dev --package bosn-python -- --features wheel` (#727).

## Releasing (the pretag release gate)

- **The version is written once**: `[workspace.package].version` in the root `Cargo.toml`
  (the zccache/soldr pattern). `bosn`, `bosn-python` and `bosn-service` inherit it, the wheel
  reads it through maturin (`dynamic = ["version"]`), `bosn.__version__` comes from the loaded
  extension, and `uv.lock` records the project as dynamic. `ci/verify_release.py` refuses any
  second copy. `bosn-service` builds the shipped `bosn` binary and daemon, so it must inherit.
  The other internal crates are never published, ship no artifacts, and keep their own versions.
- **Prepare the version by PR**: `./bump patch` (or `minor`, `major`, `X.Y.Z`) rewrites that
  one line and refreshes `Cargo.lock`'s two workspace entries. Merging it releases nothing.
- **Request the release for the exact merged SHA** (`<SHA>` = full 40-hex commit on `main`):
  1. Full CI on that SHA: `gh workflow run ci.yml -f tier=full -f commit_sha=<SHA>`. ci.yml
     names the run `CI full <SHA>`; wait for it to go green and note its run ID.
  2. Optional release-request issue (the control record): body lines
     `candidate_sha: <SHA>` and `tag: vX.Y.Z`. The release comments and closes it.
  3. Dry run, then publish:
     `gh workflow run auto-release.yml -f candidate_sha=<SHA> -f full_ci_run_id=<ID> [-f issue=<N>]`
     (dry by default), then the same with `-f dry_run=false`.
- **What the gate enforces** (`ci/release_gate.py`, the guard job every other job needs):
  the SHA is full, lowercase, checked out, and reachable from `origin/main`; the CI run is a
  `workflow_dispatch` of `ci.yml` from `main` named `CI full <SHA>`, completed `success`, with
  every full-tier cell (`ci/verify_full_coverage.py`'s `REQUIRED`) and `Full CI coverage` successful;
  tag `v<version>` is new or already names that SHA; a named issue is open and names the same SHA and tag.
  The tag is created only by the `GitHub release` job (`gh release create --target <SHA>`).
- **Publishing order: GitHub, PyPI, promotion (REL-016).** `github-release` publishes every asset
  with `SHA256SUMS` as a **pre-release**. `publish-pypi` downloads the wheels from that release,
  checks them with `sha256sum --check` and uploads those files. `finalize` then makes it a full
  release and "latest", and reports to the release-request issue. "Latest" therefore never names a
  version PyPI lacks. A pre-release whose run is red means that PyPI is not complete.
- **Retry with "Re-run failed jobs" on the same run** once anything is published, never by
  bumping the version. That keeps the built wheels. A new dispatch of the same SHA builds them
  again, and it is refused if they differ from the published ones. Before anything is published,
  a new dispatch is fine.

  | State found | What happens |
  |---|---|
  | No release | Create the pre-release |
  | Draft left by an interrupted upload | Send the files again, then publish it as a pre-release |
  | Release holds the same files | Nothing to publish; go on to PyPI |
  | Release holds other files | Refuse; published files are never replaced |
  | PyPI has some of the wheels, identical | Upload only the missing ones |
  | PyPI has a wheel with other bytes | Refuse; the release stays a pre-release |
  | PyPI publishing switched off | Promote without PyPI and say so in the summary |
  | Already promoted | No change; "latest" never moves back to an older version |

  `auto-release.yml` has no push or tag trigger.
  `tests/test_auto_release_guard.py` holds the gate and that wiring.
- **A release is exactly four `cp310-abi3` wheels**: Linux x86_64 (`manylinux_2_39`, so glibc
  ≥ 2.39), Windows x86_64, and both Darwin targets. No sdist.
- **Debug symbols ship as GitHub release sidecars only (REL-009, #906).** `[profile.release]`
  keeps `debug = "line-tables-only"`, `strip = "none"` and `split-debuginfo = "off"`; the
  backend sets `packed` for Darwin targets. After `uv build`, `ci/stage_debug_symbols.py stage`
  carves each wheel binary into per-target `bosn-v<version>-<triple>-symbols.tar.zst` sidecars
  listed in `SHA256SUMS`. `check-wheels` fails any wheel that carries DWARF or a symbol sidecar.
- **PyPI uses trusted publishing** (OIDC): requires `vars.PUBLISH_PYPI == 'true'` and the
  pypi.org trusted publisher for `bosn` (`forge-ci/bosn`, `auto-release.yml`, environment `pypi`).
- The build steps are **copies** of `ci.yml`'s wheel lanes, not a shared `workflow_call`:
  change both together.

### crates.io: one amalgamated `bosn` crate

- **Only `bosn` is published.** `crates/bosn` is a facade that, in the workspace,
  re-exports the internal crates (`bosn::core`, `engine`, `generation`, `registry`,
  `setup`, `service`). `ci/publish_amalgamate.py` rewrites it into one self-contained crate.
  Every internal crate and `bosn-python` is `publish = false`.
- **The script rewrites in place, so never run it on the working copy.** Publish by hand
  from a disposable worktree:

  ```bash
  git worktree add ../bosn-extern/bosn-publish vX.Y.Z
  cd ../bosn-extern/bosn-publish
  python ci/publish_amalgamate.py --root .
  cargo package -p bosn --allow-dirty
  cargo publish -p bosn --allow-dirty
  ```

- **Keep the facade's `[dependencies]` in step** with the internal crates' external dependencies.

## macOS (issue #252)

- **Hosted macOS runners are reserved for the release smoke check.**
  `ci/lint_no_macos_runners.py` rejects macOS runner labels outside the gated
  `darwin-hosted-smoke` job in `.github/workflows/auto-release.yml`; `ci.yml` schedules none.
  Both `x86_64-apple-darwin` and `aarch64-apple-darwin` wheels build on `ubuntu-latest`
  through `forge-ci/setup-soldr@v0` + `soldr prepare --target …` using Soldr's LLVM 21.1.5
  and managed Apple SDK 14.5 — never Xcode, zig, or osxcross.
- **Linux verifies macOS wheels statically; only the release executes them on matching hosted Macs.**
  `ci/verify_cross_wheel.py` checks the Mach-O extension and bundled CLI (floors: 10.12 x86_64,
  11.0 arm64).
- **The legacy Recovery smoke remains advisory in `macos-x64-execute.yml`** (nightly + manual,
  never a required check or release gate). See [macos-guest.md](../macos-guest.md).
