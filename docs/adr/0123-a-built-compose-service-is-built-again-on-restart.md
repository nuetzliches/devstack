# ADR-0123: A Compose service with a `build` section is built again on restart

- **Status:** Accepted (card in the pull request); built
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
  #665.
