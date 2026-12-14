# ADR-0129: `status --wait` is the ready rule of `up`, for scripts and agents

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-14
- **Deciders:** project owner
- **Related:** [ADR-0003](0003-changes-flow-through-candidates.md) (candidates), [ADR-0063](0063-a-lane-on-a-node-links-its-worktree-to-a-copy-from-the-local-store.md) (prepared links), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #715

## Context

Agents and scripts start a stack or a lane with `devstack up` in the
background and then need to know when it is usable before they run tests
against it. They polled `devstack status` in a shell loop and matched the
state column themselves. That loop is easy to get wrong: a healthy service
shows as `healthy`, a one-shot job as `completed (0)`, a dev server may show
`starting`, a lane's links `preparing`. A loop that waited for `running`
never ended and stopped only at its own timeout (seen: ten minutes lost on a
lane that had been ready after about three).

## Decision

The owner approved the points in the conversation on **2026-12-14**, all
five:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | `devstack status --wait [--timeout <dur>]` waits until every started service is ready, then prints the same table as `status` | A separate command `devstack wait` | Scripts and skills that call it break |
| 2 | contract | "Ready" is the rule `devstack up` waits with (healthy or running, a job `completed (0)`), plus no candidate `not yet active` and every prepared link made | A second readiness rule of its own for `status` | "Ready" changes for everyone who waits on it |
| 3 | contract | Exit code 0 ready, 1 a service `failed` or `exited` (named on stderr), 2 timeout | One non-zero code for every way it did not get ready | Scripts that branch on the codes break |
| 4 | contract | A lane or stack not started yet (an `up` still starting in the background) is waited for, not an error | Failing at once with "not started" | Agents that run `up &` and `status --wait` right after it race |
| 5 | contract | The MCP tool `status` takes `wait: true` and a timeout with the same rule, and answers the view with the outcome (`ready`, `failed: <service>`, `timeout`) | The CLI flag only; agents keep their shell loop | The tool's schema changes for agents |

Decided by the agent alone (not asked):

- The timeout is 10 minutes in the CLI and 300 seconds in the MCP tool,
  whose clients end a tool call sooner. The MCP parameter is `timeout_s`,
  as `up` names its own, not the `timeout_secs` the card wrote.
- "Started" for `--wait`: the autostart services `up` waits for, and any
  other service that is not `stopped` (started by hand). An autostart
  service someone stopped (it has a `last_action` and waits for nothing) is
  not waited for: a `devstack stop api` would otherwise hold every
  `--wait` until its timeout.
- A candidate `building`, `starting`, `switching` or `superseded` is waited
  for; one `failed` or `held` fails the wait with exit code 1 and says why
  (the build's first line, or `devstack promote <service>`): neither gets
  live without someone acting. `up` keeps its rule and does not look at
  candidates.
- The MCP tool answers `ready` and the status as a result, and `failed:` or
  `timeout:` (with the status after it) as a tool error, so an agent cannot
  read a failure as success.
- It polls the stack view once a second; `up` keeps its 400 ms.

## Built

- `crates/devstack/src/client.rs`: `Readiness` and `Verdict`, the loop body
  of `start_and_wait` moved there unchanged for `up`, with `status_wait` for
  the additions above; `wait_ready` (waits for the daemon and the lane to
  appear, then judges each view and the lane's links), `WaitOutcome`.
- `crates/devstack/src/main.rs`, `dispatch/stack.rs`: `status --wait
  --timeout`, the exit codes.
- `crates/devstack/src/mcp.rs`: `status` with `wait` and `timeout_s`.
- `skills/devstack`: the table, "Is my change live?", the check after a
  start.

## Consequences

- One rule for "ready": a change to what `up` waits for changes `--wait`
  with it, and the test of each covers both.
- A script needs no loop and no state names; an agent calls one tool.
- A stack that is never started holds `--wait` until its timeout, by
  design (point 4); the message names what it still waited for.
