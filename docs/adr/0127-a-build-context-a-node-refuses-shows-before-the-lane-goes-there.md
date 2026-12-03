# ADR-0127: A build context a node refuses shows before the lane goes there

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-03
- **Deciders:** project owner
- **Related:** [ADR-0033](0033-a-node-decides-what-runs-on-it.md) (what a node checks), [ADR-0123](0123-a-built-compose-service-is-built-again-on-restart.md) (the node builds a copy of the checked context, #665), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #685

## Context

Since 0.57.0 a lane on a pool node builds a copy of each build context the
node checked, at most 2 GiB and 200,000 entries per group, the context
copied whole: a `.dockerignore` does not make the copy smaller. A Compose
service built from the repository root passed `devstack check` and
`devstack check --compose` on the developer's machine, and every lane whose
profile started it was refused on the node only, after the lease and the
sync.

## Decision

The owner approved the points in the conversation on **2026-12-03**, all
five:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | `devstack check --compose` measures per Compose group the build contexts of the services with a local `build` (and local `additional_contexts`) as the node counts them: whole folders, no `.dockerignore`, links not followed, bytes and entries | A refusal seen first when a lane starts on a node | Low |
| 2 | term | Over a node's limits a `warning`, at four fifths a `note`, naming group, services and sizes; the exit code stays 0 | A hard error for stacks that never go to a node | Low |
| 3 | concept | The folders are measured as they are on this machine, build outputs and `node_modules` included: the node builds them on its copy too | Counting only the files the sync sends, which would miss the reported case | Low |
| 4 | concept | Only with `--compose`; plain `check` reads no folders | Walking 200,000 files on every `check` | Low |
| 5 | concept | `up --on` (`lane start --on`) measures the same before the lease and the sync and refuses over the limit, with the node's words | Waiting for the lease and the sync to be refused | Medium: a refusal here must count as the node does |

Decided by the agent alone (not asked):

- The limits are the node's own constants (`MAX_BUILD_BYTES`,
  `MAX_BUILD_ENTRIES` of `devstack-node`), and the measure takes the same
  budget the copy does (`CopyBudget`): a test copies with a budget of
  exactly what was measured, and one byte or entry less is refused by both.
- Each service's contexts count on their own, as the node copies them (two
  services on one context count it twice).
- The measure needs `docker compose config` on this machine for the
  resolved contexts. Without Docker, or a stack file that does not load,
  `up --on` goes on and the node says it, as before.
- `check --compose` measures the services a group starts by default; a
  profile that adds or skips services is counted by `up --on`, which knows
  the lane's profile.
- `doctor` stays out.

## Built

- `crates/devstack-node/src/safefs.rs`: `measure_dir` (the copy's budget
  without copying), `too_many_entries`.
- `crates/devstack-node/src/confine.rs`: `measure_builds`, `BuildContexts`,
  `Over`; the refusal's words shared with `copy_builds`.
- `crates/devstack/src/dispatch/stack.rs`: `build_contexts_note` in
  `check --compose`.
- `crates/devstack-daemon/src/lanes.rs`: `builds_refused` in `with_spec`,
  before the lease.
- `docs/pool.md`, `skills/devstack-config`.

## Consequences

- A context that git ignores most of (build output at the repository root)
  is counted with it: what the node would copy.
- Measuring a large tree takes a moment on `check --compose` and `up --on`;
  it stops at the limit.
