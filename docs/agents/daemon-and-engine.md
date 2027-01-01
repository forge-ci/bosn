# Daemon, Protocol, Compose, and CI Engine Contracts

Detailed settled decisions extracted from root [AGENTS.md](../../AGENTS.md) (`GEN-044`).

## Daemon version contract (#509, #324)

Decided 2026-10-09.

- **Every daemon-backed CLI command runs the version pre-flight** before it sends work (#324),
  and `bosn mcp` runs it once at startup against a live daemon: an incompatible daemon is
  refused with both releases, both protocols and the remedy, never a bare "request failed".
- **Clients accept by protocol (#509 phases 2 and 5).** A daemon whose protocol window holds
  this client's `DAEMON_PROTOCOL` is accepted whatever its release; otherwise it is refused.
  Only a daemon reporting protocol 0 (predates the handshake) is compared by exact release
  (`legacy_release_matches`). `daemon_version_mismatch` is the one place this is decided.
- **The daemon serves a protocol window (#509 phase 3).** It advertises
  `[DAEMON_PROTOCOL_MIN, DAEMON_PROTOCOL]` on ping, and every request carries the client's
  protocol. A bump of `DAEMON_PROTOCOL` keeps the previous protocol's decoders
  (`DAEMON_PROTOCOL_MIN = N - 1`). Clients outside the window get reply code 5
  (`Error::ProtocolUnsupported`). Ping and stop are always served; protocol 0 is served.
  Additive fields that every peer of the current protocol still reads are not a bump.
- **The daemon starts from one authoritative executable (#509 phase 4).** `ensure_daemon`
  launches `<state>/daemon/bosn-daemon`, never the client binary that happened to call it.
  A client installs itself there (atomic rename, stamped in `bosn-daemon.release`) only when
  newer or same release from another build; an older client never downgrades it.
- **Same-release rebuild handoff (#833).** Ping optionally reports startup build identity from
  the release/size/mtime stamp. A same-release installed build mismatch requests idle handoff
  and warns once; status shows both builds. Additive, no protocol bump.
- **Idle handoff only (#509 phase 4).** Newer clients send operation 39; the daemon stops
  only if idle (no unfinished jobs, CI runs, or held leases), else answers busy (code 32).
- **Every daemon contact warns on a daemon/client mismatch; only work fails.** `daemon_client`
  prints `warning: bosn daemon/client mismatch: ...` once per process and never fails over it.
  Commands that need no daemon (`--version`, `compose plan`, `act plan`) never contact one.
- **A CLI-started daemon exits when idle (decided 2026-10-15).** After 10 minutes
  (`BOSN_DAEMON_IDLE_EXIT_SECS`; `0` never exits) with no client connected and nothing busy,
  it stops. At idle exit it drains queued connections with code 33 (`DaemonExiting`); clients
  restart and resend once. EOF/reset before any reply byte is retried once for read-only ops only.
- **Protocol surface pinning (#509).** `protocol_surface_is_pinned` fingerprints wire files and
  fails until a bump decision and new fingerprint are recorded.
- **One daemon per state directory (not soldr's per-generation daemons).** Bosn's daemon is
  the sole registry writer and Docker owner for a state directory.
- **Docker access into the engine (2026-10-10, #547 step 4).** Each run reaches the engine's
  `dockerd` only through act2 serve's per-run Docker proxy (`/var/lib/docker/bosn-ci/sock/<key>.sock`).
- **One shared engine, every platform (2026-10-10, #547 step 4).** Every run leases a slot
  (ports `40000+2·slot`) in the machine's one long-lived engine; retires after
  `[engine] idle_retire_secs` (default 600). `[engine] shared` and `spares` are accepted and ignored.

## Task argument & wait contracts (#724, #666)

- `bosn run --task NAME -- ARGS...` preserves argument boundaries through shell positional
  parameters; `args = false` refuses extras before submission. Protocol 3 adds optional request
  tag 32; clients refuse non-empty arguments to daemons older than protocol 3.
- `bosn run --task NAME --wait` waits only for an exactly owned ephemeral container. Protocol 5
  adds optional request tag 34; clients refuse wait against older daemons.

## Multi-service Compose projects (#931)

`bosn compose run|up|down` drives Docker objects directly from `ProjectPlan`; never shell out
to `docker compose`, and never pass Compose text to Docker. Objects are found by exact labels
(registry, `compose.project`, kind) and removed by ID. `compose.lifetime` decides whether
daemon start sweeps (`attached`) or keeps (`detached`) a container. Protocol 6 adds operation
41 and request tag 35. See [compose-projects.md](../compose-projects.md).

## `bosn pull` (#955)

Operation 42 reuses existing request fields, so it did not bump the protocol; the client turns an
older daemon's "unknown operation" into an upgrade message. The job's last log line is the JSON
receipt. See [rust-managed-retention.md](../rust-managed-retention.md).

## Async daemon waits & one daemon supervisor (#669)

- Daemon IPC, startup readiness, handoff, job following, and CI following wait on the async
  runtime (`async_engine::sleep` / async signal, not `std::thread::sleep`). Daemon diagnostics
  use `daemon_log!` (Unix milliseconds in `daemon.log`), never plain `eprintln!`.
- An installed user systemd or launchd entry owns that state directory's daemon startup,
  launching `<state>/daemon/bosn-daemon` directly. `WriterAlreadyHeld` exits cleanly so
  `Restart=on-failure` never burns the unit's start limit.

## Work dies with its client unless detached (decided 2026-10-16)

- **A following client owns its work** (`ClientOwner`, request tags 30-31). `--detach`
  (`detach: true` over MCP) sends no owner. Submit-only commands stay detached.
- **Client first line of defense:** Ctrl-C cancels its job or releases its CI run (`release`
  cancels only when no other owner holds it).
- **Daemon second line:** checks every owner twice per second and cancels work whose owners
  are all gone. The 30 s follow lease controls queued admission only (#777).
- **CI cancellation display (#675):** accepting cancellation records `cancel_requested_at`
  (rendered as `cancelling` while teardown runs; additive wire field).

## CI capacity accounting (#672, #637)

- CI admission defaults to `max(1, physical_cores / 4)` capped by allowed logical CPUs (fallback:
  half logical count, min 1), read off the async daemon lane. Task lane keeps `logical_cpus * 2`.
  Shared CI engine keeps an 8-CPU default ceiling (`[engine] cpus` overrides).
- Task manifests may request `cpus = <positive number>` or `"auto"` (#637), capped by `max_task_cpus`.

## Docker context entry limit (#636, #641)

Count only entries selected by the Dockerfile and `.dockerignore` against `max_entries` (100,000),
with a 1,000,000 raw walk budget. Prune fully ignored directories; keep one witness per Dockerfile
source under negated ignores.

## Widget release handoff (#652, #678)

Widget hello reports its release (protocol 2; protocol 1 lacks it). Daemon installs matching
artifact and restarts the user unit asynchronously; Quit is PID-addressed, and Dismiss carries
a PID. The user unit launches `<state>/daemon/bosn-daemon widget --autostart`.

## Low CPU priority (#643, #645)

Every container Bosn creates passes `bosn_engine::LOW_CPU_PRIORITY_ARG` (`--cpu-shares=256`).
When `bosn.slice` is provisioned, `DockerEngine::with_args` adds `--cgroup-parent=bosn.slice`
at execution, never in a creation profile. See [cpu-priority.md](../cpu-priority.md).

## CI engine architecture (#544, #547, #652)

- **One long-lived act engine per machine**, isolated per run via `--cgroup-parent=/run-<id>`,
  network, workdir, artifact path, and per-run Docker proxy.
- **Mixed-release memory safety (#652):** reserve Docker memory limits of every other running
  Bosn act engine, keep ≥ 2 GiB free outside limits, and drain (never adopt) another release's claim.
- **act2 owns CI; Bosn stays a generic Docker lifecycle manager.** Forward via
  `docker exec <engine> act serve <admit|exec|close>`.
- **Singleton enforcement** is the created, never-started Docker container `bosn-ci-engine-claim`.
  Slots live in `/run/bosn-slots` inside the engine under one `flock`.
- **act2 serve owns** per-run Docker proxy, `act serve prepare`, tool-cache save, and shared
  cache budget. `bosn ci doctor` forwards typed `act doctor --json`.
