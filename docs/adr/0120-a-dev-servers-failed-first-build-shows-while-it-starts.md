# ADR-0120: A dev server's failed first build shows while it starts, and what waits for it says so

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-11-30
- **Deciders:** project owner
- **Related:** [ADR-0042](0042-a-dev-servers-rebuilds-show-like-builds.md) (rebuilds read from a dev server's output), [ADR-0043](0043-a-dev-servers-fixed-port-is-devstacks.md) (a dev server's fixed port), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #635, follow-up to #631

## Context

A dev server whose first build fails (a type error from a half-made change)
keeps watching for changes but never answers its health check. `devstack
status` showed it as `starting` for its whole health timeout (300 s by
default), the services that come `after` it sat `stopped` with no hint of
what they waited for, and when the timeout ran out the service failed with
"Connection refused", which says nothing about the build. Since #631 a save
that fixes the build reaches the dev server while it starts, so the case
usually heals by itself; when it does not, the developer waited five
minutes without a clue.

devstack already read a dev server's output for its rebuilds (ADR-0042), and
already fed it the lines of its first build, but only to recognise the tool.

## Decision

The owner approved the points in the conversation on **2026-11-30**, all
five, point 2 as recommended (keep waiting):

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | concept | While a dev server starts, devstack reads its output as for rebuilds: a failed first build shows on the service (status line, dashboard, MCP) with its first error lines, instead of a plain `starting`. | A silent `starting` for the whole wait | Low: display only |
| 2 | concept | A failed first build does not end the start: the service keeps waiting for a save that fixes it (#631) until its health timeout. | `failed` at once, which ends a dev server that heals itself on the next save | Low: one condition |
| 3 | contract | `ServiceView.rebuild` (API, stream) holds the first build too while the service starts, `state: "failed"` with `errors`. | A new field for the first build only | Low: an existing field |
| 4 | contract | A service that waits for one it comes `after` says which and why: `ServiceView.waiting_for: {service, reason}` and the stream event `waiting`; the status line reads `waiting for web: its first build failed`. | `stopped` without a reason | Low: leave the field out |
| 5 | concept | When the health timeout runs out with a failed first build, the message names the build's first error line instead of the refused connection. | A message that points at the network instead of the code | None |

Decided by the agent alone (not asked):

- The first build is recognised by the same line rules as rebuilds (the
  known tools, or the stack file's own); a tool without known failure lines
  keeps the old behaviour. `tsc --watch` gained its first line (`Starting
  compilation in watch mode`) as a start, so the error lines it prints above
  `Found 1 error` are kept for the first build too.
- A first build that went well shows nothing (no `rebuilding` at every
  start). Once a failed one shows, what follows it shows as well (a
  `rebuilding` after a save); a build that succeeds clears it.
- The reason of a waiting service is set when it starts to wait and set
  again when the service it waits for changes its state or its first build;
  the reasons are `its first build failed`, `building`, `starting`,
  `unhealthy`, `it failed`, `not ready`.
- `up` sets `waiting_for` on every service of a later level whose `after`
  is not ready yet, a single start on the service whose `after` it starts
  first; both clear it when the service's own start begins.

## Built

- `crates/devstack-daemon/src/supervisor/rebuilds.rs`: the lines of a dev
  server that is not live yet set its `rebuild` once its first build failed,
  and what follows until it builds.
- `crates/devstack-daemon/src/supervisor/mod.rs`: `set_waiting`,
  `refresh_waiting` (from `set_status` and `set_rebuild`),
  `first_build_error`; `crates/devstack-daemon/src/state.rs`: `WaitingFor`,
  `ServiceView.waiting_for`, `EventBody::Waiting`.
- `crates/devstack-daemon/src/supervisor/lifecycle.rs`: `up` and
  `ensure_after` set what a service waits for; the health timeout names a
  failed first build.
- `crates/devstack-daemon/src/rebuild.rs`: `tsc`'s first line.
- `crates/devstack/src/client.rs`: `state_of` says `starting: first build
  failed: …` and `waiting for <service>: <reason>`.
- `ui/`: `serviceLook` and `firstBuildFailed` (`lib/status.ts`), the service
  row's pill and line, "First build failed" for the rebuild line and the
  toast, the `waiting` event in the store and the events view; the mock hub's
  `?mock=firstbuild`.

## Consequences

- A broken first build is visible at once, where the developer looks, with
  the compiler's line; what waits for it says so.
- An older dashboard shows the first build as a failed rebuild and ignores
  `waiting_for`; an older daemon sends neither.
- A dev server whose tool devstack does not recognise still shows a plain
  `starting` until its timeout.
