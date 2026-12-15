# ADR-0133: A member's last stopped lane outlasts the keep cap within its need, and a lost one is said

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-15
- **Deciders:** project owner
- **Related:** [ADR-0038](0038-a-lanes-data-outlives-its-lease.md) (point 3 amended here), [ADR-0049](0049-a-lanes-need-is-measured-disk-included.md) (a lane's disk need), [ADR-0062](0062-what-prepare-makes-is-kept-in-a-store-per-machine-and-repository-keyed-by-its-inputs.md) (the store counts with the cap), [ADR-0026](0026-placement-by-the-requester-admission-by-the-node.md) (placement), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #735

## Context

A lane on a node ended when its requester's daemon was gone longer than the
lease's grace, as designed. Minutes later the node's sweep (every ten
minutes) removed its whole kept slot: the member's kept lanes and store took
more than `keep_lanes_gib` (20 GiB by default), and this one lane alone was
over the cap, with hours of job output in its mirror. The log said "its kept
data goes: the member's kept lanes take more than this node keeps"; nobody
read it. The next `devstack up --on` started from nothing without a word,
though `placement` had just said "keeps this lane's data (mirror, builds,
volumes)". The node had admitted the lane with the disk its stack file
declared, and threw that room away the moment the lane stopped.

## Decision

The owner approved the points in the conversation on **2026-12-15**,
points 1–5:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | trust | The member's most recently ended kept lane on a node is exempt from the `keep_lanes_gib` cap as long as its slot is not larger than the disk need its stack file declared (the node admitted that room at the start). Beyond its declared need, the normal cap applies | Raising the cap for everyone, or a lane removed at its first sweep because it alone is larger than the cap | A lane larger than the cap loses its data minutes after it stops again |
| 2 | concept | What is kept beyond the cap goes only for the existing reasons: its time (`keep_lanes_hours`) is over, or a lane starting on the node needs the disk. The cap evicts older kept lanes first (least recently used), never the just-ended one under point 1 | A new reason or a new limit of its own | A node may hold more of a member than the cap says, up to the lane's need, until its time is over |
| 3 | contract | The node remembers which kept lane it removed, when and why (a small record per member, repository and lane, bounded and expiring), and reports it; `devstack up --on` then says "starts from nothing: its kept data went at <time> (<reason>)" instead of starting silently, and the lane list and the dashboard show it as a notice. New optional protocol fields: an older node without them behaves as before; an older requester ignores them | A silent fresh start, or reading the node's log | A lost lane's data is noticed only by what is missing in it |
| 4 | term | `placement` names size and deadline of a kept lane: "keeps this lane's data (14 GiB, until <time>)", and says when the lane's disk need is above the node's keep limit | "keeps this lane's data" with no size and no end | Placement promises data that may be gone by the start |
| 5 | contract | `devstack up --on` warns at the start when the lane's disk need is above the node's keep limit (the smaller of the node's and the admin's `keep_lanes_gib`), naming the consequence: stopped, the node keeps at most that much of it | Learning it from a fresh start later | The limit shows only once data is gone |

Decided by the implementer (no card point):

- The need is the lease's `disk_lane`, written into the slot's `slot.json`
  (`need`) at the lease's admission and at its end: what the node admitted
  for the lane's slot, the stack file's `[lanes.need] disk` at least
  (raised by what the pool measured of the repository's lanes). A slot an
  older agent wrote has no `need`: no exemption. No upper bound on the need
  beyond what admission checks already.
- The exempt lane still counts toward the member's total: the store's least
  recently used entries and the member's older kept lanes go first until
  the total fits or only it is left.

Decided by the agent alone while building (not asked):

- The record is `kept-gone.json` in the node's state: per slot (the slot's
  name stands for member, repository and lane) `at` and `why`, written for a
  removal by the node's own rule (its time, the cap, a lane's room, an
  admin's prune), not for one the member asked for (`lane reset`, `lane
  prune`) nor for a member the pool no longer lists. Forgotten after the
  node's `keep_lanes_hours`, at most 256 (the newest stay), and once a lease
  of the lane is admitted (told once).
- New optional fields: an admitted lease (`POST /v1/leases` on the node)
  carries `kept_gone` (`{at, why}`, only of a start without kept data) and
  `keeps` (the node's keep limit, bytes); the node's report carries `keeps`
  and per slot `bytes` and `until` (absent while a lane runs there). The
  reasons name the limit (`the member's kept lanes take more than this node
  keeps (20.0 GiB)`, `kept for as long as this node keeps a stopped lane
  (24 h)`).
- Times are said in UTC to the minute (`2026-12-16 18:40 UTC`): the
  coordinator, the node and the member may be in other zones.
- On the requester, what the start said is the lane's `start_notes` in
  `GET /v1/lanes` (`[{level: warn|info, text}]`), while it starts or runs on
  the node, until its next start; the lost data is also the notice
  `kept_data_gone` (the dashboard's lane notices, `lane list`). `up --on`,
  `lane start --on` and the MCP `up`/`lane_start` print them as `warning:`
  or `note:` lines.
- Placement's keep-limit remark is added to every eligible node's reason
  that reports `keeps`; a node that keeps the lane's data without ranking
  first (no room to spare) names it after its own reason.

Same change, no card point (a gap at the point of use): `devstack up --on`
says once at the start that the lane ends when this machine's daemon is gone
for longer than the lease's grace, naming it (the admitted lease's `expires`
less `admitted`); `docs/pool.md` and the `devstack` skill have a paragraph
on long jobs.

## Built

- `crates/devstack-node/src/node.rs`: `SlotInfo.need`; `over_room` (the cap
  with the exemption) called by `sweep_slots`; `KeptGone`, `kept-gone.json`
  (`note_gone`, `remember_gone`, `forget_gone`), written by `purge_slot`
  with `remember`; `admit` sets `kept_gone` and `keeps`; the report's slot
  sizes and deadlines and `keeps`.
- `crates/devstack-node/src/coordinator.rs`: `SlotRef.bytes`/`until`,
  `Report.keeps`, `utc`, `kept_why` and the keep-limit remark in
  `rank_filling`.
- `crates/devstack-daemon/src/remote.rs`: `StartNote`, `start_notes`,
  `kept_gone_text`, carried by `Leased`.
- `crates/devstack-daemon/src/lanes.rs`: `LaneView.start_notes`, the notice
  `kept_data_gone`.
- `crates/devstack/src/client.rs`, `crates/devstack/src/mcp.rs`: the lines
  at `up --on` and `lane start --on`, the notice in `lane list`.

## Consequences

- A member's lane larger than `keep_lanes_gib` keeps its data while it is
  the member's last stopped lane on that node, up to its need: a node may
  hold that much more of one member than its cap until the lane's time is
  over or a starting lane needs the room.
- A node's owner who wants less sets a smaller `keep_lanes_hours`; a lane's
  data never outlives that.
- A fresh start on a node is never silent about data the node removed by
  itself within the time it keeps a stopped lane; one older than that, or
  removed by an older agent, starts as before.
