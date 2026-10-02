# Act graph declaration exporter

This standalone Go module pins Act v0.2.88 (commit
`48822e4a7722a1c43621218a9d5ae705fc395679`) with module checksums.
It imports `pkg/model` and `pkg/exprparser`; it never invokes Act's command,
runner executor, dry-run, Docker, action fetch, or filesystem hash evaluator.
Go dependency/toolchain acquisition is build preparation, not exporter behavior.

Build/test from this directory with Go 1.25 or newer: `go test ./...`,
`go build -o <owned destination> .`. The executable reads one JSON document
from stdin and writes one JSON document to stdout; errors exit 2 without partial
output. It never reads workflow paths from disk. Supervise the executable with
a process deadline and resource ceiling when using untrusted input.

Input version 1:

```json
{"schema_version":1,"event_name":"push","workflows":[{"path":".github/workflows/ci.yml","yaml":"on: push\njobs: {}\n"}],"github":{"event":{"after":"exact producer SHA"}},"inputs":{},"vars":{}}
```

Output version 1 contains `act_commit`, `declaration_only:true`, and `cells`.
Every cell has `workflow`, `job`, `call_path:[{"workflow":...,"job":...,"matrix":{...}}]`,
`runner_labels`, `matrix:{"kind":"no_matrix|exact|unresolved","tuple":null|{...}}`,
`condition:"enabled|skipped|unresolved"`, optional `unresolved_reasons`, and `needs`.
An exact empty tuple serializes as `{}`. NoMatrix is produced only when the
raw job has no matrix field. Enabled means statically eligible, not successful.
There is no authenticated-source, runtime, native-platform, or complete-coverage
claim. Event planning selects the event name and structural needs DAG; it does
not prove all GitHub branch/path/type filtering semantics.

Bounds: input 1 MiB; 128 unique safe relative workflow names, each 256 KiB;
YAML depth 16, 16,384 nodes, scalar 32 KiB; no duplicate/complex keys, aliases,
anchors, or multiple documents. Matrices have at most 32 axes, keys 64 bytes,
no floats/timestamps/custom scalar types, depth 8, prechecked product plus
include entries at most 4,096, tuple 32 KiB; total cells 4,096 and aggregate
serialized output at most 4 MiB. Includes/excludes are shape-checked before
upstream matrix expansion. Output ordering is deterministic.

This initial subset supports static matrix axes/include/exclude, static runner
labels, and function-free conditions over explicitly supplied github/inputs/vars
properties. Absent properties, indexing/wildcards, functions (including status
and hashFiles), dynamic matrix/runner expressions, jobs with needs, remote
reusable calls, missing local workflows, and runtime-derived reusable inputs
remain unresolved. Repository-local calls expand only from the supplied inventory,
never the filesystem or network. Ordered root-to-leaf frames retain each caller
matrix kind and tuple, so repeated leaf calls and caller shards remain distinct.
Cycles refuse; call depth is at most 8 and total workflow invocations at most
4,096. Called workflows must declare workflow_call. Declared literal inputs and
defaults are type-checked; unavailable required inputs, expressions, and secrets
remain unresolved and cannot make descendants enabled. No secrets or
ambient environment form evaluator context. Dynamic outputs genuinely cannot
be known before prerequisite execution. A future upstream export API can expand
this subset without substituting guessed state.
