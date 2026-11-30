# Local CI UI

Enable `[ui] enabled = true` in Bosn's state configuration, then open
`bosn ui`. The daemon serves the embedded Forge CI run explorer and its
assets over the authenticated loopback listener. The local workspace exposes
recent runs as `local/workspace`. Old `/ci/runs/<id>` links redirect to the
corresponding explorer view. The System page and noVNC console use compiled
local TypeScript panels. The desktop widget still uses its existing scripts.

The explorer reads cookie-authenticated snapshots and byte-paged logs under
`/api/run-views/local`. For a run's live feed, request
`/api/run-views/local/events?run=<numeric-id>`. SSE IDs are stable ULIDs
derived from the run and durable journal positions. Reconnect with
`Last-Event-ID` to receive the remaining events, including changes after the
specified event in the same journal entry. The run receipt and raw log
endpoints remain available under `/v1`. Older logs without unified journal
positions are available through stored logs. Local act runs do not collect
the fleet node memory samples that populate memory profiles.

## Updating the bundle

Run `ci/update_local_ui.sh /path/to/forge-ci.com` with Node 22.12 or newer and
the clud scratch-directory helpers available. The script archives the pinned
Forge CI commit, applies [the local mode patch](../ci/local-ui/upstream.patch),
installs locked npm dependencies, and builds the explorer and typed panels.
The pin contains the run explorer and memory views from Forge CI PRs #44 and
#45 and the subsequent viewer-session refactor. To update it, change
`revision`, rebase the patch, then commit the generated assets together with
the pin. The daemon and wheel builds use the checked-in output, so loading
the UI requires only the loopback connection.

## Parity checks

| Behavior | Coverage |
| --- | --- |
| Offline explorer assets and authenticated run, job, and log snapshots | Recorded act fixtures through the loopback listener in `ci/ui/dashboard_tests.rs`. Run the test binary with container networking disabled. |
| Run, job, step, and log events in order, including matrix jobs and resumed feeds | The same fixture test decodes `forge-events` v1 envelopes and compares the resumed stream to the original suffix. |
| Stored log and section queries | The typed snapshot adapter handles offset pages. Legacy cursor and log controls are covered by the Rust UI tests. |
| Host history gaps, graph mode, and stale responses | `ci/test_system_history.js` executes the generated System panel. |
| Console reconnects and idle catalog refreshes | `ci/test_console_controls.js` executes the generated console panel and widget catalog code. |
| Retired scripts and publish-time embedding | `tests/test_local_ui_assets.py` and `tests/test_publish_amalgamate.py`. |
