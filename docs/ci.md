# Local CI: `bosn ci`

`bosn ci` runs a repository's CI workflow on this machine, on an engine the
bosn daemon creates for that run and removes afterwards. It serves agents
(bounded, cursor-based output and stable exit codes) and humans. Tracking issue:
#323.

```sh
bosn ci run                             # push trigger, minimal mode, ci.yml; waits
bosn ci run --trigger pr --mode test    # pull_request + ci-test label
bosn ci run --detach                    # queue it, print the run ID and return
bosn ci run --workflow .github/workflows/installer-check.yml --job public-host \
  --event workflow_call --input release_tag=2.8.25 --input mode=candidate \
  --matrix target:x86_64-unknown-linux-musl --env PYTEST_ADDOPTS=-s
bosn ci list
bosn ci show RUN                        # Run -> stage -> job -> step tree
bosn ci logs RUN --follow               # or --since-seq N --limit N
bosn ci report RUN --json               # agent contract: first failure + tail
bosn ci cancel RUN | retry RUN [--job K] [--detach] | wait RUN --deadline-ms N
bosn ci runners [list|drain|resume|set-limit N|prune-cache|cache|clear-cache]
```

A running run shows **cancelling** as soon as the daemon accepts a cancel
request. It remains active and holds its runner slot while the engine stops and
cleans up. The final status becomes **done / cancelled** after teardown. The
wire record keeps `state: running` during that interval and adds the optional
`cancel_requested_at` timestamp for clients to display.

`--timeout-secs N` (default 2 hours) bounds the whole run from the moment it
starts: resolving and pulling images, preparing the engine and running act. A
run that exceeds it ends `timed_out`; cleanup can remain unconfirmed or deferred
until the daemon proves the relevant resources are gone.

Secure-random failures name the operation, category, and its 3- or 5-second
limit. `operating-system secure randomness unavailable` identifies an OS
entropy failure; `runtime unavailable`, `worker failed`, `capacity exhausted`,
and `cancelled` identify different failures. A `deadline expired` report means
the caller stopped waiting: the worker may have been queued or blocked, and
the report cannot establish which. Each process shares bounded pools for these
operations; a timed-out worker keeps its admission slot until it actually ends.
No fallback ID or token is generated.

The secure-random limit is separate from a daemon request deadline (the client
could not get a timely response), the whole-run timeout, and a `ci wait`
observation deadline. Check daemon status and host load when the daemon itself
does not respond; a request deadline alone does not identify an entropy failure.

Engine setup has separate outer limits in the daemon's `<state>/config.toml`:

```toml
[ci_timeouts]
prepare_secs = 1800     # engine preparation and reservation outer limit
enrollment_secs = 900   # each native enrollment phase
reservation_secs = 180  # native recovery reservation command
```

Each value must be between 1 and 43200 seconds. Restart the daemon after
changing its configuration. These settings bound Bosn's commands; they do not
replace the overall run deadline. Bosn forwards a changed enrollment or reservation setting to act2; unchanged
values retain act2's historical defaults (900 seconds for enrollment and 180
seconds for reservation). The operation limit is reported separately from the
whole-run and outer limits. Some act2 sub-operations still use shorter limits,
including lock probes, so the operation limit is not a guarantee that every
nested operation can wait for that full duration. A deadline does not prove a
blocked operating-system operation has stopped; ownership and recovery fences
remain in force until cleanup is proven. Error messages include measured phase
duration and the outer limit when available.
Stage durations use the daemon's monotonic clock. A live duration is sampled
for status and is not persisted; if the daemon stops mid-stage, that duration
is unavailable after restart. `bosn ci wait --deadline-ms` only bounds the
observation; it does not stop a detached run. Cleanup and recovery have their own safety limits and retain
unacknowledged resources for reconciliation.

A newer client requests automatic daemon handoff only through a recovery-aware
operation. Daemons that do not support that operation stay running; a supported
daemon also defers handoff while its recovery journal or helper records are
pending. If recovery reports that a source volume is missing, inspect the daemon
logs for the engine ID and preserve its registry and Docker resources. On Linux
with the user service, `journalctl --user -u com.zackees.bosn.service` shows
those logs. A missing volume is not proof that its data can be recovered; there
is currently no supported force-clear procedure for this state. Docker access
and ownership errors are distinct from a confirmed missing volume.

`bosn ci list` includes an `owner` column: comma-separated client PIDs for live
owned runs, `detached` for live runs without owners, and `-` for finished runs.
JSON list/status replies expose `owner_pids`. Owners are in-memory only; a daemon
restart forgets them.

## A run lives as long as its client

`bosn ci run` and `bosn ci retry` wait for the run, and the run belongs to that
command. Unless `--detach` is given, the run is cancelled, and its scope and
containers are removed, as soon as the command stops:

- **The client stops it first.** Ctrl-C or a termination request (SIGTERM; on
  Windows Ctrl-Break, closing the console or shutdown) releases the run: the
  daemon cancels it unless another owner still holds it, and the command keeps
  following it until it ends. A second request exits at once. `--deadline-ms`
  releases the run the same way when the deadline passes.
- **The daemon is the second line of defense.** Each submission carries the
  client's PID and the host's creation key for it (`/proc` start ticks on
  Linux, the process creation `FILETIME` on Windows, the start time on macOS),
  so a later process that reuses the PID is never mistaken for the client. The
  daemon looks every owner up twice a second and cancels the runs whose owners
  have all exited (SIGKILL, a crash, a closed terminal, an unreaped zombie).

An identical submission that joins a running run adds its client as another
owner, so the run lives while any of them does; a detached submission pins it.
A run created detached never gains an owner. `bosn ci wait RUN` only watches:
it owns nothing, and stopping it leaves the run alone. `--wait` is the default
and still accepted.

`bosn run` follows the same rule for its ensure and task jobs: Ctrl-C or a
termination request cancels the job (stopping its processes in the container),
and the daemon cancels the jobs of a client that died. `bosn run --task T
--detach` submits the task, prints its job ID and returns. The submit-only
commands (`bosn setup ...`, `bosn manifest ...`) print a job ID and return, so
their jobs are always detached.

## Agents: MCP tools and `bosn.Client`

`bosn mcp` serves `bosn_ci_plan`, `bosn_ci_run`, `bosn_ci_status`,
`bosn_ci_list`, `bosn_ci_logs`, `bosn_ci_wait`, `bosn_ci_cancel`,
`bosn_ci_retry`, `bosn_ci_report` and `bosn_ci_runners`. Python gets the same contract through
`bosn.Client(state_dir).ci("<tool>", **arguments)` (for example
`client.ci("run", workspace="/repo", trigger="pr", mode="test")`), which
dispatches through the same code.

- Arguments are parsed eagerly into typed structs; an unknown field is
  refused.
- Every reply is a typed document of at most 64 KiB.
- `bosn_ci_run` returns the run ID at once. The run belongs to the process
  that submitted it (the `bosn mcp` server, or the Python process) and is
  cancelled when that process exits, unless `detach: true` is passed
  (`bosn_ci_retry` takes `detach` too). Waiting goes through `bosn_ci_wait`,
  which accepts a deadline of at most 10 minutes per call.
- Logs are cursor pages (`since_seq` to `next_seq`); each record comes back
  exactly once.
- `bosn_ci_report` gives the first failing job and step with only that step's
  tail (at most 20 lines).

## Dashboard (`bosn ui`)

The dashboard is opt-in. Enable it in the daemon state directory's
`config.toml`, then restart the daemon:

```toml
[ui]
enabled = true   # default false: no port is bound
port = 0         # 0 = an ephemeral port
```

`bosn ui --path /system` opens the system monitor: CPU, IO delay, load, memory
and disk charts with Hour/Day/Week/Month ranges and Average/Maximum views,
host facts, Bosn-labelled containers, and recent CI
runs by workspace. Selecting a container shows its Bosn labels and, while it
runs, Docker's CPU, memory and process figures, read only while it stays
selected. Disk is
the filesystem holding Docker's data root (the state directory's until Docker
answers); a metric the platform cannot report
reads "unavailable" (host metrics currently come from Linux `/proc`).

History survives daemon restarts in the separate `<state>/system-history.sqlite3`
WAL database, never the registry. Fixed-capacity tiers retain 360 ten-second,
1,440 minute, 1,008 ten-minute and 744 hourly buckets (31 days), storing both
averages and maxima. Each metric's average counts only reported values.
History flushes every minute and on clean shutdown, including idle exit; an
abrupt kill can lose the last minute. Missing buckets stay gaps. Empty or early
charts show “Collecting samples…”. Range and aggregation choices persist in the
browser; Hour refreshes every 10 s, other ranges every 60 s. During daemon
handoff only the history-lock holder writes; the successor retries each flush.
An unknown history schema is moved to `system-history.sqlite3.old` and starts
fresh without affecting the registry.

`bosn ui [--path /ci/runs/RUN]` asks the daemon (over its owner-only socket)
for a single-use link, then picks where to show the page:

- The bosn widget's full-view window, when the widget is running. If it is
  installed but not running, it is started first; an explicit `bosn ui`
  overrides an earlier quit.
- The browser, with `--browser`, with `auto_launch = "never"`, when
  `bosn-widget` is not installed, or when the widget does not register within
  5 seconds.
- Printed only, with `--print` or when there is no desktop.

The dashboard and the widget panel both offer the run actions: cancel or
retry a run, drain/resume, set the limit, prune runs older than 7 days, and
measure or clear the cache volume. A destructive action takes a second click
within 4 seconds to confirm.

- The listener binds `127.0.0.1` only.
- The link is redeemed once for an `HttpOnly; SameSite=Strict` session cookie.
  A replayed link is refused.
- Every request's `Host` must name the listener, which defends against DNS
  rebinding.
- Every write must carry the listener's `Origin`, which defends against CSRF.
  A write with no `Origin` is refused.
- Snapshot and control `/v1` routes use the typed CI operations above. The
  SSE routes expose those run states with the same session and Host checks.
- The page, script and stylesheet are compiled into the binary. They load no
  CDN, fonts or analytics, so the dashboard works with no network beyond
  loopback.

The live feed (`/v1/events`, server-sent events) is lossy: a reader that falls
behind is sent `resync` and refetches. A slow browser never delays the daemon
or other readers.

`GET /v1/runs/{id}/events` replays saved `status` and raw `stdout`/`stderr`
log rows (plus `bosn` notes), interleaved in one per-run order, then follows live.
SSE `id`, payload `seq`, `Last-Event-ID`, and optional `from_seq` use the same
unified cursor, starting above 2^40 (exact integers in JavaScript). Reconnect
returns only events greater than that cursor. Order is the host's append order,
not a guarantee about simultaneous writes to separate pipes. A cursor below
2^40 retains its legacy status-only meaning: every later status is replayed,
with available new log rows. Old files are not rewritten. The existing JSONL
records gain `event_seq`; their original counters retain log pagination and
legacy status resume. No registry migration or daemon protocol bump is needed.
Status changes superseded before persistence may be coalesced; terminal status
is still reconciled from the saved run record. The selected dashboard uses one
subscription for both status and log updates. Generic task byte streaming and
stdcopy framing (#306) are separate from these CI log rows.

## Schema

[`docs/ci.schema.json`](ci.schema.json) is the published JSON Schema of the
contract:

- every request;
- each operation's reply (`--json` output and MCP structured content);
- the live event;
- the per-run status event;
- the error document.

It is derived from the typed Rust definitions, and a unit test fails when the
committed copy is stale. After an intentional change, regenerate it with:

```sh
BOSN_UPDATE_SCHEMA=1 cargo test -p bosn-service published_schema
```

## Desktop widget (`bosn widget`)

`bosn-widget` is a separate binary. It links the webview toolkit, so the
`bosn` CLI, the daemon and headless installs never do. It runs in the user
session, keeps status in the desktop tray, and opens daemon pages only when
requested, each signed in with its own single-use grant:

- a **system-tray icon** on Linux desktops with a StatusNotifierItem host (KDE
  Plasma and compatible trays): always active, with what is running and how
  the last run ended in its tooltip. Clicking it, or **Show activity** in its
  menu, pops the activity panel up or down; the menu also opens the dashboard
  or quits;
- a small **bubble** (`/widget/bubble`) when a tray host is unavailable: running,
  queued and failed counts, coloured by the worst state. It opens only on an
  explicit request with live KDE dock placement; host loss and activity never
  open it. Other desktops keep compact windows hidden until a supported dock
  placement strategy is available (kernal-api#393);
- an **activity panel** (`/widget/panel`), toggled from the tray icon or the
  bubble. It shows:
  - running, queued, failed (last 24 hours) and slot counts;
  - a banner when queued runs are held (drained, every slot busy, cache
    clearing, a stalled dispatcher) with its one-click remedy;
  - runs across workspaces, filterable to active or failed, each with
    workflow and job, repository, branch, SHA (`dirty`), actor, live elapsed
    time and job progress. Click a run to open it in the dashboard; hover it
    to retry or cancel;
  - runner controls under **Manage runners**: concurrency, drain or resume,
    cache size, pruning, clearing and quit.

  Esc or ✕ hides it;
- one **full view** (the dashboard).

The pages never call native code. A click POSTs to the daemon
(`/v1/widget/toggle`, `/open`, `/open-external` and `/quit`), and the widget
picks the command up on its next one-second poll. External links open in the OS
browser only for `https` URLs on `github.com`, `gitlab.com` or a host listed
in `[widget] external_hosts`.

```sh
bosn widget              # run it (a second start reveals details, or the fallback bubble)
bosn widget --detach
bosn widget install      # systemd user unit, started with the graphical session
bosn widget status       # connected widget and daemon releases
```

Installation enables `[ui] enabled = true` in the selected state's configuration,
while preserving existing settings and comments. The service watches that same
state directory; ordinary invocations use the default state, so install without
`--state-dir` for normal activity. An already-running daemon with the dashboard
disabled must restart after **all** active jobs finish before click-through
pages work; installation never restarts it or interrupts jobs. Headless installs
still default to no dashboard listener. A matching Linux x86-64 executable is downloaded from the CLI version's published
GitHub release by `bosn widget install`. The installer verifies the release asset's
SHA256 digest, source commit, version, target and executable checksum before
atomically replacing its managed copy under `~/.local/share/bosn/widget/`. It
fails if the matching artifact is absent; it does not select another version.
The user unit runs the fixed authoritative daemon executable path with
`widget --autostart`. It installs the matching widget on launch if necessary,
so an upgraded daemon selects its own release. An older connected widget keeps
running while the daemon repairs an older unit and downloads its matching
artifact asynchronously; after a successful install, the daemon restarts the
unit and the old widget exits. A failed download keeps the old widget running;
a failed restart is logged. `bosn widget status` and `bosn ci doctor` show both
releases, with unknown for a widget from before the release handshake.
The desktop runtime needs GTK 3, WebKitGTK 4.1 and libsoup 3. The headless CLI
and its four platform wheels remain separate from the desktop archive.

`crates/bosn-widget` is a separate Cargo workspace that no routine lane builds,
so any PR (or `main` push) changing a file under it selects the WebKitGTK
lint/test job by path; it is a required check. `ci-widget` forces the job on
other PRs without selecting unrelated full-tier platforms.
Release candidates still require the complete full tier.

**When it appears.** `[widget] auto_launch` is `always` (the default),
`on-activity` or `never`.

- The daemon tries `systemctl --user start bosn-widget.service`:
  - with `always`, when the daemon starts;
  - with `always` or `on-activity`, when a run is submitted.
  It tries at most once every 10 seconds, and only while no widget is
  connected and the dashboard listener is enabled.
- `bosn ci run` and `bosn ui` start it detached themselves when the daemon
  reports none and the terminal has a desktop.

**Quitting.** The panel's **Quit widget** button (click it twice to confirm)
and closing the bubble (Alt+F4 while it has focus; it has no title bar) are
both a deliberate quit. The button sends `POST /v1/widget/quit`, which the
daemon queues for the running widget like any other panel command.
Quitting suppresses auto-launch until the next login (a new graphical session) or an explicit
`bosn widget`. A crash is not a quit: systemd restarts it, backing off after
five failures in a minute.
An upgrade quit does not record a user dismissal.

**Notifications.** The widget sends a desktop notification for every failed
run, and for the completion of runs a human started. Agent successes stay
silent.

**Windows.** Every window carries the app id `dev.bosn.widget`. Each is
opened once, at its final size, and then reused:

- The bubble is undecorated and transparent, and asks to stay above other
  windows and out of the taskbar. It is created only when the installed KDE
  Wayland dock placement is enabled, loaded and executing its geometry handler.
  Bounded live probes require a fresh compositor-owned readiness transition
  after successful geometry readback; stale configuration or an
  unloaded/failed script keeps the bubble hidden (the panel opens regardless).
  A refusal is reused for 30 s and reported once per transition, never on
  every attempt. A rejected geometry readback (two consecutive ticks, allowing
  for asynchronous placement) withdraws the readiness marker and backs off,
  doubling up to 60 s, instead of stopping the script; it recovers by itself
  once placement applies. No fixed top-left or
  compositor-default center position is requested. A portable work-area
  capability remains tracked in forge-ci/kernal-api#393.
- The activity panel always opens when asked; it never waits on placement.
  It asks to stay above other windows. Where the placement script runs, the
  script puts it in the corner. Elsewhere, or with a stalled script, it opens
  where the compositor puts it, with a title bar to move or close it. It
  is shown and hidden by explicit clicks; startup and activity never open it
  or take focus. It is not closed and reopened.
- The full view navigates to the new page and takes focus, so there is only
  ever one.

**KDE Plasma on Wayland.** The compositor controls placement and stacking.
`bosn widget install` installs and enables the `bosn-widget-corner` KWin script
alongside the user service. It places the fallback bubble and details panel in the lower-right corner
of its monitor's usable area, with a 24-pixel margin, leaving room for panels
and docks, and follows panel and monitor geometry changes. It keeps the bubble
above other windows and out of the taskbar and switcher. A bubble-only window
rule prevents the explicitly requested fallback bubble from taking keyboard focus. The details
panel opens upward above the dock; explicit clicks alone give it focus. The full
dashboard retains normal window behavior. Existing KWin scripts and window rules remain intact.

A previously configured forced-position rule overrides scripted placement;
remove that bubble-only position rule to use automatic placement. The script
can be disabled in KDE's Window Management → KWin Scripts settings.

On Wayland, size every window when it opens. A later resize is not applied on
some hosts (forge-ci/kernal-api#390). Compositor-anchored placement without a
rule is forge-ci/kernal-api#389.

## Fleet adapter plan (`bosn ci plan --adapter`)

`bosn ci plan --adapter RELATIVE_JSON` prints the fleet adapter V1 plan
(forge-ci/soldr#3345) as one JSON object on stdout (`"action":
"act_adapter_plan"`). It is read-only: it observes the checkout's HEAD and
cleanliness, reads the committed adapter declaration and the workflows it names,
and resolves the requested event into its declared cells and event payload. It
executes nothing and starts no daemon.

```sh
bosn ci plan --adapter RELATIVE_JSON --workspace . \
  --event pull_request|push|release --mode minimal|test|full --sha 40_HEX \
  --repo-owner OWNER --repo-name NAME [--base-sha 40_HEX] \
  [--pr-number N --head-owner O --head-name N --head-ref R --base-ref R --author-login L] [--json]
```

`--workspace` must be the clean checkout root at exactly `--sha`. Pull requests
need `--base-sha` and every PR identity option; other events refuse them.
Repository and PR metadata are operator-supplied and reported as unverified.
A refusal prints `bosn ci: <reason>` on stderr and exits 3.

`bosn act plan --adapter` is the deprecated spelling of the same
implementation: identical options, the same JSON byte for byte on stdout, and
the same refusal reasons (`bosn act: <reason>`, exit 2). It prints a
deprecation notice on stderr and is removed after one release.

## Exit codes

| Code | Meaning |
|------|---------|
| 0 | success |
| 1 | workflow failure, an engine or cleanup error, a daemon/transport error, or `cancel` on a run that was already finished |
| 2 | cancelled or timed out, or not finished yet (`wait` reached its deadline, or `report` on a running run) |
| 3 | refused (invalid arguments, release from a dirty tree, ...) or incomplete coverage |

A run is never reported as `success` when any job was `unsupported`, when no
job succeeded, or when its engine could not be proven removed.

A matrix leg is keyed by its job name plus the matrix values that name does
not show (`CI/Native wheel (ubuntu-latest) (3.11)`), never by act's leg
number, and sits in its job's stage. A job whose `runs-on` is a matrix
expression is decided per leg by bosn, not act (act 0.2.88 lets the first leg
overwrite every leg's `runs-on`): a leg whose own runner is not a label on
the default runner image is `unsupported`, every time (#404). A gated matrix
job runs on the default image, so a leg on another table image (such as
`ubuntu-26.04`) is reported unsupported rather than run on the wrong one; use
a literal `runs-on` for those jobs.

## Runner images (which `runs-on` labels run locally)

`bosn ci run` runs a job only when its `runs-on` label is in the run's
**runner table**; any other label is `unsupported`, and the job and the
run's `incomplete` reason name the label and say how to allow it. Plain bosn
stacks and tasks are not gated: they run any image or Dockerfile.
act maps some `ubuntu-*` labels (`ubuntu-20.04`, ...) to its own unpinned
default images; bosn gates a literal `ubuntu-*` label outside the table the
same way it gates a matrix leg, so such a job is `unsupported`, never run on
an unpinned image.

Each entry maps a label to an image that is pinned one of two ways:

- **by manifest digest** (`name@sha256:<64 hex>`): pulled by digest inside
  the engine, its repo digest checked, then saved;
- **by Dockerfile**: built inside the engine with no build context (so no
  `COPY` of repository files), labelled `com.zackees.bosn.runner.source` with
  the sha256 of the Dockerfile's bytes, tagged
  `bosn/act-runner-build:<12 hex of that digest>`, then saved.

Either way the image is kept as a tar in the cache volume's `images/` with a
record of `<source digest> <image ID>`. A later run loads the tar and uses it
only if `docker image inspect` shows the recorded image ID; a tar that fails
is discarded and the image produced again. One lock per engine serialises
producers, so concurrent runs build an image once. Only images the
repository's workflows name are produced for a run.

The built-in table:

| label | image |
|-------|-------|
| `ubuntu-latest`, `ubuntu-24.04`, `ubuntu-22.04` | `catthehacker/ubuntu:act-24.04`, pinned by digest and proven by `act serve prepare` (unchanged) |
| `ubuntu-26.04` | `crates/bosn-core/src/runner_images/ubuntu-26.04.Dockerfile`: `ubuntu:26.04` pinned by digest, apt packages pinned by an Ubuntu archive snapshot, Node 24.19.0 pinned by sha256 (where the default image keeps it), plus git, git-lfs, curl, wget, sudo, zstd, tar, gzip, unzip, zip, xz, jq, python3, build-essential, ssh and gnupg. The first run on an engine builds it (a few minutes) |

A repository allows more labels in `.github/bosn-runners.toml`, read from the
run's own source snapshot, so the declaration is versioned with the workflows
it serves and covered by the run's recorded tree digest:

```toml
[runners."gpu-runner"]
image = "ghcr.io/org/runner@sha256:<64 hex>"

[runners."ubuntu-26.04-cuda"]
dockerfile = ".github/runners/cuda.Dockerfile"
```

A declaration that is malformed, names an unpinned image, a Dockerfile
outside the repository or missing, or redeclares a built-in label refuses
the run. The machine's `config.toml` is deliberately not a place for runners:
what a workflow's jobs run on belongs to the repository, not to whichever
machine runs it. The fleet adapter's `local_linux` cells accept the built-in
labels.

## Jobs only GitHub can run (`remote_only`)

Some jobs cannot run under act at all (forge-ci/ci.yml GATE-012, #400). A job
that asks the GitHub API about its own run gets a 404, because act's
`github.run_id` is a local ID. A job that needs an OIDC token, or a
GitHub-side service, cannot run either. `bosn ci` treats a job as remote-only
when:

- its job-level `env:` declares `CI_REMOTE_ONLY: <reason>`. This is the
  general declaration; on GitHub it is an unused variable, so the job and any
  required check built on it are unchanged;
- it uses an action from GATE-012's act-impossible registry
  (`crates/bosn-service/src/ci/remote_only.rs`); or
- it requests `id-token: write`.

In the run's copy of the workflow such a job keeps its `if:`, `needs:`, runner
and matrix, so it is skipped exactly when GitHub would skip it, and the jobs
that need it still run. Only its steps are replaced, by one step that prints
the reason. The run log notes each such job. The job is then reported
`remote_only` with its reason (`ci report` lists it, `ci show` marks it
`[remote-only]`). It is never a failure and never a coverage gap: by policy it
is not local evidence. Declare a job this way rather than guarding it with
`if: ${{ !env.ACT }}`, which hides the reason and skips its dependents.

**Pages build jobs run locally.** A Pages *build* job uses
`actions/configure-pages` only to read the site's metadata, then builds,
validates and uploads the site with `actions/upload-pages-artifact`. That
work is local-safe, and only `actions/deploy-pages` needs GitHub. So bosn
does not confine such a job. In the run's copy of the workflow, each
configure-pages step becomes a local stub (`crates/bosn-service/src/ci/pages.rs`).
The stub keeps the step's `id`, `name` and `if:`, and writes its outputs for
the repository's GitHub Pages site:

| output | project site `owner/repo` | user site `owner/owner.github.io` |
| --- | --- | --- |
| `base_url` | `https://owner.github.io/repo` | `https://owner.github.io` |
| `origin` | `https://owner.github.io` | `https://owner.github.io` |
| `host` | `owner.github.io` | `owner.github.io` |
| `base_path` | `/repo` | (empty) |

`actions/upload-pages-artifact` runs as written, against act's per-run
artifact server. A configure-pages step with `static_site_generator` or
`generator_config_file` edits the generator's config from the live site, so
its job stays confined. `actions/deploy-pages`, PyPI trusted publishing and
the rest of the registry stay confined as before. One function,
`remote_only::classify`, decides whether a `uses:` step runs as written, is
stubbed (`LOCAL_STUBS`) or is confined (`ACTIONS`). The run log names each
stubbed job.

## What runs, and where

- **One engine per machine (#544, #547).** Every run on the machine, from
  every daemon and state directory, runs in one long-lived engine; there is
  no per-run engine. The engine is an ordinary owned engine, made once by one
  daemon (which installs act in it) and held under that daemon's claim. act2's
  serve mode ([act2#62](https://github.com/forge-ci/act2/issues/62),
  [act2#67](https://github.com/forge-ci/act2/issues/67)) owns everything
  CI-specific inside it. Bosn starts `act serve` once per engine (under a
  lock, so a second serve never reaps the first's runs) and forwards:
  - `act serve prepare`: the pinned runner image (loaded from its tar in the
    cache volume, or pulled by digest once and saved there, and proved
    against the publisher manifest and config) and the tool cache (a frozen
    native generation's writable overlay), then the runner's stock tools
    once per engine;
  - per run, `act serve admit` (the run ID, its slot and limits; an admission
    that answers with any other scope is refused), `act serve exec` (for
    `act -l` and the run; secrets pass by name, never in argv) and
    `act serve close`.

  Each run leases a slot in the engine and runs in its own **scope**:
  - a cgroup `/bosn-run-<key>` with `memory.max`, `memory.swap.max = 0`,
    `cpu.max` and `pids.max`, sized from the engine (minus 1 GiB and 256
    processes for its own daemons). act itself runs in the cgroup's `act`
    leaf, and every container the run creates gets it as cgroup parent;
  - its own labelled network, work tree and artifact path
    (`/var/lib/docker/bosn-ci/runs/<key>`), and its own artifact and cache
    server ports (`40000 + 2·slot`, `+1`);
  - its own Docker proxy, which serve opens at admission
    (`/var/lib/docker/bosn-ci/sock/<key>.sock` in the engine). act and every
    job container reach Docker only through it: everything they create
    carries the run's label (`com.zackees.bosn.run`) and the run's cgroup
    parent, act's per-job volumes and containers get the run's key, listings
    and prunes see only the run's objects, and a request naming another run's
    object is answered as if it did not exist.

  When a run ends, however it ends (success, failure, cancellation, timeout),
  `act serve close` kills its act process tree and removes every container
  with its label or on its network, its networks and volumes, its work tree
  and its cgroup, and proves them gone. Other runs keep running. When act
  exited on its own, serve records its tool-cache save result. Native tool
  updates are published from the stopped engine's retained source volume;
  the daemon protects its lower generation before admission, recovers only
  completed installs, and releases the source after durable publication.
  A restarted serve reaps whatever a previous one left.

  Before the first native engine starts, enrollment fences the legacy store
  and waits for older writers to drain. Missing or inconsistent warm state
  refuses admission rather than silently starting empty. The logical tool
  generation payload limit is 64 GiB; it is not an allocated disk quota.
  Native recovery requires disk-backed engine storage. A memory-backed plan
  refuses before enrollment; select `[engine] storage = "disk"` on a host
  with sufficient free disk. Machine-wide cache ceilings and coordinated
  archive routing remain tracked in #508.

  `bosn ci doctor [--json]` runs act2's `act doctor` inside the engine
  against its serve: host and cgroup checks, and `serve.running` with the
  run proxies, the runner image, the tool cache and the last cache-budget
  pass. It exits 1 when a required check fails, and says so when no engine
  is running.

  **The machine claim.** Which daemon makes the engine is decided by the host
  Docker engine itself: a created, never started container named
  `bosn-ci-engine-claim`. Docker refuses a second container of that name
  atomically, so across daemons, state directories (temporary ones
  included), users, restarts and crashes exactly one daemon holds the right
  to make the engine. The claim's labels name the engine and its daemon
  (registry, boot ID, pid and the pid's start time). Another daemon:
  - runs in the claimed engine when it is the engine it would make (the same
    pinned act, engine and runner images and init command; sizing may
    differ, and a run is sized from the engine it gets);
  - otherwise asks it to retire once empty and waits, logging why. A run
    never falls back to an engine of its own;
  - takes a claim over when its daemon has died (or its engine was still not
    running 45 minutes after the claim was made), once no live run is in it.

  **Slots span daemons.** A run's slot is leased inside the engine, under one
  lock there (`/run/bosn-slots/<n>` names the run, its registry and daemon),
  so slots, ports and idleness are the engine's, not one daemon's. A slot
  whose daemon died is reclaimed by the engine's owner: its scope is closed
  and proven empty, then the slot is freed.

  **Idle retirement.** The engine's daemon retires it once no slot has been
  held for `[engine] idle_retire_secs` (default 600 s), or as soon as it is
  empty when another daemon asked for a different engine: removed with
  proof, its storage volume with it, and the claim released. A stopping
  daemon retires its engine if no run of any daemon is in it; otherwise it
  is left, and once idle any daemon's reaper retires it (its daemon is
  gone). The engine is itself the warm engine; no spare is kept. A config
  or pin change takes effect when the engine next retires.

  **Migrating from per-run engines.** Before a daemon makes the machine's
  engine, it drains legacy engines (per-run engines and spares of earlier
  releases, any act engine but the claimed one):
  an engine running an exec session or a job container is left to finish,
  and one that is idle, older than 10 minutes and seen idle on two looks is
  removed with its storage volume, both proven absent. The new engine waits
  up to 10 minutes for busy legacy engines, then is made beside them; every
  daemon that runs CI keeps retiring idle legacy engines every 15 s.

  What it gives up: a crashed inner `dockerd` or a full engine disk fails
  every run in it, and there is no per-run disk quota, only the engine's
  budget. When the daemon that made the engine restarts, its startup
  recovery retires the engine, ending other daemons' runs in it as an
  engine crash would. The trust model is unchanged (one privileged engine,
  trusted workflows only).

- **Provider and engine are separate axes.** The provider is auto-detected:
  `.github/workflows/` means GitHub, and `.gitlab-ci.yml` (planned) means GitLab.
  If a checkout has both, pass `--provider`. The only engine so far is `act`.
  Both are recorded on every run.
- **Triggers:**
  - `pr` maps to `pull_request`, labelled `ci-test` (in `--mode test`) or
    `ci-full` (in `--mode full`).
  - `push` maps to `push` on the current branch.
  - `release` maps to `workflow_dispatch` with `commit_sha`. It requires
    `--mode full` and a clean tree.
  - `--event workflow_dispatch|workflow_call` (#430) runs that event, with
    the run's `--input`s in the payload's `inputs`. It replaces `--trigger`
    (giving both is refused), and is recorded as the run's trigger. MCP and
    `bosn.Client` take these as `trigger` values.
- **PR title (#454).** `--pr-title "[ci-windows] check"` supplies the synthetic
  `pull_request.title` with `--trigger pr`. MCP uses `pr_title`. The bounded
  title is recorded and distinguishes run identity, so different titles on
  the same tree never coalesce. Other events refuse it.
- **Inputs, a matrix filter and env (#430).** `--input K=V`, `--matrix K:V`
  and `--env K=V` repeat, and reach act as `--input`, `--matrix` and
  `--env`. MCP and `bosn.Client` take `inputs`, `matrix` and `env` objects.
  - Keys start with a letter or `_` and hold letters, digits, `_` and `-`
    (env names: letters, digits and `_`), at most 100 bytes. Values are at
    most 4 KiB, with no control characters; a matrix value has no `:`. At
    most 32 of each, and a key given twice is refused.
  - `--input` needs `--event`; `--matrix` and `--env` work with any trigger.
  - **Secrets never travel through `--env`.** A name holding `TOKEN`,
    `SECRET`, `PASSWORD`, `PASSWD`, `CREDENTIAL` or `PRIVATE_KEY`, or in the
    runner's `GITHUB_`, `ACTIONS_`, `RUNNER_` or `ACT_` namespace, is
    refused. `--github-token` remains the one secret, passed as act `-s`.
  - They are recorded on the run (`params` in `bosn ci show --json`, a
    `params:` line in its text) and in `bosn ci plan`.
- **Uncommitted work runs.** The client snapshots the working tree as-is: tracked
  and untracked files, honouring `.gitignore`. Deleted files are left out,
  symlinks are copied as links (never followed), executable bits are kept, and
  submodule checkouts are included. The snapshot goes into the daemon's staging
  area.
  - The run records `sha` plus `dirty: <tree digest>`, never only the bare SHA.
  - The job sees uncommitted work as a **synthetic commit** on top of `sha`
    (by `bosn`, dated like `sha`, so the same tree always gives the same
    commit and identical runs still coalesce). Its checkout is clean, and
    `HEAD`, `github.sha` and `pull_request.head.sha` all name that commit, so
    a workflow that cleans its tree (`git restore`, `git reset --hard`) still
    builds the work under test (#394). The record keeps the real `sha` and
    names the synthetic one in `commit`. A clean tree is checked out at
    exactly `sha`.
  - bosn's own rewrites of `actions/checkout` steps are marked skip-worktree,
    so they neither show in `git status` nor are reverted by a restore.
  - A detached `HEAD` is checked out detached at the same commit (#393).
  - Editing the checkout during a run does not change what the run sees.
- **Isolation.** Runs execute in an owned Act engine on the host engine
  (`crates/bosn-service/src/act_engine`, #349), the machine's shared one
  above: a privileged container of the
  pinned `docker:29.7.2` publisher manifest, named `bosn-act-<run>`, with a
  read-only root, a private cgroup namespace, bounded memory, CPUs and
  processes, and its Docker storage on disk (or, when the host has no room,
  a private tmpfs). It carries the
  registry's ownership labels and a frozen creation profile.
  - Its limits are sized from the host engine's machine (`docker info`, plus
    `/proc/meminfo` and the free space under Docker's root directory when
    that is the same machine): memory is half the total, at most three
    quarters of what is available, rounded down to whole 4 GiB steps (so the
    engine another daemon made still matches, #553) and held between 4 and
    48 GiB; CPUs are
    min(Docker-host logical CPUs, 8) by default, or `[engine] cpus` when set;
    4096 processes. The 8-CPU ceiling is shared by every concurrent CI run
    in that engine. `bosn jobs` and `bosn ci doctor` show its effective CPU
    and memory limits, and identify the CPU setting's source. Memory reserves no RAM until it is
    written; it only bounds a runaway job.
  - **Storage is disk by default (#425).** The engine's `/var/lib/docker` is
    a labelled per-run Docker volume (`bosn-act-storage-<intent UUID>`) on the
    host's disk. Cleanup removes the container, removes only that exact private
    volume and independently proves both absent; the shared warm cache is kept.
    Legacy anonymous profiles retain their recovery handling. Builds' `target/` dirs
    never compete with the host for RAM. Its budget is the free disk under
    Docker's root less a 16 GiB margin, rounded down to 8 GiB and capped at
    128 GiB (72 GiB with 89 GiB free); it is checked before the run, not a
    quota. When the free disk cannot be read (Docker Desktop's VM, a remote
    engine) the budget is 64 GiB. When the budget is under 24 GiB, storage
    falls back to a RAM tmpfs inside the memory limit, three quarters of it
    and always leaving 2 GiB (36 GiB of a 48 GiB engine): that tmpfs on a
    96 GiB host was too small for zackees/clud's three concurrent Rust jobs,
    which peak at 32 GiB plus soldr's 5 GiB free floor.
  - Any of them can be pinned in `<state>/config.toml`. `storage_gib` is the
    disk budget (refused when the free disk cannot hold it with the margin,
    if `storage = "disk"` is set; otherwise storage falls back to memory) or
    the tmpfs size (pinning only it then grows the sized memory to fit):

    ```toml
    [engine]
    memory_gib = 16
    storage_gib = 10
    storage = "disk"   # or "memory"; default: disk when the host has room
    cpus = 4
    pids = 4096
    idle_retire_secs = 600  # how long an idle shared engine is kept (default 600)
    ```

    `spares` and `shared` are still accepted and ignored: prepared spare
    engines and per-run engines were removed (#547).

    The chosen limits are frozen into the creation profile; creation and every
    observation verify the engine against it exactly, so a later host or
    config change never alters an existing run's engine.
  - While act runs, the engine's storage is sampled (`df` inside the engine)
    every few seconds. The log notes its peak; when under 5 GiB is left on a
    mostly used engine it warns at once, and a run that then fails says so
    in its `reason` (`bosn ci report`), naming `storage_gib`. On disk, `df`
    reports the host filesystem holding the volume. A step that a
    free-space guard refused (soldr will not build under 5 GiB) or that hit
    ENOSPC is explained rather than failing silently (#392).
  - Its one named mount is the machine-wide cache volume (below), frozen into
    the creation profile, verified before creation and on every observation.
    The host Docker socket is never mounted, and no host path is bound: each
    run's Docker proxy is act2 serve's, inside the engine (#547). Engines of
    earlier releases that bound a socket directory (`<state>/sock/<key>` at
    `/bosn/sock`) are drained and retired with it.
  - Every artifact is pinned in one place (`crates/bosn-service/src/ci/pins.rs`).
    act is downloaded into the cache volume from the pinned release URL; the
    tarball and the binary inside are checked against their pinned sha256s.
    The default runner image (`catthehacker/ubuntu:act-24.04`, linux/amd64,
    pinned by manifest digest; other labels are in "Runner images" above) is loaded by `act serve prepare` from the cache volume's
    image tar, or pulled by digest once and saved there; either way
    `docker image inspect` must then show exactly the pinned manifest, config,
    execution config and rootfs, proven against the publisher bytes the daemon
    ships and hands serve. A cached tar that fails the proof is discarded and
    pulled again. act runs inside the engine through
    `docker exec`, so it only sees the engine's private socket. The source
    snapshot and event payload are streamed in on `docker exec`'s stdin.
  - Every job container, network, volume and image act creates lives in the
    engine's private storage, which goes with the engine.
  - **This isolates resource ownership and cleanup, not untrusted code.** The
    engine is privileged, and jobs can reach its Docker socket, so a hostile
    workflow can escape to the host. Run only workflows you would run on this
    machine directly.
- **Lifecycle.** The engine's every step goes through the registry
  (`docs/rust-registry.md`):
  1. A durable intent, with its frozen creation profile, is recorded.
  2. The engine is created, observed and registered, then started.
  3. The daemon takes an exclusive execution claim on it; every in-engine
     step of every run in it re-verifies that claim.
  4. Runs lease slots in it and close their scopes (above) until it retires.
  5. The claim's owner requests cleanup; removal is authorized.
  6. The engine is removed.
  7. Its absence is proven.
  8. The record becomes terminal.

  An engine whose cleanup fails stays `cleanup_required`. On daemon start, before
  any request is admitted, every non-terminal record is marked `interrupted`
  and its engine retired (`act_runtime::recover_startup_act_engines`); the
  window then seals. A container that holds an engine name without the exact
  ownership and isolation identity is never removed.
  If Docker acknowledged no create ID, cleanup keeps the intent while a late
  create may appear. After the 30-second control deadline and ten-minute grace,
  a fresh absent-container probe lets the daemon close the intent; an observed
  container still requires exact ownership checks. Cache measurement helpers
  follow the same rule. The daemon logs each cleanup deferral once per intent
  and reason while it runs, then logs its removal.
- **Scheduling.** Each daemon owns one FIFO queue for its state root, with
  a live concurrency limit that defaults to physical cores / 4 (at least one)
  and is changed with
  `bosn ci runners set-limit N`. Independent state roots have independent
  limits; this is not an aggregate CPU budget across daemons. Each engine's
  CPU ceiling is configured separately. Linux reads package and core IDs from
  sysfs for the process's allowed CPU set; macOS reads `hw.physicalcpu`. If
  topology is unavailable or a CPU quota is smaller than the allowed set, the
  daemon assumes half of available logical threads, at least one. The physical
  count is capped by available logical threads.
  - Identical submissions share one run ID. "Identical" means the same SHA,
    dirty digest, workflow, job, trigger, mode, provider, engine, event payload
    (branch, PR number, repository, inputs), matrix filter, env and timeout.
  - `drain` stops new runs from starting, and `resume` restarts them. Neither
    affects running jobs.
- **Actor.** Every run records who submitted it. `BOSN_CI_ACTOR` sets it
  explicitly. Under an agent session it is `agent:<session>`, and otherwise
  `human`.

### Concurrency budget

CI admission defaults to `max(1, physical_cores / 4)` for each daemon. The
separate task lane defaults to `logical_cpus * 2` slots. The shared CI engine
has an 8-CPU default ceiling (or fewer when the Docker host has fewer logical
CPUs); `[engine] cpus` overrides that ceiling.

Runner slots are not a host CPU budget. Each admitted workflow can run several
jobs, and each job can start parallel compilers or tests. Independent producers
and state roots multiply that work. Budget overlapping producers together with
their job fan-out and tool parallelism. Leave compiler and test concurrency
to Soldr. For an 8-CPU engine, two overlapping
jobs with four CPU-heavy compiler workers each already request its CPU capacity.
Four runner slots do not provide a CPU budget for four unrestricted parallel builds.
Include work outside Bosn when choosing the host's overall producer budget.


## Caches (machine-wide)

The [CI cache and Docker footprint living spec](ci-cache-accounting-spec.md)
tracks shared-cache behavior, measured gaps, and implementation/test status.

Every engine mounts one bosn-labelled named volume, `bosn-ci-cache-v1`, at
`/bosn/cache`. It is a volume rather than a host directory because the
privileged engine writes as root, and Docker Desktop shares no host paths
with its VM. It holds:

- `tools/`: the pinned act release, verified by sha256 on every use.
- `images/`: the pinned runner image, saved once as a tar and loaded into each
  engine with `docker load` (a warm run skips the ~30 s pull).
- `actions/`: act's action checkouts (`--action-cache-path`). These are keyed
  by repository and ref, so they are safe to share.
- `toolstore-v1/`: native tool generations and recovery metadata. Enrollment
  replaces the legacy `toolcache/` directory with a refusal file, then drains
  remaining older writers before publication and admission. Its durable history
  lives beside the native store; do not remove either to force a cold start.
- `actcache/<namespace>/`: act's cache server store (`--cache-server-path`),
  one per repository identity. The namespace is a hash of the `origin`
  repository, or of the checkout path when there is no origin. So two
  repositories using the same `actions/cache` key never restore each other's
  entries, while a repository's second run restores its own.

Artifacts use a per-engine store, so concurrent runs never share an artifact
server or its port.

### Shared cache budget (#544, #547)

Ordinary CI planning selects the coordinated archive cohort. Before work can
start, act2 fences the repository's legacy source, Bosn waits for old engine
writers to drain, and act2 verifies publication into `actcache/cohort-v1/`.
Existing completed archives are imported; failed verification refuses execution
instead of silently starting empty. Ready admission requires the existing
immutable machine policy and current destination identity/inventory.

| Bound | Value |
|---|---|
| Completed archives per repository namespace | ≤ 8 GiB; least recently used go first |
| Archive unused for | 7 days, then it expires (an idle repository's namespace empties) |
| Archive age | 30 days, then it expires even if it is still used |
| Completed archives across the cohort | ≤ 32 GiB; protected/recent transfers can delay reclamation |
| Maintenance interval | 5 minutes, including daemon maintenance without an active engine |

Override all five values together in the daemon's `config.toml`:

```toml
[cache]
repository_max_bytes = 8589934592
aggregate_max_bytes = 34359738368
max_age_secs = 2592000
unused_age_secs = 604800
maintenance_interval_secs = 300
```

The first enrollment freezes the machine policy. Another daemon proposing a
different policy refuses; changing configuration alone cannot replace an
existing agreement. Contention waits asynchronously and responds to
cancellation, for at most 15 minutes (#735): past that the run ends with
`archive enrollment still contended after N s ...; retry the run`, so it frees
its admission slot instead of stranding the queue behind it.

These are act2's logical archive bytes (`act cache prune --apply`, the same
retention act2's cache server runs in-process), not filesystem blocks. A pass
deletes only archives inside the volume, never the volume, which stays
pinned. Verified completed migration sources are reclaimed after durable Ready;
interrupted cleanup resumes during idle maintenance. Pending migration sources,
incomplete state and filesystem overhead remain outside these completed-payload ceilings; they are included in the
shared `actcache` usage sample. This is not a hard allocated machine quota.

A repository whose first publication is still pending is left untouched and
outside the budget, and is listed in the pass's `pending_namespaces` (the pass
reports itself partial). Every other namespace is still maintained, so one
stalled migration no longer stops eviction across the cohort.

### Engine build cache (#508)

Workflow `docker build`s run against the shared engine's own dockerd, so their
BuildKit cache belongs to that engine. Run proxies refuse `/build/prune`.
act2 serve bounds the cache itself every hour: it expires records unused for 7
days, then trims the rest to 8 GiB, least recently used first. BuildKit never
removes a record a running build holds. `bosn ci doctor` shows the last pass.
The host's default builder, which setup images use, is never pruned: its cache
is shared with the operator's own builds and carries no Bosn ownership.

Before cohort enrollment, act2 serve retains the legacy per-repository budget
(`--cache-budget-*`) on startup and hourly. That legacy pass has these gates:

- **Liveness.** act2 takes the namespace's transfer lock and `bolt.db`
  exclusively, each with a 25 ms timeout. A namespace a live cache server or
  transfer holds is reported `busy` and left alone, and archives used in the
  last five minutes are always protected.
- **Ownership.** Only direct 16-hex namespace directories of the Bosn-owned
  volume are visited. A namespace without act2's `transfers.bolt` (written by
  an act2 that predates it) can't be locked, so it is skipped and never
  deleted. `bosn ci runners clear-cache` remains the operator path for it.
- **Exclusion.** The pass holds the machine maintenance lock
  (`.bosn-maintenance-v1.lock`) that cohort maintenance and import take; a
  pass that finds it held is skipped as `busy`. An enrolled cohort policy
  (#508) replaces this budget with its own aggregate ceiling.

**Visible results.** `bosn ci doctor` reports the last pass (`cache budget
ok|busy|partial|failed at <time> over N namespaces`) in its `serve.running`
check. `tools/`, `images/` and `actions/` hold pinned, content-keyed
inputs (about 5.5 GB on the development host) and are not expired by this pass.

## GitHub token (opt-in)

`bosn ci run --github-token` passes the daemon-owned secret
(`bosn secret set github_token`; see [task-secrets.md](task-secrets.md)) to
act as `-s GITHUB_TOKEN`.

- The value travels only in the Docker client's environment
  (`docker exec --env GITHUB_TOKEN`). It never appears in argv, records or logs.
- Run output is masked before it is parsed or stored.
- A missing secret runs anonymously, which GitHub limits to 60 API requests
  per hour. A refused secret (wrong permissions, or a symlink) fails the run.

`bosn ci run --github-proxy [--github-writes=off|dry-run|on]` (#650) runs
jobs with a per-run stand-in `GITHUB_TOKEN`. The daemon swaps it for the
host's `gh auth token` on allowlisted `api.github.com` calls, which reach it
through `HTTPS_PROXY`. The real token never enters a container. Writes are a
closed list (Actions cache deletes in the run's own repository) and stay off
unless dry-run or on. See [github-api-proxy.md](github-api-proxy.md#bosn-ci-run---github-proxy-650).

## State

All runtime state is under the daemon state directory (`ci/`):

- `runs/<id>/run.json` is the record.
- `log.jsonl` holds seq-ordered log records. Each has `stream`, `job` and
  `section`.
- `event.json` is the event payload.
- `source/` is the frozen snapshot: the working tree, uncommitted work
  included, in a Git repository holding `HEAD` and its available parent (depth 2, plus
  the synthetic commit of a dirty tree), so a workflow's `git rev-parse HEAD`,
  `git diff HEAD^ HEAD` and `git status` behave as in a real checkout.
  An initial commit or shallow source retains only the history actually available;
  Bosn does not invent missing parents or promise arbitrary checkout depths.
  `refs/bosn/base` names the commit the snapshot was taken from. A `--trigger
  pr` run also holds its base branch as `origin/<base>` (origin's default
  branch, else `main`, at `origin/<base>` or the local branch), with the
  history of both tips down to their merge base (at least depth 2), so `git merge-base
  origin/main HEAD` works as in a `fetch-depth: 0` PR checkout; the payload's
  `pull_request.base.ref` and `.sha` name the same commit (#403). It is kept
  for the newest 10 runs so they can be retried.

`runners cache` reports apparent file bytes and allocated inode blocks for the
shared volume, its cache classes and repository namespaces. Inventory reads
metadata, with limits of one million entries, depth 72 and 30 seconds. An
incomplete scan has unknown byte totals; JSON includes `partial` and `errors`.
The largest 256 namespace details are retained. Omitted details make the reply
partial while the inclusive volume total stays independent.

The CLI shows the largest contributors. Samples can change during active
writes. Hardlinks can cross classes, and class rows include their namespaces,
so component rows are not additive. Control files and unfinished state also
contribute to the volume total. These are shared-volume samples. Engine
Docker layers are accounted for separately: the shared engine keeps its whole
Docker data root (images, layers, BuildKit cache) in an owned
`bosn-act-storage-*` volume, which the retention pass sizes with every other
Bosn-labelled container, volume and image. That total, the owned footprint, is
logged every pass and bounded by a 256 GiB ceiling. Neither is a hard
filesystem quota.

The reader uses the current pinned act archive from the cache volume, through
a read-only cache mount, no network and a private executable tmpfs. When the
archive is missing or fails its digest, for example before any CI preparation,
accounting first runs a short-lived seed helper: it downloads the pinned URL
under the archive's exclusive lock, checks the digest and writes only that
file. Then it measures again. A failed seed is an accounting error, never an
empty cache.
`runners clear-cache` removes the whole volume; removal is refused while a run
executes, and the next run recreates it cold. The living spec records validation
and remaining retention work.

The newest 200 finished runs are kept; `runners prune-cache --older-than-secs N
--max-bytes N` prunes further.

## Live tests

The Docker-backed tests are opt-in (`#[ignore]`):

```sh
# The leak check snapshots all Bosn resources on the Docker engine.
soldr cargo test -p bosn-service --test integration -- ci_live:: --ignored --test-threads 1
soldr cargo test -p bosn-service --test integration -- ci_agent_live:: --ignored
```

They check four things:

- The host engine's containers, networks, volumes and images are unchanged
  after success, failure, timeout, a killed client and a killed daemon.
- The engine has no bind mount and its socket belongs to the nested daemon.
- The recorded matrix/`needs:` fixture yields its tree, exit 1 and the
  failing step's tail.
- A second run restores `actions/cache`.

The leak check compares everything bosn owns on the host engine (its
ownership label and `bosn-act-` engines), so other tools using Docker at the
same time do not disturb it.

## Not yet

These are tracked in #323:

- Cross-repository sharing of compiler caches (zccache/soldr) outside
  `actions/cache`.
- Compositor-anchored widget placement without a KWin rule (forge-ci/kernal-api#389), and a bottom-right default placement elsewhere (forge-ci/kernal-api#393).
- GitLab.

## Execution capability qualification (ci.yml#362)

Before workflow execution, bootstrap and offline readiness query the same
digest-verified act binary with `--ci-capabilities`. Bosn requires schema 1,
producer `act2`, the exact pinned version, `qualified-job-identity-v1`,
`step-stage-result-v1`, and `cache-exact-delete-v1`. Malformed, duplicate-field, oversized or incompatible
responses fail readiness. A capability response proves available event
contracts, not passing tests or a source tree. ci-lint owns evidence validation
and attestation policy.

The running daemon exposes its `execution_pins` through runner status, and
new run records capture the same shared `ActPins` contract: adapter schema,
act version and binary digest, engine manifest and config digests, and runner
manifest and config digests. Planning refuses a queued record whose captured
pins differ from the current daemon before resolving an engine image. An
explicit retry captures the current provider while retaining the original
source snapshot and event payload. Old records without this field remain
readable; their absence supplies no provider identity for attestation reuse.
The shared ci-lint consumer binds these pins into result-cache keys and
terminal receipt validation when `provider-query` is enrolled. Exposing pins
alone does not qualify a skip; ci-lint must verify source-bound execution evidence.

### Historical Bosn 0.1.16 provider

Bosn 0.1.16 pins published `v0.2.89-act2.13` from
[act2 PR #54](https://github.com/forge-ci/act2/pull/54), adding selected output
evidence to the qualified identity and step-result contracts. Full CI passed
on exact merged commit `0354c17e437066c43727be259450b5bbd1a9bb31`
([run 37593921290](https://github.com/forge-ci/act2/actions/runs/37593921290));
the existing release workflow
([run 37595328315](https://github.com/forge-ci/act2/actions/runs/37595328315))
completed successfully. The downloaded Linux x86_64 archive matches the
publisher's `checksums.txt`:
`a219d5539358d0df0088ca59f7e2aafde2f7d9701f92fda402c63b19116496c7`.
Its extracted executable hashes to
`48541dd9f8d579a6521dba02cbeec207c12359220c504ec3b2424dce8b79c5db`.
The actual executable reports version `0.2.89-act2.13` and all three
capabilities even with a nonexistent workflow path and Docker socket.
That provider was released with Bosn 0.1.16. Clud's recorded local run,
unchanged-tree reuse, exact-head publication, five hosted job skips, and required
`CI OK` success are documented in
[ci.yml#362](https://github.com/forge-ci/ci.yml/issues/362).

Released Bosn 0.1.17 pins published `v0.2.89-act2.14`, which adds exact local
cache deletion and protects action checkout readers. The 0.1.18 candidate pins
verified `v0.2.89-act2.15`, preserving those contracts and fixing stock upload
clients' artifact signatures. Public artifact hashes, release qualification,
and remaining rollout checks live in the
[cache accounting spec](ci-cache-accounting-spec.md#ci-attestation-pilot-published-exact-cleanup-provider-362).
Bosn 0.1.18 publication and the second consumer's hosted skips remain pending;
the earlier Clud proof does not qualify a new provider automatically.

### Selected planner outputs

The implementation for [act2 PR #54](https://github.com/forge-ci/act2/pull/54)
adds explicit `--ci-output <job/path>:<output>` requests to Bosn CI plans and
MCP run arguments. Requests are typed, bounded, included in run identity, and
forwarded to act2. Before executing a plan with requests, Bosn requires the
`selected-job-outputs-v1` capability from its digest-verified producer. The
older `.12` release lacks this capability and refuses such plans. The current
candidate uses the verified public `.15` artifact. Ordinary plans require the
three baseline capabilities listed above; output requests additionally require
`selected-job-outputs-v1`.

Output events remain attached to each concrete qualified job, including its
caller and matrix identity. The receipt records schema, event sequence, string
values, and any refusal reason. Duplicate events invalidate earlier values;
malformed, unqualified, masked, or oversized data cannot supply usable output
evidence. An output event alone never changes the job's result to success.

Bosn transports execution data. Shared ci-lint must first prove the producing
job and its source definition before using the selected outputs to resolve
`needs` expressions or dynamic matrices. That verification and attestation
policy belong to ci.yml, rather than another workflow planner in Bosn. The
transport supplies evidence for shared validation; second-consumer qualification
with the current provider remains pending.

### Shared local gate adoption (source candidate)

`local-gate.toml` now declares two direct Bosn workflow selections: `rust`
and `tests` (`linux`, dispatched with `tier=test`). Both return original JSON
receipts to the pinned shared checker and query the provider's actual execution
pins. Source definitions determine required checks; the repository no longer
has a private receipt parser or manually copied check lists. `ci/bosn_gate.py`
is a compatibility command that delegates to `ci-lint local-gate run`.

The Linux selection preserves the former Python static and guard checks via
`./lint`, adds the shared policy lint, and retains unit and Docker tests via
`./test`. Their gate records now use the `tests` lane. The Rust selection
retains workspace and widget formatting, Clippy, boundary and locked metadata,
workspace tests and embedded Python tests. No lane input exclusions are claimed.
`ci/local_gate.py` remains a diagnostic helper for existing isolated tasks;
it neither verifies receipts nor produces attestations and refuses Rust/test
diagnostics on a developer host.

Isolated wiring tests pass and the shared policy lint reports zero violations.
Its existing no-mirror finding remains `needs_review`: this repository uses
per-gate remote skip mappings rather than claiming a single mirrored job.
Actual complete Bosn gate execution, result reuse, deployment and hosted skips
remain pending; source configuration and wiring tests do not establish them.
