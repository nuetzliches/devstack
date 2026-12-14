# ADR-0132: A stopped lane keeps its logs readable

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-14
- **Deciders:** project owner
- **Related:** [ADR-0024](0024-a-lane-is-a-supervisor-in-the-main-trees-daemon.md) (lanes), [ADR-0025](0025-a-lane-can-run-on-another-node.md) (a lane on a node), [ADR-0038](0038-a-lanes-data-outlives-its-lease.md) (`lane reset`, `lane prune`), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issues #722, #725

## Context

Once a lane was stopped, `devstack logs <service> --since 2h` in its
worktree answered "this worktree's lane is not started". The logs of a run
that just failed (an acceptance suite on a node, a 502 under load) were out
of reach, and with them the only evidence for a report. A lane on this
machine still had its logs on disk (`lane-<name>/logs/<service>/`), but the
CLI refused every call of a stopped lane and the daemon answered "not
started". A lane on a node had them only on the node, and they went with
its lease; so did its daemon's diagnostic lines, among them the
`upstream_error` of #722 that says why a request failed.

## Decision

The owner approved the points in the conversation on **2026-12-14**,
points 1–4:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | A stopped lane stays readable: `devstack logs <service>` with `--since`, `--build`, `--list`, `--log`, `--grep` and without options (the last log) reads from its kept files; only `--follow` still answers "not started" | Starting the lane again to read what it printed, which replaces the run that failed | Scripts and agents that read a stopped lane's logs get "not started" again |
| 2 | contract | A lane on a node: at its stop, this member fetches its kept service logs and its daemon's diagnostic lines from the node through the existing log API into the lane's state here, before the lease is released, in the same layout as a local lane's | Reading them from the node later (the node lets them go with the lease) | The logs of a run on a node are gone with its stop again |
| 3 | concept | A stopped lane's logs are part of its data: they stay until `lane reset` / `lane prune` remove them with the rest, under the same rotation as while it runs | A retention of their own (a time, a size) | Their disk is no longer freed with the lane's data, or they go sooner than it |
| 4 | contract | `devstack logs --daemon` in a worktree whose lane ran on a node also shows the copied diagnostic lines of the lane after its stop (including `upstream_error` from #722) | A separate command or file to read them | The node's side of a failure is no longer in the one log an agent reads |

Decided by the agent alone (told the owner before):

- A copy that fails (a node that does not answer) does not fail the stop:
  the lease is released all the same, and the stop says which logs are
  missing. The copy is bounded (30 s in all), so a stop never hangs on a
  node.

Decided by the agent alone while building (the first, the new route, approved
by the owner afterwards on 2026-12-14 as an extension of point 2; the others
not asked):

- The lane daemon had no route for its diagnostic lines; "the existing log
  API" got one: `GET /v1/logs/daemon?tail=&grep=` (the daemon's own log as
  written, in a lane's API only the lane's lines). A node of an earlier
  release answers `404` there: its service logs are copied all the same,
  and the stop says the diagnostic lines are missing. The node's viewers
  ([ADR-0040](0040-a-shared-lane-can-be-watched-like-ones-own.md)) cannot
  read it; only the lane's owner can.
- The copy takes the newest 5 000 diagnostic lines and the last 20 000
  lines of each kept log (the API's most per read), each log written whole
  (a temporary file renamed into place) with the time the node last wrote
  it, so `--since` selects as it does on the node. A second stop copies
  only what is new: a log with the same time is left, diagnostic lines not
  newer than the last copied one are left out. The copied lines carry the
  lane's name (`lane`) and their node (`node`).
- The copied diagnostic lines go to `lane-<name>/daemon.log` (rotated at
  5 MiB as a daemon's log). `logs --daemon` (and the MCP `diagnostics`) in
  the lane's worktree merge them with the main daemon's lines by time.
- What could not be copied is said by `lane stop` (CLI and MCP) and kept as
  the stopped lane's `logs_note` in `GET /v1/lanes`, until its next stop
  (not across a daemon restart).
- The copy runs at `lane stop` and `down --all`, not when the daemon itself
  stops (that releases its lanes on nodes without waiting up to 30 s each)
  nor when a lane moves.
- `lane prune --older-than` removes the kept logs of stopped lanes not
  written for that long, as it removes kept lanes on nodes not used for that
  long; without it, `prune` leaves them (a lane whose worktree is gone loses
  its state, logs included, as before).
- A stopped lane answers only its services' logs: a Compose container's
  output (`devstack logs <container>`) is Docker's and goes with its
  container.

*Amended 2026-12-14* (the code and security reviews before 0.60.0):

- A cold restart ([ADR-0072](0072-a-restart-is-warm-a-rebuild-or-cold.md)) throws the lane's data away but
  keeps its logs: they are the evidence of the run it replaces, and a log a
  process still holds open (Windows) refused the start again. Only `lane
  reset` and `lane prune` remove them.
- A lane on a node stays listed there (its reads go to the node) while its
  stop copies; a start or move of it is refused meanwhile. `down --all`
  copies the lanes on nodes side by side, not 30 s each in turn.
- What a copy takes is this machine's choice: the services the lane's stack
  file here names; of each as many run and build logs as a lane here keeps,
  counting those kept here already (none fetched that the rotation here
  would delete again); each cut to its last 20 000 lines and 8 MiB; at most
  128 MiB per copy. A time from the future is taken as now.
- Copied diagnostic lines are told apart per node and by the whole line (a
  node's clock is its own; a line of the same instant as the last kept one
  is new; one without a time is not added again). Each carries this
  machine's `lane` and `node`, whatever the node wrote, and `copied: true`;
  one dated in the future (or not at all) gets the time of the copy, the
  node's in `node_at`. Its text and a node's error in the note are without
  escape sequences and control characters, the error at most 300
  characters.
- A node of an earlier release answers `404` to `/v1/logs/daemon`: it kept
  no lines for this, and that is no note.
- `logs_note` lasts until the lane starts again, here or on a node.

## Built

- `crates/devstack-daemon/src/keptlogs.rs`: which reads the kept files
  answer, the bounded copy from a lane daemon's API (`copy`), the merge of
  the daemon's lines with a lane's copy (`daemon_tail`), their size and age
  and their removal.
- `crates/devstack-daemon/src/api.rs`: in `/v1/lanes/{lane}/v1/...` a known
  lane that is not started answers its log reads from its state
  (`stopped_logs`, sharing `kept_logs` and `grep_all` with a running one's);
  `GET /v1/logs/daemon`.
- `crates/devstack-daemon/src/lanes.rs`: `stopped_state`; at the stop of a
  lane on a node `keep_logs` copies before the release; `reset` and `prune`
  remove the kept logs; `LaneView.logs_note`.
- `crates/devstack-daemon/src/remote.rs`: `RemoteLane::copy_logs` over the
  lane's API passed through by the node.
- `crates/devstack/src/client.rs`: a worktree whose lane is stopped routes
  its log reads to it (`stopped`, `kept_log_read`), `--follow` says it needs
  the lane started; `kept_daemon_log` and the merged `logs --daemon`; `lane
  stop` prints `logs_note`.

## Consequences

- The evidence of a failed run stays where `devstack logs` looks, whether
  the lane ran here or on a node, until the lane's data is thrown away.
- A stop of a lane on a node takes as long as the copy, at most 30 s more;
  a node that does not answer costs that bound once.
- A lane's disk here grows by its logs from the node (at most the run and
  build logs a lane here keeps per service, and 5 MiB of diagnostic lines
  plus one rotation).
