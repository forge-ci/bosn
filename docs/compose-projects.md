# Running a multi-service Compose project

`bosn compose run|up|down` runs the services of one Compose file together, on their own network,
with every object owned, labelled and cleaned up by the daemon (#931).

```bash
bosn compose run  --file compose.yaml [--project NAME] SERVICE [-- ARGS...]
bosn compose up   --file compose.yaml [--project NAME] [--detach]
bosn compose down --file compose.yaml [--project NAME] [--volumes]
```

- **`run`** starts `SERVICE`'s dependencies in order, runs it to its end and exits with its
  status. Its output goes to this terminal; `ARGS` replace its command. Its own ports are not
  published, as with `docker compose run`. When it ends, for any reason, the project's containers
  and networks are removed. Named volumes stay for the next run.
- **`up`** starts every service outside a profile. In the foreground it streams their output, each
  line under its service's name, and removes the project when it is stopped. With `--detach` it
  returns once every service is ready and leaves them running until `down`.
- **`down`** removes the project's containers and networks, and its named volumes with `--volumes`.

A manifest task can stand for a service, so a repository's end-to-end tests are one command:

```toml
[task.e2e]
compose = "compose.yaml"
service = "tests"
```

`bosn run --task e2e -- ARGS...` is then `bosn compose run --file compose.yaml tests -- ARGS...`.

## What a project is

The Compose file's directory is the project root; build contexts and bind sources must resolve,
symlinks included, to something that exists inside it. A project is identified by that directory,
the file name and the project name (`--project`, else the file's `name`, else the directory's
name), so two checkouts, or two `--project` names, never share an object. One command at a time
works on a project; a second is refused rather than queued.

Every container, network, volume and image carries Bosn's ownership labels plus
`com.zackees.bosn.compose.project` and `.member`. Object names are derived from the project's key
(`bosn-p-<name>-<hash>-<service>`); services reach each other by service name.

| Situation | What happens |
| --- | --- |
| The client is interrupted or killed | The daemon cancels the job and removes the project (a detached project that is up stays). |
| The daemon is killed | The next daemon removes the containers and networks of every project that was not detached. One killed partway through `up --detach` stays until `down` or the next `up`. |
| Neither runs again | Ordinary retention reclaims the objects, networks included, once they are idle. |
| A named volume is not used | It ages from the project's last use of it, then ordinary retention reclaims it. |

## Dependencies and resources

`depends_on` conditions are honoured: `service_started`, `service_healthy` and
`service_completed_successfully`. A dependency that can no longer meet its condition fails the
run at once and shows the end of its log. With `required: false` the failure is a warning.
`service_healthy` needs a healthcheck in the file or in the image.

A `run` or `up` holds one runner slot for its whole life, however many services it has. Each
container gets the per-slot CPU and memory quota, at Bosn's low CPU priority.

Every command has a deadline: two hours, or `--deadline-ms` up to four. Output is capped at 64 MiB.
Both also end a foreground `up`, so use `--detach` for a project that should stay up longer.

An image is resolved once per run: used if Docker has it, else pulled, or built when the service
declares `build`. A service naming the `image` that another service builds uses that build.
Published ports bind to `127.0.0.1` unless the file names an address. A single container does not
need Compose for that: see [`ports` on a manifest stack](rust-manifest.md#published-ports-956).

## What is refused

The planner refuses what it cannot represent, naming the exact field; see
[the planning boundary](rust-compose.md). A project run also refuses `container_name`, any
`restart` policy but `no`, external or fixed-name resources, custom drivers, labels under
`com.zackees.bosn` or `com.docker.compose`, and a required dependency in an inactive profile.
Several `-f` files, `--profile`, interpolation, `env_file`, build arguments and targets, `exec` and
`logs` are not supported (#267).

## Live test

`tests/test_native_compose_docker.py` drives the installed command against a real Docker engine
with `BOSN_RUN_LIVE_DOCKER=1`; `tests/fixtures/compose_project` is its project.
