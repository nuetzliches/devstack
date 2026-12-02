# ADR-0123: A Compose service with a `build` section is built again on restart

- **Status:** Accepted (card in the pull request); built; addendum
  2026-12-02 (a lane on a node builds again, #665), which replaces point 4
- **Date:** 2026-12-01
- **Deciders:** project owner
- **Related:** [ADR-0072](0072-a-restart-is-warm-a-rebuild-or-cold.md) (warm, rebuild, cold), [ADR-0095](0095-the-daemon-ends-with-the-last-tree.md) (the daemon ends with the last tree), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #662, pull requests #664 and #667; follow-up #665

## Context

A Compose service with a `build:` section kept running its first image:
neither `restart_on`, nor `devstack restart compose.<group>.<svc>`, nor the
dashboard's restart built it again, so a source change never reached the
container. That mattered as soon as a service moved from a native service
into a Compose group (#660's workaround).

## Decision

The owner approved the points in the conversation on **2026-12-01**, all
five:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | concept | ADR-0072 holds for containers with `build:` too: Restart = `docker compose build <svc>` (the build cache is the build for these inputs), then the container is created again; Rebuild = `build --no-cache`, then created again; a container without `build:` stays with `docker compose restart` | A `--build` switch for containers only | Medium: restart would start the old image silently again |
| 2 | contract | An existing `restart_on` on a built container builds before it restarts; no `rebuild_on` | A key with almost the same effect | Low |
| 3 | contract | `devstack restart compose.app.mock --rebuild` and `POST /v1/services/<compose-name>/rebuild` work for containers; a group's Rebuild builds its built containers; the dashboard's container row gets Rebuild | CLI only | Low |
| 4 | trust | On a pool node devstack refuses rebuilding a built container for now; the node builds offline and confined (#665) | Building on the node right away | None |
| 5 | term | A failed build leaves the running container; the error is in the infra event or the answer | Stop first, then build | Low |

Decided by the agent alone (not asked):

- Point 4 narrowed: on a node a plain restart stays a container restart from
  its image; only `rebuild` is refused (the lane's daemon there has no Docker
  to tell whether a container is built).
- The recreate holds the `switching` guard of a service restart: in a stack
  of containers only the daemon ended in the moment the container was gone.
  `recreate` waits until the container runs (`--wait`).
- After the code review (#667): in a lane, a service with both `image:` and
  `build:` builds an image of the lane's own (`<project>-<lane>-<service>`),
  so the lane's build does not tag the main tree's; a restart builds and
  recreates only a built container that is there (not one the profile skips
  or `down` removed); the built flag comes from the last refresh, not from a
  `config` call per restart; `recreate` creates the external networks first.

## Built

- `crates/devstack-compose/src/lib.rs`: `Docker::build`, `Docker::recreate`;
  the lane overlay's image name.
- `crates/devstack-daemon/src/supervisor/infra.rs`: `restart_one`,
  `rebuilds_container`, `ContainerView.built`, `InfraCache.built`.
- `crates/devstack-daemon/src/api.rs`: `rebuild` for containers.
- Dashboard: the split button in `ContainerRow.vue`, the command palette.
- Test `a_built_container_runs_its_changed_sources_after_build_and_recreate`
  (Docker), unit tests in `infra.rs` and `lib.rs`.

## Consequences

- devstack does not watch a build context of its own accord: the files an
  image is built from go into `restart_on`.
- A lane on a node restarts built containers from the image they have until
  #665 (since the addendum below, it builds them as here).

## Addendum 2026-12-02: a lane on a node builds again

A lane on a pool node restarted a built container from the image it had,
refused its `rebuild`, and did nothing on its `restart_on` (#665): a source
change never reached the container. The owner approved the points in the
conversation on **2026-12-02**, all five; they replace point 4 above and,
for `restart` and `rebuild`, [ADR-0033](0033-a-node-decides-what-runs-on-it.md)'s
note of 2026-10-21 ("Compose builds nothing once the daemon answered"):

| # | Category | Point |
|---|---|---|
| 1 | trust | On `restart` and `rebuild` the node agent builds the image the same way as at the first start: it checks and renders the lane's Compose files anew from the current mirror (`confine::check_group`, the confined `docker compose config`, `confine::check`, `confine::render`), builds offline (`build.network: none` unless the node's network is `lan`), without privileges, under the member's image name (`devstack-build-<secret_name(...)>`). This replaces ADR-0033's note of 2026-10-21 "no build once the daemon answers" for these two actions. |
| 2 | contract | The agent answers `POST v1/infra/{g}/{s}/rebuild` itself (it passed it through to the lane daemon, which refused); `restart` builds first when the service has a `build:` section (then recreates the container, `--no-deps --force-recreate`, like `Docker::recreate`); `rebuild` builds without cache. The requester requires a node from 0.57.0 for this; an older node refuses `rebuild` as before. A group's `rebuild` (turned into a restart on the node until now) builds the group's built services too. |
| 3 | contract | `external-infra.json` (the agent's file for the lane) gets `built: bool` per service (additive, default false), set by the agent, so the lane daemon's `ContainerView.built` comes from it. |
| 4 | trust | `restart_on` on a node: the lane daemon writes the wish "restart service X of group G" into a file in the lane's `.devstack/` folder of the mirror; the agent, which refreshes each lane every 5 s anyway, reads it and carries it out only for containers of that lane's groups and services, at most one build at a time per lane; a wish for anything else is ignored (logged). Code in the lane can thus trigger builds and restarts of its own containers only. |
| 5 | concept | A build the lane asked for counts against the lane's limits as the first build does. A failed build leaves the old container running and shows the error in the lane's view (as locally since #662). |

### As built

- **The check, once more.** `LaneRun::check_group` is what the lane's start
  did per group (check, confined `config`, `check_announced`, `check`,
  `pin_gpus`, `render`, the node overlay with offline builds, the member's
  image names and the limits); the start and a restart both use it. A
  restart writes the group's model and overlay anew only when the check
  passed (a refused check leaves the files the containers run from), then
  `docker compose build [--no-cache] <svc>` and `up -d --wait --no-deps
  --no-build --force-recreate <svc>` on those files, never the lane's.
- **The context is copied, then built** (security review before 0.57.0,
  finding 1; the owner decided on 2026-12-02). The model named the build
  context in the mirror, which the running lane writes: it could swap a
  checked context for a symlink before `docker compose build`, and Docker
  built what the link named. `check_group` now copies each context (and
  each local `additional_contexts` entry) of the services the lane starts
  into `build/<random>/` of the lease, beside the mirror, without following
  a link (`confine::copy_builds`, `safefs::copy_dir_beneath`), and renders
  the model against the copy; the copy goes when the build ends, built or
  not. A failed copy fails the check, so the old container keeps running.
  [ADR-0033](0033-a-node-decides-what-runs-on-it.md)'s note of the same day
  has the rules.
- **Where it acts.** `POST v1/infra/{g}/{s}/restart|rebuild`, a Compose
  service's `restart`/`rebuild` by its name and a group's `restart`/
  `rebuild` all go to `LaneRun::restart_container` on the node; a container
  without `build` restarts in place (`docker restart`), as before.
- **`built`.** The agent writes `built: true` at the lane's start for a
  started service with a `build` section, and again after a restart read
  the files (`laneinfra::set_built`); the lane's daemon takes it into
  `ContainerView.built` and its `built` set. The dashboard shows Rebuild
  for it.
- **`restart_on`.** The lane's daemon writes `{"group", "service"}` into
  `.devstack/node-restarts/<hash of both>.json` (written whole, the same
  file for the same container). The agent's refresh loop hands a lane with
  wishes to a thread of its own (one per lane); it takes up to 32 files,
  read beneath the mirror without following a link and removed first, drops
  what is not a wish or not one of the lane's containers (its groups'
  projects, the services the group starts and its profile keeps), and
  restarts the rest one after the other.
- **Point 5, limits.** The first build was not held to the lane's limits
  either: the node's Docker engine builds (with BuildKit or, where the
  buildx plugin is missing, the classic builder, as on the pool node checked
  on 2026-12-02), outside the containers the limits hold. A build on restart
  is the same, no more; what keeps a lane from building without end is one
  build at a time per lane.
- **Point 5, the error.** An action from the dashboard or the CLI answers
  `409` with Compose's error, the container left running. A `restart_on`
  restart's outcome goes into the lane's file per service, `restarted:
  {at, built?, error?}`; the lane's daemon tells each new one as an `infra`
  event in a local one's words (`built and restarted after a change`,
  `restart after a change failed: …`). New means a later `at` than the last
  one it told for that container: the node's periodic refresh may write the
  lane's file from an agent file it read before the restart, so an older
  `at` can come back for a round.

### Decided while building, not on the card

- A group's `rebuild` still needs only 0.28.0 of the node: an older node
  restarts its containers from their images, as before, while its services
  are rebuilt; only one container's `rebuild` needs 0.57.0.
- A restart that would build refuses when the lane's stack file names
  another Compose project for the group than it started with, when the
  group uses a network that was not there at the start (Compose would make
  it without the node's network rules), when the service has no `build`
  any more, or while the group is still starting; each says what to do
  (mostly: restart the lane). Wishes wait while a group is starting.
- After the build and before the container is created anew, the agent
  checks that the lane container still runs: a lane stopped meanwhile gets
  no new container.
- The outcome of a `restart_on` restart in the lane's file
  (`restarted`) is not on the card; it is how the error reaches the lane's
  view.
- The wish files' place and form, the 32 a round, the event wording.
- After the security review before 0.57.0:
  - **Copy, not a throwaway container.** Building inside a container that
    sees a read-only snapshot would need a second engine or BuildKit inside
    it; a copy the agent makes is plain file work, keeps the node's build
    cache, and leaves the build exactly as before. The copy takes the whole
    context: `.dockerignore` is not applied to it (Docker applies it to the
    copy), so a large context costs disk and time per build, capped at
    2 GiB and 200,000 entries per group and check.
  - **The first start copies too.** At the start nothing of the lane runs
    and the node takes no sync, so no one could swap a context; copying
    anyway keeps one path for the start and the restart and does not rest
    on that staying true.
  - **Wishes at most every 30 s per lane.** A round of wishes that acted
    holds the lane's next round for 30 s from its end; a wish made meanwhile
    stays in its file (finding 6). A build that replaced the container's
    image removes the image before it when nothing names it any more and
    no container uses it (`docker image rm` without `-f`). A wish's group
    and service go into the agent's log quoted and cut to 64 characters
    (finding 7).

### Enforced by

`crates/devstack-node/src/lanerun.rs` (`check_group`, `restart_container`,
`carry_out_wishes`, the `built` flag in `initial_infra`, `BuildCopy`,
`replaced`), `crates/devstack-node/src/confine.rs` (`copy_builds`),
`crates/devstack-node/src/safefs.rs` (`copy_dir_beneath`),
`crates/devstack-node/src/laneinfra.rs` (`build_lock`, `take_wishes`,
`write_wish`, `set_built`, `record_restart`, `named`),
`crates/devstack-node/src/node.rs` (`InfraRoute`, `act_named`, the refresh
loop), `crates/devstack-daemon/src/supervisor/infra.rs`
(`restart_container`, `container_action`, `refresh_external`,
`node_restarts_told`), `crates/devstack-daemon/src/external.rs`
(`ExternalService.built`, `restarted`), `crates/devstack-daemon/src/remote.rs`
(`containers_need`, 0.57.0). Unit tests: `the_lanes_wishes_are_taken_once_each`,
`a_wish_behind_a_link_is_not_read`, `one_build_at_a_time_per_lane`,
`what_is_built_and_what_a_restart_did_go_into_the_file`,
`a_group_that_is_starting_holds_its_restarts` (laneinfra),
`the_daemon_reads_its_infrastructure_as_created_before_it_runs` (lanerun),
`a_lane_on_a_node_knows_its_built_containers_and_their_restarts` (infra),
`a_request_that_names_containers_needs_a_node_that_acts_on_them` (remote),
`the_node_builds_a_copy_of_the_checked_context`,
`a_build_context_larger_than_the_node_copies_is_refused`,
`a_link_in_a_build_context_is_copied_as_a_link_or_refused` (confine),
`a_lanes_wishes_wait_for_the_interval` (laneinfra),
`the_image_a_build_replaced_is_the_one_to_remove`,
`a_name_the_lane_wrote_is_logged_quoted_and_short` (lanerun).
The build and recreate on a node are verified on a pool node with a probe
lane.
