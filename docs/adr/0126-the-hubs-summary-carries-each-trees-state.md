# ADR-0126: The hub's summary carries each tree's state; the sidebar's dots come from it

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-03
- **Deciders:** project owner
- **Related:** [ADR-0060](0060-the-tray-is-a-client-of-the-hub.md) (`/hub/summary`), [ADR-0078](0078-the-hub-follows-every-stacks-worktrees.md) (every stack's worktrees), [ADR-0080](0080-the-main-tree-answers-as-a-lane-shared-is-deprecated.md) (what the main tree keeps for its lanes), [ADR-0097](0097-the-dashboards-mark-says-what-needs-attention.md) (`attention`), [ADR-0104](0104-the-start-page-shows-every-stack-as-a-tile.md) (`summary` event), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md)

## Context

Only the stack a dashboard shows has a stream of its own. The sidebar drew
every other stack's trees from guesses and snapshots:

- A stack's `main` counted as running while its daemon ran, until the stack
  was opened: a daemon that ran only for a lane showed `main` green, and the
  dot turned grey on the first click.
- The main tree's state was kept as last seen while it was shown, and froze
  there after navigating away.
- The lanes of the other stacks came from their list, read again only when
  the stacks or their worktrees changed (git), not when a service failed or
  a candidate was held.
- A candidate held for promote coloured no dot at all, not even the shown
  lane's.

The hub followed every tree's stream already (its `Board`), but summed the
lanes into `lane_ready`/`lane_total` before it told the dashboard.

## Decision

The owner approved the points in the conversation on **2026-12-03**: one
to five, then six:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | `summary` (and `GET /hub/summary`) carries `trees` per stack: per followed tree `{lane, ready, total, starting, jobs, active}`, `lane` `null` for main; the sums stay | Only the lanes' sum, of which no single lane can be read | Low: added, older hubs leave it out, the dashboard falls back |
| 2 | concept | The hub decides `active` of the main tree by the dashboard's rule: a service kept for its lanes does not count while a lane runs; a tree without services runs while its stream does | A hub that counts them, and a `main` green while only a lane runs | Low; the rule lives in hub and store, tests keep them equal |
| 3 | concept | Red and yellow for every tree of every stack from `attention`: `error` red, `warn` (a held candidate) yellow; beside a failed move, `node_error` and notices as before | Red only for the shown tree, and no yellow for a held candidate | UI only |
| 4 | concept | Green and grey from `trees`; the sidebar's per-visit cache of the main tree goes | `main` guessed until shown, frozen after | UI only |
| 5 | concept | A candidate that builds or starts colours nothing; only held (yellow) and failed (red) | A dot that flickers on every save | Trivial |
| 6 | concept | An unhealthy service is an `error` in the attention items; the sidebar has no rule of its own for red, the shown tree's included (approved later the same day) | Two rules that disagree: an unhealthy service red only while its tree was shown, a stopped or held-back one red there too | Low |

A service that exited with another code than 0 stays out of the attention
items: devstack starts it again, and its exit notifies already.

Decided by the agent alone (not asked):

- `trees` is a list with `lane: null | name`, as the `attention` items have
  it, not a map with an invented key.
- Notices, `node_error` and a failed move still come from the lane list,
  which is not read again on runtime changes; that is its own question.
- A started lane whose stream the hub does not follow yet is not in `trees`;
  it shows the list's state until it is. Without `trees` (an older hub), the
  main tree takes the store's word while its stack is shown, else runs while
  its daemon does.
- A lane's dot stays green while its containers run though no service does
  (the hub does not count containers).
- Found on the way and fixed: the hub gave every attention item the lane of
  the stream it came in; a lane's failed start or move comes in the main
  tree's stream and was the main tree's. An item that names its lane keeps
  it.
- Asked for with the approval: an attention line on a stack's tile opens the
  tree it is in.

## Built

- `crates/devstack-hub/src/notify/rules.rs`: `Svc.kept` (from the
  snapshot's `kept_for_lanes`, older daemons' `singleton`), `Svc::busy`,
  `Glance.busy`/`busy_kept`; an unhealthy service in `glance`'s attention.
- `crates/devstack-hub/src/summary.rs`: `Tree`, `tree`, `StackSummary.trees`,
  `StackGlance.trees`; an item's own lane kept.
- `ui/src/components/Sidebar.vue`: `treeOf`, `attentionIn`, `mainRuns`;
  `mainDot`/`laneDot` from them, the per-visit maps removed.
- `ui/src/components/StackTile.vue`: each attention line a link to its tree.
- `ui/src/api/types.ts` (`TreeGlance`), the mock hub, `docs/dashboard-api.md`.

## Consequences

- The sidebar's dots of every stack follow the hub's streams without
  polling; what the hub does not follow (a stack whose daemon is down) shows
  as before.
- The tooltip's counts of a lane not shown still come from the lane list.
