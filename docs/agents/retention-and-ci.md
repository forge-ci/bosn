# Automatic Retention, Shared CI Cache Budget, and Design Principles

Detailed settled decisions extracted from root [AGENTS.md](../../AGENTS.md) (`GEN-044`).

## Automatic retention (#545)

Managed garbage collection runs by default while the daemon is running. Operators opt out
with `auto_retention = false` in `<state>/retention.toml`. Keep ownership, age, liveness,
and pinning gates on every removal.

- **No machine-policy file (#527):** `retention.toml` is retention's one configuration surface;
  a new operator knob gets a real reader in the same change.
- **Pre-catalog registries:** unknown registry labels stay `foreign-registry` (never reclaimed
  automatically or adopted by guessing). Operators explicitly release gone registries via
  `bosn gc release-registry <UUID> --yes`. Never release shared machine resources like
  `bosn-ci-cache-v1`.
- **Abandoned-registry reclamation (#775):** any daemon's pass reclaims catalog-abandoned
  registries one at a time after a 1 h stability gate (`<UUID>.abandoned-since`), serialized
  by `.reclaim.lock`, with pre-removal revalidation and all ordinary safety gates.
- **Diagnosing a pass:** stderr appends to `<state>/daemon.log` (rotated at 8 MiB); every
  pass logs `bosn retention: pass finished at unix …`. `bosn gc owned --json` waits up to 600 s.
- **Idle owned-volume byte budget (#545):** `DEFAULT_IDLE_VOLUME_BUDGET` (64 GiB) shortens the
  14-day age gate down to the 1 h idle floor (`DEFAULT_IDLE_VOLUME_FLOOR`) while keeping all gates.
- **Disk pressure zeroes the budget (#658):** when Docker's data root has `< 15%` or `< 100 GiB`
  free, `RetentionPolicy::under_disk_pressure` sets idle volume budget to 0 and stopped-container
  TTL to 1 h (`PRESSURE_CONTAINER_TTL`). Unreadable root = no pressure, logged once.
- **Eager reclamation by workspace and family (#659):** past the 1 h idle floor, reclaim idle
  volumes when `workspace-gone` or outside the 3 most recently used workspaces (`FAMILY_KEEP`)
  in the canonical git repository family (`family-cap`).
- **Owned networks (#931):** remove unattached owned networks past `DEFAULT_NETWORK_TTL` (1 h),
  after containers and before volumes.
- **Derived signals keep unfinished work (#777):** `workspace-gone` requires a present parent
  and two consecutive observations; `branch-merged` / `family-cap` require attached HEAD, clean
  worktree (including untracked files), and no unpushed commits. Dirty/unpushed/detached/uncertain
  workspaces are held past TTL and under disk pressure.
- **Workspace identity (#777):** pure ASCII case-folding normalization over explicit path-style
  and filesystem case facts; Linux POSIX bytes and volume hashes remain unchanged.
- **Merged-branch reclamation (#732):** present workspaces whose branch has a merged GitHub PR
  at exact local HEAD reclaim idle volumes past 1 h as `branch-merged` (bounded `gh` lookups
  on blocking worker, max 8/pass, cached).
- **Pulled images (#955):** `bosn pull` records an image only if Bosn brought it to the machine,
  under a fingerprint of the state it left. Any mismatch means the image is not ours: hold it.
  Never widen this to images a stack pulled, and never `rmi -f`.
- **Image family cap (#663):** keep the 3 most recently referenced images per repository family
  and task past the 1 h idle floor; re-check all container references before removal.
- **Owned footprint ceiling (#508, #771, #769):** past `DEFAULT_OWNED_CEILING` (256 GiB,
  summing images from `docker system df -v` as unique bytes plus largest shared figure), apply
  `under_disk_pressure`.

## CI late-create cleanup (#676)

Unacknowledged Docker creates keep durable helper/engine intent for 30 s control deadline plus
10 min grace (630 s) before accepting a fresh explicit absence observation.

## Shared CI cache budget (#544)

While no cohort policy is enrolled (#508), `act2 serve` applies a default budget to legacy
`actcache/` namespaces of `bosn-ci-cache-v1`: max 8 GiB completed archives per repo namespace,
7 d unused / 30 d old expiry, running `cache prune --apply` under `.bosn-maintenance-v1.lock`.
See [ci.md](../ci.md).

## System history (#821)

`/system` uses the separate bounded `<state>/system-history.sqlite3` database (never the
registry database); SQLite and lock operations run on a blocking worker.

## Design principles (fleet directives, forge-ci/ci.yml#163)

1. **Search before you add.** Reuse existing resolvers, detectors, predicates, guards, or helpers.
2. **Conflicting implementations get a research issue, not an inline winner.** File
   `research: N conflicting implementations of X -- which is canonical?` listing every copy.
3. **Keep behaviour changes and refactors apart.** Separate commits/PRs, never one mixed diff.
4. **Refactor first only when you would grow a giant function** (> 50 lines added to a > 200-line
   function -> extract first with characterization tests, RED -> GREEN).
5. **Function and file size follow `RUST-018`:** new functions stay under clippy's
   `too_many_lines` (100) and `cognitive_complexity` (25); never split files with `include!`.
6. **Fail fast, and delete before you abstract.** Reject invalid input at the boundary with a
   typed error; no new trait until two real implementations exist.
7. **Existing boundaries beat generic DRY.** Platform modules, crate boundaries, and
   documented deliberate copies win over removing duplication.
