# ADR-0124: A profile caps single containers

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-01
- **Deciders:** project owner
- **Related:** [ADR-0041](0041-a-profile-says-how-a-lane-runs-for-a-purpose.md) (profiles), [ADR-0049](0049-a-lanes-need-is-measured-disk-included.md) (`need`, a floor), [ADR-0122](0122-profiles-extend-each-other.md) (`extends`), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #666, pull requests #668 and #669

## Context

A profile could say what a lane needs at least (`need`), but nothing capped
what a container may use. Comparing two database engines for the same
application, each in a lane with the same data and load, needs each
database container to get the same budget, about the size of the production
host; without a cap each engine takes the whole node.

## Decision

The owner approved the points in the conversation on **2026-12-01**, all
five:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | `[profiles.<name>.limits]` with `"compose.<group>.<service>" = { cpus = 4, memory = "8G" }`; only containers the group starts | Limits for native services or the whole lane container too (its own issue) | Low |
| 2 | concept | Applied in the Compose overlay the tree starts with (main tree, local lane, node lane) as `deploy.resources.limits`; where a node sets its own per-container limit, the smaller holds | Variables in every developer's Compose files | Medium |
| 3 | contract | `extends` passes `limits` on entry by entry, the own entry wins | Replacing the whole table | Low |
| 4 | contract | `devstack check` checks names and sizes; `LIMITS_SINCE = "0.56.0"` | – | – |
| 5 | term | `devstack top` and the dashboard's usage show the limit beside the usage of a capped container | A limit invisible in the run | Low |

Decided by the agent alone (not asked):

- Point 5 narrowed: the limit shown is the profile's, not read from `docker
  stats`; where a node's own limit is tighter, the display still shows the
  profile's (documented).
- A changed limit takes effect when the container is created again; no live
  update.
- After the code review (#669): only the files' own key the profile replaces
  is reset (`mem_limit`/`memswap_limit` for `memory`, `cpus` for `cpus`);
  the overlay is made from the profile the tree runs with at each Compose
  call, so one left by an earlier start does not apply; `cpus` is at least
  0.01 and `memory` at least 6M (Docker's least); a node takes the limits
  from the applied profile, checked as on the developer's machine.

## Built

- `crates/devstack-config/src/model.rs`: `Profile.limits`, `Limit`,
  `Active.limits`, `Stack::limits_of`, the checks in `apply_profile`.
- `crates/devstack-compose/src/lib.rs`: `limits_overlay`, `limit_lines`,
  `NodeOptions.limits` and the tighter of node and profile.
- `crates/devstack-daemon/src/supervisor/infra.rs`: `limits_overlay`
  (`<state>/compose/<group>.limits.yml`), added in `compose_group`.
- `crates/devstack-node/src/lanerun.rs`: the lane profile's limits.
- `crates/devstack-daemon/src/usage.rs` (`ContainerEntry.limit`),
  `crates/devstack/src/topcmd.rs` (LIMIT column), the dashboard's usage
  table and row.

## Consequences

- A limit on a container the profile skips, or that a lane takes from the
  main tree (`shared`), caps nothing.
- Native services are not capped; that is its own question.
