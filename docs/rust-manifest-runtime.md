# First native manifest runtime slice

`bosn manifest ensure` is the first daemon-owned runtime bridge for the
existing typed Rust `bosn.toml` manifest. It is intentionally smaller than the
legacy Python converge engine: it proves one safe lifecycle path without
silently treating unsupported declarations as Docker arguments.

```text
bosn manifest ensure --state-dir STATE --workspace WORKSPACE \
  --manifest bosn.toml --stack app --deadline-ms 300000 --output-limit 8388608
```

## `bosn run`

`bosn run` is the everyday front door. It adds no authority of its own: it
composes `manifest ensure` and `manifest app-task` with defaults taken from
the working tree.

```text
bosn run --task NAME [--stack NAME] [--manifest PATH] [--state-dir STATE_DIR]
         [--deadline-ms 1..=14400000] [--output-limit 1..=67108864] [--no-ensure] [--detach] [--clean[=all]] [--wait] [-- ARGS...]
bosn run --stack NAME [--manifest PATH] [--state-dir STATE_DIR] [...] [--json]
```

| Input | Default |
| --- | --- |
| `--manifest` | the nearest `bosn.toml` in the current directory or a parent; the workspace is the manifest's own directory |
| `--stack` | the `stack` the named task declares (a contradicting `--stack` is refused) |
| `--state-dir` | `$BOSN_STATE_DIR`, else `$XDG_STATE_HOME/bosn`, else `~/.local/state/bosn` (`%LOCALAPPDATA%\bosn` on Windows) |
| `--deadline-ms` | 1 hour for the ensure, 2 hours for the task |
| `--output-limit` | 64 MiB (the manifest maximum) |
| `-- ARGS...` | no extra arguments; with a task, preserves each argument exactly |

For example, `bosn run --task linux -- ffmpeg "b c"` forwards two extra
arguments, `ffmpeg` and `b c`, to the command. They are shell positional
parameters, never parsed as shell text. Arguments appear in `bosn jobs` (also
`--json`) and participate in deduplication. A manifest task can set `args = false`
to refuse extras before submission; see [Task arguments](rust-manifest.md#task-arguments).
A daemon older than protocol 3 is refused for non-empty arguments.

`--wait` blocks the daemon job when this checkout’s named ephemeral task container
is busy. Status and jobs name the container in `waiting_on`. Waiting consumes the
task deadline; expiry reports the busy container and the seconds waited. Cancellation
or owner death cancels the waiter without stopping the holder. Foreign or unlabelled
containers refuse immediately. Daemons older than protocol 5 are refused before
submission. Exclusive-volume waits also apply to kept tasks. MCP/Python have explicit
manifest methods rather than generic run flags; forwarding wait is follow-up.

`--clean` resets the exact named stack/spec volumes computed for this checkout
and the task's stack before running it. `--clean=all` also resets the plan's
machine volumes. The volumes are recreated cold; another checkout's stack/spec
volumes are untouched. This explicitly waives retention age, never ownership,
liveness or pins. A mounted running container, lease, exclusive lock, pin or
foreign ownership refuses immediately with the holder; there is no wait.
Stopped containers from this checkout may be removed through the same ownership
and retention gates to release their mounts. For `keep = true`, a running or held container refuses cleaning. A stopped
container must pass its exact setup ownership proof before it is removed by ID,
before any volume reset. The kept application is then recreated and started.
Kept clean requires an existing ensured application and its registry ownership
record. Run an ordinary ensure first for a new stack, or after an interrupted
reset that has already removed its container.

Task preparation and execution share one volume lease. `mode = "exclusive"`
(default for stack/spec volumes) admits one task at a time, even across different
names; `mode = "shared"` (default for machine volumes) permits concurrent tasks.
A conflict names the volume and its holder; `--wait` queues within the task's
existing deadline and cancellation rules. Status names the volume in `waiting_on`.
The lease starts before seeding and stays held through ephemeral container removal.
A kept container holds the lease only during ensure/seed and task execution;
an idle kept container holds no lease. CI job-cache leases are separate.

Clean runs recreate volumes cold without seeding them. A preparation container
left by an earlier explicit ensure still counts as a holder: stop it explicitly
before cleaning. Daemons older than protocol 4 are refused before clean submission.
MCP/Python forwarding of `--wait`/`--clean` and exclusive
stack-volume replicas are deferred to [#888](https://github.com/forge-ci/bosn/issues/888).

It pings the daemon for that state directory and, when none answers, starts
`bosn daemon serve --state-dir STATE_DIR` detached (its own process group, so
Ctrl-C on the client does not reach it). A task is submitted as one job that
prepares its image and volumes under the run lease, then executes. `--no-ensure`
remains accepted; tasks no longer submit a separate preliminary ensure job.
`bosn run --stack NAME` still performs explicit stack ensure. Each job's logs are
streamed as they arrive: the task's stdout goes to stdout, its stderr and all
daemon progress to stderr, and every ensure record to stderr. Before
following the task it prints `bosn run: job N` with the exact `bosn job
cancel --state-dir … --job-id N` command, and it says so while the job is
queued behind other jobs on the daemon. Ctrl-C cancels the running job and
exits 130.

The task is submitted with a 30-second follow lease (#357). The client polls
every 200 ms. If no poll arrives within the lease, the daemon cancels the job,
whether it is queued or running. This covers a client killed by SIGTERM,
SIGHUP or SIGKILL, or a parent session that died; without the lease the job
would run on to its deadline. Jobs submitted without a lease (`manifest
app-task`, MCP, the Python client) are unchanged and outlive their caller. A
cancelled, timed-out or output-limited task exec is followed by a stop in the
same container. Every exec carries a random `BOSN_TASK_TOKEN`, which all of its
processes inherit. The stop sends SIGINT, then SIGTERM, then SIGKILL, each
after a 10-second grace, to exactly the processes carrying that marker, so an
`act` run tears down its job containers rather than running on. Only a
confirmed stop clears the job's execution session; otherwise it stays
`uncertain`. The exit status is the task's own exit status
(0 on success); a Bosn-side refusal or failure exits 1 with a `bosn run:`
message, and bad arguments exit 2. `bosn run --stack NAME` only ensures.

Manifest operations (`manifest ensure`, `manifest converge`, `manifest
app-task`, their MCP tools, and `bosn run`) accept a deadline of up to four
hours and an output budget of up to 64 MiB, because a declared stack builds
and runs whole CI workloads. Setup-document operations keep their five-minute
and 8 MiB bounds. Task output is held in daemon memory until the exec ends, so
the output ceiling remains finite. For ordinary container tasks, `--output-limit`
bounds task output independently from setup: internal Docker receipts are private
and capped at 256 KiB per command, while pull/build progress is privately drained
under a separate 8 MiB limit and retained in the private raw run log for
failure diagnosis. Private progress also refreshes the stall watchdog without
adding task log lines. Setup still obeys the same deadline, and an
oversized internal response fails rather than accepting incomplete ownership
or configuration evidence. An output-limited task is stopped and reports the
limit; its user-visible output is not silently accepted as complete. macOS
guest tasks continue to divide their budget between SSH readiness, any SCP
upload, and the remote task.

The same bounded semantic operation is available as
`Client.submit_manifest_ensure(...)` in the Python wheel and the
`bosn_manifest_ensure` Hermes MCP tool. The public request can select only the
workspace, a safe workspace-relative manifest path, declared stack name,
deadline, and output budget. It cannot supply an image, container identifier,
labels, Docker arguments, mounts, environment, command, or state path.

`bosn manifest converge` is the corresponding whole-document operation:

```text
bosn manifest converge --state-dir STATE --workspace WORKSPACE \
  --manifest bosn.toml --deadline-ms 300000 --output-limit 8388608
```

It is also available as `Client.submit_manifest_converge(...)` and the
`bosn_manifest_converge` MCP tool. The existing TOML manifest schema has no
dependency/root relation: `family` is a volume identity hint, and unknown
`depends_on`/`dependencies` fields are parse errors. Therefore this operation
accepts no root, dependency, or ordering selector. It validates the document,
snapshots its declared stack names, then ensures them in deterministic lexical
order through one daemon job. The daemon is globally single-flight, so a
batch's volume and guest setup cannot race another engine lifecycle job. Every
member uses the same typed image/Dockerfile, bind/workdir, volume, tmpfs,
guest, ownership, and registry path as `manifest ensure`. A member is recorded
and its own generation rollover committed before the next member starts. If a
later member fails or the batch is cancelled, the job stops and prior proven
member records remain durable; Bosn does not claim an atomic multi-container
rollback it cannot safely prove.

`bosn manifest app-task` now runs one named `[task.NAME]` declaration inside
an already ensured instance of that same supported stack:

```text
bosn manifest app-task --state-dir STATE --workspace WORKSPACE \
  --manifest bosn.toml --stack app --task check --deadline-ms 300000 --output-limit 8388608
```

It is also exposed as `Client.submit_manifest_app_task(...)` and the
`bosn_manifest_app_task` MCP tool. The task must belong to the selected stack.
The daemon re-reads and validates the manifest, verifies the immutable image,
and inspect-proves the exact deterministic managed container is running. Linux
stacks then use only `docker container exec NAME sh -lc DECLARED_COMMAND`.
Cancellation, deadline, and transport uncertainty retain a durable
execution-session row and `manifest.app-task.uncertain` event so GC and
recovery protect that container.

**Linux manifest ENTRYPOINT and CMD.** Linux manifest stacks host tasks in a
Bosn-managed container. Bosn replaces the image ENTRYPOINT with its own shell
keepalive and supplies the keepalive arguments as CMD; the image's ENTRYPOINT
and CMD are not started. Declared tasks run separately through `docker exec`.
A newly ensured container has a different creation identity from a pre-fix
container, while named volume identity remains unchanged. Ensure does not stop
or remove existing containers. Idle retention may stop verified idle legacy
containers with an empty entrypoint; it conservatively retains legacy containers
with a nonempty entrypoint because their process names do not prove forwarding.
Ordinary setup app commands and macOS guest stacks retain their existing
image-entrypoint behavior.

**Login shell and the image's `ENV PATH`.** Every declared command (a setup
task's `docker run`, the long-running app command, and each app task's
`docker container exec`) runs in a login shell, so `/etc/profile`,
`/etc/profile.d/*`, and `~/.profile` apply. Debian- and Alpine-based images'
`/etc/profile` *assigns* `PATH`, which would drop every `ENV PATH` entry the
image declares (`/usr/local/cargo/bin` in `rust:*`, `/opt/<tool>/bin`). Bosn
therefore runs `sh -c LAUNCHER sh SCRIPT`: the non-login launcher records the
container's pre-profile `PATH` in `BOSN_IMAGE_PATH` and `exec`s
`sh -lc SCRIPT`, whose first line, after the profile ran, sets
`PATH="$BOSN_IMAGE_PATH:$PATH"` and unsets the carrier. The image's entries
lead, the profile's follow, and the declared command text is unchanged. An
image no longer needs a `/etc/profile.d` shim to keep its `ENV PATH`
(`crates/bosn-setup/src/shell.rs`).

For an accepted macOS guest, the same operation first proves the dockurr
container exact/running, then performs a bounded SSH `true` readiness probe
and runs only the re-derived `[task.NAME].cmd` over SSH. The SSH adapter fixes
the host to `127.0.0.1`, uses only the manifest-derived published SSH port and
validated username, ignores ambient SSH configuration (`-F /dev/null`), and
uses batch, key-only authentication. It cannot accept a caller host, port,
username, command, arguments, SSH options, credential path, or SCP input.

## Implemented behavior

The daemon canonicalizes the workspace and manifest, requires the latter to
remain beneath the workspace, reads a bounded regular UTF-8 file through
`kernal-api`, and parses the existing `bosn-core` manifest model. It requires
the caller's exact stack name. For the supported shape it derives a generation
with the bounded `bosn-generation` collector, prepares/pulls the declared
immutable image or materializes an accepted Dockerfile context into
owner-private Bosn state, then uses the existing finite typed ensure primitive to
inspect/create/start only the deterministic Bosn-owned container. The daemon
atomically records its container, inspected image, resource uses, and a
`manifest.ensure.succeeded` event through the sole registry actor. A successful
new generation records its facts before retiring the prior manifest-container
resource/use for that same canonical workspace and stack in the same SQLite
transaction. Retirement never stops or removes Docker containers, images, or
volumes; conservative GC still requires its exact ownership, stopped-state,
lease, and execution-session checks.

Cancelling or exceeding the fixed budget cancels/reaps the direct Docker client
and leaves no success record. The durable job ID is observed with the ordinary
job status/log/cancel interfaces. Existing setup-document behavior is not
changed.

## Overlay source mounts

Use `mode = "overlay"` to give a task a writable copy of a source directory
without changing the host checkout:

```toml
[stack.build]
default_target_volume = false

[stack.build.mounts.src]
source = "."
destination = "/src"
mode = "overlay"
upper = "tmpfs"
```

This is **copy-on-start**, not a kernel overlay. A separate, network-disabled
helper binds the resolved host source read-only and copies its whole on-disk
contents, including `.git` and ignored files, into a volume before the task
command starts. Numeric UID/GID and modes are preserved, and symlinks remain
links. The pinned engine image's BusyBox tar supports the copy's `-p` and
`--numeric-owner` flags. Task containers bind only the resulting volume; they
receive neither `CAP_SYS_ADMIN` nor `/dev/fuse`.

`upper = "tmpfs"` (also the default when omitted) means a fresh Bosn-labelled
per-run **disk-backed Docker volume**, not RAM tmpfs. It is removed with the
task container at finish, including task failure. The next run starts fresh.

For persistence, set `upper = "out"` and declare `[stack.build.volumes.out]`.
Each run refreshes that volume from the host: host files overwrite matching
upper files, upper-only files persist, and files deleted on the host remain in
the upper. This is the opposite of kernel overlay upper precedence. There is
no deletion synchronization and no `rsync --delete`. The declared volume's
sharing mode and leases still apply; use the default exclusive mode to serialize
refreshes.

`keep = true` tasks and standalone stack ensures refuse overlay mounts; run an
ephemeral task with `bosn run --task NAME`. The copy consumes the task's remaining
deadline and is cancelled with the task; durable helper cleanup also survives a
daemon restart. Any copy failure fails the task before its command starts.
Temporary upper volumes are removed; a named upper is left as-is and may contain
a partial refresh. The next run overwrites matching host files again.

## Published ports

`[stack.NAME] ports` ([syntax](rust-manifest.md#published-ports-956)) publishes ports of the
stack's one long-lived container: the one `bosn run --stack`, `manifest ensure`,
`manifest converge` and `keep = true` tasks use. An ordinary task gets its own container per run.
Those run side by side and would fight over a fixed host port, so they publish nothing, and the
task log says so. Run a server as a `keep = true` task.

The server must listen on `0.0.0.0` inside the container, not on its loopback. A server in a
task's foreground ends with the task, at its deadline of at most four hours. To keep one for
longer, start it in the background (`setsid ./serve >/tmp/serve.log 2>&1 &`): it then lives as
long as the container.

**Finding the host port.** Every ensure logs what Docker bound,
`[ports] web: 127.0.0.1:49153 -> 9229/tcp`. For programs:

```text
$ bosn run --stack web --json
{"published_ports":[{"container_port":9229,"host_ip":"127.0.0.1","host_port":49153,"protocol":"tcp","stack":"web"}],"stack":"web"}
```

That command changes nothing when the container already runs. `bosn job status --json`,
`bosn jobs --json`, the `bosn_job_status` MCP tool and Python's `JobStatus.published_ports` carry
the same records for the ensure or `keep = true` job. Docker picks a new free port each time the
container starts, so read it again after a restart, or use a fixed port.

**Changing ports.** Docker fixes ports when it creates a container, so a changed list makes a new
runtime generation and a new container, and processes running in the old one do not move. Adding
`ports` to one stack does not touch stacks without them. Reuse also checks that the container
publishes exactly the declared ports.

**A taken port.** The ensure fails and names the port and, when it is a container, the holder:
`host port 127.0.0.1:8080 (container port 8080/tcp) is already in use (held by container NAME)`.
The container that could not start is removed. If the holder is this stack's own previous
container, Bosn stops it and carries on, but not while a task or lease uses it; then the error
says so. Nothing else is ever stopped.

Two checkouts of one manifest are two stacks, so a fixed port works in only one at a time.
Use an entry without a host port (`"9229"`) when both must run.

**From another container.** A `127.0.0.1` port is not reachable from other containers. With Docker
Desktop they can use `host.docker.internal`. On Linux, publish on the bridge gateway, for example
`"172.17.0.1:8080:8080"`, which also keeps the port off the network. Shared networks and container
names as host names are Compose features; see [compose-projects.md](compose-projects.md).

## Warm stack volumes across worktrees

Seeding is **opt-in**, with a boolean `seed = true` on a stack-scoped volume.
The default is `false`, including synthesized target volumes; `seed = true`
on `spec` or `machine` scope is rejected by the typed manifest schema.

```toml
[stack.cook.volumes.target]
scope = "stack"
destination = "/target"
seed = true
```

Only a newly created volume can be seeded from the most recently used idle
sibling in the same canonical git-common-directory family, stack and logical
volume name. Separate clones and non-git workspaces do not share seeds. The
source must be unleased and have no container attachments, even stopped ones.
The helper mounts it read-only and makes a full `cp -a` copy; there is no CoW.
Each worktree gets independent storage. Set `seed = false` to opt out.

Immutable `com.zackees.bosn.seeded-from` and `com.zackees.bosn.seed-nonce`
and `com.zackees.bosn.seed-registry` labels identify the attempt and owning registry; **registry completion**, not a file inside the
volume, authorizes use. A `Copying` record protects both volumes without TTL.
Only successful copy plus proven helper removal can commit `Complete`.
Foreign or unknown seed registries are refused without changing their data.
Interrupted copies and this registry's orphan seed labels are reset to a cold volume before
any workload can mount it. Reset removes and proves absence, deletes `Copying`,
then recreates cold storage, so every crash boundary is replayable. If ownership, helper teardown or destination removal
cannot be proven (including an external attachment), ensure refuses with
`SeedDestinationUncertain` and preserves the uncertain volume.

Recovery uses the existing nonce-bound helper journal and its 630-second
late-create window. Source and destination stay protected until recovery settles
the helper, resets the destination and removes `Copying`. Complete volumes follow
ordinary workspace-gone, family-cap and branch-merged retention.

The copy budget is capped at 600 seconds and reserves at least 60 seconds for
ordinary ensure, plus cleanup time within the copy budget. Insufficient budget,
no eligible source, or an unavailable local pinned helper image leaves a cold
create with a daemon diagnostic. Cancellation removes the verified helper by ID
before reset. Fresh-worktree soldr timings remain to be measured; no performance
improvement is claimed without measurement.

## Support and refusal matrix

| Manifest stack field | First native runtime slice |
| --- | --- |
| Standard Linux stack with `image = name@sha256:<64 lowercase hex>` | Supported |
| `[stack.NAME.env]` scalar environment | Supported after bounded validation |
| One explicitly named stack | Supported |
| Named `[task.NAME]` for that stack in an already ensured container | Supported; fixed daemon-owned exec only |
| `dockerfile = 'relative/Dockerfile'` build context | Supported for a safe relative Dockerfile label, selected regular files, and selected empty directories. The daemon collects finite Docker-selected `COPY`/`ADD` entries through `kernal-api`, copies their typed representation into an owner-private content-addressed setup asset tree (at most 16 MiB per file, 64 MiB in total and a 4 MiB receipt, about 40,000 entries; a refusal names the entry and the limit), and Docker never receives the workspace as build context. A selected symlink is currently refused after safe target validation: `kernal-api` 0.1.14 exposes non-following observation/read but no public private-root symlink-creation facade. The smallest required upstream addition is a facade operation that creates a supplied relative link below a caller-owned private directory only after non-following destination/parent checks, with a portable directory/file target policy. Every external Dockerfile image must itself be digest-pinned; the refusal names the tag-only reference and the `FROM image:tag@sha256:<digest>` remedy. A nested Dockerfile (for example `dockerfile = 'bosn/act.Dockerfile'`) is materialized at the same relative path and built with `--file` that path and the workspace root as its context. |
| `kind = 'macos-x64-guest'` with explicit license acknowledgement | Supported only for `dockurr/macos` and Docker Hub aliases (`docker.io`, `index.docker.io`, `registry-1.docker.io`) pinned by a lowercase 64-hex `sha256` digest, with exactly `[stack.NAME.volumes.storage]` declared as `scope = 'machine'`, `destination = '/storage'`, and `retention = 'pinned'`. A tag-only reference and an image baked from a prepared disk and published elsewhere (for example ghcr.io) are refused; the prepared install lives on the pinned `/storage` volume, not the image. This prevents an ephemeral VM disk and prevents the fixed KVM/tun create shape from executing a manifest-selected privileged image. On Linux, kernal-api must report both `/dev/kvm` and `/dev/net/tun`. Bosn emits only the fixed dockurr KVM/tun/NET_ADMIN, loopback SSH/web-port, 120-second stop timeout, and sizing shape; it never accepts raw privilege/device/port arguments. The durable container resource uses the `manifest-guest:` namespace and rolls over conservatively like a manifest container. Guest SSH is fixed to `127.0.0.1`; non-loopback `guest.ssh_host` declarations are refused. See `docs/macos-guest.md`, whose example manifest is test-checked against this rule. |
| named `[stack.NAME.volumes]` | Supported for typed Bosn-managed named volumes. The daemon derives the engine name from the declared logical name, scope, canonical workspace, and (for `spec`) generation; callers cannot supply a Docker volume name or mount string. It writes a durable creation intent before `docker volume create`, requires exact ownership labels before reuse, then atomically records the resource and consumes the intent after container ensure. `spec` rolls with generation; `stack` survives generations within its workspace; `machine` follows the declared `family` or stack. Normal rollover never removes data. `manifest volume-gc` can collect only a retired native `spec` + `warm` volume. Durable `stack`/`machine` or `pinned` data remains outside GC and is removable only through confirmation-gated `manifest volume-release`: preview an opaque candidate token, then apply exactly that token. Apply repeats exact registry/use/lease/session/intent checks, two exact Docker-label-and-attachment inspections, and a fixed exact-name remove. |
| image `VOLUME` paths (#957) | Each must be covered by a declared volume, mount or tmpfs. Otherwise Docker would store the path in an anonymous volume that Bosn neither labels nor records, so ensure refuses before creating anything and names the path and the `[stack.NAME.volumes]` line to add. An ephemeral (non-`keep`) task is exempt: its container is removed with its anonymous volumes when the task ends, so data written there does not outlive the run. |
| `tmpfs` | Supported only as an array of normalized legacy strings: `/target`, `/target:ro`, `/target:rw`, with at most one each of `size=POSITIVE{b,k,m,g}`, `exec` or `noexec`, and `mode=OCTAL` (1-4 octal digits, at most `7777`), for example `/mount-probe:rw,exec,mode=1777`. The daemon parses those into typed target/readonly/size/exec/mode values before its engine seam, incorporates the declaration into the runtime generation (exec/mode only when declared), and emits only its own finite `--tmpfs` form. Repeated options and all other options (`uid`, `nosuid`, etc.) are refused rather than passed through. tmpfs is disposable container state; a generation rollover creates a new empty tmpfs. |
| `[stack.NAME.mounts]` workspace bind mounts | Supported for existing paths that canonicalize beneath the selected workspace. Sources may be legacy absolute paths only when they resolve beneath that workspace; traversal, source symlinks, escapes, duplicate targets, reserved targets, and unrepresentable Docker paths are refused, and the refusal names the remedy (move the data under the workspace or declare a Bosn-managed volume). `mode = "rw"` (default) and `"ro"` (alias `readonly = true`) are supported; `mode = "overlay"` uses the copy-on-start volume semantics in [Overlay source mounts](#overlay-source-mounts). |
| Default build-output volume (#666) | A stack whose workspace-root bind (`source = '.'`) is at `D` gets a synthesized `scope = 'stack'`, `warm`, exclusive volume named `target` at `D/target`, part of the runtime generation like any declared volume. It is not added when the stack sets `default_target_volume = false`, declares a volume named `target`, or already mounts something at `D/target`; nor under a read-only bind unless `target/` already exists on the host (Docker cannot create the mount point in a read-only bind). |
| `[stack.NAME.volumes] seed` | Optional boolean, default `false`. `true` is valid only with `scope = "stack"`; enables the completion-gated sibling copy described above. |
| `[stack.NAME.volumes] mode` (#666) | `exclusive`/`shared` are parsed and carried in the plan; nothing enforces them yet. A mode other than the scope's default is part of the runtime generation. |
| `[task.NAME] keep` (#666) | Parsed and carried in the plan; not yet acted on, and not part of the generation (it selects lifetime, not shape). |
| `[stack.NAME.mounts]` host Docker socket | A mount whose `source` is exactly `/var/run/docker.sock` or `/run/docker.sock` is accepted as a typed host-Docker-socket bind (at most one per stack, Linux stacks only, and only when that host path is currently a Unix socket). This is the manifest author's explicit choice to let the container drive the host engine, for example to run `act`, whose job containers are siblings. **Everything created through the socket is outside Bosn supervision**: it carries no Bosn labels, is not in the registry, and is never garbage-collected or protected by Bosn. Bosn supervises only the stack's own container. No other host path is accepted. |
| Linux container PID 1 | A fixed daemon-owned idle process (`sleep` loop that exits on `docker stop`), not the image's default command: declared tasks run through `docker exec`, and a base image such as `debian` defaults to a shell that would exit at once. This matches the legacy runtime. The command is part of the runtime generation. |
| `workdir` | Linux: supported only when its normalized absolute container path is covered by a declared workspace bind; it is translated to the typed workspace-relative form and inherited by declared `manifest app-task` exec. Guest: a normalized absolute VM path is supported only for typed SSH app tasks and is safely shell-quoted before the declared command. |
| `[task.NAME] secrets` | Supported for the one name `github_token`, injected per exec as `GITHUB_TOKEN` from daemon state; see [task-secrets.md](task-secrets.md). |
| `[task.NAME] github_api` | Only `"proxy"`: a per-run, loopback, read-only GitHub API proxy is injected as `GITHUB_API_URL`; the credential stays in the daemon. See [github-api-proxy.md](github-api-proxy.md). |
| `[stack.NAME] ports` (#956) | Supported on Linux stacks for the long-lived container; bound to `127.0.0.1` unless an address is given. See [Published ports](#published-ports). |
| image tags or unpinned image references | Refused |
| generic `run`, shell, arbitrary Docker arguments | Not exposed |
| all-stack orchestration | Supported by `manifest converge`: every declared stack in lexical order, one at a time, with per-stack durable records and partial-success semantics. The TOML model has no dependencies/root selector; dependency spellings fail closed rather than being guessed. |
| replacement/rollover | Supported for this accepted subset; a new immutable generation is ensured first, then only the same-workspace/stack prior manifest container is registry-retired. Because `stack`/`machine` volumes outlive a generation, a declared task first stops every retired container of its stack that no task runs in (the explicit retired-stop's checks: no execution session, lease or foreign use), and the last task to finish in a retired container stops it, so no retired daemon keeps serving the shared volumes (#383). Stopped containers stay for GC |

Guest task authentication is daemon-owned but not auto-provisioned: before the
first guest task, install one private key at `STATE_DIR/guest-ssh/id_ed25519`
with no group/world permissions, and install its public key for the declared
guest user during the guest's one-time manual bootstrap. The daemon refuses
missing, non-regular, symlinked, or overly permissive identity files. This
avoids passwords, SSH agents, user config, and manifest-selected secret paths.
For a declared `guest.payload`, native guest tasks re-prove one regular,
non-symlinked workspace-relative file immediately before the task and copy it
through the fixed loopback OpenSSH SCP channel. The source is limited to 4 GiB;
the destination must be a normalized absolute guest path or a normalized `~/`
path. SCP receives the same daemon-state identity, manifest-derived user and
published port, and config/agent isolation as SSH. SCP failure, cancellation,
deadline, or output-limit failure stops before the task session begins, so Bosn
never executes a task against a stale declared payload.

SSH exit status 255 and local client cancellation/deadline/output failures
after task launch are recorded as uncertain because they cannot prove whether
the VM command completed. Ordinary nonzero SSH exit statuses are recorded as
known task failures. A failed readiness probe happens before a task session is
created, because the declared task has not started.

The deterministic engine container is still checked against its exact derived
image and labels before reuse. An occupied mismatched candidate fails closed.
The runtime generation incorporates the accepted effective bind/workdir, named
volume, and tmpfs shape
in addition to the historical manifest generation, so a bind target/source/
readonly or workdir change cannot reuse a container configured for the prior
lifecycle declaration. Before each ensure and manifest app-task operation the
daemon re-reads the manifest; the typed setup primitive then canonicalizes the
same mount sources again immediately before its engine operation.

## Daemon-start recovery

After a successful native `manifest ensure` or `manifest converge` member, the
same registry transaction records a bounded daemon-written recovery contract:
the canonical workspace, safe relative manifest spelling, stack, runtime
generation, deterministic container name, observed image identity, guest kind,
and immutable successful-ensure intent ID.

The legacy TOML schema has no `autostart` field. Native Bosn therefore does not
invent a client flag or reinterpret an arbitrary stack as background work. Its
only startup selection is the existing document-level `default` rule: the one
`default = true` stack, or the implicit sole stack in a one-stack document.
Other stacks can be explicitly ensured and have tasks run, but never become
daemon-start candidates. The selected/default decision is captured only after
that stack's ensure succeeds. A later successful selected ensure gets a new
intent ID even if its generation is unchanged.

On its next start, before accepting requests, the daemon reads only those
contracts (never a Docker listing), deduplicates them by resource ID, and for a
selected contract:

1. re-reads and re-derives the current manifest stack, including Dockerfile
   context, mounts, volumes, tmpfs, and guest checks;
2. requires the generation and guest kind to remain exact, then requires one
   active native-manifest registry resource/use with no execution session and
   no unresolved volume-creation intent for that workspace/stack;
3. inspects only the deterministic name and requires exact managed/content/
   container labels and the recorded image ID; and
4. starts only a stopped matching container, then re-inspects it to prove it
   is running.

Missing manifests, changed sources, unavailable Dockerfile context, a stack
that is no longer the default, stale or retired registry facts, uncertain
app-task sessions, pending volume intents, missing containers, malformed
contracts, label/image/name drift, engine errors, and the fixed 20-second
startup recovery deadline all fail closed. Source drift/removal or policy-off
records a durable exact `manifest.autostart.disabled` veto for that successful
intent; later daemon starts consult it before even reopening the old source. It
is never cleared implicitly: a new successful selected ensure is the deliberate
re-enable path. They neither adopt, create, delete, stop, or replace an engine
object. Recovery outcomes and intent/veto facts are durably appended as bounded
`manifest.recovery.*` / `manifest.autostart.*` events and are observable via the
existing authenticated `bosn registry setup-ensure-events` CLI/Python/MCP
diagnostic page. Dockerfile materialization during source proof remains inside
owner-private Bosn state; a missing source is never replaced from the cache.

## Remaining work

This does not claim completion of manifest migration. Future slices must add
selected symlink materialization
once kernal-api supplies its safe private-root link-creation facade,
dependency syntax/ordering (if the legacy TOML schema gains an explicit relation), guest SSH/SCP task lifecycle, declarative tasks,
an explicit manifest autostart field if a policy beyond default-stack selection
is required, and generation reconciliation. Each must
remain daemon-owned and registry-backed rather than reintroducing raw Docker or
Python business logic.

### Registry compatibility for volume seeding

Registry schema 7 fences schema-6 writers that cannot enforce seed completion.
The sole writer upgrades v6 atomically by adding `volume_seeds` and advancing the
version, preserving existing resources, leases and CI history. The existing v5
CI migration also installs this table before committing its version fence.
No daemon wire fields or DAEMON_PROTOCOL change. Do not downgrade a state
directory after it has upgraded to schema 7.
