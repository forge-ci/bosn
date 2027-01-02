# Agent notes for Bosn

Canonical agent instructions for `forge-ci/bosn` (`CLAUDE.md` symlinks here, `GEN-044`).
Settled decisions, recorded so they are not re-litigated. Change them only with an explicit new decision, not by inference.

## Unified `soldr lint`-Only + `zccache fp` Mandate (`forge-ci/ci.yml#775`, `GEN-039`, `GATE-016`)

- **ALL linting (Rust AND Python) MUST run exclusively through `soldr lint`** — NO standalone `ruff`, `basedpyright`, `cargo clippy`, or `cargo fmt` calls outside `soldr lint` (including in `ci/lint.py`, `ci/local_gate.py`, `.clud/settings.json`, or CI workflows).
- Root `Cargo.toml` `[workspace.metadata.soldr.lint]` configures `steps = ["fmt", "clippy", "python", "shell"]` plus repo-specific extras (`ci/verify_kernel_boundary.py` and `ci/lint.py --no-soldr`).
- Invoke workspace lint with **`soldr lint --check --locked --features bosn-python/embedded-python-tests`** (do NOT pass the `rust` subcommand for the workspace lane, as `soldr lint rust` skips the built-in `python` step). The excluded pure-Rust widget crate uses `soldr lint rust --check --locked --manifest-path crates/bosn-widget/Cargo.toml` (or `--only fmt` for format-only checks).
- **Warm lint SLA:** `< 120s` warm, `~12s` target, backed by client-side `zccache fp` fingerprint caching (`zccache fp --cache-file .cache/soldr-lint-fp.json check|mark-success|mark-failure`) in `./lint` (`ci/lint.py`), which returns in `< 1s` on unchanged trees. Pass `--no-cache` to `./lint` to bypass `zccache fp`.
- **Lint never runs under bosn (`GATE-016`):** always lint on the host. Pushes from clud sessions are gated by `.clud/settings.json` `pr_checks`, which runs `python3 ci/lint.py` (`zccache fp` + unified `soldr lint`).

## Build, Lint, Test & Push Commands

```bash
./lint                                # Unified soldr lint (Rust + Python + guards) with zccache fp (<1s hit)
./lint --no-cache                     # Bypass zccache fp and run soldr lint directly
soldr lint --check --locked --features bosn-python/embedded-python-tests  # Canonical CI & local-gate lint
soldr lint python --check             # Python-only lint (Ruff + basedpyright) via soldr lint
./install                             # Build dev-profile wheel (BOSN_WHEEL_PROFILE=dev)
bosn run --task test                  # Isolated Python test suite (tests refuse bare host, GATE-005)
bosn run --task rust-test             # Isolated Rust test suite
./push                                # Prooft-attest host lint lane, push --force-with-lease, open/reuse PR
```

## Hard Universal Invariants

- **One required check: `CI summary` (#803).** Branch protection and the `main merge queue` ruleset require only `CI summary` (`ci/ci_summary.py`). Never require another context or add a validating job to `EXEMPT`; new lanes belong in `ci.yml` and `CI summary`'s `needs:`.
- **CI tiers & macOS policy:** PRs, `merge_group` and `main` pushes run minimal CI and build no product (`GEN-047`; cross-target `soldr lint` is the compile proof); the nightly schedule runs full; on GitHub the `ci-test` / `ci-full` labels do not raise a PR's tier (they do in a local `bosn ci run` replay), and `ci-widget` / `ci-full` select the widget lint and tests; changes under `crates/bosn-widget/**` select the `Desktop widget (Linux, WebKitGTK)` job. CI never schedules hosted macOS runners (`ci/lint_no_macos_runners.py`; release smoke in `auto-release.yml` only).
- **Pretag release gate:** releases require full CI green on the exact `main` candidate SHA (`CI full <SHA>`) and go only through `auto-release.yml`. Never create release tags by hand.
- **act2 release authorization:** `act2` releases are pre-authorized when needed to ship Bosn work (require green full `act2` CI on clean default branch, verify tag/release absent, publish via existing tag workflow, verify checksums before bumping Bosn pins).
- **Host Soldr hazard:** never install an exact old Soldr on the host (`uv tool install soldr==<x>`). `~/.local/bin/soldr` and `~/.soldr` are machine-shared; always use the latest Soldr release.
- **Code rules (hard gates in `./lint`):**
  - Parse inputs eagerly into typed structs/enums at the boundary; never probe untyped JSON.
  - Every Rust, Python, and shell source file stays under **1,000 lines** (`ci/lint_file_length.py`); split by responsibility, never raise the limit.
  - Write each embedded directory path once per Rust file via one `concat!` base macro inside `src/` (`ci/lint_include_base.py`).
  - Core `Cargo.lock` never links a webview toolkit (`ci/lint_no_webview_in_core.py`); Rust crates use `kernal-api` as their sole systems facade (`ci/verify_kernel_boundary.py`).
  - Broad `except Exception` handlers in Python keep a sibling `except KeyboardInterrupt` (`ci/lint_kbi.py`).
- **Rust lane & test shape (#503):** one `tests/integration.rs` binary per crate (`autotests = false`); `bosn-python` wheel features (`wheel` = `extension-module` + vendored OpenSSL) stay off by default so workspace tests use `bosn-python/embedded-python-tests` and system OpenSSL.
- **Python packaging:** wheels are always `cp310-abi3-*` (`abi3-py310`), built via `bosn_build_backend.py` (stages `bosn-native` CLI as `bosn` + maturin extension, statically linked OpenSSL on Linux). `./install` builds `BOSN_WHEEL_PROFILE=dev`; release wheels build without it.

## Task-to-Doc Routing

| Working on | Read first |
|---|---|
| Python packaging (`abi3-py310`, `bosn_build_backend.py`), pretag releases, crates.io amalgamation, macOS wheels | [packaging-and-release.md](docs/agents/packaging-and-release.md) |
| Daemon protocol contract, task args/wait, Compose projects, async waits, supervisor, CI engine (`act2`) & capacity | [daemon-and-engine.md](docs/agents/daemon-and-engine.md) |
| Automatic retention, disk pressure, family caps, CI late-create cleanup, shared cache budget, design principles | [retention-and-ci.md](docs/agents/retention-and-ci.md) |
| CI tiers, queue SLO, and local CI engine design | [ci-queue-slo.md](docs/ci-queue-slo.md) · [ci.md](docs/ci.md) · [act-local-ci.md](docs/act-local-ci.md) |
| macOS guest & Recovery smoke | [macos-guest.md](docs/macos-guest.md) |
| Compose projects & CPU priority | [compose-projects.md](docs/compose-projects.md) · [cpu-priority.md](docs/cpu-priority.md) |
| Managed retention & Rust subsystem specs | [rust-managed-retention.md](docs/rust-managed-retention.md) · [rust-registry.md](docs/rust-registry.md) · [rust-manifest-runtime.md](docs/rust-manifest-runtime.md) |
