# Architecture Decision Records

Since [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md),
a change that touches an architectural point starts with a **review card** in
its issue or pull request, which the project owner approves point by point;
the ADR follows the code and records the decision as built, with the
alternatives it beat.

## The review card

Three to seven points, each one sentence, each tagged with a category, with the
alternative it beats and what reversing it would cost. A point belongs on the
card when it is expensive to reverse **and**

- **trust:** moves a trust boundary (who may do what on which machine, what
  leaves the machine, credentials); the point says what an attacker gains if
  it is wrong;
- **concept:** fixes what a core term *is* (a lane, a node, a share), who owns
  it, who creates or removes it;
- **contract:** fixes an outside contract (the stack file, the pool protocol,
  CLI flags and output that scripts read, state on disk);
- **term:** adds a user-visible level, mode, switch or grant.

A last line lists what the agent decided on its own. The agent shows the
card in the conversation, the owner approves its points there, and the card
with the approval (date, points) goes into the description of the pull
request that builds it; no issue is opened for a card (ADR-0070, amended
2026-10-28). Everything else
(timeouts, status codes, ordering, window handling) goes into a code comment
or the changelog. Code may be spiked before the card is approved, and merges
after.

## What belongs here

An ADR records a constraint that

1. is enforced in more than one place, so no single file explains it,
2. has a plausible alternative someone will propose again, and
3. is expensive to reverse (code, published contract, user workflow).

Reasoning that fails this test goes into a comment at the decision site or the
[changelog](../../CHANGELOG.md).

## Status values

| Status | Meaning |
|---|---|
| `Proposed` | Written, not yet agreed. Code may be spiked against it, not merged. |
| `Accepted` | Its card points were approved by the owner (the ADR links the card). Code builds on it. Before ADR-0070, see the note below. |
| `Recorded` | Written down after the fact; its points went through no card. A fact, not a verdict. |
| `Accepted, provisional` | Agreed for now, with a named point at which it is confirmed or superseded. Code builds on it; until that point it may change without a migration path. |
| `Open` | A recorded question with the options laid out. **Nothing builds on either side** until a card decides it. |
| `Superseded by ADR-NNNN` | Reversed. The file stays; its outcome is never edited. |
| `Decided by ADR-NNNN` | An `Open` question that a later ADR answered. The file stays as the record of the options. |

An ADR describes a decision at the moment it was taken. To change the outcome,
write a new ADR and supersede the old one.

**ADRs before ADR-0070** (0001 to 0069) were accepted under ADR-0001, often on
the day they were written and without a review beforehand. They stay as
written and the code follows them. When work touches one of their points in a
card category, the card names that point and the owner reviews it then.

A refinement in a card category that keeps the outcome (a point another ADR
replaced, a point changed through a card) is an **amendment**: a dated paragraph
(`*Amended YYYY-MM-DD.*`) or section (`## Addendum YYYY-MM-DD: …`) added to the
file, the original text left as it was, and named in the status line and in
the index below. A later ADR that replaces or details a point of an earlier one
is linked from the earlier one too (its status or `Related` line). A detail
found while building is not an amendment; it goes into a code comment or the
changelog.

## Numbering and format

Four digits, monotonic, never reused. Copy [`0000-template.md`](0000-template.md),
keep it to about a page. `Enforced by` lists every place the constraint lives;
before code exists it names where it *will* live. Once it is built, or the code
moves, a dated note under `Enforced by` (`*Paths as built, noted
YYYY-MM-DD.*`) names the real paths and what is not built; the original lines
stay.

## Index

| ADR | Title | Status |
|---|---|---|
| [0001](0001-development-is-adr-driven.md) | Development is ADR-driven | Superseded by ADR-0070 |
| [0002](0002-processes-run-from-immutable-artifacts.md) | Processes run from immutable artifacts, never from the build output of the source tree | Accepted, amended (services without `build`; a build whose inputs changed meanwhile, checked before it is published) |
| [0003](0003-changes-flow-through-candidates.md) | Changes flow through candidates; the main slot only holds a stack that built and passed health | Accepted |
| [0004](0004-infrastructure-is-delegated-to-compose.md) | Infrastructure comes from the project's existing Compose files plus a dev overlay | Accepted; what a stop does with the containers, ADR-0068 |
| [0005](0005-rust-for-daemon-and-cli.md) | Rust for daemon and CLI | Accepted |
| [0006](0006-dashboard-vue-same-origin.md) | The dashboard is a Vue 3 SPA served same-origin by the daemon | Accepted; who serves it replaced by ADR-0021 (the hub); amended 2026-11-05 (text a user sees names no ADR) |
| [0007](0007-one-http-api-is-the-control-surface.md) | One HTTP API is the control surface; CLI, MCP and dashboard are its clients | Accepted |
| [0008](0008-background-workers-run-only-in-the-active-slot.md) | Background workers run only in the active slot | Accepted |
| [0009](0009-the-daemon-owns-every-process-tree.md) | The daemon owns every process tree it starts | Accepted; what a service starts outside its tree is ended by its `stop` command, ADR-0059 |
| [0010](0010-promotion-mechanism.md) | Promotion mechanism: restart on the fixed port or switch a reverse proxy | Accepted (option B, the reverse proxy; measured) |
| [0011](0011-platform-windows-native-first.md) | Windows-native first; WSL is decided by measurement | Accepted; macOS added as a preview by ADR-0054 |
| [0012](0012-shared-infrastructure-between-lanes.md) | Which infrastructure may be shared between lanes | Decided by ADR-0030 |
| [0013](0013-schema-changes-hold-promotion.md) | A build that changes schema inputs is not promoted automatically | Accepted, amended (how long a candidate stays held) |
| [0014](0014-native-services-take-their-configuration-from-compose.md) | Native services take their configuration from the Compose service they replace | Accepted |
| [0015](0015-devstack-is-optional.md) | devstack accelerates a stack, it is never required to run one | Accepted |
| [0016](0016-a-daemon-restart-is-a-clean-restart.md) | A daemon restart is a clean restart from the last promoted artifacts | Accepted |
| [0017](0017-stack-file-is-toml.md) | The stack file is TOML, without profiles in version 1 | Accepted, amended 2026-10-20 (ADR-0041's profiles are not the environments ruled out) |
| [0018](0018-dashboard-is-a-browser-page.md) | The dashboard is a browser page; native integration is a tray in the daemon, not a desktop wrapper | Accepted; who serves it amended by ADR-0021; notifications from the hub by ADR-0045; the tray a client process the hub starts by ADR-0060 |
| [0019](0019-control-api-security.md) | The control API trusts the user's own processes, never a web page | Accepted, amended (own page for reads too; the hub proves itself; IPv4 loopback and `DEVSTACK_LISTEN`; the cookie is the hub's, no `token rotate`) |
| [0020](0020-builds-share-one-long-lived-build-job.md) | Builds share one long-lived build job; a cancel ends only the cancelled build's tree | Accepted |
| [0021](0021-a-hub-serves-the-dashboard.md) | A hub on a fixed port serves the dashboard for every stack | Accepted, amended (streams over WebSocket; the pool area polls, ended by ADR-0073); the tray is the hub's client, ADR-0060 |
| [0022](0022-network-egress-sandbox.md) | Outbound network calls of supervised services are visible and need an allow rule | Proposed |
| [0023](0023-stack-file-compatibility.md) | Stack files stay readable; migrations once devstack has outside users | Accepted; phase 2 held from 2026-10-23 (ADR-0054 point 8); phase 1 again since 2026-11-26 (amendment) |
| [0024](0024-a-lane-is-a-supervisor-in-the-main-trees-daemon.md) | A lane is a supervisor in the main working tree's daemon | Accepted, amended twice (lanes are the worktrees, run from a copy); point 4 replaced by ADR-0030; point 1 replaced in part for the hub by ADR-0047; point 7 amended 2026-10-21 (the removal is shown while it runs); point 6 amended by ADR-0052 (a restart carries the lanes over); point 5's `lanes = false` is `singleton` since ADR-0080 |
| [0025](0025-a-lane-can-run-on-another-node.md) | A lane can run on another node, as a Linux container with its own infrastructure | Accepted; point 10 (showing and moving a lane) amended; amended 2026-10-19 (a start on a node answers once leased; its phases are timed); noted 2026-10-21 (its daemon starts first, its containers come up under it); points 5 and 7 amended by ADR-0038; point 7 amended by ADR-0052 (a restart keeps the lanes on nodes) |
| [0026](0026-placement-by-the-requester-admission-by-the-node.md) | The requester places a lane; the node admits it, under a lease | Accepted; points 1, 3 replaced by ADR-0031; point 5 amended 2026-10-30 (a lease lives a grace without renewals: an hour on a dedicated node, 15 minutes on another) |
| [0027](0027-trust-between-nodes.md) | Nodes and requesters trust each other by pinned keys, never by network location | Accepted; points 1, 2 replaced by ADR-0031; point 5 amended |
| [0028](0028-lane-images.md) | A remote lane runs in a stack-provided toolchain image; the node supplies devstack | Accepted, amended (a Dockerfile the node builds); point 3 noted 2026-10-26 (`prepare`'s results are in ADR-0062's store); addendum 2026-10-29 (no lane image: refused before the lease) |
| [0029](0029-source-sync-and-port-forwarding-for-remote-lanes.md) | A remote lane works on a mirror of the requester's tree; ports and API come back over one connection | Accepted; point 2 amended (`[lanes] sync`); Consequences built by ADR-0038; point 4 extended to UDP by ADR-0056 |
| [0030](0030-each-lane-has-its-own-infrastructure.md) | Each lane has its own infrastructure | Accepted; point 2 detailed by ADR-0057 (an announced port moves inside the container too); the main tree's stop while lanes run, ADR-0068; point 5 amended 2026-10-27 (Docker Desktop's VM checked for the containers); point 3 (`shared`) deprecated by ADR-0080 |
| [0031](0031-a-coordinator-places-lanes.md) | A coordinator places lanes and admits members; nodes admit leases; data goes directly | Accepted, amended (one binary: `devstack node`), amended 2026-10-19 (versions in the pool), amended 2026-10-21 (no share switch); point 3 amended by ADR-0113 (the switch runs the node agent) |
| [0032](0032-the-pool-is-administered-in-the-dashboard.md) | The pool is administered in the dashboard, by members with the admin role | Accepted, amended (admins grant nodes); extended by ADR-0039 (updating a server); point 4 detailed by ADR-0076 (tabs, a machine's page) |
| [0033](0033-a-node-decides-what-runs-on-it.md) | A node decides who runs lanes on it, and what a lane there may do | Accepted, amended (what Compose files may ask; limits; the node's own policy; amended 2026-10-20: the node runs the model it checked, known keys only, a lane's projects end with it; noted 2026-10-21: what holds while a lane's containers start under its running daemon; extended by ADR-0092: the policy's `public_links`) |
| [0034](0034-a-machine-can-belong-to-several-pools.md) | A machine can belong to several pools; pools do not trust each other | Accepted; noted 2026-10-20 (several agents on one Docker engine) |
| [0035](0035-lanes-can-be-shared-with-the-pool.md) | The pool sees the lanes its members share, and can use them | Accepted; point 4 extended by ADR-0040 (sharing for viewing; since 2026-10-20 sharing includes viewing); point 3 amended by ADR-0053 (a member connects to a lane and disconnects) |
| [0036](0036-the-pool-shows-its-capacity-over-time.md) | The pool shows its capacity, GPUs included, and how it changed | Accepted; point 4 decided by ADR-0112 (a node gives a lane its GPUs) |
| [0037](0037-telemetry-goes-to-the-pools-collector-with-consent.md) | Telemetry goes to the pool's collector, if the pool has one and the member agrees | Accepted; addendum 2026-10-26 (a lane's own daemon on a node: through its requester) |
| [0038](0038-a-lanes-data-outlives-its-lease.md) | A lane's mirror and data outlive its lease on a node, for a while, and can be pruned | Accepted; noted 2026-10-26 (a member's store, ADR-0062, counts towards the cap); point 5 amended 2026-12-10 (local prune by a ledger of the lanes' Compose projects, also without a daemon); point 3 amended 2026-12-15 by ADR-0133 (the last stopped lane within its need outlasts the cap) |
| [0039](0039-an-admin-can-update-a-server-node.md) | An admin can have a server node update its devstack, from the dashboard | Accepted, amended 2026-10-20 (a checksum from the release, not a signature; the running binary is replaced; a drain ends, and can be withdrawn) |
| [0040](0040-a-shared-lane-can-be-watched-like-ones-own.md) | A shared lane can be shared for viewing, and is then shown as one's own lane is | Accepted; amended 2026-10-20 (sharing a lane includes viewing it) |
| [0041](0041-a-profile-says-how-a-lane-runs-for-a-purpose.md) | A profile says how a lane (or the main tree) runs for a purpose, chosen when it starts | Accepted; point 1 extended by ADR-0058 (`skip`) |
| [0042](0042-a-dev-servers-rebuilds-show-like-builds.md) | A dev server's rebuilds show like builds, read from its output | Accepted |
| [0043](0043-a-dev-servers-fixed-port-is-devstacks.md) | A dev server's fixed port is devstack's, forwarded to its instance | Accepted |
| [0044](0044-a-lanes-prepared-directories-can-be-linked-into-its-worktree.md) | A lane's prepared directories can be linked into its worktree | Accepted; point 5 replaced for lanes on a node by ADR-0063; `link` ⊆ `outputs` by ADR-0062 |
| [0045](0045-the-hub-notifies-the-desktop.md) | The hub notifies the desktop of what needs attention, without a tray | Accepted, amended 2026-10-21 (`guest_lane`), amended 2026-11-20 (`machine_asks`, ADR-0116) |
| [0046](0046-the-hub-opens-a-worktree-in-the-users-programs.md) | The hub opens a stack's worktree in the user's own programs, from a fixed list | Accepted, amended 2026-10-21 (the program opens in front on Windows; GitHub Desktop), 2026-10-22 (an agent started with a prompt the hub writes), 2026-11-23 (each program's own icon), 2026-11-24 (a Git client started to clone a repository), 2026-12-29 (GitHub Desktop on Linux) |
| [0047](0047-the-dashboard-makes-a-lane-from-a-branch.md) | The dashboard makes a lane from a branch; the main tree's checkout stays the user's | Accepted; a branch without a stack file by ADR-0055; ahead and behind by ADR-0088; push by ADR-0117 |
| [0048](0048-a-containers-main-port-can-move-with-the-main-slot.md) | A container's main port can be devstack's, and then moves with the main slot | Accepted; point 2 detailed by ADR-0057 (an announced port is not held) |
| [0049](0049-a-lanes-need-is-measured-disk-included.md) | A lane's need is measured where it ran, disk included; the stack file sets a floor | Accepted, amended 2026-10-21 (point 9: what a lane here checks); how a node hands a GPU over, ADR-0112 |
| [0050](0050-what-no-request-reports-reaches-the-dashboard-as-a-notice.md) | What no request reports reaches the dashboard as a notice, not as a log view | Accepted |
| [0051](0051-a-pool-can-grow-by-nodes-a-provisioner-makes.md) | A pool can grow by nodes a provisioner makes, fills them before it makes another, and gives back the idle ones | Accepted (revised 2026-10-26, and 2026-10-27 on its card: enrolment bound to its machine, a second use alarmed, an admin's confirmation as an option, a member can stay off provisioned nodes); built, noted 2026-10-27 |
| [0052](0052-a-restart-carries-the-lanes-over.md) | A restart of the stack carries its lanes over to the next daemon | Accepted; point 6 added 2026-10-26 (a lane on a node lost to an unclean end is said), amended 2026-10-30 (followed again while its lease runs) |
| [0053](0053-whoever-a-lane-is-shared-with-connects-to-it.md) | Whoever a lane is shared with connects to it, and disconnects again | Accepted; point 3 amended by ADR-0085 (a connection is to the lane, and outlasts its restarts and the hub's) |
| [0054](0054-macos-is-a-developer-platform-in-preview.md) | macOS is a developer platform in preview, installed by Homebrew, checked by CI and by its testers | Accepted; noted 2026-10-30 (CI on `macos-15`) |
| [0055](0055-a-lane-without-a-stack-file-says-so-and-can-be-given-one.md) | A lane whose branch has no stack file runs with the main tree's, says so, and can be given one | Accepted; point 4 replaced by ADR-0071 |
| [0056](0056-a-lane-on-a-node-relays-its-udp-ports-through-a-tunnel-per-session.md) | A lane on a node relays its UDP ports, a tunnel per client, a datagram per frame | Accepted |
| [0057](0057-a-port-a-container-announces-moves-inside-it-too.md) | A port a container announces moves inside the container too, and Compose is told its number | Accepted |
| [0058](0058-a-profile-can-leave-out-containers-and-services.md) | A profile can leave out containers, whole Compose groups and services | Accepted |
| [0059](0059-a-services-stop-command-ends-what-its-run-started.md) | A service's `stop` command ends what its `run` started outside its process tree | Accepted |
| [0060](0060-the-tray-is-a-client-of-the-hub.md) | The tray is a client of the hub, a process of its own, on every desktop | Accepted |
| [0061](0061-the-dashboard-opens-in-its-installed-app.md) | The dashboard opens in its installed app, when there is one | Accepted |
| [0062](0062-what-prepare-makes-is-kept-in-a-store-per-machine-and-repository-keyed-by-its-inputs.md) | What `prepare` makes is kept in a store per machine and repository, keyed by its inputs | Addendum 2026-10-28 (a node keeps the member's build artifacts too); amended 2026-11-26 (the main tree prepares in place, #630); Accepted; measured and built on the developer's machine, and on nodes, noted 2026-10-26 |
| [0063](0063-a-lane-on-a-node-links-its-worktree-to-a-copy-from-the-local-store.md) | A lane on a node links its worktree to a copy from the local store | Accepted; built, noted 2026-10-26; addendum 2026-10-27 (two copies, the link moves when the new one is whole; an emptied copy is prepared again) |
| [0064](0064-every-compose-call-is-told-the-lane-it-runs-for.md) | Every Compose call is told the lane it runs for | Accepted; addendum 2026-10-26 (a lane on a node: native `{lane}`, `{lane_suffix}`, `DEVSTACK_LANE` follow its name) |
| [0065](0065-the-store-is-warmed-for-a-ref-before-a-lane-needs-it.md) | The store is warmed for a ref before a lane needs it | Accepted; built, noted 2026-10-26 |
| [0066](0066-a-measured-cpu-need-is-capped-at-half-of-what-its-node-gives-lanes.md) | A measured CPU need is capped at half of what its node gives lanes | Accepted |
| [0067](0067-a-change-at-runtime-says-who-made-it.md) | A change at runtime says where it came from, and a journal keeps the last ones | Accepted; built 2026-10-27 (point 2 for the main slot and services); addendum 2026-10-27: the dashboard shows the journal; addendum 2026-11-03: a lane's Activity is its own, the stack's on its page |
| [0068](0068-a-stop-takes-the-containers-too.md) | A stop takes the stack's containers too, unless asked to keep them | Accepted; point 3's `shared` containers go with `shared` (deprecated by ADR-0080); point 2 amended by ADR-0095 (keeping them deprecated, the dashboard offers no choice) |
| [0069](0069-devstack-mcp-can-carry-the-tools-of-upstream-mcp-servers.md) | `devstack mcp` can carry the tools of upstream MCP servers, logged in once by the hub | Accepted ([card](https://github.com/nuetzliches/devstack/issues/316#issuecomment-6452598449)): a proxy in the hub, per user; amended 2026-10-27 (keychain via `keyring`, a file on Linux without a Secret Service); addendum 2026-10-28 (option B: a pool names upstreams, a member accepts each); addendum 2026-10-30 (an OAuth app's client secret, for GitHub); addendum 2026-11-04 (the upstreams' instructions in `initialize`); addendum 2026-11-06 (a pool's upstream an agent has set up itself); addendum 2026-11-10 (a filter on a tool's result: a local command such as `veilq mark` before the agent reads it); addendum 2026-12-22 (an upstream the pool makes exclusive: the agent is told to use no other server or connector for it) |
| [0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md) | A review card comes before the code; an ADR records what was built | Accepted (supersedes ADR-0001); point 1 amended 2026-10-28 (the card in the conversation and the pull request, no issue) |
| [0071](0071-the-dashboard-writes-no-file-of-a-repository.md) | The dashboard writes no file of a repository; a change to one is a prompt for a coding agent | Accepted, amended by ADR-0079 (skills devstack owns, ignored by git, are written into a working tree) and ADR-0087 (the `skills` prompt and the skills banner removed) |
| [0072](0072-a-restart-is-warm-a-rebuild-or-cold.md) | A restart is warm, a rebuild or cold; a group acts on its containers too | Accepted ([card](https://github.com/nuetzliches/devstack/pull/351)); point 5 amended 2026-11-03 (Stop a button of its own in the header) |
| [0073](0073-a-pool-tells-its-members-what-changed-over-one-stream.md) | A pool tells its members what changed, over one stream; nobody polls the coordinator | Accepted (card in the pull request) |
| [0074](0074-a-pool-hands-out-skill-sets-the-hub-installs-them-for-the-agents.md) | A pool hands out skill sets; each member's hub installs them into the coding agents' user skill folders | Accepted (card in the pull request); extended by ADR-0079 (skills bound to a repository go into its working trees; a set's folders) and ADR-0094 (a skill's hooks) |
| [0075](0075-a-lanes-steady-use-is-measured-and-shown-never-admitted-by.md) | A lane's steady use is measured and shown, never admitted by | Accepted (card in the pull request) |
| [0076](0076-a-pool-machine-has-one-page-the-pool-area-has-tabs.md) | A machine of the pool has one page; the pool area has tabs, and the pool and the tab are in the URL | Accepted (card in the pull request) |
| [0077](0077-a-sets-skills-are-grouped-and-switched-one-by-one.md) | A set's skills are grouped by their frontmatter and switched one by one | Accepted (card in the pull request; point 5 taken back) |
| [0078](0078-the-hub-follows-every-stacks-worktrees.md) | The hub follows every stack's worktrees; a stopped stack's lane can be started from the dashboard | Accepted (card in the pull request); extended by ADR-0088 (the refs of the checked-out branches) |
| [0079](0079-skills-local-to-a-working-tree.md) | Skills local to a working tree: a pool's project skills bound to their repository, devstack's own untracked | Accepted (card in the pull request); point 5 amended by ADR-0083; point 2 amended 2026-11-03 (an identical copy is taken over); extended by ADR-0087 (no tool reports devstack's own skills outdated) |
| [0080](0080-the-main-tree-answers-as-a-lane-shared-is-deprecated.md) | The main working tree answers as the lane `main`; `singleton` replaces `lanes = false`; `shared` is deprecated | Accepted (card in the pull request) |
| [0081](0081-a-stack-has-a-page-every-lane-the-same-view.md) | A stack has a page of its own; every lane, `main` included, has the same view | Accepted (card in the pull request); its *Start stack* gone, *Stop stack* and *Restart stack* renamed by ADR-0095 |
| [0082](0082-the-ports-of-a-machine.md) | The ports of a machine: every stack says what it holds, a stack can run shifted | Accepted (card in the pull request); built: points 1 (`/v1/ports`, `/hub/ports`, `doctor`) and 2 (the graph) in 0.33.0, points 3 to 7 (the shift, the claims, `up --shift`) after it; point 6 amended by ADR-0096 (a port in use now refuses the start) |
| [0083](0083-the-hub-takes-out-what-an-agent-switched-off-leaves.md) | The hub takes out what an agent switched off leaves: devstack's generated skills, and the folders a removed skill empties | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0084](0084-the-sidebar-orders-stacks-by-name-or-last-opened.md) | The sidebar orders the stacks by name or by last opened, a choice kept in the browser | Accepted (card in the pull request); built; point 1 amended by ADR-0086 (favourites); extended by ADR-0102 (last edited); point 3 amended by ADR-0135 (a "Running" section) |
| [0085](0085-a-connection-to-a-shared-lane-outlasts-its-restarts.md) | A connection to a shared lane is to the lane: it outlasts the lane's restarts and the hub's; a sharing with nothing to open is refused | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0086](0086-favourite-stacks-list-first.md) | Favourite stacks list first, marked by a star kept in the browser | Accepted (card in the pull request); built; point 5 decided by ADR-0102 (hiding); point 1 amended by ADR-0135 (a heading, with sections) |
| [0087](0087-the-generated-skills-are-the-hubs-no-tool-reports-them-outdated.md) | The generated skills are the hub's to keep current; no tool reports them outdated, `skills check` finds tracked copies | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0088](0088-a-lane-shows-how-far-its-branch-is-ahead-and-behind.md) | A lane shows how far its branch is ahead of and behind its upstream, from the local refs only | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch); amended 2026-11-23 (start page, push) |
| [0089](0089-a-folder-scan-filters-and-adds-repositories-not-set-up.md) | A folder scan filters by git and stack file, one level deep by default, and adds a repository without a stack file as not set up | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0090](0090-a-service-can-get-a-public-link-by-hand.md) | A service can get a public link, by its owner's hand: a Cloudflare Quick Tunnel to its fixed port | Accepted (card in the pull request); built; extended by ADR-0091 (the user's own named tunnel) |
| [0091](0091-public-links-through-the-users-own-named-tunnel.md) | Public links can go through the user's own named tunnel, at stable addresses; the hub runs its one connector | Accepted (card in the pull request); built; its step 3, the pool, built by ADR-0092; amended 2026-11-17 (the router keeps its connections, checked per request, #559) |
| [0092](0092-public-links-through-the-pool.md) | A pool can give its members public links below a zone of its own; the coordinator holds the token, each machine gets its own tunnel | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0093](0093-the-main-tree-takes-its-profile-when-it-starts.md) | The main working tree takes its profile when it starts; the daemon carries none | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0094](0094-a-skill-carries-hooks-that-give-text-to-the-agents.md) | A skill carries hooks that give text to the agents; the hub writes one entry per agent and event, `devstack hook` picks the texts | Accepted (card in the pull request); built; addenda 2026-11-06 (end-of-session events `lane-stop`, `session-end`; an upstream the agent has set up itself counts), 2026-12-02 (a hook calls a tool of its upstream; event `stop`) |
| [0095](0095-the-daemon-ends-with-the-last-tree.md) | The daemon ends with the last tree; a stack has no start of its own, a stop always takes a tree's containers | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0096](0096-a-port-held-now-refuses-the-start-one-up-of-a-tree-at-a-time.md) | A port held now refuses the start, whoever holds it (a stopped stack's containers too); one `up` of a tree at a time | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0097](0097-the-dashboards-mark-says-what-needs-attention.md) | The dashboard's mark and favicon carry a red or yellow dot for what needs attention, from an `attention` event of the hub; the mark flips to the nut | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0098](0098-the-skills-page-shows-the-flow-of-the-hooks-and-the-agents-activity.md) | The Skills page shows the flow of the hooks and the agents' activity; devstack keeps only what happened, on this machine, for a week | Accepted (card in the pull request); built; its activity list moved to a lane's timeline (ADR-0099) |
| [0099](0099-a-lane-shows-its-agents-sessions-in-time-from-their-transcripts-when-switched-on.md) | A lane shows its agents' sessions in time; the hub reads their transcripts when switched on, and takes only times, counts and names | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0100](0100-the-user-chooses-devstacks-mcp-server-for-every-folder.md) | The user can register devstack's MCP server for every folder; the hub writes only its own entry `devstack` | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0101](0101-a-services-link-can-come-from-its-output-and-stays-on-this-machine.md) | A service's link can come from its output; it belongs to the running instance and stays on this machine | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0102](0102-the-stacks-list-orders-by-last-commit-hides-stacks-and-filters.md) | The stacks list can order by last commit, hide stacks, and filter by stack or worktree | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0103](0103-a-pool-lease-waits-for-the-lanes-starting-on-a-node-to-settle.md) | A pool lease waits for the lanes starting on a node to settle rather than be refused | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0104](0104-the-start-page-shows-every-stack-as-a-tile.md) | The start page shows every stack as a tile, with the hub's figures and the favourite programs | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0105](0105-a-service-can-be-a-shortcut-card-on-the-overview.md) | A service can be a shortcut card on the overview, marked in the stack file | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0106](0106-a-running-job-is-running-and-measured.md) | A running job is `running` and measured; it counts as done only when it completed | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0107](0107-the-start-page-has-a-search-and-a-state-filter.md) | The start page has a search by name or folder and a filter by state | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0108](0108-the-start-page-has-large-and-small-tiles-and-a-list.md) | The start page shows the stacks as large tiles, small tiles or a sortable list | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0109](0109-the-order-of-the-stacks-is-one-choice-for-the-sidebar-and-the-start-page.md) | The order of the stacks is one choice for the sidebar and the start page | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0110](0110-a-static-service-forwards-paths-to-another-server.md) | A static service forwards paths to another server, as a reverse proxy in front of it would | Accepted (card in the pull request); built; amended 2026-11-17 (connections to the target kept, #556) |
| [0111](0111-the-dashboards-advisory-gate-counts-what-the-bundle-holds.md) | The dashboard's advisory gate counts what the bundle holds, not npm's runtime tree | Accepted (card in the pull request); built |
| [0112](0112-a-node-gives-a-lane-the-gpus-it-asked-for.md) | A node gives a lane the GPUs it asked for, and no other lane | Accepted (card in the pull request); built; the owner's GPU cap and a GPU in use, ADR-0115 |
| [0113](0113-the-share-switch-runs-the-node-agent.md) | The share switch runs the node agent: in the hub on Linux, in WSL2 on Windows | Accepted (card in the pull request); built; amended 2026-11-19 (a setup dialog before the switch) |
| [0114](0114-a-start-in-the-pool-can-ask-for-gpus.md) | A start in the pool can ask for GPUs, and the dashboard shows where they are | Accepted (card in the pull request); built; amended 2026-12-22 (the preview holds the declared floor) |
| [0115](0115-a-machine-keeps-its-gpus-and-a-lane-shows-its-own.md) | A machine keeps the GPUs its owner wants, and a lane shows its own | Accepted (card in the pull request); built |
| [0116](0116-admins-see-a-machine-that-asks-to-run-lanes.md) | Admins see a machine that asks to run lanes, and are told when one starts | Accepted (card in the pull request); built |
| [0117](0117-the-dashboard-pushes-a-branch-that-is-ahead-of-its-upstream.md) | The dashboard pushes a branch that is ahead of its upstream, and the start page shows how far each stack is | Accepted (card in the pull request); built |
| [0118](0118-lane-list-says-which-lanes-are-done.md) | `lane list` says which lanes are done, and devstack removes none of them | Accepted (card in the pull request); built; amended 2026-11-23 (`new`, no command for a name a shell reads) |
| [0119](0119-a-lanes-memory-counts-what-it-owns-and-names-its-builds.md) | A lane's memory counts what it owns and names its builds; main is stopped when only what serves its lanes runs | Accepted (card in the pull request); built |
| [0120](0120-a-dev-servers-failed-first-build-shows-while-it-starts.md) | A dev server's failed first build shows while it starts, and what waits for it says so | Accepted (card in the pull request); built |
| [0121](0121-secret-references-in-a-services-env.md) | Secret references in a service's env, resolved by pluggable providers | Accepted (card in the pull request); built |
| [0122](0122-profiles-extend-each-other.md) | Profiles extend each other | Accepted (card in the pull request); built |
| [0123](0123-a-built-compose-service-is-built-again-on-restart.md) | A Compose service with a `build` section is built again on restart | Accepted (card in the pull request); built; addendum 2026-12-02 (a lane on a node builds again, #665) |
| [0124](0124-a-profile-caps-single-containers.md) | A profile caps single containers | Accepted (card in the pull request); built |
| [0125](0125-a-native-service-is-reachable-from-the-containers-of-its-tree.md) | A native service is reachable from the containers of its tree | Accepted (card in the pull request); built |
| [0126](0126-the-hubs-summary-carries-each-trees-state.md) | The hub's summary carries each tree's state; the sidebar's dots come from it | Accepted (card in the pull request); built |
| [0127](0127-a-build-context-a-node-refuses-shows-before-the-lane-goes-there.md) | A build context a node refuses shows before the lane goes there: `check --compose` warns, `up --on` refuses before the lease | Accepted (card in the pull request); built |
| [0128](0128-a-pushed-commit-is-deployed-through-a-deploy-target-the-pool-calls.md) | A pushed commit is deployed through a deploy target the pool calls; devstack ships the protocol and its clients, not a hosting agent | Accepted (card in #702); built |
| [0129](0129-status-wait-is-the-ready-rule-of-up-for-scripts-and-agents.md) | `status --wait` is the ready rule of `up`, for scripts and agents: exit 0/1/2, waits for a stack still starting; the MCP `status` alike | Accepted (card in the pull request); built |
| [0130](0130-the-pool-speaks-tls-with-aws-lc-rs-and-a-post-quantum-key-exchange.md) | The pool speaks TLS with aws-lc-rs and prefers a post-quantum key exchange (X25519MLKEM768, X25519 for older peers); one crypto provider, no *ring* | Accepted (card in the pull request); built |
| [0131](0131-a-keychain-secret-is-bound-to-the-projects-that-may-use-it.md) | A keychain secret is bound to the projects that may use it: the repository's `origin`, kept in the same item as the value | Accepted (card in the pull request); built |
| [0132](0132-a-stopped-lane-keeps-its-logs-readable.md) | A stopped lane keeps its logs readable until `lane reset`/`prune`; a lane on a node has its logs and its daemon's lines copied here at its stop, bounded | Accepted (card in the pull request); built |
| [0133](0133-a-lanes-last-kept-data-outlasts-the-cap-and-its-loss-is-said.md) | A member's last stopped lane on a node outlasts the keep cap within its disk need; a kept lane the node removed is said at the next start, and placement names a kept lane's size and deadline | Accepted (card in the pull request); built |
| [0134](0134-a-member-reaches-its-coordinator-and-nodes-at-several-addresses.md) | A member reaches its coordinator, and a node, at several addresses: the first that answers, checked by the name it joined at and not by the address | Accepted (card in the pull request); built |
| [0135](0135-the-sidebar-has-sections-filled-by-hand-or-by-a-rule.md) | The sidebar has sections the user makes, filled by hand or by a rule | Accepted (card in the pull request); built |
