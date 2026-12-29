# Changelog

Notable changes per release. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/) as far as a 0.x release can.
Releases before 0.10.0 are summarised in [plan.md §7.4](docs/plan.md#74-phase-2-status)
and listed with their assets on the
[releases page](https://github.com/nuetzliches/devstack/releases).

## [Unreleased]

### Added

- A machine in a pool can change where it reaches the coordinator, and give
  it several addresses, the office network's and a VPN's: `devstack pool
  address [<url>…]`, or **Change** beside the coordinator in the pool area,
  also while the coordinator does not answer. The first address that answers
  is used. Membership and approval stay, and the coordinator's certificate
  need not name the new address
  ([ADR-0134](docs/adr/0134-a-member-reaches-its-coordinator-and-nodes-at-several-addresses.md)).
- A node can be reached at several addresses too: `devstack node agent --api
  … --api …`; the share switch gives one toward each address of the
  coordinator. Update the coordinator and the nodes: an older one knows the
  first address only.

- The sidebar's stacks can be divided into sections of your own: **New
  section…** in the order menu, or **Move to section…** in a stack's menu. A
  section is filled by hand, or fills itself: with what runs, with the 5 stacks
  opened last or the 5 with the newest commits. Sections fold, and a folded one
  shows whether something in it runs or fails. They are kept in the browser
  ([ADR-0135](docs/adr/0135-the-sidebar-has-sections-filled-by-hand-or-by-a-rule.md)).

### Changed

- The sidebar no longer writes "offline" beside every stopped stack: its empty
  dot and its tooltip say it, and longer names fit.
- The Linux keychain is reached over zbus 6, so devstack no longer contains
  zbus 5, whose `zvariant`, `zvariant_derive` and `zbus_names` are
  unmaintained (RUSTSEC-2026-0370, -0371, -0372; #343,
  [ADR-0069](docs/adr/0069-devstack-mcp-can-carry-the-tools-of-upstream-mcp-servers.md)).
  Secrets stay where they are, on every platform.

### Fixed

- GitHub Desktop is offered on Linux too, in the path's menu and to clone a
  repository in "Add a stack": a community build found as `github-desktop` on
  `PATH`, or by the `x-github-client` link it registered (an AppImage, a
  Flatpak). devstack took it for not available there
  ([ADR-0046](docs/adr/0046-the-hub-opens-a-worktree-in-the-users-programs.md)).
- A command whose reader closes the pipe early (`devstack status | head -1`)
  ends quietly instead of panicking with "failed printing to stdout". Its
  exit code is then 141, as a shell reports it for other tools cut short.
- The token count a tool hook gets names the hour's part of the cache writes
  per model too (`tokens-cache-write-1h@<model>:<n>`), as the session review
  does. 0.62.0 left it out, so a reader that prices tokens took those writes
  of a sub-agent on another model, or of every model once the session had
  changed its own, for the cheaper 5-minute ones. The sums were right.
- The Skills page's flow no longer says "not given yet" of a hook that calls
  a tool at the end of an answer, a session or a sub-agent: devstack does
  not record these calls, and it now says "called every time".
- A new lane gets no number that moves one of its ports, its containers' host
  ports included, into a range Windows reserves (Hyper-V, WSL and Docker
  Desktop take such ranges). Docker ran the container without its published
  port there, and `devstack up` failed later, at whatever needed it. The
  ranges can change when Windows restarts: a lane that started before is
  refused by `devstack up` before anything starts, with the service or
  container, the port and the range. A single service on a reserved port says
  so too, no longer that another process holds the port.

## [0.62.0] - 2026-12-22

A pool's admin can make an MCP upstream exclusive: `devstack mcp` then tells
the agent to use only its tools for that service, not a duplicate from
another server or connector. A skill's tool hooks learn when a sub-agent
starts and ends, and get the session's token count, read on this machine.
devstack has a privacy policy. Fixed: the placement preview holds the need
the stack file declares, as the lease does; `down` and `up` build a changed
build definition, and a change that was not built yet; a save while a lane's
dev server prepares its start reaches it; a stopped lane closes its kept
connections, so another lane on its port is reached; a stopped command step
checks that its whole process tree is gone; a build after a failed one no
longer publishes outputs of an old source.

### Added

- A privacy policy, [PRIVACY.md](PRIVACY.md): what devstack keeps on the
  machine, every network connection it makes (the release check, a pool, its
  telemetry, public links, the services a pool's administrator names), who
  receives what and how to switch it off. The winget manifest names it as
  `PrivacyUrl`.
- Two events for a skill's tool hooks, `subagent-start` and `subagent-stop`
  (#752; [ADR-0094](docs/adr/0094-a-skill-carries-hooks-that-give-text-to-the-agents.md),
  addendum 2026-12-22): Claude Code's and Codex's `SubagentStart` and
  `SubagentStop`, so an upstream learns when a sub-agent runs, also one that
  works in the background after the answer that started it. The tool gets
  the sub-agent's id and type besides the usual fields; nothing reaches the
  agent. A hub before 0.62.0 skips these hooks and keeps the skill's others.
- A tool hook at the end of an answer, of a session or of a sub-agent gets
  the token count (#744): the session's from its start, with Claude Code its
  sub-agents' included (at a sub-agent's end that sub-agent's alone), as the
  tags the session review writes (`tokens-in:<n>`, `tokens-out:<n>`, …,
  `tokens-out@<model>:<n>`). devstack reads the transcript on this machine
  and sends only the counts, never the transcript or a path; a session that
  ends without its review still reports what it used. PRIVACY.md says what
  such a hook sends.
- A pool's admin can make an MCP upstream exclusive (`devstack pool
  upstreams add … --exclusive`, or the checkbox on the pool's upstreams
  page): the pool reaches that service only through devstack. For each such
  upstream a member accepted, `devstack mcp` tells the agent in its
  instructions to use its `<prefix>__` tools only, never the same service's
  tools from another MCP server or a connector (not even as a fallback), to
  tell the user once per session which one is duplicated, and to remove an
  entry it can edit only after the user agrees. The *MCP upstreams* page and
  `devstack doctor` say so under a local duplicate. Off by default; a change
  of the entry without the switch turns it off (#741).

### Fixed

- A command's `exec` step that is stopped (its `timeout`, or a cancel) now
  checks that its whole process tree is gone (#751). On Windows, the step's
  descendants are noted before its job is ended; one that outlived it, or
  one still in the job, is ended by itself, and the message says so: "…, and
  was stopped with its 6 processes; 2 of them had outlived its job and were
  ended by the process tree: node.exe (pid 4711), …", or that one could not
  be ended and still runs. The command's log says the same for a cancel;
  their command lines go to the daemon's diagnostic log only
  (`command_step_stopped`), and not to an agent that reads it
  (`diagnostics`). The case in #751, where a step's Playwright
  workers kept running after its timeout, is not reproduced yet: in every
  attempt the job ended the whole tree.
- The placement preview holds the floor the stack file declares (#731).
  Once the pool had measured a repository's runs, `devstack pool placement`,
  the MCP `placement` and the dashboard ranked by the measured need alone,
  while the lease raised it to `[lanes.need]` or the profile's `need` (CPUs,
  memory, disk): a node could be shown as able to take a lane its lease then
  refused. The coordinator's `GET /v1/placement` takes `floor_cpus`,
  `floor_memory` and `floor_disk` and applies them as the lease does; the
  CLI, the MCP and the hub send the declared need. A coordinator before
  0.62.0 ignores them and previews as before (GPUs were held already).
- A save made while a lane's dev server prepares its start reaches it (#736).
  A start from the lane's copy syncs the copy, runs `prepare` (`npm ci`, a
  minute for a large tree) and only then starts the process; a change that
  reached the worktree in that time was left out of the copy, and nothing
  brought it there later: the dev server served the code of before until the
  next save or a `restart`, on a node as well as here. A start under way now
  takes changes into the copy from its sync on, as a running dev server does.
- A stopped lane lets go of the HTTP connections its proxy had accepted.
  They stayed open and answered `503` (``devstack: `web` is stopped``), so a
  browser that kept its connection to the lane's port was still refused
  after another lane took that port, while `devstack status` showed the
  service healthy and a new connection (`curl`) got `200`. Closing a proxy
  now closes its kept connections; a request in flight is answered first,
  with `Connection: close`.
- A changed build definition (`build`, `output`, `cwd`, `prepare`, `watch`)
  is built after `down` and `up`. The first start after a daemon start runs
  the build last promoted (ADR-0016) and makes a candidate only for files
  that changed since the last daemon synced the tree; with the files as they
  were, a static service kept serving the output of its old `build` command,
  healthy, until a `restart`. devstack now keeps which state of the tree the
  running build was chosen for, and a start on another one builds it as a
  candidate (`not yet active: building …` in `devstack status`, then switched
  in). That holds too for a change that `down` caught before its build was
  done, which was forgotten until the next save. A build you went back to
  with `rollback` stays. With `hold_if_changed`, such a candidate waits for
  `devstack promote`: whether a schema input is among the changes is not
  known then.
- A build that failed after one of its sources changed while it ran no longer
  leaves an incremental build tool with outputs of the old source: the next
  build could publish them under its new id, as one after a discarded build
  could before 0.61.0.

## [0.61.0] - 2026-12-15

A lane on a node keeps its data when it stops, even when it alone is larger
than what the node keeps of a member's stopped lanes, as long as it stays
within the disk need it was admitted with; a start whose kept data the node
removed says so, placement names a kept lane's size and until when it is
kept, and `up --on` says how long a lane outlives this machine's daemon.
Fixed: a build after one discarded for a changed source no longer publishes
the old code under the new build id (an incremental build tool compiled
nothing), and `devstack restart --rebuild` builds every input again.

### Fixed

- A lane on a node no longer loses its kept data minutes after it stops
  because it alone is larger than what the node keeps of a member's stopped
  lanes (`keep_lanes_gib`, 20 GiB by default) (#735, ADR-0133). The
  member's most recently stopped lane there stays over that cap while its
  slot is within the disk need its lease was admitted with (the stack
  file's `[lanes.need] disk` at least); the member's older kept lanes go
  first, and it still goes when its time (`keep_lanes_hours`) is over or a
  lane starting there needs the disk. A slot kept by an earlier agent has no
  need noted and is capped as before. A start whose kept data the node
  removed by itself says so instead of starting silently: `devstack up --on`
  prints `warning: lane <name> starts from nothing: its kept data on <node>
  went at <time> (<reason>)`, and the lane shows the notice
  `kept_data_gone` in `lane list` and the dashboard. `devstack pool
  placement` names a kept lane's size and until when it is kept
  (`keeps this lane's data (14.0 GiB, until 2026-12-16 18:40 UTC)`), and a
  node that keeps less of a stopped lane than its disk need; `up --on` warns
  about that at the start. `up --on` also says once how long the lane
  outlives this machine's daemon (its lease's grace): a long job on a node
  ends with a laptop that sleeps longer. New optional fields: a node's
  admitted lease carries `kept_gone` and `keeps`, its report `keeps` and
  each slot's `bytes` and `until` (in the coordinator's `GET /v1/nodes` a
  member sees them of its own slots only); `GET /v1/lanes` has
  `start_notes`. The node's reason is shown as one line without escape
  sequences, at most 200 characters. The
  exemption needs the node on this release; what a start says needs the
  node and the requester on it, what placement says the node and the
  coordinator (an older one of either behaves as before).
- **A build after a discarded one no longer publishes the old code under
  the new build id (#736).** When a source changed while a native service
  built, the build was discarded (`build_discarded`) and run again, but its
  outputs stayed in the build's copy of the tree, newer than the changed
  source; an incremental build tool (MSBuild) then compiled nothing, and the
  old code ran (and went into the node's artifact store) under the id of
  the new sources. Before the next build after a discarded one, the sources
  that changed while it ran now get a time in the copy newer than anything
  it wrote, so the build tool compiles them again. `devstack restart
  --rebuild` does the same with every input file of the service, which also
  mends a copy an earlier release left built wrong. Nothing is removed: what
  another service's build or a `prepare` wrote in the same copy stays.

## [0.60.0] - 2026-12-14

The pool speaks TLS with a post-quantum key exchange (aws-lc-rs,
X25519MLKEM768, X25519 for older members), and a keychain secret is bound to
the projects that may use it (breaking: set existing ones again in their
repository). `devstack status --wait` waits until a stack or lane is ready,
for scripts and agents, with the rule `devstack up` uses. A stopped lane's
logs stay readable, a lane on a node's copied here at its stop, and a 502 of
a proxy says which way the request went. Fixed: placement now weighs the
GPUs a profile needs, and an unreadable pool file is no longer written over.

### Added

- `devstack status --wait [--timeout <dur>]` waits until the stack is ready,
  instead of a polling loop around `devstack status` (#715): every started
  service healthy, running or completed with 0, no change `not yet active`,
  a lane's prepared links made. "Ready" means what `devstack up` waits for;
  a service started by hand counts too, one stopped by someone does not. A
  stack or lane that has not started yet (an `up` in the background) is
  waited for. Exit code 0 when ready, 1 when a service failed or its latest
  change failed or is held (named on stderr), 2 on timeout (default 10
  minutes); the status table is printed at the end. The MCP tool `status`
  takes the same as `wait: true` and `timeout_s` (default 300), and answers
  `ready`, or an error starting with `failed: <service>` or `timeout:`
  (ADR-0129).
- A stopped lane's logs stay readable until `devstack lane reset` or `lane
  prune --older-than` removes them (#725, ADR-0132): in its worktree
  `devstack logs <service>` (its last run), with `--since`, `--build`,
  `--list`, `--log` and `--grep`, reads what the lane kept; only `--follow`
  still needs it started. A cold restart keeps them. A lane on a node has its
  services' logs and its daemon's diagnostic lines copied here at `lane
  stop`, before its lease is released (at most 30 s and 128 MB, only the
  services its stack file names and as many logs as are kept here; a node
  that does not answer does not hold the stop up, and the stop says what is
  missing). Until the copy is done the lane counts as stopping: a start or a
  move of it waits for the stop. `devstack logs --daemon` in its worktree
  then shows those lines among its own (an `upstream_error`, say), marked
  `copied=true`. New route `GET /v1/logs/daemon`; a node needs this release
  for its daemon's lines to be copied.

### Changed

- The pool's TLS (coordinator, nodes, members, tunnels) and every other TLS
  connection of devstack use aws-lc-rs instead of *ring*, and prefer the
  post-quantum hybrid key exchange X25519MLKEM768 (#720, ADR-0130): traffic
  recorded today stays protected against a later quantum computer. A peer
  without it (a member on an older devstack) gets X25519 as before, so mixed
  pools keep working. *ring*, which rustls deprecated, is no longer built;
  ureq is at 3.6. Building devstack from source needs a C compiler on every
  platform (aws-lc); the archives are about 0.5 to 0.8 MB larger.
- Linux: a service's memory without a usable cgroup costs the daemon far
  less (#636). The exact proportional set (`smaps_rollup`, which walks every
  mapping of a process: about 12 ms for a .NET service of 0.9 GB, 68 ms for
  a lane with .NET, Node and Chrome) is read at most every 30 seconds per
  process instead of every two; in between devstack takes the resident set
  less the part the process shared at the last exact reading. A new process
  is read exactly first (ADR-0119, addendum 2026-12-14).
- A 502 of a service's proxy, of a static site's `forward` and of a shared
  lane's link says which way the request went and why (#722): the error with
  its causes and the I/O error's kind (`ConnectionReset`, `BrokenPipe`, ...),
  and whether it failed on a kept connection (idle how long; not sent again
  because it has a body), on a new one, or on a new one after a kept one
  failed. The daemon's log records the proxy's 502s (`upstream_error`: at
  most one line per service and port every 10 s, with the number left out;
  the request's path stays in the local log and never goes to telemetry), a
  static site's log each failed forward. A request through a public link
  gets a short text instead (`The service is not available right now.`, for
  a 502 and a 503 alike): its visitors learn nothing of the inside.
- A secret in the keychain is bound to the projects that may use it (#653,
  ADR-0131): `devstack secret set <path>` binds it to the repository of the
  current directory (its `origin`, so every worktree and lane of it; without
  an `origin` the main working tree's path), `--for <origin|dir>` adds more
  projects (repeatable), `--any` lets every project use it. A start of
  another repository's stack that names the secret fails with
  `refused (keychain)` and a message naming the path and this project. The
  binding changes only together with the value: set it again.
  **Breaking:** a secret set before this release is bound to no project and
  is refused until you set it again with `devstack secret set <path>` in
  its repository; `devstack secret list` shows such a secret as "set, not
  bound to a project". The `env` provider and `exec:` helpers are not
  affected.

### Fixed

- `devstack pool placement` and the MCP `placement` ask the pool for what
  the lane's stack file declares it needs (`[lanes.need]`, raised by its
  profile's `need`), GPUs included (#728). They sent no need at all, so a
  node without a GPU was listed as able to take a lane whose profile needs
  one. They take `--profile` (MCP `profile`), else the profile the lane
  runs with; a node without a fitting GPU now says `cannot take it: offers
  no GPU with 14.0 GiB or more, the lane asks for 1`. `devstack up --on
  pool` was not affected: its lease carries the need, and both the
  coordinator and the node refuse a node without such a GPU; its refusal
  when no node has one now names the GPUs too.

- `devstack secret set` with a value piped from Windows PowerShell 5.1
  kept the byte order mark PowerShell puts in front, as the first
  character of the secret (#653).

- A file the pool keeps and changes that cannot be read is no longer
  written over by the next change (#708). The coordinator's MCP upstreams
  (`upstreams.json`) and skill sets (`skills.json`) took such a file for an
  empty list, and an admin's next change saved over it: every other entry,
  an upstream's client secret with it, was gone. Now the change is refused
  with the file's path (*repair or remove it*), as the deploy targets'
  already was; the listings show none meanwhile. The same holds for the
  coordinator's provisioned machines (`machines.json`: the coordinator does
  not start on one it cannot read, instead of forgetting every machine it
  made), a node's ledger of a lane's Compose projects (the lane does not
  start), and a hub's skill settings (`skills.json` in the hub's state: a
  sync installs and removes nothing and names the file on the Skills page,
  where it wrote over the user's decisions before).

## [0.59.0] - 2026-12-11

A pool can now deploy: a member deploys the pushed HEAD of a tree to an
environment of its stack file (`devstack deploy to staging`, the stack
page's *Deploy* card, or the agent's `deploy` tool) through a deploy target
the pool names and grants, sees its log, rolls back, and a held deployment
waits for a person's confirmation, never an agent's. devstack carries the
request; the target builds and runs, and `devstack node deploy-target` puts
one in front of a pipeline you have (ADR-0128). Fixed: a daemon started
without its lanes file no longer removes every lane's volumes, `lane prune`
finds a stopped gone lane's volumes, and the findings of this release's
reviews.

### Added

- The stack file can declare environments a pushed commit is deployed to
  (`[environments.<name>]`: the deployment's Compose files, `keep`, `entry`,
  `health`, `confirm`, `hold_if_changed`). It names what runs, never a host,
  secret or grant, so a public repository can carry it (#701). A file that
  declares one wants `requires = "0.59.0"`.
- A pool's coordinator keeps deploy targets and grants: an admin names a
  target (an HTTP service the hosting runs, called with a bearer token the
  coordinator keeps) for a repository and its environments, and grants
  members or tags environments and branch patterns, none by default. It
  carries a member's deploy of a pushed commit, the deployments, their
  logs, a confirmation of a held one and a rollback to the target, and
  audits each. The target's API is in docs/pool.md, "Deploy targets" (#701).
- `devstack deploy to <env>` deploys the tree's pushed HEAD to an
  environment of its stack file through the deploy target a pool grants for
  its repository, and follows the log; `deploy status`, `logs`, `confirm`
  (a held one, by a person on a terminal only) and `rollback`. An admin sets
  a pool's targets with `devstack pool targets`. The MCP server offers
  `deploy`, `deploy_status`, `deploy_logs` and `rollback`, and no tool that
  confirms (#701).
- A stack's page has a *Deploy* card: what the main tree (or a worktree)
  would deploy, the environments a pool grants for its repository with their
  last deployments and logs, and Deploy, Confirm (a held one) and Roll back.
  The pool's *Admin* tab lists the deploy targets and their grants, to add,
  change or remove. The pool's event stream has a `deploy` part (#701).
- `devstack node deploy-target --config <file>`: a deploy target in front of
  a pipeline that exists already. Per environment it runs your command with
  the commit, branch and environment, one at a time, holds where `confirm`
  says so, rolls back by running it with the earlier commit, and keeps its
  deployments and logs (docs/pool.md, "A deploy target in front of your
  pipeline"; ADR-0128, #701).

### Fixed

- `devstack lane prune` finds the volumes of a gone lane that was stopped
  before its worktree was removed: it no longer looks for them with
  `docker compose ls`, which lists no project without containers, but in a
  ledger of the lanes' Compose projects the daemon keeps. A removal that
  failed while a gone lane was forgotten (Docker not running) is tried again
  at the next daemon start and by `lane prune`, and `lane list` names what
  is left. `lane prune` runs without a daemon too, for what gone lanes left
  on this machine; `lane stop` names the volumes it keeps and `lane reset`
  as the way to throw them away (ADR-0038, amended). A gone lane that had
  only volumes left before this release is not found: `docker volume ls
  --filter label=com.docker.compose.project=<project>-<lane>` lists them.
- Removing a lane's data (a gone lane, `lane reset`, a profile with fresh
  data) reports a volume that another container still uses instead of
  saying it went: Compose ends `down --volumes` with success while such a
  volume stays.
- A daemon that starts without its lanes file, or whose `git worktree
  list` fails once, no longer removes the volumes of every lane: what gone
  lanes left is tried again only when both say which lanes there are.
- Deploy targets (found in this release's reviews): a branch name a shell or
  a batch file would run as code (`&`, `|`, `%`, `$`, quotes) is refused,
  and a member's name reaches the target's command as plain text;
  `deploy-targets.json` and `upstreams.json` are readable by the
  coordinator's user only; a target URL with userinfo is refused; a targets
  file that cannot be read is not written over. `devstack node
  deploy-target` runs an environment's deployments in the order they came,
  runs a held one once however many confirm it, and does not start over a
  state file it cannot read. The dashboard deploys the commit the person
  confirmed and keeps a target's name when it is edited.
- serde_json 1.0.157 (RUSTSEC-2026-0649, -0650, -0659).
- A link to a lane opens its stack in the sidebar when it was folded, so the
  highlighted lane is in sight. A stack folded again while the lane shows
  stays folded across its tabs.

## [0.58.0] - 2026-12-03

The sidebar's dots say live what every tree of every stack does: the hub
now reports each tree's state, a candidate held for promote shows yellow, a
failed or unhealthy service red, and a stack's `main` is no longer guessed
green while only a lane runs. `devstack check --compose` warns about a
build context a pool node would refuse, and `devstack up --on` refuses such
a lane before the lease. The Skills page says what a tool hook sends and
what limits it; a stack tile's attention line opens its tree. Fixed: a
lane's failed start was the main tree's in the hub's attention items.

### Added

- **A build context a pool node would refuse shows before a lane goes
  there** (#685, ADR-0127). `devstack check --compose` measures each Compose
  group's build contexts as a node copies them (whole, `.dockerignore` not
  applied) and warns when they are over its limits (2 GiB, 200,000
  entries), with a note at four fifths; `devstack up --on` refuses such a
  lane before the lease, with the node's words, leaving out a group the
  lane's profile skips whole, as the node does. Both need Docker on this
  machine.
- **The Skills page says what a tool hook sends** (#682): in a skill's
  detail and the flow's tooltip, the fields that go to the upstream's tool,
  where its answer goes, and that the upstream's allowlist limits the tools
  it reaches, with a link to the MCP upstreams page.
- **The hub's summary has each tree's state.** `GET /hub/summary` and the
  `summary` event on `/hub/events` carry `trees`: the main tree and every
  started lane, with its services ready of all, whether one starts, its
  jobs, and `active`, whether it runs something of its own (the main
  tree's services kept for its lanes do not count while a lane runs).
- **An attention line on a stack's tile opens its tree**: the lane it names,
  or the main tree.

### Fixed

- **The sidebar's dots say what every tree does, live.** A lane whose
  candidate is held for promote shows yellow, a failed service or build
  red, in every stack, not only the one shown (a tree with Compose
  containers only goes by its containers). A stack's `main` no longer
  shows green while its daemon runs only for a lane, until the stack was
  opened, nor keeps the state it had when it was last shown.
- **A lane's failed start or move is the lane's in the hub's attention
  items**, not the main tree's.
- **An unhealthy service needs attention**: the hub lists it (the mark's
  dot, the tray, the start page), and the sidebar's dot is red whether its
  tree is shown or not. A service the user stopped, or one held back by
  another's failure, no longer turns the shown tree's dot red.
- **The wordmark in the dashboard's top bar** is larger and centred on the
  mark, as the brand's lockup draws it.

## [0.57.0] - 2026-12-02

A pool skill's hook can call a tool of an upstream you accepted, on every
prompt, at the end of each answer and at a session's end, so a routine
such as a session's timer runs without a hook each member enters by hand;
only the event, the session, the agent, the repository (without
credentials), the model and the effort go out. A lane on a pool node builds
its Compose services again on restart, `rebuild` and `restart_on`, from a
copy of the checked build context. A container reaches a native service of
its tree through `DEVSTACK_SERVICES_HOST` and `DEVSTACK_SERVICE_<NAME>_PORT`,
and `{bind}` is where that service listens. Fixed: `up --profile` with
another profile no longer runs a started lane with its old one without a
word.

### Added

- **A skill's hook can call a tool of its upstream** (#672, ADR-0094
  addendum 2026-12-02). In `hooks.toml`, `tool = "<name>"` with `upstream`
  instead of `context`: on every `session-start`, `prompt-submit`, `stop`
  or `session-end`, `devstack hook` calls that tool through the running hub
  under the member's login, with `{event, session, agent, repo, model,
  effort}` and never the prompt, the transcript or a local path; what it
  answers on a start or a prompt goes into the context. A routine that must
  act on every prompt or answer (a session's timer) no longer needs a
  command hook each member enters by hand. The new event `stop` (Claude
  Code's and Codex's `Stop`, the end of each answer) takes tool hooks only;
  the hub writes its entry where a skill has one. The Skills page's flow
  shows such hooks (*An answer ends*), and `devstack doctor` says when they
  stay silent because the hub does not run. A hub before this release
  leaves out all hooks of a skill with a `tool` on an older event: give
  tool hooks a skill of their own until members updated, and update the
  pool's coordinator first. From this release a hub leaves out only a hook
  with a key it does not know yet, the skill's other hooks stay.
- **A lane on a node builds its Compose services again on restart** (#665,
  ADR-0123 addendum 2026-12-02). As on your machine since 0.56.0, a
  container with a `build` section is built before it restarts (with
  Docker's build cache), `rebuild` builds it without the cache, and a
  group's rebuild builds its built containers; then the container is
  created anew, and a failed build leaves the running one. The node reads
  the lane's Compose files again for it and checks them as at the lane's
  start, copies each build context it checked into a place of its own and
  builds that copy (at the lane's start too), without a network (unless the
  node's is `lan`), without privileges, under the member's image name. A
  context that is a symlink, a Dockerfile or `.dockerignore` that is one,
  and a context larger than 2 GiB or 200,000 entries are refused (the copy
  takes the whole context, `.dockerignore` does not shrink it); a symlink
  inside a context is copied as a link. `restart_on` of a container works in
  a lane on a node too: the lane's daemon asks the node through a file in
  its `.devstack/`, the node restarts (and builds) only the lane's own
  containers, at most one round of them every 30 seconds (a change within
  that waits for the next round), removes the image a build replaced, and
  the lane's events say how it went. The dashboard
  shows **Rebuild** for such a container. A container's `rebuild` needs
  devstack 0.57.0 on the node: update the pool's nodes; an older one
  refuses it as before.
- **A container reaches a native service of its tree** (#660, ADR-0125).
  Every `docker compose` call and every `exec` step gets
  `DEVSTACK_SERVICE_<NAME>_PORT` (the native service's port in this tree,
  moved in a lane) and `DEVSTACK_SERVICES_HOST` (`host.docker.internal`; on
  a pool node the lane container's name). The new placeholder `{bind}` is
  where the native service listens so the containers reach it: `127.0.0.1`
  on Windows and macOS, the Docker bridge's gateway on Linux (in a stack
  with a native service with a port, devstack's overlay gives the
  containers `host.docker.internal` there, except one with `network_mode:
  host`, `service:…` or `container:…`; devstack's proxy and front there
  take only this tree's containers, a `proxy = false` service anyone who
  reaches the gateway, so use a host firewall), `0.0.0.0` in
  a lane container on a node, where every container on the lane's networks
  reaches it and no other lane does. Write
  `http://${DEVSTACK_SERVICES_HOST:-host.docker.internal}:${DEVSTACK_SERVICE_MOCK_PORT:-5211}`
  in the Compose file and `ASPNETCORE_URLS = "http://{bind}:{port}"` for the
  service; `devstack check` warns about a literal
  `host.docker.internal:<port>` of a native service. A file that uses
  `{bind}` wants `requires = "0.57.0"`.

### Fixed

- **`up --profile` no longer runs a started lane with its old profile
  without a word** (#674). A lane stopped with `devstack down` keeps its
  lease on a node and the profile it started with; `up --profile <other>`
  (with `--on`, or without it, here or on a node) came back healthy with
  the old profile. It is now refused, as a lane on this machine always was:
  "lane `<x>` runs with the profile `<p>`: `devstack lane stop <x>` first".
  `--gpus` other than the lease's is refused the same way.

## [0.56.0] - 2026-12-01

Profiles build on each other: `extends` takes a base's `skip`, `env` and
service overrides, `unskip` brings back what a base leaves out. A profile
can cap single containers (`limits`, cores and memory) for comparisons
under equal conditions, on this machine and on pool nodes, and `devstack
top` and the dashboard show the cap beside the usage. A Compose service
built from a Dockerfile is built again before it restarts, so a source
change reaches its container; Rebuild builds it without the cache. Fixed:
the dashboard's wordmark, and a stopped `main` that showed green in the
sidebar while its lanes ran.

### Added

- **Profiles can extend each other** (#661). `[profiles.<name>] extends =
  "<base>"` (or a list, applied left to right) takes a base's `skip`, `env`,
  service overrides and the rest, and the profile names only what differs:
  `env` and service tables merge key by key, single values are the last one
  given, `skip` is the union. `unskip = [...]` brings back what a base
  skips, also one container of a group the base skips as a whole. A
  profile that changes a service's `kind` takes nothing of the base's old
  kind (`run`, `build`, ...). A missing base or a circle is an error of
  `devstack check`. Needs `requires = "0.56.0"`.
- **A profile caps single containers** (#666), for a comparison under equal
  conditions: `[profiles.load-a.limits] "compose.app.db" = { cpus = 4,
  memory = "8G" }` gives that container Compose's
  `deploy.resources.limits` when the tree starts with the profile, on this
  machine and in a lane on a node (where the node's own limit holds if it
  is tighter). `extends` passes limits on; `devstack top` and the
  dashboard's usage show the limit beside what the container uses. Needs
  `requires = "0.56.0"`.

### Changed

- **A Compose service with a `build:` section is built again before it
  restarts (#662).** `restart_on`, `devstack restart compose.<group>.<svc>`
  and the dashboard's restart run `docker compose build` (with Docker's build
  cache) and replace the container with one from the new image; before, they
  restarted the container from its first image, and a source change never
  reached it. `devstack restart --rebuild`, the group's Rebuild and the
  container's new Rebuild in the dashboard build without the cache. A failed
  build leaves the running container. For an existing stack file: a
  `restart_on` on such a service now builds before it restarts; nothing to
  change. Name the files the image is built from in `restart_on`, devstack
  does not watch a build context. A container that is not there (a profile
  skips it, `down` removed it) is not brought up by a change. In a lane a
  service with both `image:` and `build:` builds an image of the lane's own
  (`<project>-<lane>-<service>`), so its build never tags the main tree's.
  In a lane on a node the node restarts the container from its image as
  before and refuses `rebuild`.

### Fixed

- **The dashboard's top bar shows the wordmark as drawn.** `dev` is at 55 %
  opacity there now, as in the logo files, and the tracking matches them.
- **A stopped `main` no longer shows green in the sidebar while its lanes
  run.** A `singleton` service that the main tree's stop keeps running for
  its lanes counted there as the main tree running, with its `main ports`
  pill; the header and the stack page already said "not running". The
  sidebar now takes the same answer.

## [0.55.1] - 2026-11-30

Fixed: an MCP upstream whose server rotates its refresh tokens (each works
once) no longer logs out on its own when several agent sessions call it at
the same moment; the hub refreshes one at a time and logs a real logout with
its reason.

### Fixed

- **An MCP upstream that rotates its refresh tokens no longer logs out on
  its own.** Calls through the hub at the same moment (several agent
  sessions, a tool list at a session's start) each refreshed an expired
  login with the same refresh token. A server that takes each refresh token
  once refused the second, and the hub took that for a dead login: it
  dropped the login, the new tokens of the first call with it, and the
  upstream said "not logged in". The hub now refreshes one at a time per
  upstream, a call that waited takes the token just refreshed, and only a
  refusal of the token still stored logs out, written to the hub's log as
  `upstream_logged_out` with the reason.

## [0.55.0] - 2026-11-30

Real secrets of development no longer go into env files: a service's `env`
names where a value is (`{ secret = "partner/sandbox/api-key" }`), and devstack
sets it in that process only, from this machine's keychain
(`devstack secret set`), the environment, or a helper of your secret manager.
A dev server whose first build fails says so at once, with the compiler's
line, and what waits for it says why. devstack has a new mark. Fixed: a second
browser can be paired when the dashboard app is installed; a Compose group no
longer claims the ports of services it does not start; a port held only for a
moment no longer fails a service's start.

### Added

- **Secret references in a service's `env`** (#517, ADR-0121). `KEY = {
  secret = "partner/sandbox/api-key" }` names where a value is; the daemon
  resolves it when it starts the service and sets it in that process's
  environment only, never in a file, a log, `status`, `devstack env`, the API,
  the MCP or the dashboard. Providers: this machine's keychain (the default;
  `devstack secret set|rm|list`), the environment (`env`,
  `DEVSTACK_SECRET_<PATH>`), or a helper `devstack-secret-<name>` on `PATH`
  (`exec:<name>`, JSON on stdin and stdout); `[stack] secrets` sets the
  default. A secret that does not resolve fails the start with the reference
  and the provider. A lane whose stack file has references runs on this
  machine only. The `env` provider's variables leave the daemon's environment
  when it starts, so no service inherits them; `devstack secret set` reads
  the value without echo. Needs `requires = "0.55.0"`.

- **A dev server's failed first build shows while it starts** (#635,
  ADR-0120). `devstack status`, the dashboard and the MCP say `starting:
  first build failed: <the compiler's line>` instead of a plain `starting`
  for the whole health timeout; the dev server keeps waiting for a save that
  fixes it. A service that comes `after` it says what it waits for
  (`waiting for web: its first build failed`; `ServiceView.waiting_for`, the
  stream event `waiting`), and a start that times out names the build error
  instead of "Connection refused". `tsc --watch` is recognised from its first
  line, so its error lines show for the first build too.

### Changed

- **A new mark: a plate over two layers** (#647). The favicon, the app
  icons, the dashboard's top bar, the tray icon (its plate in the state's
  colour) and the macOS menu bar template; `docs/brand/` holds the mark and
  the wordmark.
- **Dependencies:** `notify` 9 and `jiff` 1.0 among this release's updates.
- **Stack file breaks** are allowed again when they give the lasting
  solution (ADR-0023, amended 2026-11-26): named in the changelog with what
  to do, without `version = 2`.

### Fixed

- **A second browser can be paired when the dashboard app is installed.**
  `devstack ui` pairs the installed app before the default browser, and every
  hint said to run `devstack ui` again, which paired the app again; the
  console printed the link the app had already spent. The page of a browser
  that is not paired, the hub's answer to a spent link and a "not paired"
  toast now name `devstack ui --print` and `--browser <name>`; the console no
  longer prints a link a browser or the app has spent, only one handed to the
  default browser, which may not have come up. `--help` names the installed
  app among the defaults.
- **A Compose group claims only the ports of the services it starts** (#641).
  The port check of `up` and `doctor`, and the claims in the stack registry,
  counted the host ports of every service in the group's files, also of one
  the group's `services` leaves out or the tree's profile skips: a reverse
  proxy on 80/443 in a deployment file blocked the start beside another stack
  on 80/443. A stale claim goes with the next start.
- **A service's fixed port taken only for a moment no longer fails its
  start** (#639). The proxy in front of a service checked that the port was
  free and then bound it; something that held it in between, even for a
  moment (another program's check that binds it), failed the service with
  "Address already in use". It now binds as the front of a dev server
  already did: tried again for up to 10 s, then the port's holder is named.

## [0.54.0] - 2026-11-26

A service's memory is what its processes own: shared pages such as the .NET
runtime's no longer count again with every process, and the dashboard and a
lane's need for the pool name what the builds take. main shows as stopped
when only what serves its lanes runs. "Add a stack" clones with your Git
client. `prepare` runs in the main tree too, when its inputs changed: a
merge that brought new packages no longer leaves the dev server on the old
`node_modules` (the first start after the update runs it once). Fixed: a
change saved while a lane's dev server starts reaches it; a directory
renamed or removed in a worktree goes from the lane's copy; a stopped stack
no longer shows the memory of its containers.

### Added

- **"Add a stack" clones with your Git client** (ADR-0046, amendment
  2026-11-24). Below the folder field: "Not cloned yet? Clone it with
  [GitHub Desktop] · Manage programs…", the Git clients checked in the path
  menu's programs. Paste a repository's `https://` address instead of a
  folder, and its clone dialog opens with it filled in; then paste the
  folder it was cloned to. New: `POST /hub/clone`; an address with a query
  or fragment, also percent-encoded, is refused.

### Changed

- **A service's memory is what its processes own** (ADR-0119). Shared
  pages, such as the .NET runtime's, no longer count again with every
  process of a tree: Linux takes the proportional set (`Pss`) instead of the
  resident set, and a cgroup's `memory.current` without the file cache the
  kernel may drop; Windows the private working set (the whole one on a
  Windows before 10 21H2, which lacks it); macOS the physical footprint. The numbers in the dashboard, `devstack top` and a lane's
  need for the pool are lower, for a .NET stack by about a third.
- **The dashboard names the builds' memory** (ADR-0119). The lane card says
  "of it builds …", and the overview lists *Builds* below the groups: the
  build servers stay after a build so the next one is fast, and were in the
  lane's number but in no group.
- **A lane's need for the pool names its builds** (ADR-0119). The lease
  step says "… memory (of it builds …)" and `remote_lane_need` in
  `daemon.log` logs `builds`: the most the lane's build job took, as its
  daemon measured it (a node asks each lane's daemon and reads at most
  1 MiB of its answer). Placement still takes
  the whole memory; a node before this release sends no part.
- **main is stopped when only what serves its lanes runs** (ADR-0119). A
  `singleton` the stop of main keeps for running lanes, and what it comes
  `after`, no longer shows main as running with a Stop button; the stop says
  what keeps running, and for which lanes. A service's view says
  `kept_for_lanes`.
- **`prepare` runs in the main tree too** (#630). Before a service starts
  there (`up`, `start`, `restart`), its `prepare` runs in place when the
  files of its `inputs` changed since it last ran there, or a directory of
  its `outputs` is gone; the first start after this release runs it once.
  A merge that brought new packages no longer leaves the dev server on the
  old `node_modules`. The running instance is stopped first, so `npm ci`
  can replace the files Windows keeps locked, and so are other running
  services with the same `outputs` (they start again after it); a start
  that would prepare under such a service is refused and says so. A failing
  `prepare` stops the start with its tail. A `prepare` that rewrites its own
  inputs (`npm install` and the lockfile) is not due again. While a service
  runs, here or in a lane, a change to its `inputs` is a notice naming
  `devstack restart` (gone when it stops); `restart_on` with the
  lockfile makes it happen on every change. The main tree still does not use
  the store (ADR-0062, amendment 2026-11-26).

### Fixed

- **A directory renamed or removed in a worktree goes from the lane's copy**
  (#628). The copy removed the files but kept their directories, empty: a
  service that reads one folder per entry saw a phantom one. Now a directory
  the removal leaves empty, and the worktree no longer has, goes too; one
  that holds anything else (a build's output) stays. The same holds for a
  lane on a node and for the snapshot builds run in. Empty directories a
  copy kept before this release stay until the copy is made anew.
- **A change saved while a lane's dev server starts reaches it** (#631).
  The lane's copy took the worktree's changes only once a service running
  from it was ready; a dev server whose first build failed on a half-made
  change never got the save that completed it, and stayed `starting` until
  its health timeout (300 s), with the services after it waiting. Now a
  service that is still starting counts too, here and on a node. The notice
  about changed `prepare` inputs (#630) also comes while it starts.
- **A stopped stack no longer shows the memory of its containers.** When
  the last container stopped, the daemon kept its last load, so a group and
  the lane card showed gigabytes after `down` (and the lane's estimate for
  the pool counted them) until the next container started. Now every
  stopped container is idle at the next round, the last one too.

## [0.53.0] - 2026-11-23

The dashboard pushes a branch that is ahead of its upstream, and the start
page shows how far each stack is. `devstack lane list` (and the MCP's
`lanes`) says which lanes are done, merged or squashed into the base with
nothing keeping them, with the commands that remove them. The path menu's
programs show their own icons, and the stacks list says when its order has
gone stale. Fixed: a long-running job no longer reads as "starting"; a
lane's copy is visible to tools such as Tailwind's scanner again; a lane on
a node whose port is held on this machine says so in `status` and the
dashboard; a service of a node lane on port 7600 starts; a node frees the
disk of a lane's expired data; a Windows login over a public link stays
with its visitor; `doctor` names a port shift.

### Added

- **`devstack lane list` says which lanes are done** (#606, ADR-0118). A
  column `DONE` per lane: `merged` or `squashed <sha>` when its work is on
  the base branch (`origin/HEAD` as last fetched; squash merges are found by
  the content of the files the lane changed) and nothing keeps it, with the
  commands that remove it in their order; `dirty` (uncommitted changes),
  `busy` (the lane runs, or a process has its folder or command line in the
  worktree, which on Windows stops `git worktree remove` half way) or
  `open`. The MCP tool `lanes` says the same. devstack removes nothing
  itself.

- **The dashboard pushes a branch that is ahead of its upstream.** The
  `↑n` in a lane's header is now a button: a click asks, then the hub runs
  `git push` to the branch's own upstream. It pushes only a branch that is
  ahead and not behind, never forces, and never asks for credentials; git's
  message (a refused push, a hook) shows in a dialog. The start page shows the
  same `↑n ↓m` for each stack's main working tree, on the tile and in the
  list, and the command palette has "Push <branch>".
- **The programs in the path menu show their own icons.** VS Code, Zed,
  GitHub Desktop, Claude, Windows Terminal and the others are shown with the
  icon Windows shows for them, in the menu, in "Manage programs…" and on the
  favourites' buttons, instead of one icon per kind. The hub reads the icon
  from the program installed on the machine; devstack ships no logos. On
  macOS and Linux, and for a program without an icon, the kind's icon stays.

### Changed

- **The dashboard says when the order of the stacks has gone stale.** "Last
  opened first" and "Last edited first" are a snapshot taken when the page
  loads or the order is chosen, so a new commit or an opened stack moved
  nothing, and only choosing the order again or reloading showed it. Now,
  when the order would change, the sidebar's heading and the start page
  show a button ("Update order") that takes the snapshot anew; nothing
  moves until it is clicked. A newer commit that keeps the order shows
  nothing.

### Fixed

- **Findings of the reviews before 0.53.0.**
  - A public link no longer lets one visitor inherit another's Windows
    login (Negotiate/NTLM): `cloudflared` carries many visitors on one
    connection, so a connection that came through Cloudflare binds no
    login in the link router, the service proxy and a static forward.
    Such a login over a public link fails, as before 0.52.0.
  - `lane list` and the MCP's `lanes`: a lane without a commit of its own
    is `new`, not done; a folder or branch name with characters a shell
    reads gets no command to remove it; the process table is read only
    when a lane needs it; git runs there without writing the index.
  - The dashboard shows a lane-on-a-node's port held on this machine
    (#615) from the start, not only after a later change; a lane's state
    is read at most 8 MiB.
  - `status` and the MCP's `lanes` print no control characters a lane's
    names, states or reasons carry.
  - A pool node removes a lane's leftovers as root in the folders no
    lease or kept slot uses too, moves what it cannot remove aside once
    (`.left-<name>`), names files left as well as folders, and runs its
    helper container with only the capabilities removing takes.
  - Member names stored before 0.52.0 are filtered as they are read.
  - The dashboard's push says why the remote refused, and a tag named
    like the branch no longer hides the branch's state.
  - The start page keeps the main tree's figures while it starts; an
    admin is told of a machine that asked again too soon once the pause
    is over.
- **A pool node frees the disk of a lane's expired data** (#621). What a
  lane's containers wrote into its folder as root (Docker makes a missing
  bind mount's folder that way) the node agent could not delete: the slot
  stayed, was "removed" again every ten minutes with a log line, and its
  disk was never freed. The agent now removes such files in a short-lived
  container; what is left even so is said once and no longer counted as
  kept. Needs the node's devstack updated.
- **A service of a lane on a node whose port is 7600 starts** (#619). The
  lane's daemon listened on 7600 in its container, so a service the lane's
  offset moved onto 7600 (a dev server on 4200 at offset 3400) failed with
  "port 7600 is already in use", though nothing on the node held it. The
  node agent now gives the daemon a port none of the lane's own; a lane
  started before keeps 7600 until it starts again. Needs the node's
  devstack updated.
- **`devstack status` says when a lane on a node is not reachable on one of
  its ports here** (#615). When something else on this machine holds a
  port the lane forwards (a container of another stack), requests to it
  reach that instead; `lane list` warned, but `status` (CLI and MCP) and
  the dashboard showed the service or container behind it as healthy.
  `status` now names the port and why above the table and marks the member
  `not forwarded here`, the dashboard shows "not reachable from here" on
  its row, and the lane's `/v1/stack` carries `not_forwarded_here`.
- **`devstack doctor` names a stack's port shift and checks the ports
  `devstack up` would check.** It said "ports: free" for a stack shifted
  +2000 while another stack ran on one of its Compose host ports. It then
  offered `devstack up --shift none`, which was refused, and the stack
  stayed down. It checked only the services' ports, without the shift.
  Now, while the stack is down, doctor makes the same check as `up`: the
  services' and the containers' host ports at the stack's shift, the other
  stacks' claims, and what holds a port now. It warns with who holds a
  port. For a shifted stack, doctor names the shift, says that it sticks,
  and says whether `--shift none` would start now or which stack or
  program holds which port. `devstack status`, the MCP `status` and the
  note `up --shift` prints say the same instead of always offering
  `--shift none`.

- **Tailwind (and any tool that reads `.gitignore` files) sees a lane's
  sources again** (#613). Since 0.50.0 the state folder `.devstack/`
  ignored itself with a `.gitignore` of `*`; a lane runs from a copy
  beneath it, here and on a pool node, and `*` matched every file of the
  copy for a tool walking it from inside: Tailwind v4's scanner found no
  source and emitted no utility class from the app's own files. The file
  is `/*` now (git still ignores the whole folder), and the one an
  earlier devstack wrote is replaced at the next start.

- **A long-running job no longer reads as "starting" for its whole run**
  (#611). In a stack's overview a job that runs is in a state of its own
  ("running as a job"), counted neither as healthy nor as starting, with
  its own filter. On the start page a stack with a running job is
  "Running · 1 job" instead of "Starting", and a stack whose main tree is
  stopped while a lane runs shows the lanes' services ("Services in
  lanes 1/4") instead of 0/4. The hub's summary (`GET /hub/summary`, the
  `summary` event) carries `jobs`, `lane_ready` and `lane_total` for it;
  a running job no longer makes a stack `starting`.

## [0.52.0] - 2026-11-21

A shared machine keeps the GPUs its owner wants: the share switch takes a
GPU cap, and a GPU the owner is using is not offered. A lane on a node
shows its GPUs on its card and usage page, and the machines table says
what GPUs a machine offers. Admins see a machine that switched sharing on
and waits for their grant, in the Admin tab with a Grant button and on the
desktop. Fixed: a Windows login (NTLM, Negotiate) through the service
proxy, a static forward or a public link stays with its visitor, for the
handshake and after it, and never reaches another visitor; on Linux a
file written right after its new folder makes its candidate; installing
devstack in WSL leaves the Windows hub alone; a job that still runs is not
counted as healthy in the dashboard; the hub's scripts in a WSL
distribution find devstack where `install.sh` puts it.

### Added

- **A shared machine keeps the GPUs its owner wants.** The share switch
  takes a GPU cap (`max_gpus`, the agent's `--max-gpus`): the most GPUs
  other members' lanes hold here, `0` none; a lane gets any free GPU that
  fits, as long as the cap allows. A GPU whose memory is more than a
  quarter used by processes on the machine is not offered either; the
  pool shows it as "in use on the machine" (ADR-0115).
- **A lane shows its GPUs.** A lane on a node that holds GPUs gets a GPU
  tile on its card and usage page: load, its last ten minutes, and memory
  used, measured by the node. The machines table's "Shares" column says the
  GPUs a machine offers (`· 1 GPU free`).
- **Admins see a machine that asks to run lanes.** A member that switches
  sharing on waits for an admin's grant; the admins saw nothing of it. It
  shows under Admin in the pool area now ("Asks to run lanes", with what it
  offers and a Grant button), counts in the pool's badge, is marked in
  Machines, and an admin's hub notifies the desktop when one starts asking
  (`machine_asks`, on by default; at most once in half an hour per
  machine). Another member entry with the same address, or a similar name
  such as `<name>-wsl`, is pointed out with its id (a name is not checked).
  A machine's name keeps no invisible characters (bidi overrides,
  zero-width marks) (ADR-0116, #599).

### Fixed

- **Sharing on Windows finds devstack installed as the setup says.** The
  hub ran its scripts in the WSL distribution with `wsl.exe … -- sh -c`,
  which hands them to the distribution's shell first: that shell expanded
  them before `sh` ran, so the setup's check looked for devstack without
  `~/.local/bin`, where `install.sh` puts it, and said "devstack is not
  installed in the distribution" right after the install. The hub runs
  them with `--exec` now, as written (#597). Until this release, a link
  helps: `ln -sf /root/.local/bin/devstack /usr/local/bin/devstack` in the
  distribution as root.
- **A job that still runs is not counted as healthy in the dashboard.** The
  overview's "healthy" count, its filter and a job's shortcut card put a
  running job (a migration) there; it counts as starting now until it
  completed, as the daemon and the hub's summary count it (#591).
- **On Linux, a file written right after its new folder makes its
  candidate.** inotify watches a new folder only after the watcher handled
  its event, and the watcher listed the folder before that: a file written
  in between was in neither, and its change went unseen until the next
  edit. The new folder is listed once more after its watch is in place
  (#587).
- **Installing devstack in WSL no longer tries to restart the Windows hub.**
  With mirrored networking the hub on Windows answers on the port inside
  the distribution; `install.sh` took it for its own and ended with "port
  4250 answers, but not as your devstack hub". It restarts a hub only when
  that hub proves it is this user's, as `hub start` checks it, and so does
  `install.ps1`. The setup's command for the distribution installs without
  a hub there (`DEVSTACK_NO_HUB_INTEGRATION=1`): the one on Windows runs the
  node agent (#596).
- **A Windows login of one visitor no longer reaches the next.** The
  service proxy, a static service's `forward` and the public link router
  keep their connections to a service (#556, #559). A service that ties its
  login to the connection (Windows Negotiate or NTLM, Kestrel's and
  HTTP.sys's default) took the next visitor's request on such a connection
  as the first visitor's. A connection whose request or answer carries a
  Windows login (Negotiate, NTLM, Kerberos, CredSSP) now stays with the
  visitor's connection, for the handshake and what follows, and is never
  given to anyone else, as YARP does; it closes with the visitor's
  connection. A visitor's `Proxy-Authorization` no longer reaches the
  service (#569).

## [0.51.0] - 2026-11-19

Sharing a machine starts with a setup dialog: it says what sharing does,
checks what the node agent needs before anything is switched, gives the
command for each missing piece and starts the agent; the switch is green
only while the agent runs and the machine is granted. On a node, a lane can
no longer ask for GPUs through a CDI annotation. Fixed: switching sharing
off on Windows no longer wipes the node's state in WSL (the other members'
running lanes and the kept slots, since 0.50.0); a running job no longer
counts as ready on the start page nor as live in the build timeline; a
registry entry that does not read is no longer written over with only its
claims; a lane being forgotten no longer holds the main tree's `down`, and
a `down` no longer cuts its forget short; the MCP server says that it stays
in the tree it was started in.

### Changed

- **Sharing a machine starts with a setup dialog.** Switched on, the share
  switch no longer turns green at once and then says "Not ready yet": a
  dialog says what sharing does, checks what the node agent needs before
  anything is switched (`POST /hub/pool/share/check`), gives the command for
  each missing piece, and starts it; an admin can grant the machine as a
  node in the same step. The switch is green only while the agent runs and
  the machine is granted, amber with a link back into the dialog while
  something is missing. A check's command is copied without the words about
  where it runs (`fix_note`).

### Security

- **A lane on a node can no longer ask for GPUs through an annotation.** A
  Compose service's `annotations` with a `cdi.k8s.io/` or `nvidia.com/` key
  are refused on a node, as `runtime: nvidia` is: where Docker's default
  runtime is NVIDIA's in CDI mode, such an annotation handed a container
  every GPU, past the lane's GPU lease (ADR-0112). Other annotations stay
  allowed.
- **The share setup takes what the distribution prints as plain text.** The
  versions read in the WSL distribution reach the prompt for a coding agent
  cut to a short line of plain characters, and the command that installs
  devstack there fetches the install script of that release, not the
  newest one's.

### Fixed

- **A registry entry that does not read is no longer written over with only
  its claims.** An entry that stayed cut off after its retries, or held JSON
  that is no object, was taken for no entry: the daemon then wrote just its
  claims (or a shift just the shift) over it, the entry lost its id and name,
  dropped out of the stack list, and its ports no longer counted against
  another stack's lanes. Such a write is now an error and leaves the file as
  it is; only a registration, which names the whole stack (a daemon's
  start), writes it anew, and a running daemon does so with its shift before
  it writes its claims. An entry that is no JSON object is now said in the
  log, too (#570).
- **A running job is no longer counted as ready or live.** Since a job is
  `running` while it runs (#544), the hub's summary counted a stack whose
  migration still ran as ready on the start page; it now counts as starting
  until the job completed (#575). A job's build showed as live in the build
  timeline from its start, and stayed live when the job then failed; it is
  `running` while the job runs, live once it completed, and `failed` with
  its reason when the job failed (#571).
- **Switching sharing off no longer wipes the node's state on Windows.** Each
  stop of the node agent in WSL (sharing switched off while guests run, a
  changed cap, a crash, a hub update) removed its whole folder there: the
  other members' running lanes, the kept slots and the node's secret went
  with the membership's copy. Only the copy goes now (since 0.50.0).
- **An agent an earlier hub left running is no longer stopped for want of an
  answer.** A hub that started while the coordinator did not answer took the
  count of guests on this machine for none and stopped the agent with their
  lanes; not known now counts as some. The earlier hub's agent is dealt with
  once something was done about it, not at the first look, which a blocked
  check could cut short.
- **What `wsl.exe` prints in another language reads right.** Its output came
  as UTF-16 and was cut into lines one byte off, so letters beyond ASCII in
  the agent's last lines read as `�`; the hub asks it for UTF-8.
- **A `down` while a lane is being forgotten no longer cuts the forget
  short.** The daemon stops everything else at once and then waits up to ten
  minutes for the forget, instead of spending the 90 s its services have to
  stop on it and leaving the lane's containers and data half removed.
- **The setup dialog shows the check of the distribution chosen last.** A
  slower answer for the one chosen before no longer replaces it, and while a
  distribution is checked the findings of the previous one are not shown.
- **The MCP server no longer promises to follow an agent into a worktree.**
  It acts on the tree it was started in; its instructions and the `up` and
  `lanes` tools said that in a worktree every tool acts on its lane, so an
  agent that entered a worktree during the session (Claude Code's
  `EnterWorktree`) called `up` and got the main stack's `ready`. The texts
  now say so and point to `lane_start <lane>`, and `up` in the main working
  tree names the main stack and the lanes while there are any.
- **A lane whose worktree was removed no longer holds the main tree's
  `down`.** While the daemon forgot it (its containers and data removed,
  which can take a minute or two), the lane counted as started: `devstack
  down` in the main tree kept the containers and services that serve the
  lanes, and `devstack down --all` failed with "lane `x` is not started".
  Such a lane now counts as stopped, a daemon that stops lets the removal
  end first, and the MCP `lanes` tool says that it is being removed, as
  `devstack lane list` does.

## [0.50.0] - 2026-11-18

A machine of the pool can offer its GPU, and a lane can ask for one. The
share switch is back and makes the machine a node: on Linux the hub runs
the node agent, on Windows in a WSL2 distribution, which the hub checks and
helps set up. A node gives a lane exactly the GPUs it asked for and no
other lane (`[lanes.need] gpus`, or `--gpus` for one start), and the
dashboard shows each machine's GPUs and where a lane with a GPU can go. On
a node, `runtime: nvidia` is refused and a lane's Compose services may ask
for no GPU beyond the lane's. Lighter shortcut buttons. Fixed: `.devstack/`
no longer shows in `git status`, a pool joined on the command line shows
in the open join form. Takes a node agent of this release for the GPUs.

### Added

- **A start in the pool can ask for GPUs** (ADR-0114). `devstack up --on
  pool --gpus 1` (`1:12G`: each with 12 GiB or more), `devstack lane start
  --gpus`, the MCP tools' `gpus` and a choice beside the lane's start in
  the dashboard raise the lane's need for that start, without a change to
  the stack file; the coordinator places it only where so many GPUs are
  free. The dashboard's order of the nodes now counts a lane's GPU need,
  the stack file's included, and marks a machine without a fitting free
  GPU.
- **The share switch is back, and makes this machine a node** (ADR-0113,
  #171). On, the hub runs a node agent for the pool (sidebar, **Pool → This
  machine**): on Linux inside the hub, on Windows in a WSL2 distribution you
  name, with Docker Engine of its own and mirrored networking, so a Windows
  machine (and its NVIDIA GPU) can run other members' lanes. The machine
  stays one member of the pool. The hub checks the distribution and shows
  what is missing with the command for it, and a setup prompt for a coding
  agent; it changes nothing there itself. Off while others' lanes run, the
  agent takes no new lanes and ends with the last. An admin still grants the
  machine as a node. Not on macOS yet.
- **`devstack node agent --no-new-lanes` and `--membership <dir>`**: an
  agent that takes no new lanes (its report says it shares nothing), and
  one that serves a membership from another folder.

- **A lane on a node gets the GPUs it asked for, and no other lane does**
  (ADR-0112). A lane with `[lanes.need] gpus` holds that many of the node's
  free GPUs for as long as its lease lives; its container gets exactly
  those (`--gpus device=…`), so native services see them too, and a
  Compose service that asks for a GPU is given those. The pool area shows
  each GPU as free, held by a lane, or not offered. Takes a node agent of
  this release.

### Changed

- **A lane's Compose services on a node ask for no GPU beyond the lane's.**
  A service that reserves a GPU (`gpus`, or an `nvidia` device under
  `deploy`) in a lane without `[lanes.need] gpus`, or more GPUs than the
  lane holds, is refused on a node, naming the service; before, any lane
  could take every GPU of the node. On this machine nothing changes.
- **`runtime: nvidia` is refused on a node**, and every container of a
  lane there is told exactly its GPUs, or none, in
  `NVIDIA_VISIBLE_DEVICES`: the runtime with that variable (set by many
  CUDA images) handed a container every GPU of the node, past the lane's
  (a finding of the security review before 0.50.0). Ask for GPUs with
  `gpus` and `[lanes.need] gpus`.
- **Shortcut buttons are lighter and name the service** (#582): the open
  button carries the service's name without "Open", the port tag in the
  card's head goes (the address under the button shows it), and a card is
  as wide as its name needs, up to 340 px.

### Fixed

- **The share switch's agent, found in review before 0.50.0** (none of it
  released). The hub no longer reports the machine itself while its agent
  is replaced, and a node agent an earlier hub left running in WSL is
  ended, or kept without new lanes while others' lanes run, instead of
  running on unseen; turned off, the agent takes no new lanes even when a
  check fails, and a coordinator that does not answer for a moment no
  longer counts as "no lanes of others here" (which ended the agent under
  them). On Linux, stopping the agent no longer waits for a build of a
  lane; on Windows, a blocked switch checks the distribution once a minute
  (it kept WSL awake), the membership's copy leaves the distribution with
  the agent, and `wsl.exe`'s own messages read right. The share form keeps
  what is typed while the page reads the switch again; `--gpus` is
  forgotten with the lane's stop and carried over a daemon's restart; a
  node that takes no new lanes says so.
- **A machine's GPUs show beside its CPU and memory.** Where a lane
  starts, the pool's capacity and **This machine** gave a GPU at most as
  "1 GPU (0 %)" in a footnote, and only one offered to the pool: a GPU of
  this machine, of a machine that does not share, or one a lane holds did
  not show at all. Each machine card now has a GPU line (how many are free,
  offered and in all, its memory over the last hour; per GPU free, held by
  a lane, or not offered), the hub reports this machine's GPUs, and the
  pool counts a GPU a lane holds as offered (the capacity tile "Lanes use"
  shows how many lanes hold).

- **The state folder `.devstack/` no longer shows up in `git status`.**
  After the first `devstack up` in a repository whose `.gitignore` did not
  list it, the folder with the daemon's state, logs, snapshots and
  artifacts appeared as untracked, and the line had to be added by hand.
  devstack now writes a `.gitignore` with `*` into the folder when one is
  missing there (the daemon's start, the CLI before it starts one,
  `devstack build`; a folder an earlier version made gets it at the next
  start), as it does for the skill folders; the repository's
  `.gitignore` is not touched, and a `.gitignore` already in the folder is
  left as it is. `devstack build` no longer asks to add the line.
- **A pool joined with `devstack join` shows while the join form is open**
  (#576): the page kept the form until a reload after an admin approved
  the machine; it now asks the hub for its pools every 10 s while the form
  is shown.
- **The timeline's pause marker shows the app's tooltip**, not the
  browser's (#583, #584).

## [0.49.4] - 2026-11-18

Lanes on a node of the pool no longer get stuck: a node lets go of a lane
whose container is gone, and a lane whose start there was cut off by the
daemon's end starts again. A service without `watch` runs the tree's code
after a restart. Fixed: a lane started on a node waits for a job that is
still running, and a request on a kept connection the service just closed
goes out again instead of failing with 502. Takes a node agent of this
release for the node's part.

### Fixed

- **A service without `watch` runs the tree's code after a restart** (#562).
  The first start after a daemon start (`devstack down`/`up`, `lane stop`
  and `up` again) ran the build last promoted, and without `watch` no
  change ever replaced it: a static bundle of an acceptance profile served
  the code of its first run until `devstack restart`. Such a service (or a
  job with `build`) now goes through its build at that start; an unchanged
  tree reuses its artifact, a changed one builds (ADR-0016, addendum
  2026-11-18).
- **A kept connection the upstream closed no longer turns a request into
  a 502** (#556, #559). Since connections to a forward's target, a public
  link's service and a daemon are kept, a request written on one just as
  the upstream closed it for its keep-alive timeout (Node.js after 5 s)
  failed with "connection closed before message completed", and the
  static server, the link router and the service proxy answered 502. Such
  a request now goes out once more on a new connection when it is safe to
  repeat (an idempotent method without a body), and a connection idle for
  4 s or longer is not reused.
- **A node lets go of a lane whose container is gone** (#565). A lane
  container stopped by hand on the node (or exited, or removed) kept its
  lease for the whole grace, an hour on a dedicated node: the lane's
  `status` and `up` failed on its daemon, and a requester that had lost
  the lease got `409 ... runs here already`. The node now ends such a
  lease within half a minute, as an expired one, and the requester's
  daemon says that `devstack up` starts the lane again. A warm lease
  (ADR-0065), whose daemon ended while its `prepare` ran, lives at most
  3 minutes without a renewal instead of the grace. Takes a node agent of
  this release.
- **A lane whose start on a node was cut off starts again** (#563). When
  this machine's daemon ended while a lane started on a node of the pool
  (after the node admitted its lease, before the lane ran), nothing here
  remembered that lease: `devstack lane stop` said the lane was not
  started, and every `devstack up` met the node's "runs here already"
  until the lease's grace ran out, up to an hour. The daemon now notes the
  lease as soon as the node admits it; the next daemon releases it when it
  starts, and so does the lane's next start, so `devstack up` runs it
  again.
- **A lane started on a pool node waits for a job that is still running.**
  Since #544 a job shows `running` while it runs; the start on a node
  counted that as done, so it could finish before a migration ended, and
  a job that failed afterwards was not reported. It now waits until the
  job completed, and its progress counts a completed job. A warm restart
  of a lane on a node no longer stops a running job and runs it again (the
  local restart already left it alone), and a change to a job's files
  while it runs is kept for after its start again, as before #544.

## [0.49.3] - 2026-11-17

Fixed: a public link keeps its connections to the service instead of
opening one per request, on your machine and on a node of the pool; every
request is still checked against the links that are open.

### Fixed

- **A public link keeps its connections to the service** (#559). The router
  behind a named tunnel (on your machine and on a node of the pool) opened a
  new connection for every request, which left a socket waiting two minutes
  each, as `forward` did before 0.49.2. It now reuses them per service, on a
  node together with the lane's tunnel. Every request is still checked
  against the links that are open: a link you close refuses the next
  request at once, even while a connection to its service is kept.

## [0.49.2] - 2026-11-17

Fixed: a static service's `forward` keeps its connections to the target
instead of opening one per request, which drained the ephemeral ports on
Windows under an end-to-end suite; the hub keeps its connections to the
daemons the same way.

### Fixed

- **A static service's `forward` keeps its connections to the target**
  (#556). It opened a new connection for every request and closed it, so
  each left a socket waiting two minutes; an end-to-end suite of about 1000
  tests drained the ephemeral ports on Windows, and pages and API calls
  failed with `ERR_ADDRESS_IN_USE` or `502`. Each target now keeps up to 32
  idle connections and reuses them, as a reverse proxy does; server-sent
  events and WebSockets keep a connection of their own. The hub keeps its
  connections to the daemons the same way, so a dashboard that stays open
  no longer leaves a socket behind for every call.

## [0.49.1] - 2026-11-17

A static service forwards paths to another server, as a reverse proxy in
front of it would: a single-page app that calls its API on its own origin
runs as a static build in a profile without a proxy of its own. The start
page gets a search, a state filter, small tiles, a list and the sidebar's
order menu, and a Shift icon marks the buttons whose confirmation
Shift-click skips. 0.49.0 was tagged but not published: the release gate
refused a build tool's advisory, and now counts only what the dashboard's
bundle holds.

### Added

- **A static service forwards paths to another server.** `forward = {
  "/api" = "{service.api.url}" }` on a `kind = "static"` service, also in a
  profile, sends requests below a prefix on as a reverse proxy in front of
  the bundle would: the path unchanged, `Host` kept, `X-Forwarded-*` added,
  answers streamed (server-sent events), WebSocket upgrades passed. A
  single-page app that calls its API on its own origin now runs as a static
  build in an acceptance profile without a proxy of its own (#551,
  ADR-0110). Needs `requires = "0.49.0"`.
- **An order menu on the start page.** The same menu as the sidebar's (by
  name, last opened first, last edited first; favourites always first) sits
  in the filter row and orders the tiles and the list. The order is one
  choice for the sidebar and the start page: choosing it in either shows in
  both at once, where the start page used to take it only when it opened.
- **Small tiles and a list on the start page.** A switch beside the search
  shows the stacks as large tiles (as before), as small tiles (the same tile,
  closer together, without the time up and the ports shift) or as a list: a
  table with a column each for state, services, lanes, time up, last commit
  and what needs attention, sortable by its headers, with the star and the
  favourite programs in each row; a click on a row opens the stack. The
  search and the state filter apply in every view, and the choice is kept in
  the browser.
- **A search and a state filter on the start page.** A field above the tiles
  finds a stack by its name or its repository folder (every word typed must
  match), and three chips, "All", "Running" and "Needs attention", each with
  its count, narrow the tiles by state. `/` jumps to the field, Esc clears
  it; text and state are still there after a visit to a stack and back. A
  hidden stack stays out, but the line under the tiles says how many hidden
  ones match what was typed.
- **A Shift icon on the buttons whose confirmation Shift-click skips**
  (#549). Reload and Stop all on the stack page and in the restart banner,
  Remove containers, Stop all stacks, Stop all and Remove in the stack menu,
  and Remove of an upstream filter show a small Shift icon with the tooltip
  "Shift-click skips the confirmation". Reload shows it only while the main
  tree does not restart with fresh data, since only then may the dialog be
  skipped.

## [0.48.0] - 2026-11-16

The dashboard opens on a start page with every stack as a tile, a service
marked `shortcut = true` gets a card of its own with a large button that
opens it, and a running job shows that it runs and what it uses. Fixed: a
lane no longer lands on ports another stack claims for its lane on a node,
whether it starts here or on a node; the stacks' registry keeps an entry it
meets while another daemon replaces it; a machine the pool provisioned is
not given back the moment it enrols, nor right after a lease on it began;
the start page's tiles follow starts and stops from other tabs.

### Added

- **A start page with every stack as a tile.** The dashboard opens on it, and
  the "devstack" mark in the top bar leads back to it (it used to jump to the
  stack shown last). Each tile shows the stack's state, how many of its main
  tree's services run, the lanes started, how long it has been up, its last
  commit and up to two things that need attention; its star marks it a
  favourite. The favourite programs from "Manage programs…" sit on each tile
  and open the stack's folder. The tiles follow the sidebar's order, and
  hidden stacks stay out. The hub sends the figures as a new `summary` event
  on `/hub/events`.
- **Shortcut cards for services.** `shortcut = true` in `[services.<name>]`
  shows a service as a card of its own above the groups and the pins, with a
  large button that opens its link, whatever the filter. Several services may
  have one; the service starts and stops as before. A file with it should say
  `requires = "0.48.0"`.

### Fixed

- **A running job shows what it uses, and that it runs** (#544). A
  `kind = "job"` stayed "starting" with no CPU or memory for its whole run
  (hours for a training job), because only a started instance was measured.
  It now shows "running" from its launch until it ends, with its process
  tree's usage in the dashboard, the lane card and `/v1/usage`; a service
  waiting for its health check is measured too. A command that `requires` a
  job still waits until the job completed.
- **A lane started here no longer lands on ports another stack claims for
  its lane on a node** (#535). Its start checked only whether one of its
  ports was in use at that moment; a lane on a node forwards its ports here
  only once its start there is done, so a lane started in between took a
  number on those ports and its services failed later with "already in
  use". The start now also checks what other stacks claim, its containers'
  host ports included, and takes another number if its range is claimed.
- **A lane started on a node checks its ports here the same way** (#539):
  it forwards them by its number, so a range another stack claims, or
  another process holds, gives it another number before the lease.
- **An entry of the stacks' registry that cannot be read for a moment is
  read again** (#539), instead of being skipped: skipped, its stack looked
  as if it claimed nothing, and another stack's lane could be numbered onto
  its ports. One that does not read within 200 ms is said in the daemon's
  log.
- **A machine the pool provisioned is no longer given back the moment it
  enrols** (#542). The coordinator's round that gives back idle and orphaned
  machines read the members before it took the machines' lock; a machine
  that enrolled in between found no node in that list and was given back,
  and the lane waiting for it failed with "the machine made for the lane
  was given back".
- **The start page's tiles show a start or stop from another tab.** A
  start or stop the hub runs now updates the `summary` event, so every
  tab's tile says starting or stopping, not only the one that asked.
- **A shortcut card whose service prints a link that is no web address**
  and has no port says there is nothing to open, instead of a button to
  `http://localhost:null`.
- **The favourite programs' buttons** stay off a tile while the hub is
  not reachable, and close the path's menu when they open it.
- **A provisioned machine whose lease has just begun is not given back as
  idle**: the same round now reads the leases and the waits right before
  it decides, under the machines' lock.
- **A stack's registry entry keeps its fields when it is written while
  another daemon replaces it**: a write that could not read the entry for
  a moment wrote back only what it set, and the stack dropped out of the
  registry with its claims. It reads the entry again first, and does not
  write over one that is there and does not read. An entry that reads and
  is no entry is no longer waited for.
- **The stacks list's filter survives a reload**, and picking a stack or a
  worktree from the filtered list ends the filter, scrolled to keep the
  pick in view.

## [0.47.0] - 2026-11-13

A start in the pool now waits while another lane is starting on the node it
fits, instead of being refused, and a lane's measured need no longer flips
between two values. The stacks list can be ordered by last edit, filtered
and thinned out; Shift-click skips a confirmation. Fixed: a lane moved back
from a node keeps its profile's workers; a build after a superseded one no
longer keeps what that one left half written (a .NET service that failed
with exit code 147); the installed dashboard picks up a new version without
F5; a window brought back no longer flashes the red banner; a tool installed
while the stack runs is found on Windows.

### Added

- **The stacks list can be ordered by last edit, filtered, and thinned out.**
  The order menu has "Last edited first": the newest commit on any branch of
  the stack's repository, which the hub now reports as `last_commit` (read
  once a minute, in the background). A click on the "Stacks" label opens a
  filter field (a magnifier shows when you point at the label) that matches
  stack names, repository folders and worktree names; a stack that matches
  only through a worktree shows open with just that worktree. A stack's menu
  has **Hide**: it leaves the list and waits under "Hidden" at its end until
  you show it again (kept in this browser, like the favourites; a running
  stack is never hidden, and Remove still forgets a stack altogether).
- **Shift-click skips a confirmation.** Holding Shift on the click (or Enter)
  that starts an action answers its confirmation at once. Dialogs that offer
  a choice, and those for losing data (fresh data, removing an upstream,
  what the daemon asks to confirm), always open. Stop all and Reload name
  the shortcut in their tooltip.

### Changed

- **The folder scan lists new repositories first.** In *Add a stack*, what
  is not in the list yet comes first, the repositories already in it below.

- **A start in the pool waits for another lane's start instead of being
  refused (#524).** A node holds a starting lane's need off its offer for
  three minutes, so two starts on the same node in the same minute used to
  end in "no node of the pool can take the lane now". When a node would
  take the lane once the lanes starting there have settled, `devstack up`
  now shows a `settle` phase ("waiting for build-box: a lane is starting
  there …") and starts the lane as soon as the node takes it, in the order
  the starts came, for at most five minutes. A node full of running lanes,
  or offline, still refuses at once. It needs this release on the
  coordinator, the node and the requester; with an older one anywhere, the
  start is refused as before. `devstack pool placement` says beside such a
  node how long its starting lanes hold the room.

### Fixed

- **A lane moved back from a node keeps the workers its profile turns on
  (#522).** Started on a node with a profile that sets `workers = true`, a
  lane ran its background workers there, but `devstack lane move <lane> --to
  local` brought it here without them. It now runs them here too, as a lane
  started here with that profile does.
- **A build after a superseded one no longer keeps what that one left half
  written (#523).** A build killed by a newer change (or a stop) could leave
  a file it was writing empty in the build's copy of the tree; an
  incremental build after it took the file as up to date, and the service
  failed at its start (a .NET service with exit code 147: its
  `runtimeconfig.json` was empty), also with `--rebuild`. The next build of
  the service after a kill now removes what the killed build wrote there
  first, so the build tool writes it again; what earlier builds wrote
  stays. The daemon log says so (`build_swept`).
- **A lane's measured need no longer flips from one moment to the next.**
  The coordinator keeps the last five runs of a repository, but a run that
  left them while its lane ran on (a warm lane, say) came back as the newest
  at its node's next report and pushed another run out. The need then
  changed within seconds, so a lease could be refused at 5.6 CPU and
  `devstack pool placement` show 9.6 CPU right after (#524). Such a run now
  stays out.
- **The installed dashboard picks up a new version without F5.** After an
  update the app showed the new version number but still ran the old
  dashboard, because it only looked for a new one after the hub's stream
  broke. It now compares its own version with the hub's, looks for the new
  dashboard when they differ (and when the window is shown again or the
  browser is back online), and reloads once if none took over.
- **A window brought back no longer shows "hub not reachable" for a
  moment.** A browser closes a background window's connections; on return
  the dashboard waited before reconnecting and showed the red banner
  meanwhile. It now reconnects at once and shows the banner only if that
  fails.
- **A tool installed while the stack runs is found without restarting it
  (Windows).** After `winget install GoLang.Go`, a build still failed with
  "go is not recognized" until `devstack down` and `up` from a new terminal:
  the daemon kept the PATH it started with. Builds, services, commands, the
  Docker CLI calls and the hub's upstream MCP servers now get that PATH with
  what was added to the machine's and the user's PATH since appended. The
  daemon's own entries stay first and in their order; a PATH the stack file
  sets is left alone.

## [0.46.0] - 2026-11-11

The dashboard's path menu is on the stack page too, and the programs you
star in it get a button of their own beside the path. Fixed: two services
that share what their `prepare` makes no longer clash in a lane's copy; the
MCP server card keeps its choices side by side; the release builds no longer
fail when the runners cannot resolve the Ubuntu archive.

### Added

- **The stack page's path has the lane header's path menu.** The
  repository path was plain text; it now opens the same menu as a lane's
  header: copy the path, open it in a program the hub found, manage the
  programs.
- **Favourite programs get a button beside the path.** A program starred in
  "Programs in the path menu" gets a round icon button beside the path, on
  the stack page and in every lane's header, that opens the tree in it; it
  stays in the menu as well. A hidden program is no favourite. Kept in this
  browser, like the order.

### Fixed

- **A second service does not prepare again what another made in the
  copy.** Two services whose `prepare` has the same key and `outputs` share
  those outputs in a lane's copy. The second service to start took the store
  entry again and removed the outputs under the first one's running build
  (`node_modules` gone). A mark on the outputs themselves says which key they
  hold, whoever made them (#513, #515). A failed service that does not run
  says, on a change to its files, that the change waits for a restart.
- **The MCP server card keeps its choices side by side.** A long
  configuration path pushed the two scope buttons under each other; the path
  wraps instead, and a disabled choice looks disabled (#514).
- **CI and release builds reach the Ubuntu archive.** When the runner cannot
  resolve `azure.archive.ubuntu.com`, apt uses the Ubuntu archive, looked up
  over DNS-over-HTTPS (#516).

## [0.45.1] - 2026-11-10

Fixed: `devstack doctor` no longer reports a shell's own command as a
program missing from PATH. The line the stack file reference gives for
Windows, `set "VAR=…" && npx …`, failed its check with `not on PATH: set`.

### Fixed

- **`devstack doctor` knows the shell's own commands.** Its PATH check took
  the first word of each `build`, `run` and `exec` line as its program; it
  now checks the first word of each command between `&&`, `||`, `;`, `|`
  and `&`, leaves out what the step's shell runs itself (`cmd`: `set`, `cd`,
  `call`, …; `sh`: `export`, `cd`, `.`, …) and, in `sh`, the assignments
  before a command, so `npx` is what gets checked (#510).

## [0.45.0] - 2026-11-10

An upstream tool's result can go through a command on your machine before
an agent reads it: a filter such as `veilq mark -` redacts a ticket's
description, and its redacted text is stored back through the same
upstream, so the next read needs no second pass. Filters are yours alone,
set on the *MCP upstreams* page, and fail closed (ADR-0069). Fixed: a dev
server on Linux (a lane on a pool node) sees edits in directories the
lane's copy made; the hub's last lines reach the pool, and a hung hub is
logged; the update check names GitHub's rate limit and waits for its end.

### Added

- **A filter on an upstream tool's result.** The hub runs a local command
  on fields of a tool's result (`description`, `issues[*].description`)
  before `devstack mcp` gets it, and hands the agent the command's `text`;
  when the command answers with `write`, the hub stores that back through
  a tool of the same upstream (`save_issue`). A command that is missing,
  fails or answers something else makes the call fail: the field is never
  passed on. Set per user on the *MCP upstreams* page, with a preset for
  veilq on Linear and a field to try a filter on a text; a pool hands out
  none (ADR-0069 addendum, #502).

### Fixed

- **A dev server on Linux sees edits in new nested directories.** A lane
  runs from a copy of its worktree, which made a new directory with
  another new one inside in one go; Angular's dev server (`@parcel/watcher`)
  then never watched the inner one, and edits to a file created there
  reached the copy without a rebuild. The copy makes new directories one
  depth at a time now (#507).
- **The hub's last lines reach the pool.** The hub ended itself before
  sending the minute's telemetry, so `hub_stop` before an update and the
  watchdog's `hub_stuck` never left the machine; it sends them first now.
  `hub_hung`, written by the start that ends a hung hub, is logged by the
  hub it starts instead of being dropped (#398).
- **The update check names GitHub's rate limit.** "GitHub answered 403"
  now says that the 60 requests an hour, shared by every program behind
  the same address, are used up and until when; the hub asks again when
  the limit ends (#501).
- **The stack file reference names the shell of a command's `exec` step**
  (`cmd /d /s /c` on Windows, `sh -c` elsewhere) and the portable way to
  pass a variable (#503).

## [0.44.0] - 2026-11-09

A service whose page needs a token or a path printed at start (Jupyter, an
admin UI's one-time login link) gets that link instead of the bare port:
`link = { from_log = '<regex>' }` reads it from the running instance's
output, the dashboard opens it and `devstack status` lists it. It belongs
to the instance, follows a promotion and stays on this machine
(ADR-0101). Fixed: the timeline's tooltips are no longer cut off, and
every kind of token shows on a scale of its own.

### Added

- **A service's link from its output.** `link = { from_log = '…(http://\S+)' }`
  gives a native service the link its instance prints at start, with a
  token or a path (Jupyter, an admin UI's one-time login link), instead of
  the bare port: the dashboard opens it, `devstack status` lists it. It
  belongs to the running instance, follows a promotion, and stays on this
  machine (ADR-0101, #496).

### Fixed

- **Every kind of token shows in the timeline.** The tokens summed up were
  one stacked area on one scale, where what is read from the cache (often a
  hundred times the rest) left output and input as hairlines. Each kind has
  its own row and scale now, its total beside it; the crosshair reads all
  four.
- **The timeline's tooltips show whole.** A tooltip near the bottom or the
  right edge of the chart was cut off by the chart's frame; it now sits on
  the page and turns to the other side of the pointer where the window ends.

## [0.43.0] - 2026-11-09

A lane's Activity shows its coding agents' sessions in time: when a
prompt came, the model's turns, every tool call by where it went with how
long it took, what changed the lane and the hooks devstack gave, with the
context and the tokens summed up below. The turns, tokens and the agent's
own tools come from its transcript (Claude Code, Codex), read on this
machine only once switched on, taking only times, counts and names
(ADR-0099). The Skills page draws the flow of the hooks (ADR-0098), and
devstack's MCP server can be registered for every folder, repositories
without a stack included (ADR-0100). Fixed: a changed stack file applies
with `down` + `up`, in a lane (#487) and right after the MCP tool's
`down` (#490); a candidate taking over in place no longer ends the
daemon.

### Added

- **devstack's MCP server for every folder.** The MCP upstreams page has a
  setting per coding agent: devstack's MCP server per repository (as
  before) or for you, in every folder. Then the hub writes one entry
  `devstack` into the agent's own configuration (Claude Code, Codex,
  Cursor), so its tools and the upstreams' are there in repositories
  without a stack too, and takes it out when you switch back; the rest of
  the file stays as it was (ADR-0100). A repository whose agent loads the
  server twice, under two names, shows "MCP twice", and `devstack doctor`
  says in any folder whether the server is registered there (#492).

- **The Skills page shows what happens for your agent.** A new tab, Flow,
  draws the hooks of the skills switched on by when they give their text: a
  session starts, a prompt matches, a lane stops, a session ends. Hovering a
  hook says when it applies, on what condition, how often, for which agents,
  and how its text begins; a hook that is not given is greyed and says why
  (an upstream neither accepted nor set up in the agent). Each hook says
  when it was given last, and the tool calls through `devstack mcp` show
  under the skill whose upstream they use. Only what happened is kept,
  never a prompt, a hook's text, a tool's arguments or its answer, on this
  machine, for a week (ADR-0098).
- **A lane shows its agents' sessions in time.** The lane's Activity has a
  second view, Timeline: per session, the prompts (when, never what), the
  model's turns, every tool call by where it went (devstack, an upstream,
  another MCP server, the agent's own tools, sub-agents) with how long it
  took, what changed the lane and the hooks given; below, how full the
  context was and the tokens summed up (cache read, written, input, output).
  Pauses longer than two minutes are pushed together; hovering a call says
  the tokens used until then. The turns, tokens and the agent's own tools
  come from the agent's transcript, which the hub reads only once
  **Read transcripts** is switched on (off by default), for Claude Code and
  Codex, taking only times, counts and names (ADR-0099). The activity list
  of the Skills page moved here.

### Fixed

- **A lane takes its changed stack file at its next start.** `devstack down`
  in a worktree stops the lane's services but keeps the lane in the daemon,
  and the `up` that followed ran with the stack file the lane had read the
  first time: a new variable or service in the worktree's `devstack.toml`
  took no effect, without a word, until the main tree's daemon ended (#487).
  Now the `up` after a `down` reads the file again (a file that does not
  load is the answer, and the lane stays as it was); while the lane runs,
  `devstack status` and the dashboard say the file changed. For the main
  tree, `status` now says that its daemon stays while lanes run.

- **`up` right after `down` takes a changed stack file.** The MCP tool
  `down` (and the dashboard's stop) stops the tree and leaves the daemon a
  few seconds before it ends by itself; an `up` in that time ran in the old
  daemon, with the stack file it read at its start, and the change stayed
  unapplied (#490). An `up` now ends a daemon that runs nothing and read an
  older stack file, and starts a new one; one in which something runs, or
  lanes, stays.
- **A candidate taking over no longer ends the daemon.** A service without
  a proxy takes a new build by a stop and a start; when the daemon looked
  whether anything still ran in the gap between the two, it ended, and the
  start ran in a daemon on its way out (the same gap as the restart fixed
  in 0.42.0, seen on Windows in CI). Every stop followed by a start now
  holds the daemon: a restart, a candidate taking over, a relaunch, hot
  reload switched on or off.

## [0.42.0] - 2026-11-06

A pool's skill can now speak at the end of the work: a `lane-stop`
hook follows `devstack lane stop`, and a `session-end` hook reaches the
next session in the same working tree (ADR-0094, addenda). A hook bound
to an upstream also applies where the agent has that server set up
itself, and the dashboard and `devstack doctor` point at such an entry.
devstack finds the stack file from any folder of the repository, and in
a lane's worktree `lane start`, `stop` and `reset` need no name. The
dashboard's mark carries a dot when something needs attention
(ADR-0097). `devstack mcp` keeps the instructions it passes on within
what Claude Code reads, with a tool for the full text, and `devstack
init` sets `PYTHONUTF8` for Python apps. Fixed: a restart no longer
ends the stack's daemon (since 0.41.0, mostly on Windows); Python
creating `__pycache__` no longer restarts a dev server; narrow overview
cards, the pool's join command and its public links read better.

### Added

- **`devstack lane start`, `stop` and `reset` take the lane of the worktree
  they run in.** In a lane's worktree, `devstack up` found the lane by
  itself, while `devstack lane stop` refused without its name, and an agent
  finishing its work had to work out the name first. Without a name, the
  three now take the lane whose worktree the command runs in (from any
  folder of it), and so does the MCP tool `lane_stop` without `lane`. In
  the main working tree, or outside a worktree, they ask for the name as
  before.
- **Hooks for the end of a session: `lane-stop` and `session-end`.** A
  pool's skill can now give text at the end of the work, not only at a
  session's start or a prompt (ADR-0094, addendum 2026-11-06). A
  `lane-stop` text follows the output of `devstack lane stop` and of the
  MCP tool `lane_stop`, every time, for the lane's worktree. A
  `session-end` text cannot reach a session that is over: when Claude
  Code ends a session where such a hook applies, devstack keeps that it
  ended, and the next session of the same agent in the same working tree
  is given the text once, with a line naming the ended session and its
  transcript. Codex reports no end of a session and gets none; `devstack
  doctor` says so. A hub now skips a hook of an event it does not know
  and keeps the skill's other hooks; a hub before this release leaves out
  all hooks of such a skill, so keep end-of-session hooks in a skill of
  their own while members run older releases.
- **devstack notices a pool's upstream an agent has set up itself.** A
  member who added one of the pool's MCP servers to Claude Code or Codex
  directly (a service's own setup hint, `claude mcp add ...`) had the tools,
  but a hook bound to that upstream stayed silent, and accepting it as well
  gave the agent the tools twice. The hub now reads the MCP servers the
  agents have configured (names and URLs only; it never writes them) and
  matches them to the pool's by URL: the *MCP upstreams* page shows the own
  entry under the pool's with the command that removes it, `devstack
  doctor` warns, and a hook bound to the upstream applies for the agent
  that has it set up itself.
- **The dashboard's mark says when something needs attention.** A dot on
  the mark in the top bar and on the browser tab's icon turns red when
  something failed in any stack (a service, a build, a start, a lane's
  start on a node) or the hub cannot be reached, and yellow when something
  waits for you (a build held for promote, a pool request, a skill set to
  answer). The hub sends it on its event stream as an `attention` event;
  `/hub/summary` gives each item a `level` and now lists failed lane
  starts too. On hover the mark turns over to the nut of the nuts family
  ([ADR-0097](docs/adr/0097-the-dashboards-mark-says-what-needs-attention.md)).
- **`devstack init` sets `PYTHONUTF8 = "1"` for Python apps.** On Windows a
  native Python process opens text files in the ANSI code page (cp1252)
  unless the code passes `encoding=`, while the same code in a container
  reads UTF-8: UTF-8 fixtures turned into mojibake only under devstack. The
  draft now gives each Django, FastAPI and Flask service the variable in its
  `env`, and the stack file reference and the `devstack-config` skill name
  the pitfall (#464).

### Changed

- **devstack finds the stack file from any folder of the repository.**
  Without `-f`, a command looks for `devstack.toml` in the current folder,
  then in each folder above it up to the repository root (the first folder
  holding `.git`), as git finds `.git`. Run from an app's folder, `devstack
  status`, `logs` and `lane list` used to answer "no daemon is running"
  although the stack ran; they now mean the stack around it. Where no stack
  file is found, a command says where it looked instead (`no devstack.toml
  in <folder> or above it up to the repository root`), and a missing `-f`
  file is named as such. `-f` is taken as given, and `devstack init` still
  writes into the current folder.

### Removed

- **The step that takes committed devstack skills out of git.** The
  dashboard's upgrade prompt no longer has the agent look for generated
  skills git still tracks, and `devstack skills install` no longer lists
  them: the known repositories moved over after 0.32.0, where the skills
  became local to each working tree. `devstack skills check` still fails on
  such a copy and prints the `git rm -r --cached` that takes it out (#389).

### Fixed

- **A restart no longer ends the stack's daemon.** Since the daemon ends
  with the last tree (0.41.0), a restart (`restart_on`, `devstack restart`,
  a rebuild) could end it: between the service's stop and its start
  nothing ran, and on Windows the stop takes seconds. The daemon ended in
  that gap, and the dashboard and the CLI found no daemon until the next
  `up`. A restart under way now counts as running.
- **Python creating `__pycache__` no longer restarts a dev server** (#463).
  On Windows the OS reports a folder as modified when an entry appears in
  it, beside the entry's own event; with a folder in `restart_on`
  (`restart_on = ["shared"]`), the first start of a Python service, which
  creates `__pycache__` in each imported package, restarted every dev
  server naming the folder once or twice, and a job they wait for ran
  again. A folder's own "modified" event no longer counts as a change: what
  appeared or went in it is reported by its own path, and a generated
  directory never counts. The same held for `watch` (a candidate) and a
  lane's copy.
- **Every MCP upstream's instructions reach the agent.** `devstack mcp`
  passed on its upstreams' instructions without a limit on the whole, and
  Claude Code keeps only the first 4096 characters of a server's
  instructions: a short in-house server listed after two long public ones
  never reached the agent. The whole text now stays within 4096
  characters; the upstreams share what devstack's own text leaves, evenly,
  and what a short one does not need goes to the longer ones. A shortened
  section says so in its last line, and the new tool `instructions` with the
  upstream's `prefix` returns its full text. Where too many upstreams leave
  no useful share, the last ones are named as left out.
- **A service's name stays readable in a narrow overview card.** With the
  detail open beside the list, the fixed columns (usage, pin, state,
  actions) left a row's name no room, and the build tag ran into the
  usage graph. Where the card is narrow, the usage now gives way in every
  row and in the group's head; the usage page shows it all the same.
- **The pool's join command no longer shows the whole fingerprint.** The
  dashboard shows its first digits only, so a screenshot of the page does
  not carry it; a click on the command (or Copy) copies it whole.
- **The pool's public links say what "Off" leaves.** A member's own
  public links, Cloudflare Quick Tunnels from a service's globe button,
  need no pool; the settings now say so beside the mode.
- **What's new leaves out a bracket's part that names a decision record
  anywhere in it**, not only at its start.

## [0.41.0] - 2026-11-05

A stack's daemon now ends with its last tree (ADR-0095): every tree,
`main` included, starts on its own, and once nothing of the stack runs
the daemon ends by itself; a stop always takes a tree's containers. A
port in use refuses a start at once, whoever holds it, and a tree runs
one `up` at a time (ADR-0096); `devstack down` removes a stopped stack's
containers. The dashboard says what changed after an update, shows no
ADR numbers, and suggests the folder to scan. A release's GitHub notes
are now its section of this changelog.

### Added

- **The folder scan suggests the folder to scan.** *Add a stack*, *Scan a
  folder of repositories* used to open with an empty field. It now holds the
  folder most of your registered stacks sit in, and a line under it lists
  up to three such folders with how many stacks each holds; a click takes one
  and scans it. Nothing is scanned until you ask, and a path you typed or
  picked is never replaced. The dashboard works it out from its list of
  stacks; nothing is stored and the hub's API is unchanged.
- **`devstack down` removes a stack's containers without its daemon.**
  Docker starts a stack's containers again by their restart policy when it
  starts, while the stack's daemon stays down; `down` used to say only "no
  daemon is running". It now removes the main tree's containers (volumes
  kept; `--all` the lanes' too). The dashboard does the same with *Remove
  containers* on a stopped stack whose containers run (ADR-0096).
- **The dashboard says what changed after an update.** When the hub runs a
  newer devstack than the one this browser last saw, whichever way it was
  installed (the dashboard's button, `devstack update`, winget, Homebrew),
  a line below the top bar says so and opens "What's new": each release in
  between with its summary, its bullets under "Details". The version menu
  has a "What's new" entry for later. The text is `CHANGELOG.md`, bundled
  into the dashboard at build time, so there is no new route; a browser's
  first visit only notes the version.

### Changed

- **A port in use refuses a start, whoever holds it.** `devstack up`
  checked the other stacks' claims and only warned about a stopped stack's;
  it now also asks the machine. A port that another stack's containers hold
  (its daemon stopped, Docker started them again) or another program holds
  refuses the start at once, naming the holder, with `devstack down` there
  or a port shift as the way out, instead of a Compose error ("port is
  already allocated") minutes later. `/hub/ports` and `devstack doctor` count
  those containers' ports too (ADR-0096).
- **One `up` of a tree at a time.** A second start while one is under way
  joins it instead of running `docker compose up` a second time, which
  failed on the containers' names; one asking for another profile is
  refused (ADR-0096).
- **A release's GitHub notes are the changelog's section of its version**
  instead of a list of pull requests, so the release page and winget's
  release-notes link say what `CHANGELOG.md` says. The release workflow
  refuses a tag whose version has no section
  (`scripts/release-notes.sh`).
- **The dashboard's tooltips and hints no longer show ADR numbers**, and
  neither do the messages it shows from the hub and the daemon (a stack
  file's errors, a refused lane start or main slot), nor "What's new",
  which leaves them out of the changelog as it shows it. The references stay
  in code comments and in this file; tests in `ui/` keep them out of the
  dashboard's text.
- **The daemon ends with the last tree; a stack has no start of its own**
  (ADR-0095). The first tree that starts, `main` or a lane, brings the
  stack's daemon up, as before; once nothing runs in it any more (no tree
  with a service or container up, no lane on a node, no command), it ends
  by itself a few seconds later instead of idling until *Stop stack*. A
  start that reaches it while it ends gets a `503` with `"ending": true`;
  the CLI and `devstack mcp` wait for it and start a new one.
- **Dashboard:** the stack's page has no *Start stack* any more: every
  tree, `main` included, starts on its own card, and `main`'s offers the
  port shift once its start was refused for the ports. *Stop stack* is now
  *Stop all*, *Restart stack* is *Reload*. The last lane's stop no longer
  asks to stop the stack too, and a stack folds away in the sidebar once
  nothing of it runs.
- **A stop always takes a tree's containers** (ADR-0095, amending
  ADR-0068): the dashboard no longer offers "Keep its containers running".

### Deprecated

- `devstack down --keep-infra`, the MCP tool `down`'s `keep_infra` and
  `infra=false` on `/v1/down` and `/hub/stacks/{id}/down` (ADR-0095). They
  still work; the CLI warns.

## [0.40.0] - 2026-11-05

A pool's skill can carry hooks (ADR-0094): a `hooks.toml` beside its
`SKILL.md` gives Claude Code and Codex a text at a session's start or on
a prompt that matches a pattern, mechanically, whatever the model decides
to load. Each hub writes one entry per agent and event, `devstack hook`,
which picks the texts that apply; no command of a pool runs on a
member's machine.

### Added

- **A pool's skill can carry hooks** (ADR-0094, #453). A `hooks.toml`
  beside a skill's `SKILL.md` names texts for the agent's context: at a
  session's start (again after `/clear` or a compaction), or on a prompt
  that matches a pattern, once a session or once per match, optionally
  only while the member accepted a pool's MCP upstream. The coordinator
  checks the file when it fetches the set (a wrong one leaves the skill
  out); the hook comes and goes with its skill. Each member's hub writes
  one entry per event, `devstack hook <event> --agent <id>`, into the
  hook configuration of Claude Code and Codex when switched on; that
  command picks the hooks that apply and prints their texts, and never
  holds up a prompt. No command of a pool runs on a member's machine. The
  Skills page shows a skill's hooks and the agents switched on that get
  none; `devstack doctor` too.

## [0.39.0] - 2026-11-04

`devstack mcp` passes on what its MCP upstreams say about their tools:
its `initialize` answer carries their instructions after its own
(ADR-0069). Fixed, from the review of 0.33.0 to 0.38.0: a pool's skill
set writes only into the agents' skill folders, a remote lane's sync no
longer follows a link out of the working tree, an upstream's OAuth
endpoints must be https, requests the daemon's guard refuses no longer
fill the journal, the hub's watchdog dump leaves out the heap,
`devstack mcp` no longer starts a hub stopped by hand, and `devstack
check` warns about `singleton` without its `requires`. `SECURITY.md`
describes public links.

### Added

- **`devstack mcp` passes on the upstreams' instructions** (ADR-0069,
  addendum 2026-11-04). Its `initialize` answer carries, after devstack's
  own text, the `instructions` each MCP upstream gave when its session
  opened, under a heading with the prefix of its tools
  (`## \`tracker__\` (MCP server \`tracker\`)`) and quoted line by line.
  The hub asks the upstreams side by side for at most 3 seconds (new route
  `GET /hub/upstreams/instructions`), `devstack mcp` waits at most 5 in
  all; one that is slow, down or logged out is left out unless a session
  of it gave some before (kept in `upstream-instructions.json`, for the
  same URL or command only). At most 4000 characters per upstream and
  16 000 in all; control characters other than line ends and tabs are
  taken out. Instructions are fixed for a session: an upstream that
  changes them, or comes later, is seen in the next one.

### Fixed

- **`devstack mcp` no longer starts a hub stopped with `devstack hub
  stop`.** Its watch for changed upstream tools, every 60 s, asks only a
  hub that runs; a `tools/list` or an upstream tool's call still starts
  one (ADR-0069 point 5).
- **A pool's skill set writes only into the agents' skill folders.** The
  hub takes a skill's name from the coordinator's manifest only when it is
  a skill name (lowercase letters, digits, `-`); `../x` or a path separator
  no longer reaches a folder outside the agent's.
- **A remote lane's sync follows a link only into the working tree.** A
  symbolic link git tracks that points outside the worktree (`secrets ->
  ~/.aws/credentials`) is no longer read and copied to the node; a link to
  a file in the worktree still is.
- **A request the daemon's guard refuses is not journaled.** A foreign web
  page's form post or a request without the token no longer fills the
  journal, `daemon.log` and the telemetry, pushing out who changed what
  (ADR-0067).
- **An MCP upstream's OAuth endpoints are https.** The hub refuses an
  authorization, token or registration endpoint that is not https (plain
  http on this machine only), and `http://127.0.0.1.example.com` no longer
  passes as this machine; the dashboard opens the login only at an http(s)
  address, in a tab without a way back to the dashboard.
- **The hub's watchdog dump holds the threads' stacks only**, not the heap
  they point at, where tokens and secrets are; its log line says to look
  before attaching it.
- **`devstack check` warns about `singleton` without `requires =
  "0.33.0"`**, as for the other keys newer than the file's `requires`.

### Documentation

- `SECURITY.md` and the README describe public links (ADR-0090 to
  ADR-0092): who reaches them, what passes Cloudflare, where the tunnel
  credentials and the pool's API token are.
- ADR-0023's second phase holds since 2026-10-23 (ADR-0054 point 8);
  `AGENTS.md` and the plan say so. ADR-0091 and ADR-0033 name ADR-0092,
  which built the pool's step and the node policy's `public_links`.

## [0.38.0] - 2026-11-04

The main working tree takes its profile when it starts, not with its
daemon (ADR-0093): a stopped main tree starts with another profile while
the lanes keep running, and the dashboard's start card of `main` offers
the profiles. The stack page shows the daemon's state and main's apart.
Fixed: a lane start shows its progress until its daemon reports it, busy
buttons stay held across a lane switch, and one command runs at a time
from the dashboard.

### Changed

- **The main working tree takes its profile when it starts, not with its
  daemon** (ADR-0093, ADR-0041 point 2). The daemon carries no profile of
  its own: `POST /v1/up` takes `{"profile", "yes"}`, and a stopped main
  tree starts with the profile asked while the lanes keep running, where
  the daemon had to be stopped and started again before. `devstack up
  --profile <name>` in the main tree does so too; it is refused only while
  the main tree runs with another one. The hub's `POST /hub/stacks/{id}/up`
  takes `profile` and `yes`. The dashboard's start card of the lane `main`
  offers the profiles (one with fresh data is confirmed first), *Restart
  stack* starts main again with its profile, and the stack page shows the
  daemon's state and main's beside each other.

### Fixed

- **A lane start shows its progress until its daemon reports it** (#444).
  A start asked for is kept per stack and lane, not cleared by a lane
  switch, until the lane's own stream reports it, it fails or it is
  stopped; no second start goes out meanwhile. Lane, stack, container,
  public-link, pool and upstream actions are disabled while their request
  runs.
- **Busy buttons survive a lane switch** (#445). A stack whose stop the hub
  took shows `stopping` until it no longer runs (stack page, sidebar, Stop
  all); a tree's start, stop, restart or discard, and a group's action,
  hold its services', groups' and containers' own actions.
- **One command at a time from the dashboard** (#446). While a command of
  the tree shown starts or runs, every Run (commands page, command rows,
  palette) waits; a run started elsewhere holds them too. CLI and MCP can
  still start runs side by side.

## [0.37.0] - 2026-11-04

A service can get a public link: a Cloudflare Quick Tunnel by a click
(ADR-0090), stable addresses through the user's own named tunnel
(ADR-0091), or addresses below a zone of the pool's, whose coordinator
holds the Cloudflare token and gives each machine a tunnel of its own
(ADR-0092); a lane on a node gets them too, carried by its owner's machine
or, where the node's policy allows, by the node itself. The pool's links
are not yet checked against Cloudflare itself. The stacks header folds all
stacks and stops all running ones. Fixed: a log line a progress bar redrew
shows its last state, and a pool's skill copied along with a worktree is
taken over instead of a conflict.

### Added

- **Public links through the pool** (ADR-0092). A coordinator with a
  Cloudflare token for a zone of its own (`cloudflare.token`) gives each
  member machine a tunnel and a DNS record per open link, at
  `https://{service}-{lane}-{stack}--{member}.<domain>`. An admin sets the
  domain, the mode (*only with Cloudflare Access*, the default; *open*;
  *off*) and a tag a member needs, sees every open link and can close one,
  in the pool area's *Public links* card. A member takes the pool's tunnel
  there, or with `devstack tunnel --pool <name>`; their own named tunnel
  goes first.
- **A lane on a node gets public links**, carried by its owner's machine
  through a named tunnel there (their own or the pool's): the lane's ports
  are forwarded to it, so the links answer while it is on.
- **A node can carry its lanes' public links itself** (ADR-0092 point 7):
  with `"public_links": true` in its own `policy.json`, it takes a tunnel
  of the pool and runs the connector, so the links answer while the
  owner's machine is off; the coordinator points their records at the node
  and gives them back to the owner's machine when the node stops.

- **Public links at stable addresses, through your own Cloudflare tunnel**
  (ADR-0091). `devstack tunnel --setup <credentials.json> --domain
  dev-example.com` once (the file `cloudflared tunnel create` writes; it
  goes into the keychain), and links answer at
  `https://{service}-{lane}-{stack}.dev-example.com` instead of a random
  address. The hub runs the tunnel's one connector while a link is open
  and lets only the hosts of open links through. `{service.<name>.public_url}`
  gives the address to a service's environment; *Make public* in a lane's
  header (`devstack tunnel --all`) opens every service of the lane at
  once. `devstack tunnel` shows the tunnel and its links,
  `--remove-setup` forgets it.
- **Public links: a service on the internet, by a click** (ADR-0090). The globe button
  on a service's row, or `devstack tunnel <service>`, opens a Cloudflare
  Quick Tunnel (`cloudflared`, no account) to the service's fixed port and
  shows its `trycloudflare.com` address, after the dashboard said that
  anyone with it gets in. It outlasts restarts and rebuilds, and ends when
  it is closed (`--stop`), with a stop of the service by hand, `devstack
  down` or the daemon. Only the stack's owner opens one: not the stack
  file (`tunnel = false` keeps a service from it), not a member a lane is
  shared with. `devstack status` and the journal say which are open;
  `devstack doctor` whether `cloudflared` is installed. Not for Compose
  containers; a lane on a node gets links only through a named tunnel
  (above). `POST`/`DELETE /v1/services/{name}/public-link`,
  `ServiceView.public_link`, the `public_link` event.
- **Fold all stacks, stop all stacks** (#437): two buttons in the
  sidebar's stacks header. One folds every stack's worktrees at once; the
  other stops every running stack after one confirmation that lists them
  (with "Keep its containers running").

### Changed

- **A pool's skill copied along with a worktree is no longer a conflict**
  (ADR-0079, amended). A folder of a skill's name the hub did not write,
  but whose files are exactly what it would write there, and of which git
  tracks nothing, is taken into the hub's lock: updated and removed as its
  own from then on. A copy that differs in any file stays a conflict.

### Fixed

- **A log line a progress bar redrew shows its last state** (#441). Cargo,
  npm, pip and others redraw a progress bar with `\r`; each log line
  carried every redraw, side by side in the dashboard. The dashboard, the
  log tail, `grep` and the MCP `logs` tool now show the part after the
  last `\r`; the log files keep the output as written.

## [0.36.0] - 2026-11-03

A lane shows how far its branch is ahead of and behind its upstream,
counted from the local refs only (ADR-0088). The generated skills are the
hub's to keep current, so no tool reports them outdated any more and
`devstack skills check` looks for copies git still tracks (ADR-0087). The
folder scan looks one level deep and at git repositories by default, and
adds a repository without a stack file as not set up (ADR-0089).
Favourite stacks list first (ADR-0086), a lane's Activity shows its own
changes, and Stop is a button of its own. Fixed: the restart banner shows
in a lane's views again, stopping the last lane that runs offers the
stack's stop, and an Activity row names its subject once.

### Removed

- **No more "agent skills no longer match" notice** (ADR-0087). The hub
  writes devstack's generated skills again within seconds of a change to
  the stack file, the branch or the version (ADR-0079), so the dashboard's
  banner, its "Refresh skills" prompt, `GET /hub/stacks/{id}/skills` and
  the prompt kind `skills` are gone, and `devstack status`, the MCP
  `status` and `devstack doctor` no longer print the note. The banner
  caught the moment between an edit of the stack file and the hub's write
  and kept showing it until the page was reloaded.

### Changed

- **Stop is a button of its own** in a lane's header: red, beside Restart,
  no longer in Restart's menu (ADR-0072 point 5, amended).
- **The folder scan looks one level deep and at git repositories only by
  default** (ADR-0089): a plain folder with a `devstack.toml` (a fixture, a
  test stack) is no longer listed unless "Only git repositories" is off,
  and repositories grouped in sub-folders need "Search subfolders" (three
  levels, as before). The API's `depth` defaults to 1.

- **`devstack skills check` looks for generated skills git still tracks**
  (ADR-0087): the hub leaves such a copy alone. It exits 1 and prints the
  `git rm -r --cached` that takes each out of git, the files stay; it no
  longer compares the skills with what this devstack would write.

- **A lane's Activity shows its own changes** (#426, ADR-0067 addendum).
  The lane `main` no longer lists every lane's changes, and the lane
  filter, which offered every lane the journal ever named, is gone. What
  belongs to the stack (the stopped lanes removed, the daemon stopped, the
  main slot set) shows in an Activity on the stack's page. A lane's start
  is recorded with the lane it started. The filters are two groups,
  *Changes* and *Live*, and what a row acted on is a column of its own:
  the service filter finds a removed store entry, a group, a container
  and a command too.

### Added

- **The folder scan adds repositories without a stack file** (ADR-0089).
  "Scan a folder of repositories" has three checkboxes above the list:
  "Only git repositories" (on), "Only configured" (on) and "Search
  subfolders" (off). With "Only configured" off, a repository without a
  `devstack.toml` is listed, tagged "not set up", and added as such; its
  page offers the coding agent's setup, and once the file exists the stack
  takes the name it gives. `POST /hub/stacks/scan` gets `git_only` and
  `configured_only`, each result `configured`; `POST /hub/stacks/add`
  registers a folder without a stack file.

- **How far a lane's branch is ahead and behind** (ADR-0088): beside the
  branch in the lane's header, `↑2 ↓5` when it differs from its upstream,
  counted from the local refs as of the last fetch. devstack asks no remote
  for it: whoever fetches (a git client, the IDE, the command line, the
  branch picker's Fetch) moves it, and the dashboard sees it within a
  second. A click lists the git clients the hub found, to open the tree in
  one. The branches API gives `ahead` and `behind` for each local branch.
- **Favourite stacks** (#377, ADR-0086): a star in a stack's sidebar row,
  or "Add to favourites" in its menu, marks it; favourites list first in
  the sidebar and in the stack switcher, the others below, each part in
  the chosen order. Marking moves the stack at once. Favourites live in
  the browser's `localStorage`, as the order does.

### Fixed

- **Stopping the last lane that runs offers to stop the stack** (#432):
  a confirm asks first, with "Stop the stack too" checked, since the
  daemon would only idle on. While anything else runs, the stop asks
  nothing, as before.
- **An Activity row names its subject once** (#430): beside the subject
  column the label leaves out what the column names (`stop` beside
  `worker`); a subject that is a service is underlined as a link.
- **The restart banner shows in a lane's views again** (ADR-0081). "The
  stack file changed since the stack started" and "another devstack is
  installed", each with its Restart stack button, moved to the stack's page
  and were gone from every lane's view, where the stack file gets edited.
  Both pages show the same banner now; a lane's says it of the lane's own
  stack file.

## [0.35.0] - 2026-11-03

A connection to a shared lane is to the lane, not to its lease: it
outlasts the lane's restarts, the coordinator's and the hub's own, and a
sharing with nothing to open is refused instead of stored as shared with
nobody (ADR-0085). The store of what `prepare` makes is a card of its own
on the usage page. Fixed: a dev server on `::1` only no longer costs 2 s
per connection behind its proxy on Windows, a restart that does not take
over leaves no candidate, a container's load no longer drops to 0 B for
one missing measurement, the header follows a branch checked out in the
main working tree, and a stack whose setup was broken off says so.

### Changed

- **A connection to a shared lane is to the lane, and outlasts its
  restarts** (ADR-0085, ADR-0053 point 3 amended). The hub connected to a
  lease, so a member lost the forwarded ports whenever the owner started
  the lane again, the pool's coordinator restarted (a deploy) or their own
  hub updated itself. A connection is now to the lane (pool, owner,
  repository, lane name): listed again under a new lease, it is connected
  again by itself; a connected lane missing from the coordinator's list
  keeps its ports for two minutes; the hub keeps its connections in
  `connected.json` in the pool's directory and connects them again after
  its own restart. Only *Disconnect*, or the sharing taken back, ends a
  connection; a lane gone for more than a day is forgotten.
- **The store is a card beside the lane and the processes** (#413): the
  usage page shows what `prepare` made (ADR-0062) as a card with its
  entries inline (service, outputs, size, last used, a remove button)
  instead of a line with a dialog; on a wide window it stands beside the
  lanes and the processes.

### Fixed

- **A sharing with nothing to open is refused** (ADR-0085): the
  coordinator stored a sharing without a service as "shared with nobody"
  and answered with success, so the owner's dashboard said shared while
  the pool knew nothing. It now answers `422`, the daemon checks the same
  before asking, and the dashboard shows the error.
- **A restart that does not take over leaves no candidate** (#419). When
  a job the service comes after failed, or a stop came in while the
  restart built or ran its jobs, the `building` candidate stayed, and the
  dashboard showed "1 not live yet" until the daemon restarted. While the
  old instance serves, the candidate now shows `failed` with the reason;
  otherwise it goes with the service.

- **A dev server that listens on `::1` only is as fast behind its proxy
  as one on `127.0.0.1`** (#418). The proxy, the TCP forwarder and the
  pool's tunnel dialled `127.0.0.1` first and `::1` only after that
  failed; on Windows a refused loopback connect takes about 2 s (the SYN
  is retried), so with Vite's default host (Node resolves `localhost` to
  `::1`) every new connection cost 2 s and a page load crawled. They now
  dial both loopback addresses at once and keep the first that answers.
- **A container's load no longer drops to 0 B when one measurement is
  missing.** A running container without a number in a round (a
  `docker stats` that failed, or for a lane on a node, its file not fresh
  at the moment it was read) counted as idle at once: its memory and CPU,
  and with them its group's and the lane's, fell to zero for a sample and
  came back, so the sparklines of a lane on a node showed a saw tooth. A
  running container now keeps its last numbers for up to three rounds
  (15 s) without adding a point to its history; a stopped one is idle at
  once. The node's agent logs a failed `docker stats` instead of
  swallowing it.
- **The header names the main working tree's branch after a checkout
  there.** The daemon followed only the linked worktrees' `HEAD`s, so a
  branch checked out in the main working tree (with any git client) never
  reached a dashboard already open: its header kept the old branch while
  the branch picker listed the new one. It now watches the main tree's
  `HEAD` too and sends the clients a fresh view when a tree's branch changes.
- **A stack whose setup was broken off says so.** A registered stack whose
  `devstack.toml` is missing (the setup stopped after the stack was
  registered, or the file was removed since) or does not load was only
  "offline", offered starts that could only fail, and showed no version
  check, since that check reads the stack file. Its pages now show a banner
  that cannot be dismissed, with the setup prompt (or the repair prompt, or
  the update when the file needs a newer devstack). The header, the stack
  page and the sidebar say "not set up" or "file does not load", and the
  main tree's start buttons and the MCP hint are hidden until the file
  loads. `GET /hub/stacks/{id}/upgrade` gains `file` and `error`, and
  `StackEntry` gains `no_file`.

## [0.34.0] - 2026-11-02

Several stacks on one machine: a stack whose ports another stack holds
runs with a port shift (`devstack up --shift auto`), kept on this machine
and never in the stack file; every daemon writes the ports it claims and
new lanes avoid them (ADR-0082). The sidebar orders stacks by name or by
last opened (ADR-0084), and adding a stack has tabs, one folder field and
a choice of what a scan adds. The hub watches itself and leaves a dump
when it hangs, with the Windows build's symbols in the release to read
it. Fixed: asking Windows about notifications can no longer stop the hub
(#398), an agent switched off loses devstack's generated skills and no
empty folder stays (ADR-0083), and an upstream whose refresh was refused
is logged out.

### Added

- **Several stacks on one machine** (ADR-0082 points 3 to 7): a stack can
  run on this machine with a port shift, `devstack up --shift auto` (the
  lowest free multiple of 1000), `--shift <n>` or `--shift none`. Its
  services, its containers' host ports, its announced ports, its `urls`
  and its lanes move by it; its Compose project, volumes and data stay.
  The shift is this machine's, in the stack's registry entry, never in
  the stack file, and it sticks until `--shift none`. `up` starts nothing
  when a running stack holds its ports, names that stack and offers the
  shift; a stopped stack's ports only warn. Every daemon writes the ports
  it claims (the main slot after the shift, each lane's range) into the
  registry, and a lane's number avoids the other stacks' claims. The MCP
  `up` tool takes `shift`; `POST /hub/stacks/{id}/up` takes `{shift}`; the
  stack page shows "shifted +1000" and, for a stack that collides, a
  *Start with shift* button.
- **The hub watches itself** (#398): a thread outside its async runtime
  asks the hub's own port every 30 s. After two minutes without an answer
  the hub writes a dump of itself next to its log (`hub-stuck-<ms>.dmp`,
  Windows; the newest three are kept), logs `hub_stuck`, starts the next
  hub and exits, so the dashboard comes back by itself. The release has
  the Windows build's symbols as an asset
  (`devstack-x86_64-pc-windows-msvc-pdb.zip`) to read such a dump.
- **The sidebar orders the stacks by name or by last opened** (#377,
  ADR-0084): a button (↕) beside the "Stacks" heading chooses; by name is
  the default. Last opened is taken when the page loads or the choice is
  made, so nothing moves while the page is open; a start or a stop moves
  nothing either. The choice and the times live in the browser's
  `localStorage`, as the fold state does. Trees within a stack and
  "Shared with you" stay by name.
- **The add-a-stack dialog** has tabs for one repository and for a scan of
  a folder, one folder field with a "Browse…" button (where the hub has a
  folder dialog), checks a typed path once typing pauses, and a scan lets
  you choose which of the repositories it found to add.

### Fixed

- **An agent switched off loses devstack's skills, and no empty folder
  stays** (ADR-0083): switching Codex, GitHub Copilot or OpenCode off on
  the Skills page left `devstack` and `devstack-config` in its folder and
  refreshed them every minute, and `.agents/skills` stayed behind empty.
  The hub now removes a generated skill, unchanged and untracked, from a
  folder of an agent switched off that `[agents] skills` does not name,
  and the folders a removed skill emptied above it, up to the working
  tree's root or the home.
- **An upstream whose refresh the server refused is logged out**: the
  dashboard showed *logged in* for an OAuth upstream whose refresh token
  was revoked while every call failed. A final refusal (`invalid_grant`,
  `invalid_client`, `unauthorized_client`) drops the login; an endpoint
  that cannot be reached keeps it.
- **Asking Windows about notifications can no longer stop the hub** (#398).
  Before each notification, and for `GET /hub/notify`, the hub asked
  Windows' notification platform whether it takes devstack's toasts. The
  call ran on a thread that also serves the dashboard's requests, and a
  call that did not return would leave the hub holding its port and lock
  without answering: the likeliest cause of the hang in #398. Toasts and that question now run on a thread of their own:
  the hub answers with the setting as asked last. A call that has waited
  30 s makes notifications count as unavailable, logged once as
  `notify_failed`, and toasts beyond 16 waiting are dropped until Windows
  answers again.

## [0.33.0] - 2026-10-31

A stack has a page of its own, above its lanes: its daemon, who serves the
main ports, its lanes with where they run and what they take, the services
that run once per machine, and its ports drawn as a graph, with the ports
another stack on this machine uses too in red. Every lane, the main
working tree included as `main`, has the same view, and the lane is in the
URL. A daemon lists every port its stack holds (`/v1/ports`), the hub
every stack's (`/hub/ports`), and `devstack doctor` warns where two
stacks meet (ADR-0080, ADR-0081, ADR-0082). `singleton = true` replaces
`lanes = false`; `[compose.<group>] shared` is deprecated. Fixed: a node
leaves no gone lane's containers running, and a hub that stopped answering
no longer blocks every start.

### Changed

- **`singleton = true` replaces `lanes = false`** (ADR-0080): a service that
  runs once per machine, in the main working tree only. `lanes = false`
  still works and means the same; `devstack check` reports it as
  deprecated.
- **Every lane has the same view, `main` included** (ADR-0081): the main
  working tree is the lane `main`, with the same header, actions and start
  card as any lane; what has no meaning for it (Cold, Discard data, Remove
  worktree, Move, Share, a start in the pool, another profile) is shown
  disabled, with the reason. *Serve main ports* is the same button in
  every lane that does not hold them. *Stop stack* now stops every lane and
  the daemon; `main`'s own Stop stops the main working tree only.
- **The lane is in the URL**: `#/s/<stack>/l/<lane>/...` (`main` for the
  main working tree), in the links of `devstack status`, `up`, `ui
  --link`, notifications and the tray too. Links of the form
  `#/s/<stack>/services/api?lane=feat` still open that lane.

### Deprecated

- **`[compose.<group>] shared`** (ADR-0080): it works as before, and
  `devstack check` and `devstack doctor` report it; it goes with
  `version = 2`. It ties a lane to the main tree, reaches only native
  services (a lane's containers do not find it by name), behaves
  differently for a lane on a node, and mixes the lanes' telemetry. Drop
  it: every lane starts its own containers; a profile's `skip` leaves out
  what a lane can do without.

### Fixed

- **The `devstack` skill and the plan no longer say `git worktree remove`
  works while a lane runs.** With `prepare.link` it does not on Windows: Git
  2.43 follows the junction and empties the lane's copy (measured again),
  a newer Git leaves the worktree behind with the junction in it (ADR-0044).
  Both now say what `docs/stack-file.md` already said: stop the lane first
  when it links directories; without `link` the remove works while it runs.

### Added

- **`/v1/lanes/main/v1/...`** answers as the main working tree's `/v1/...`
  (ADR-0080), so a client addresses every tree as a lane.
- **A stack has a page of its own** (ADR-0081), above its lanes, at
  `#/s/<stack>` (the sidebar's stack row): its daemon (pid, port, uptime)
  and the restart banner, Start, Stop and Restart stack, who serves the
  main ports and the control to give them to another lane or back to
  main, its lanes with branch, place, state, port offset and what each
  uses, and the services that run once per machine. A stopped stack's page
  shows its start and its worktrees.
- **`ServiceView.singleton`** (ADR-0080, ADR-0081): whether a service runs
  once per machine, in the main working tree only.
- **The ports of a machine** (ADR-0082): `GET /v1/ports` lists every port
  a stack holds or uses on this machine, per lane: port, protocol, lane,
  what it is (a service's fixed port, an instance's, a container's
  published or held port, a lane on a node's forward), what holds it, how
  (proxy, forward, the process itself, Docker), where it leads and whether
  it listens. The main tree's daemon includes its lanes'. The hub's `GET
  /hub/ports` joins every registered stack's (a stopped stack's from what
  its stack file declares) and marks the ports two stacks share;
  `devstack doctor` lists them.
- **The stack page draws its ports** (ADR-0082): a Ports card with the
  machine's fixed ports of the stack, the lane each leads to (the one
  serving the main ports marked, a lane on a node by its forwards) and
  each lane's services and containers with their own ports. A port
  another stack uses too is red and names that stack; instance ports show
  on request; on a narrow window it is a grouped list.

### Fixed

- **A hub that stopped answering no longer blocks every start** (#398): it
  held its lock, so `devstack up`, `devstack ui`, `devstack hub start` and
  the MCP server each failed with "another devstack instance owns …\hub\lock"
  until it was ended by hand. A hub that runs, holds the lock, started more
  than a minute ago and does not answer on its port is now ended by the
  next start, which takes its place (`hub_hung` in the hub's log).
- **A node no longer leaves a gone lane's containers running** (#394): a
  slot removed without its purge (one without `slot.json`, or by an agent
  of an earlier release) left its Compose projects and networks running
  for good, until the engine had no network left. Every ten minutes the
  agent now removes the Compose projects of its lanes whose slot is gone
  (their volumes stay), only its own (they ran under its slots). A lane
  that cannot get a network because Docker's address pools are used up
  says so; `docs/pool.md` says how to give Docker more.

## [0.32.0] - 2026-10-30

A pool's project skills stay in their repository: a skill bound with
`metadata.repos` goes into the agents' skill folders of that repository's
working trees only, each folder ignored by git, and a skill set can give
each of its folders to other members (ADR-0079). devstack's own generated
skills are local to the working tree too and are no longer committed; the
hub keeps them current. The Skills page's groups fold away. Fixed: an MCP
upstream's tools show right after its login, and a stopped stack's main
tree says why it does not start in the pool.

### Added

- **A pool's project skills stay in their repository** (ADR-0079): a skill
  with `metadata.repos: [owner/name]` in its frontmatter goes into the
  agents' skill folders of the working trees whose `origin` is that
  repository (`.claude/skills`, `.agents/skills`, ...), not into the user
  folders, so sessions in other repositories neither see it nor pay for
  its description. Each such folder holds a `.gitignore` that ignores it:
  git never sees it. The Skills page shows a skill's repositories and the
  working trees it is in.
- **A skill set of several folders, each for its own members**
  (ADR-0079): `devstack pool skills add team --github org/skills --path
  skills --to '*' --path projects/shop/skills --to shop --repos -
  --repos org/shop`, or as rows in the pool area. A member reads and
  downloads only the skills of its folders.
- **The Skills page's groups fold away**: a click on a group's heading
  hides its skills and shows them again, remembered in this browser. While
  a filter is on, every group with a match shows.

### Changed

- **devstack's generated skills are local to the working tree**
  (ADR-0079): each of their folders ignores itself, and the hub writes
  them into the skill folders of the agents switched on on its Skills
  page, in every stack and worktree, whenever devstack or the stack file
  changes. Commit them no more: `devstack skills install` lists the copies
  git still tracks with the `git rm -r --cached` that takes them out, and
  the upgrade prompt does it (a migration step that goes again in a later
  release, #389). `[agents] skills` still names where
  `devstack skills install` writes.

### Fixed

- **An MCP upstream's tools show right after its login**: for up to a minute
  after logging in, giving a token or logging out, agents still got what the
  hub had asked with the old credential (a `<prefix>__login` instead of the
  tools); a change of the credential now forgets it.
- **The pool's MCP upstreams card no longer says it keeps nothing secret**:
  it can hold an OAuth app's client secret (never shown) since 0.31.0, and it
  says where a member uses or logs in to an upstream.
- **A stopped stack's main tree says why it does not start in the pool**:
  its pool and node buttons said "No node can run it" (the wording for a
  lane without a lane image); now they say only a worktree's lane starts
  there, hovering them lights no machine, and *Start* says it starts the
  stack.

## [0.31.0] - 2026-10-30

The hub follows every stack's worktrees, so a new one shows in the
sidebar at once, and a stopped stack's worktrees can be started as lanes
straight away (ADR-0078). An MCP upstream that logs in with OAuth can carry
an OAuth app's client secret, which GitHub's MCP server needs; a pool can
name one for its members (ADR-0069). Lanes on nodes survive a reboot or a
sleep of the machine that started them. Fixed: `devstack up --on` and the
MCP tool `up` move a started lane, a lane on a node picks up edits, and the
pool's capacity history survives a restart of the coordinator.

### Added

- **An OAuth app's client secret for an MCP upstream** (ADR-0069 addendum
  2026-10-30): GitHub's MCP server wants one even with PKCE, so an OAuth
  upstream with a client id may carry it. The hub sends it only to the
  token endpoint; the user's own goes into the keychain, a pool's comes
  with its list (`devstack pool upstreams add --client-secret … --scope …`),
  and the dashboard, the CLI and the audit log only say that one is set.
  Both upstream forms in the dashboard gain the client secret and the
  scopes (an edit there no longer drops the scopes). A token endpoint that
  refuses with `200` and an `error`, as GitHub's does, is taken as a
  refusal.

- **Worktrees show at once, and a stopped stack's lanes too**
  ([ADR-0078](docs/adr/0078-the-hub-follows-every-stacks-worktrees.md)):
  the hub follows every stack's worktrees and tells the dashboard when one
  is added, removed or switches branch, so the sidebar shows it without
  opening its stack first. A stack that does not run lists its worktrees
  as lanes not started; one opens a start card, and *Start here* or *Start
  in the pool* brings its daemon up and starts the lane, the main working
  tree's services left stopped. A lane the branch picker makes for a
  stopped stack opens there.
- **A stack's dot in the sidebar sums up its trees**: folded, it shows the
  worst of its trees' dots (a failed start first); unfolded it has none, as
  its trees show theirs. The main working tree's and a lane's dot are red
  when one of their services fails (as last seen), yellow for trouble on a
  lane's node. A stack whose daemon runs
  but nothing of it says `idle`, as one without a daemon says `offline`.
- **The sidebar keeps its order**: stacks by name, and a stack's trees
  with the main working tree first, then by name; a start or a stop no
  longer moves anything.
- **The tab follows you**: opening another stack or lane keeps the tab
  shown (Infrastructure, Commands, Usage, Activity), also coming back from
  the pool area, instead of going back to Overview.

### Fixed

- **`devstack up --on` moves a started lane**: a lane started on a node
  stayed there after `devstack down` (its lease and place stay, only its
  services stop), and `devstack up --on local` started it there again.
  `--on local` now brings it here, and `--on <node>` takes it to that node,
  as `devstack lane move` does; without `--on` it stays where it runs.
- **The MCP tool `up` does as `devstack up`**: in a worktree without `on`
  it starts the lane where this machine starts lanes by default (*Where
  lanes start*), not always here, and an `on` that names another place
  than where a started lane runs moves it there.
- **A lane on a node picks up edits**: its dev servers ran from a copy of
  the worktree that its daemon there never brought up to date, so hot
  reload showed the code of the lane's start; the file watcher took the
  lane's daemon on the node for a main tree, which runs in place.
- **Lanes on nodes survive a restart of this machine** (#379): a node
  ended a lane two minutes after its requester went quiet, so a reboot or a
  sleep lost every lane on nodes and the work running in them. A lease now
  lives an hour without renewals on a dedicated node, 15 minutes on another
  (`lease_grace_minutes` in a node's policy), and the daemon follows its
  lanes there again when it starts.
- **The pool's capacity history survives a restart of the coordinator**
  (ADR-0036): it keeps it in `history.json` and writes it every minute.
  The chart puts each point at its time, so a short history fills only its
  part of the hour or day, and a time without points stays a gap.

## [0.30.0] - 2026-10-29

The skills of a pool's set can be taken one by one: each switched on or
off, a group at once, grouped and tagged by their own frontmatter, and the
Skills page shows each set in its own card with its skills, when they were
written here and into which agents (ADR-0077). The pool area has tabs and
each machine a page of its own, and starting a lane shows where it would
go (ADR-0076). Fixed: a GitHub skill set's commit, an agent installed
since not showing, and dashboard details.

### Added

- **Skills one by one** ([ADR-0077](docs/adr/0077-a-sets-skills-are-grouped-and-switched-one-by-one.md)):
  each skill of an accepted set can be switched off and on again, a group
  at once; all are on when a set is accepted, and a skill the set gains
  later too. A skill's `metadata.group` and `metadata.tags` in its
  frontmatter group and tag it. The Skills page lists every skill as a
  row by group, with search, filters by set, state and group, when it was
  written here and into which agents, and its detail on a click.

### Changed

- **The pool area has tabs, and each machine a page** (ADR-0076): a pool
  shows *Overview*, *Machines*, *Lanes* and, for admins, *Admin* (requests
  to join, provisioning, the pool's MCP upstreams and skill sets, the admin
  log), instead of fifteen cards on one page. A machine's page holds its
  membership and its node side together, with what it reports, its policy,
  its capacity over time, the lanes on it and every admin action on it;
  the nodes and members tables are one list. *This machine* shows what
  holds in every pool: what this machine has and has free, its capacity
  over time, how each pool sees it, the lanes of others it runs, its own
  lanes on other machines, and where its lanes start. The overview's
  capacity shows each node as starting a lane does, and the pool's history
  stacked machine by machine, one colour each, against what the pool
  offered; a machine's page shows its own the same way. A badge sits where
  what waits for an admin is handled. The pool and the tab are in the URL
  (`#/pool/<pool>/machines/<id>`); `#/pool` still opens the pool shown
  last.
- **Starting a lane shows where it would go**: its machines are grouped by
  pool in their coordinator's order; a card opens the machine's page and
  its own *Start* starts the lane there; a pool's start names its pick, and
  pointing at a start button lights the machines it means.

### Fixed

- **A lane not started shows no tabs**: its start options stand in for its
  views, so Overview, Infrastructure and the others no longer all led to
  the same start page.
- **A tree not started says so first**: a dashed box across the page
  above its start options, which no running tree shows; the stack's
  offline banner no longer repeats it.
- **The pool's devstack column** no longer shows a stray "–" after a
  node's version when no update runs.
- **A GitHub skill set names its commit**: the set showed
  `pax_global_header` where its commit belongs, the name of the first
  entry of GitHub's archive (ADR-0074).
- **An agent installed since shows on the Skills page**: the hub looks
  again which agents are on the machine when the page opens, instead of
  only after another change.
- **"Check for updates" is hidden once an update is found**, beside
  "Update to X" in the version popover (#370).

## [0.29.0] - 2026-10-29

A pool hands out agent skills: an admin names skill sets (a GitHub
repository read with the coordinator's own token, or a folder on it), and
each member's hub installs the ones its user accepted into the user skill
folders of the coding agents switched on, never into a repository; a push
reaches every member within seconds (ADR-0074). Members no longer poll the
coordinator: one stream tells them which parts of the pool changed
(ADR-0073). Where a lane can start says what it takes once up beside its
peak (ADR-0075), and a lane without a lane image is refused before its
lease. Fixed: PowerShell from the dashboard, Zed on Windows, the MCP
upstreams page after a login, and dashboard details.

### Added

- **A pool hands out agent skills** ([ADR-0074](docs/adr/0074-a-pool-hands-out-skill-sets-the-hub-installs-them-for-the-agents.md)):
  an admin names skill sets (`devstack pool skills add`, or the pool
  area): a GitHub repository, read with the coordinator's own token, or a
  folder on the coordinator, given to every member, member ids or tags.
  Each member's hub offers them on the new *Skills* page and, once
  accepted, installs them into the user skill folders of the coding agents
  switched on there (Claude Code, Codex, OpenCode, Copilot, Cursor and
  some sixty more): no repository is touched. Updates come at once or wait
  for the user, per set; a skill of the user's own, or one changed by
  hand, is left alone. A push reaches every member within seconds through
  a signed `POST /v1/skills/refresh` (Hookaido's signature). "Open with"
  takes its agents from the same agent table.

### Changed

- **The pool is live, and nobody polls the coordinator** (ADR-0073): the
  coordinator tells its members over one stream (`GET /v1/events`) which
  parts of the pool changed, and each hub reads a part only then. The
  pool area, the capacity charts, where a lane can start, the guest lanes
  on this machine and the pool's MCP upstreams follow within about two
  seconds instead of every 10 s to a minute; a member removed from the
  pool loses the pool's upstreams at once. Update the coordinator first:
  with one of an earlier release the pool area is read when it opens and
  says it is not live.
- **A lane's need says what it takes once up** (ADR-0075): beside the
  peak, which includes its build, a node measures the 95th percentile of a
  lane's CPU and memory after it is up. Where a lane can start, the
  dashboard and `devstack pool placement` say "starts with up to 8.7 CPU
  and 7.2 GB, its build included, then runs on about 0.8 CPU and 2.1 GB".
  Admission is unchanged. Shown once a node of this release measured a run.

### Fixed

- **The MCP upstreams page follows a login**: after an OAuth login in the
  other tab, the list shows the upstream logged in by itself (it asks the
  hub every two seconds, and at once when you come back to the tab),
  instead of only after a reload.
- **Zed opens the folder on Windows**: the path menu's Zed opened an
  empty window there, as the link handed it `/D:/...`; it now hands
  `D:/...`.
- **PowerShell from the dashboard stays open**: the folder menu's
  PowerShell closed again at once, as it inherited the hub's empty input;
  it is started as a double-click starts it now (#359).
- **A lane without a lane image is refused before its lease**: a stack
  file that names neither `[lanes] image` nor `[lanes] dockerfile` cannot
  run on a node; the start in the pool is refused at once, placement marks
  every node not eligible with why, and the dashboard offers a prompt that
  names a fitting image (#366). devstack's own stack file names one (#364).
- **Dashboard details**: CPU says it is a share of one core (400 % is four
  busy), the lane card's figures have icons, the pending count takes the
  colour of what is pending, and a service's or container's detail closes
  with ×, Escape or a second click on its row (#361).

## [0.28.0] - 2026-10-28

A restart is warm, a rebuild or cold, from every restart button and the
command palette, and a lane restarts where it runs, on a node too
(ADR-0072); a group's start and stop take its containers along. A pool
can name MCP upstreams for its members, which each member's hub offers
and uses once its user accepted them, with that user's own login
(ADR-0069 option B). `devstack up` waits for the containers too.
Fixed: a lane's journal on a node, the dashboard's row columns, a node's
refusal that did not say what other starts hold, and logins lost in the
Windows Credential Manager.

### Added

- **Restart, Rebuild, Cold** ([ADR-0072](docs/adr/0072-a-restart-is-warm-a-rebuild-or-cold.md)):
  every restart button in the dashboard (a service row, a group's head, a
  lane's header) is a split button. A click restarts warm, from the build
  there is for the inputs, the data kept; its arrow offers Rebuild (built
  again even for inputs built before, the data kept) and, for a lane,
  Cold (built again and seeded again; asks first). The command palette has
  them too.
- **A lane restarts where it runs**: `POST /v1/lanes/{lane}/restart` with
  `{"mode": "warm" | "rebuild" | "cold"}`. On a node a warm restart and a
  rebuild go through the lane's own API, so its lease, node and ports
  stay; a cold restart stops it, throws its data away and starts it again
  at the same place. A group has `rebuild` too
  (`POST /v1/groups/{name}/rebuild`, `devstack restart --rebuild <group>`).
- **A lane's actions in one menu**: the header's Restart (Start for a
  stopped lane) has Rebuild, Cold…, Stop, Discard data… and Remove
  worktree… in its menu; the same menu opens from a lane's "…" button or a
  right click on its row in the branch picker. The separate "Stop
  worktree" and "Discard data" buttons are gone.
- **A pool names MCP upstreams for its members** (ADR-0069 option B):
  `devstack pool upstreams add|remove` (admins) or the pool area of the
  dashboard keep a list of URLs on the coordinator, never a secret or a
  command, each change in the audit log. Each member's hub offers them on
  its *MCP upstreams* page, from which pool, and uses one only once its
  user accepted it, with that user's own login; a new URL is accepted
  again, the user's own upstreams go first, and an entry the pool drops
  goes with its login.

### Changed

- **A group's start and stop take its containers along**, as its restart
  did: `devstack start|stop <group>` and the group's buttons start its
  containers before its services and stop them after (a lane leaves the
  main tree's `shared` ones alone). A group of containers only gets its
  buttons in the overview now. A lane on a node needs a node with devstack
  0.28.0 or later for this.

### Fixed

- **A lane on a node names its requester in its journal**: what the
  requester's daemon asks of the lane's daemon (a restart of its
  services, its start) showed as "by an unknown client" in that lane's
  *Activity*; it now shows as "by devstack". The client a person used is
  in the requester's journal.
- **A node that cannot take a lane says what other starts hold there.**
  For a minute after it is offered, a lease for another lane holds its
  room on its node; the node's figures in the dashboard do not count it,
  so a node with enough free read "cannot take it: offers 3.9 CPU …". The
  reason now adds "4.8 CPU and 1802 MiB more are held for a lane starting
  there".
- **A lane on a node keeps its journal** (#287): the requester's take of
  the lane daemon's telemetry lines, every 30 seconds, went into that
  daemon's journal as "take the telemetry lines by an unknown client" and
  pushed the lane's real changes out within about four hours; its log
  line was also the next take's telemetry. The take is no longer
  journaled or logged as a request.
- **The dashboard's rows line up**: a service's or container's usage,
  pin, state and actions stand in fixed columns, so they line up from row
  to row and under the group's usage in its head, whatever the ports and
  names; a row without usage keeps the column. The *Infrastructure* page
  shows its Compose groups one under the other at full width instead of
  in narrow columns that cut the container names short.
- **`devstack up` waits for the containers too** (#66): it waited for the
  autostart services only, so a stack of Compose groups alone answered
  right away while its images were still built and its containers started.
  It now follows every container its groups start (the group's
  `services`, or every container of its project; not those a profile
  skips, nor in a lane the `shared` ones) until it runs and, with a health
  check, is healthy, or ran to completion. A container not ready 300 s
  after the services, or a group whose Docker error holds for 10 s, fails
  the `up` with its state. The MCP tools `up` and `lane_start` wait the
  same way.
- **The dashboard's MCP upstreams page** has the spacing of the other
  cards: a header with the Add button, the text and the form inside the
  card's padding instead of on its border.
- **Logins in the Windows Credential Manager** can no longer be lost when
  two are written or removed at once (seen in the tests; parallel tool
  calls refreshing tokens could do it): the hub makes one keychain call at
  a time.

## [0.27.1] - 2026-10-28

0.27.0 as tagged: its release stopped before publishing, at advisories
that came out the same day. Fixed: the release's dependency check.

### Fixed

- **The release's advisory check** passes again: RUSTSEC-2026-0370,
  -0371 and -0372 mark zbus 5's `zvariant`, `zvariant_derive` and
  `zbus_names` unmaintained (they went into zbus 6; no vulnerability).
  Only the Linux keychain pulls them in (keyring 4.2 through
  secret-service 5.2, ADR-0069), which has no release on zbus 6 yet;
  `deny.toml` ignores the three until it has.

## [0.27.0] - 2026-10-28

A pool grows by machines a provisioner makes, for members an admin
allowed and within caps (ADR-0051). The MCP servers a user works with are
configured once in the hub, which logs in to them and keeps the login in
the keychain; `devstack mcp` offers their tools in every coding agent
(ADR-0069). The dashboard's Activity page shows the live events and the
journal in one timeline, with who changed what (ADR-0067), and the
dashboard writes no file of a repository any more: a change there is a
prompt for a coding agent (ADR-0071). A stack starts sooner: services
build while the containers start, what is independent starts side by
side, and a node keeps a member's build artifacts for the next lane. The
card of a lane not started compares this machine with the pool's nodes.

### Added

- **Where a lane starts, compared** (ADR-0036 addendum): the card of a
  lane not started shows this machine first, beside the pool's nodes, and
  per machine one chart for CPU and one for memory on the scale of all it
  has: the last hour with what a node offers (dashed), and now with the
  zone the lane would take on top, red where it does not fit. The lane's
  need is the coordinator's (its footprint in the pool, else the
  estimate): `GET /hub/pool/placement` gives it as `need` and `need_from`.
- **A pool grows by machines a provisioner makes** (ADR-0051): with
  `devstack node serve --provisioner <url>`, a lane the pool places that
  no node can take makes a machine through an HTTP service of the pool's
  own (it holds the cloud credentials, devstack none), for a member an
  admin allowed (`devstack node members provision <id> on`) and within
  caps (`devstack node provisioning`). The start waits for it as a phase
  of its own (`provision`, at most 10 minutes). The machine enrols once
  with a single-use token, only from the address the provisioner named
  (`devstack join --enrol`); a second use, or one from elsewhere, revokes
  it, deletes the machine and alarms the admins. Optionally an admin
  confirms each machine (`--confirm admin`, `devstack node confirm`), or a
  machine runs one repository's lanes (`--per repo`). Placement fills
  provisioned nodes before another is made; an idle one is given back
  after 30 minutes (`--idle-minutes`), deletions retried until confirmed,
  and the provisioner is told of every machine and lease to bill from. A
  member keeps its lanes off them with `devstack pool provisioned off`:
  whoever runs the provisioner can read the lanes there. The contract is
  in [pool.md](docs/pool.md#grow-by-provisioned-nodes); `devstack node
  mock-provisioner` (hidden) tries it on one machine.
- **MCP upstreams in the hub** (ADR-0069): the dashboard's new
  page *MCP upstreams* keeps the MCP servers a user works with once, per
  user: a URL, a prefix, which tools, and how it logs in. The hub logs in
  itself, with OAuth (it finds the authorization server, registers where
  the server allows it, PKCE; the browser comes back to the hub) or a
  token the user gives it, and keeps the login in the keychain (a file on
  a Linux machine without a Secret Service). `devstack mcp` offers their
  tools in every coding agent as `<prefix>__<tool>`, beside its own, and
  calls them through the hub, which starts when it does not run; the token
  never leaves the hub. One that is logged out or unreachable keeps the
  tools it listed last and answers with the dashboard's page; a change of
  the tools is announced (`notifications/tools/list_changed`). Without a
  hub (`DEVSTACK_NO_HUB`), upstreams without a login or with a token from
  the environment are asked directly. An upstream can also be a command the
  hub starts (stdio, `npx -y …`), as the user, with a base environment and
  only the variables set for it there, a token the hub keeps given in a
  variable of its choice; never a command from a repository or the pool.
- **The dashboard shows who changed the stack** (ADR-0067, addendum
  2026-10-27; #331): the Events page is now *Activity*, one timeline of
  the live events and the journal, which it loads on opening and so shows
  changes from before the page connected, each with its client (CLI, MCP
  server, dashboard, tray, devstack itself) and, refused, with the reason.
  Filters by client and lane. A lane on the main ports says since when and
  through what it holds them; a service's details its last action.
  `/v1/events` carries each new journal entry as a `journal` event, and
  whoever views a shared lane may read its `/v1/journal`.

### Changed

- **A stack starts sooner** (measured in the pool's telemetry: a lane on a
  node took about 154 s, of which 51 s waiting for its containers before
  any build, and 37 s building what an earlier lane had built). The
  services are built while the containers start, Compose groups that no
  `after` orders start side by side (here and on a node), and services
  whose `after` is done start side by side. A node keeps the member's
  build artifacts with its store (ADR-0062 addendum): the member's next
  lane with the same inputs copies them instead of building.
- **The dashboard writes no file of a repository** (ADR-0071): "Refresh
  skills", "Create draft" in "Add a stack" and "Copy the main tree's" for a
  worktree without a stack file are gone. Each is a prompt for a coding
  agent now (the new `skills` prompt, `setup`, `lane-file`), started in the
  user's agent or copied; the agent reads what it writes. While the stack
  file is behind, its banner speaks for the agent skills too, and hiding it
  hides both until the next minor devstack (before, the skills banner came
  up in its place). The hub's `POST /hub/stacks/init`,
  `POST /hub/stacks/{id}/skills` and `POST /hub/stacks/{id}/worktrees/stack-file`
  are gone. `devstack init` and `devstack skills install` stay in the CLI.

## [0.26.0] - 2026-10-27

Setting a repository up offers devstack's MCP server, and the dashboard
says when a stack's agents lack it. The dashboard gets a Usage tab that a
lane switch keeps, and a quieter "stack file behind" banner that can be
hidden until the next minor; agent skills count as outdated only when their
text changed. `devstack up --workers` runs the workers of a lane on a pool
node too (#314). Fixed: a lane's memory check looks at Docker Desktop's VM
(#309), a refused start on the pool says how to go on (#310), an emptied
linked `node_modules` is prepared again and the skills warn about it
(#311), and the upgrade prompt checks the version and asks before a
restart (#312).

### Added

- **Setting a repository up offers devstack's MCP server**: the setup
  prompt of "Add a stack" has the agent ask whether to register
  `devstack mcp` in the project's agent configuration (`.mcp.json`,
  `.vscode/mcp.json`, `.codex/config.toml`), suggesting yes; the upgrade
  prompt offers it where no entry is there. The stack's head in the
  dashboard shows *no MCP* when neither the project's nor the user's
  configuration registers it (`GET /hub/stacks/{id}/mcp`); its menu holds a
  prompt for a coding agent that adds the entry, or hides the label for the
  stack.
- **The dashboard's Usage view has a tab** beside Commands and Events. A
  switch to another lane of the same stack (or back to the main working
  tree) keeps the tab shown: from Usage of one lane to Usage of the next.
  A service's or container's detail goes to the overview, a command's run
  to the command list, since both belong to the lane left.

### Changed

- **The dashboard's "stack file behind" banner is one quiet line and can be
  hidden**: neutral instead of blue, one "Bring up to date" button whose
  menu holds the other agents, the copy and the prompt, and it says that the
  agent skills are older too instead of a second banner. Hidden, it stays
  hidden for that stack until the next minor devstack is installed; a patch
  release does not bring it back.
- **The agent skills count as outdated only when their text changed**: a new
  devstack whose skills read the same, apart from the version in their marker
  line and docs links, no longer asks for a refresh (dashboard, `status`,
  `doctor`, `skills check`).

### Fixed

- **`devstack up --workers` runs the workers of a lane on a node too**
  (#314): the flag never reached the node, so a worker gated by
  `{is_main}` stayed off there and its jobs stayed queued, with nothing
  saying so. It goes with the lane's start to the node's agent and its
  daemon (a profile's `workers` too), stays with the lane when it moves or
  the stack restarts, and `devstack lane list` says which lanes run their
  workers. A node before this release does not take it: `up` warns.
  `up --workers` on a lane that runs already says it applies at its next
  start, on a node as here.

- **A lane's memory check looks at Docker Desktop's VM** (#309): on Windows
  and macOS the check compared the whole need with the host's free memory,
  while the containers run in Docker Desktop's VM with a limit of its own;
  a lane that did not fit there started and the engine hung. The
  containers' part is now checked against what is free in the VM, the
  services' part against the host, and the refusal names the limit.
  `devstack doctor` shows the VM's memory, what the running containers
  use of it and the host's free memory.
- **A refused start on the pool says how to go on** (#310): the error now
  names `devstack pool placement`, another node and `devstack up --on
  local`, and when the pool is the machine's default, that running here is
  the user's call. `--on <this machine's name or id>` runs the lane here
  instead of being refused as a node not granted lanes. The skill's rows
  say the same.
- **The skills warn about a linked `node_modules`** (#311): a directory
  `prepare.link` puts in a worktree is the lane's copy; reinstalling or
  deleting it there empties what the lane runs from. The `devstack` and
  `devstack-config` skills say so and how to get one's own. devstack
  counts the entries of a linked directory once prepared; one that lost
  more than a tenth of them is prepared again (a local lane at its
  service's next start, with a notice and `prepare_copy_emptied` in the
  log; a lane on a node at the next look, into its other copy).
- **The upgrade prompt checks the version and asks before a restart**
  (#312): it starts with `devstack --version`, and before restarting the
  stack it has the agent look for lanes and other sessions and ask; the
  restart keeps the containers (`down --keep-infra`).

## [0.25.0] - 2026-10-27

A stop takes the stack's containers too, as stopping a lane already did;
`--keep-infra` leaves them running (ADR-0068). Who changed the stack at
runtime, and through which client, is on record: `devstack journal`, and
`devstack status` says who gave a lane the main ports (ADR-0067). Fixed: a
lane on a node keeps a whole `node_modules` while new inputs are prepared
(#305), a measured CPU need no longer locks a repository out of the pool
(ADR-0066), the dashboard's banners are spaced apart.

### Added

- **Who changed the stack at runtime is on record** (ADR-0067): the CLI,
  the MCP server, the tray and the dashboard (through the hub) say which
  client they are, and the daemon keeps the last 500 changes with it in
  `.devstack/journal.ndjson`: `devstack journal`, the MCP tool `journal`,
  `GET /v1/journal`. `devstack status` says who gave a lane the main ports
  and when, and who stopped a service last. An agent can tell a user's
  decision from a fault; the skill tells it to look there first.

### Changed

- **A stop takes the containers too** (ADR-0068): `devstack down`, the
  dashboard's stop and the MCP tool `down` remove the stack's containers
  along with its services, as stopping a lane already did; their volumes,
  and with them the data, stay. `devstack down --keep-infra` (the box "Keep
  its containers running" in the dashboard, `keep_infra` on the MCP tool,
  `infra=false` on the API) leaves them running for a faster next start.
  `--infra` is still accepted and does what `down` does now. **Breaking**
  for a script that relied on `down` keeping the containers: it adds
  `--keep-infra`. A restart of the stack still keeps them.
- **Lanes that run keep only what they use** (ADR-0068): the main tree's
  stop while lanes run used to keep every one of its containers, also with
  `--infra`. It now removes them except the `shared` ones a lane on this
  machine uses (ADR-0030) and those a `lanes = false` service comes
  `after`, and says which stayed.

### Fixed

- **A lane on a node keeps a whole `node_modules` while new inputs are
  prepared** (#305, ADR-0063 addendum): when the lockfile changed in its
  worktree, `prepare` ran `npm ci` in the very copy the worktree was linked
  to, which empties `node_modules` first; a `prepare` that then failed left
  the worktree with a few packages and nothing in the log. The new inputs
  are prepared in a second copy and the link moves once it is whole; a
  failure keeps the copy it had (`linked (stale)`, with why) and is logged
  (`prepare_failed`).
- **A measured CPU need no longer locks a repository out of the pool**
  (ADR-0066): a build takes every core that is free, so a lane's measured
  CPU peak rose with each run on an idler node until it was more than any
  node offers; then no lane of the repository started, and with no run the
  footprint never came down. A node now counts at most half of the most it
  offers its lanes (its share of its cores, at most `--max-cpus`), and the coordinator
  counts CPU from such runs only: a repository locked out already starts
  again once the coordinator is updated, with no edit of `footprints.json`.
- **The dashboard's banners are spaced apart** (#301): notices, the upgrade
  and the skills banner above a stack sat directly on top of each other.

## [0.24.1] - 2026-10-27

Fixes of warming the store (ADR-0065): a second service with the same
`prepare` warms and shares the first one's entry instead of failing on its
`version`, and a warm lease on a node gets the ref's files, so a stack with
`[lanes] dockerfile` builds its lane image there.

### Fixed

- **A second service with the same `prepare` warms, and shares the entry**
  (#297): a service whose `prepare` never ran here had no log directory, so
  its `version` (`node --version`) failed with "path not found" and it was
  not warmed, again at every commit. Its log directory is made first. A
  store key now covers the `outputs` too, and a service finds the entry
  another service made with the same `run`, `cwd`, inputs, outputs and
  `version`, instead of running `npm ci` once more. Entries made before
  have another key and are not hit once more; the sweep removes them.
- **A warm lease on a node gets the ref's files** (#298): its checkout lies
  under `.devstack/`, which git ignores, so the sync sent nearly nothing,
  and a stack with `[lanes] dockerfile` failed to build its lane image
  ("dockerfile not found"). The files come from the checkout's own index.

## [0.24.0] - 2026-10-26

A lane on a pool node now gets what its `prepare` makes without a second
install: its worktree here is linked to a copy from this machine's store, so
a pre-commit hook with `npx eslint` runs there (ADR-0063), and the node keeps
a store per member and repository, so the next lane with the same lockfile
copies `node_modules` instead of running `npm ci` (ADR-0062). With
`[prepare] warm = ["origin/main"]` the store is filled ahead for the main
branch, here and on the nodes the repository's lanes use (ADR-0065), and the
dashboard shows where each `prepare` came from and what the store holds.
The daemon in a lane's container sends its own lines through its requester,
under the member's consent (ADR-0037 addendum).

### Added

- **The store is warmed for a ref before a lane needs it** (ADR-0065,
  #290): `[prepare] warm = ["origin/main"]`. devstack reads the ref every
  minute (it never fetches); a new commit, quiet for two minutes, is
  checked out under `.devstack/warm/` as git checks it out, with an index
  of its own, and each service's `prepare` with `outputs` is made into the
  store unless it has the key, in the background. The nodes this
  repository's lanes ran on get a warm lease that runs only `prepare` into
  the member's store there and ends; a node's policy can refuse them
  (`warm = false`), a node before 0.24.0 is not asked. A file with `warm`
  says `requires = "0.24.0"`.
- **The dashboard shows the store of what `prepare` makes** (ADR-0062,
  #291). A service's detail view says where its last `prepare` outputs came
  from: copied out of the store (the key, the copy's time, what `prepare`
  took when it made the entry) or a run (its time, and why the store gave
  nothing: no entry for these inputs, copying slower than running, `version`
  failed, an output git tracks). The usage page has a line with the store's
  entries and size, which opens the list (service, key, outputs, size, last
  used, which lanes use it) with a remove action per entry. The pool view
  shows a node's store beside what it keeps. API: `ServiceView.prepare`,
  `GET /v1/store`, `DELETE /v1/store/{service}/{key}`, and `kept.store_bytes`
  in a node's report (older nodes omit it).

- **A pool node keeps a store of what `prepare` makes** (ADR-0062, #277),
  per member and repository: a lane on the node reads it (read-only) and
  copies an entry with the same inputs, platform and lane image instead of
  running `npm ci`; what it prepares goes into its slot's outbox, and the
  node takes it into the store within 15 s. Entries go after the node's
  retention for kept lanes, count with the member's kept lanes (the least
  recently used go first over the room) and go with the member. Needs the
  node on this version.

- **The worktree of a lane on a node gets `prepare.link` too** (ADR-0063,
  #277): a pre-commit hook with `npx eslint` there no longer needs a
  hand-run `npm ci`. With `outputs`, devstack checks the worktree's inputs
  every 15 s; when their key is new it copies this machine's store entry
  into `.devstack/lane-<name>/linked/` or runs `prepare` there once, keeps
  the result in the store, and links the worktree to it (built for this
  machine, not the node's platform). `devstack lane list`, `status` and the
  dashboard's lane header say per path `linked`, `linked (store)`,
  `preparing` or `not linked` with why. The links go when the lane stops,
  moves or goes.

- **A lane on a node is in the pool's telemetry from the inside** (ADR-0037
  addendum, #287): its own daemon sent nothing, having no membership. It now
  keeps its diagnostic lines (the newest 5,000), and the daemon that started
  the lane takes them every 30 s and sends them with its own, under its
  consent, as lines of that lane on its node (`place` `remote`): its
  services, builds, `prepare`, notices and failed requests. Needs the node
  on this version too; an older node's lane answers `404` and is skipped.

## [0.23.0] - 2026-10-26

One `npm ci` per lockfile and machine instead of one per lane: what
`prepare` makes is kept in a store per machine and repository, keyed by its
inputs, the platform and the toolchain's version, and the next lane or build
with the same key copies it (ADR-0062; on Windows 5 s instead of 23 s for a
`node_modules` of 24,500 files). Compose files are told the lane they run
for, and a lane on a node gives its native services its name (ADR-0064), so
a login cookie stays apart per tree in containers too. Fixed: a lane on a
node keeps its lease through a long first sync and is said when a reboot
lost it; a Linux tray menu shows no stale item.

### Added

- **`prepare.outputs` and `prepare.version`** (ADR-0062, #277), checked by
  `devstack check`: the directories `prepare` makes, inside the repository,
  and a command whose output keys them (`node --version`), for the store
  that keeps them per machine and repository so a second lane with the same
  lockfile skips `npm ci`. With `outputs`, each `link` is one of them or
  inside one; `version` needs `outputs`. A file with either says
  `requires = "0.23.0"`.
- **What `prepare` makes is kept in a store** (ADR-0062, #277): with
  `outputs`, a lane or build whose `prepare` has the same `run`, `cwd`,
  inputs, platform and `version` as one before copies its directories from
  `.devstack/store/` instead of running it, 32 files at once. Measured on
  Windows: a `node_modules` of 24,500 files copies in 5 s where `npm ci`
  took 23 s (NTFS), and in 2 to 3 s where it took 45 s (Dev Drive). Two
  copies preparing the same key prepare it once. Entries no copy used for
  14 days go; `devstack lane prune --older-than` removes them sooner.
  Lanes on a node do not use a store yet.
- **Compose files are told the lane** (ADR-0064, #280): every `docker
  compose` call devstack makes for a group, and every `exec` step of a
  command, gets `DEVSTACK_LANE` (`main` in the main tree) and
  `DEVSTACK_LANE_SUFFIX` (empty there, `_<lane>` in a lane, as
  `{lane_suffix}`), on a node with the lane's name as its developer calls
  it. A container keeps a login cookie apart per tree with
  `app_refresh${DEVSTACK_LANE_SUFFIX:-}`, and the files give the same value
  without devstack. `devstack check` warns about either read without a
  default and about a `DEVSTACK_LANE_*` devstack does not set. No stack-file
  key: no `requires`.

### Fixed

- **A lane on a node gives its native services its name** (ADR-0064
  addendum, #284): `{lane}`, `{lane_suffix}` and a native process's
  `DEVSTACK_LANE` were `main`, empty and `main` there, because the lane's
  daemon runs as a main tree, while its Compose calls were told the lane's
  name. They now have the values a local lane of that name has, in services
  and in commands, so a login cookie named with `{lane_suffix}` no longer
  collides with the main tree's on `localhost`. `{is_main}`,
  `DEVSTACK_SLOT` and `{compose.<group>.project}` stay the node's own.
- **A pool call that only reads survives a connection the other side
  broke**: `devstack join`, asking whether this machine is admitted, and
  what a member reads from the coordinator ask once more when the
  connection broke before an answer, instead of failing. On macOS this
  showed as `Invalid argument (os error 22)`.
- **A lane on a node keeps its lease through a long first sync** (#276):
  a start whose first sync took 90 s lost its lease, since nothing renewed
  it between the grant and the first renewal of the followed lane; it is
  renewed from the grant on. A file that changed between hashing and upload
  no longer makes the node refuse the whole sync, a sync the lane's end
  overtakes is dropped instead of reported as failed, and a lane being
  removed (or whose worktree lost its `.git`) syncs no more, so a worktree
  on its way out is not mirrored to the node as deleted.
- **A lane on a node lost to a reboot is said** (#275, ADR-0052 point 6):
  after the developer's machine restarted, the next daemon showed such a
  lane as merely stopped. It now finds the note the lane left while it was
  followed, releases the lease if it still runs, and says with the lane why
  it is gone and how to start it again. The first sync to a node hashes
  files without a cached hash on several threads (22 to 90 s for 7,200
  files on a machine with a slow virus scanner), and `node_lease_ended`
  says why: released, expired or ended by an admin.
- **A Linux tray menu item keeps no label of the item before it** (#272):
  when a stack started and its submenu grew, GNOME's AppIndicator extension
  showed a second, greyed `Quit Tray`; each new menu layout now numbers its
  items after the old one's.

## [0.22.1] - 2026-10-24

Fixes of the tray: it comes back after an update on Linux, its menu on
Windows has no empty column and even marks, and what it opens comes to the
front on Wayland where the browser lets it. The overview's last row keeps
the card's round corners.

### Fixed

- **What the tray opens comes to the front on Wayland**, where the
  browser lets it: the tray takes the activation token GNOME and KDE offer
  with a click (`ProvideXdgActivationToken`) and hands it to the program
  the click starts (`XDG_ACTIVATION_TOKEN`, `DESKTOP_STARTUP_ID`), once,
  and only within ten seconds of the click. A dashboard opened in a browser
  tab now comes forward instead of GNOME saying "… is ready". The installed
  app already open in the background still gets that notice: Chromium
  applies a handed-over token to new tabs only, not to an app window it
  reuses. *Open Folder*, which the hub opens, is not covered yet.
- **The overview's last row in a group keeps the card's round corners**:
  a selected or hovered row at the end of a group (a group of one service,
  say) ended square in the card's rounded bottom.
- **The tray's menu on Windows: no empty column, even marks.** The menu
  kept a column for check marks it never shows, and the marks before each
  stack (`●`, `○`, ...) came from different fonts, in different sizes. A
  stack's state is a dot in the icon's colours now, in a column of its own;
  the other menus have no column. Linux and macOS keep the marks as text.
- **The tray comes back after an update on Linux.** The tray of the old
  devstack hands over to the hub's new one by starting itself again, but
  Linux names a binary replaced while it runs `<path> (deleted)`: the start
  failed ("No such file or directory"), and the new hub's tray had already
  given way to the old one, so none was left. It starts the binary at its
  path now; and a hub whose tray gave way to an older one starts its own
  once that one is gone, so an update from 0.22.0 or earlier keeps the
  tray too. On 0.22.0, `devstack hub tray on` brings it back.

## [0.22.0] - 2026-10-24

The dashboard opens in its installed app (ADR-0061): with the dashboard
installed in Chrome, Edge, Brave or Chromium, the tray, `devstack ui` and a
notification open it there, on Linux and Windows, instead of a browser tab.
Fixed: the tray's menu on Windows follows dark mode; a lane its owner threw
away on a node no longer comes back.

### Added

- **The dashboard opens in its installed app** (ADR-0061). With
  the dashboard installed as an app in Chrome, Edge, Brave or Chromium, the
  tray's *Open Dashboard*, `devstack ui` and a click on a notification open
  it there instead of in a browser tab: on Linux found by its launcher (the
  applications folder and the desktop folder), on Windows by the browser
  profile it is installed in; not on macOS yet. The app is recognised by
  the id Chromium derives from the hub's origin. The manifest asks for the
  open window to be reused (`launch_handler`), and names its `id`.
  `--browser`, `DEVSTACK_BROWSER` and `BROWSER` still win.

### Fixed

- **A lane its owner threw away on a node no longer comes back.** When a
  lane was leased again while the end of its previous lease was still
  taking it down, the second lease's end marked the slot free too early: a
  purge then removed it, and the first end wrote it back. The node counts
  what keeps a slot busy now.
- **The tray's menu on Windows follows dark mode.** It was light with the
  system's apps set to dark. It takes the mode of apps now, and follows a
  change while it runs; before Windows 10 1809 it stays light.

## [0.21.0] - 2026-10-23

A tray icon on Windows, Linux and macOS, a client of the hub (ADR-0060). A
profile can leave out containers, whole Compose groups and services
(ADR-0058); a service's `stop` command ends what its `run` started outside
its process tree, a `docker run` container (ADR-0059). The dashboard's
sidebar can be hidden and resized. Fixed: a lane carried over a restart
warned against the previous release; the dashboard's prompts ask which
branch a commit goes on.

### Added

- **The dashboard's sidebar can be hidden and resized.** A button in the
  top bar, Ctrl+B (Cmd+B) or the command palette shows and hides it; on a
  wide screen it stays as it was left, on a narrow one it opens as a drawer
  over the page and closes again when a stack or worktree is chosen, on
  Escape or a click beside it. Its edge is dragged for its width (arrow keys
  too, a double click sets it back), kept across reloads.
- **A tray icon on Windows, Linux and macOS** (ADR-0060, #1). The hub
  starts `devstack tray`: the dashboard's mark in the notification area
  (Windows), as a StatusNotifierItem (Linux: KDE, Xfce, GNOME with the
  AppIndicator extension; the binary stays static) or in the menu bar
  (macOS, from the menu bar client contributed in #248). Green when
  something runs, amber while a stack starts or stops, red when something
  needs attention, grey when nothing runs. Its menu opens the dashboard,
  lists every stack with what needs attention (a click opens that service
  in the dashboard), and starts, stops or opens a stack's folder. It is a
  client of the hub, which says what it shows (`GET /hub/summary`, the same
  as what notifies); quitting it stops nothing. `devstack hub tray off`
  keeps it off, `on` brings it back; `DEVSTACK_NO_TRAY` too.
- **A profile can leave out containers, whole Compose groups and services**
  (ADR-0058, #244). `[profiles.<name>] skip = ["compose.search",
  "compose.app.scanner", "indexer"]` makes a light profile for daily work:
  what it skips does not start with the tree, a skipped container an earlier
  start left running is stopped, and each still starts on demand (`devstack
  start compose.app.scanner`). A service that starts with the profile and
  uses a skipped container's address is an error in the profile's check. A
  lane on a node does not create what its profile skips. A file with `skip`
  wants `requires = "0.21.0"`.
- **A service's `stop` command** (ADR-0059, #245): `[services.<name>]
  stop = "docker rm -f api{lane_suffix}-{port}"` ends what `run` started
  outside its process tree, a container of a `docker run` service. It
  runs whenever an instance ends (a stop, a replacement, a failed start,
  one that ended by itself), before the graceful signal, with the
  instance's placeholders, at most 30 s; after a crash the next start runs
  the ones recorded. `docs/stack-file.md` describes a container as a
  service (`--init`, `--rm`, a name per instance). A file with `stop` says
  `requires = "0.21.0"`.

### Fixed

- **A lane on a node carried over a restart is warned about against the
  devstack that runs it now.** The warning that the node or the coordinator
  runs another release was made once, when the lane was leased, and carried
  over a restart as a text (ADR-0052): after an update to 0.20.0 the lane
  still read "the node … runs devstack 0.20.0, this machine devstack
  0.19.0" while every side ran 0.20.0. The daemon now carries the
  coordinator's release instead and makes the warning again; a lane carried
  by 0.20.0 loses the coordinator's part, which only that daemon knew.
- **The dashboard's prompts ask which branch a commit goes on.** They said
  to ask before committing, not where: a coding agent took the branch
  checked out, which may be another piece of work's. Each prompt now has
  the agent name the branch when it asks.

## [0.20.0] - 2026-10-23

macOS as a developer platform in preview, installed with Homebrew on macOS
and Linux, with arm64 Linux builds (ADR-0054). A lane on a node relays its
UDP ports (ADR-0056); a port a container announces moves with its lane
(ADR-0057); commands reach the tree's own containers
(`{compose.<group>.project}`). A lane whose branch has no stack file says
so (ADR-0055); whoever a lane is shared with connects to it (ADR-0053); the
dashboard's upgrade goes by `[stack] reviewed`. Fixed: `restart_on` for the
files in a folder, ports held on `0.0.0.0` on Windows, the hub and a node
agent reporting over each other, a job run twice for one edit.

### Added

- **macOS, in preview** (ADR-0054, #66): release builds for Apple Silicon
  and Intel, and for arm64 Linux; `install.sh` takes them, and Homebrew
  installs devstack on macOS and Linux (`brew install
  nuetzliches/tap/devstack`), updated through `brew upgrade` by `devstack
  update` and the dashboard. CI runs the checks and the daemon's integration
  test on macOS. On macOS the file watcher takes the real paths FSEvents
  reports (`/private/tmp`, a symlinked project folder) back under the
  repository, and a port another process listens on with every address
  (`*:port`) counts as taken.
- **A lane whose branch has no stack file says so, and can be given one**
  (ADR-0055). Such a lane ran with the main working tree's stack file
  without saying so, and failed on a node of the pool (`the stack file
  'devstack.toml': …`), since the node found none in the synced worktree.
  Now the main tree's file is synced to the node as well, so a lane runs
  with the same file there as here. The branch picker marks a branch without
  one (`stack_file` in `GET /hub/stacks/{id}/branches`), and the lane's page
  says that the lane runs with the main tree's file (`main_stack_file` in
  `GET /v1/lanes`). From there the main tree's file can be copied into the
  worktree (`POST /hub/stacks/{id}/worktrees/stack-file`; never over a
  file, nothing committed), or a coding agent can be started to adapt it to
  the branch (the prompt `lane-file`). A stack file below the repository's
  root (`-f config/devstack.toml`) is now found in a lane at the same path,
  not only at the worktree's root.
- **UDP ports of a lane on a node are relayed** (ADR-0056, #219). A
  container port published as UDP (`53/udp`, a game's voice port) on a lane
  running on a pool node now reaches `localhost:<port>` here like its TCP
  ports. Each client gets a tunnel of its own through the node, which ends
  after 60 s without a datagram; datagrams that arrive before the container
  answers are lost, as on a network, and the client's next one tries again.
  A node with a devstack before 0.20.0 relays no UDP: the lane's page and
  `devstack lane list` name such ports as not forwarded and say why
  (`not_forwarded_reason` in `GET /v1/lanes`). The main slot still moves TCP
  ports only.
- **A port a container announces moves with its lane** (ADR-0057, #222). A
  server that tells its clients its own port (a WebRTC media server's ICE
  candidates, a broker's advertised listeners) sent a lane's clients to the
  main tree's server, since a lane moved only the host side of a published
  port. Name such ports in the Compose group, `announced_ports =
  ["media:7881", "media:7882/udp"]`, each published 1:1 (`7881:7881`): a
  lane moves them inside the container too (`7981:7981`). Every `docker
  compose` call of the group and every `exec` step of a command gets
  `DEVSTACK_PORT_MEDIA_7881` with the number clients reach in this tree;
  pass it to the server's listen and announce settings with the files' port
  as default (`${DEVSTACK_PORT_MEDIA_7881:-7881}`), so the files still run
  without devstack. `{compose.app.media.7881.port}` is `7981` in the first
  lane; a lane on a node works the same. `devstack check` rejects entries
  not published 1:1 and warns about variables misspelt, unused or read
  without a default. A file that uses the key needs `requires = "0.20.0"`.
- **`{compose.<group>.project}`: a Compose group's project as this tree
  runs it** (#222): `<project>` in the main working tree, `<project>-<lane>`
  in a lane. `docker compose -p {compose.app.project} exec -T db ...` in a
  command acts on the lane's own database in a lane; with the project name
  written out it acted on the main tree's. The reference's `reset-db`
  example uses it now. `devstack check` warns about a dev server whose
  folder has a `package.json` and no `prepare`.

### Changed

- **`devstack status` lists Compose containers apart from services**
  (#184): containers have their own `CONTAINER` / `STATE` / `PORTS` table,
  by group; the `SERVICE` table shows only when the stack has
  `[services.*]` entries, which is what "service" means in the stack file
  and in "main ports".
- **The dashboard's upgrade goes by the stack file, `[stack] reviewed`, not
  by the agent skills** (ADR-0046 amended). "Refresh skills" rewrote the
  version the skills name, and the banner that offered a coding agent the
  upgrade went away with nothing done to the stack file. The stack file
  now says which devstack it was last brought up to date with (`reviewed =
  "0.20.0"` in `[stack]`); the upgrade prompt has the agent set it at the
  end, and `devstack init` writes it. A file without it is offered the
  upgrade, from the skills' version while they are older. The two banners
  are apart: the upgrade's, and the skills' with "Refresh skills". New in
  the hub's API: `GET /hub/stacks/{id}/upgrade`. A devstack before 0.20.0
  does not know the key: `devstack check` warns while `requires` is lower.
- **The release adds no second winget pull request for the new package**:
  while `nuetzliches.devstack` is not in the winget catalog and a pull
  request for it is open, a release does not submit another one (each did:
  0.16.0 to 0.19.0 opened four). A version already in the catalog or
  already submitted is not submitted again. The title says *New package*
  until the package is in, *New version* after. A new `winget` workflow
  submits a published release by hand (`gh workflow run winget.yml -f
  tag=vX.Y.Z`), for the version then current once the first pull request is
  merged; `force` submits despite an open one. The steps live in
  `packaging/winget/render.ps1` and `submit.ps1`, used by both workflows.
- **Whoever a lane is shared with connects to it, and disconnects again**
  (ADR-0053, ADR-0035 point 3 amended). Seeing or viewing a shared lane
  opens no port on this machine. *Connect* (in the lane's header, in the
  pool area, `devstack pool connect <lane>`) forwards every service it
  shares at once, each on its owner's port if free here, so its services
  reach each other as on the owner's machine; *Disconnect* (`devstack pool
  disconnect <lane>`) closes them, connections in flight included, and
  frees the ports. Opening a service (a link, `devstack open`) connects its
  lane. Until now each click forwarded one service, on the owner's port,
  until the hub stopped, unseen: the member's own `devstack up` could fail
  on that port. The sidebar dims a shared lane that is not connected; the
  header names each service's port here and one that is not the owner's.
  A lane no longer shared with this machine is disconnected.

### Fixed

- **`restart_on` restarts a dev server for every file in a folder it
  names, and says why** (#221). `restart_on = ["src/api"]` matched only the
  folder's own path, so a file created, saved or deleted in it restarted
  nothing until the OS happened to report the folder itself: on Windows
  seconds to minutes later, on Linux never. A folder in `restart_on` (dev
  servers and Compose services) now covers what it holds, as `src/api/**`
  does, and the restart follows within the 2 s debounce. A change made while
  the dev server starts or restarts restarts it once more when it is up;
  Python's caches (`__pycache__`, `.pytest_cache`, `.mypy_cache`,
  `.ruff_cache`) never count. The daemon log has a `restart_on` line per
  restart with the paths, when the first changed and how long it waited.
- **On Windows, a port another program holds on every address counts as
  taken** (#226). A dev server on `0.0.0.0` or a port Docker Desktop
  publishes held the port unnoticed: Windows lets a bind on `127.0.0.1`
  succeed beside it, and the service devstack started then failed with
  "address in use". devstack reads the system's table of listeners (well
  under a millisecond, no port opened, no firewall prompt).
- **The hub and a node agent on the same machine no longer report over each
  other** (#170). Both reported to the coordinator as the same member; after
  each of the hub's reports the machine showed no node agent and its leases
  came back new, without their sharing. The agent holds `node/lock` while it
  runs, the hub does not report for that pool then (`agent` in `GET
  /hub/pool/share`), and a second agent of the same member is refused.
- **Lanes: commands and dev servers** (#222). A command's `start`, `stop` or
  `restart` step on a `lanes = false` service is skipped in a lane, with a
  line in the run's log, instead of failing the command. When the installed
  devstack is new enough but the main tree's daemon is older, a stack file
  that needs the new one says to restart that daemon ("Restart stack"), not
  to update devstack. A dev server without `prepare` that ends in a lane
  before it is ready says the lane's copy has no `node_modules`. The
  reference adds that `{port}` in a dev server's `env` works in a lane, and
  covers cookies shared across ports on `localhost` and Origin checks.
- **One edit makes one candidate per service, at the same moment** (#233).
  The watcher reports a change more than once (macOS above all), and a
  service could start building 200 ms after another for the same edit: two
  services after the same job then ran the job twice. A change reported
  while `devstack restart` of its service is still under way waits for it,
  and is dropped when the restart built it already.
- **A lane on a node keeps its data across a quick release and lease**: the
  node wrote `slot.json` in place, and the next lease could read it half
  written and start fresh. It is written whole now.
- **The overview's usage card names the lane shown**: for a lane on a node
  it said "Lane main" (the lane's own daemon there calls its tree `main`).
  CPU reads with one decimal up to 100% (4.5% next to 23.0%), whole numbers
  above.
- **A hub that is still starting is no longer taken for another user's
  program.** The hub bound its port before its setup, of which a first
  `docker version` alone may take 5 s on a busy machine or while Docker
  Desktop starts; the port took connections it did not answer, and a CLI
  command in that time (`devstack ui`, `devstack hub status`, `devstack
  open`), which waits 3 s for the hub's answer, said "port … answers, but
  not as a devstack hub of this user" and gave up. The hub now binds its
  port last: what accepts a connection answers it.

## [0.19.0] - 2026-10-22

A restart of the stack carries its lanes over to the next daemon
(ADR-0052). The agent skills go where the stack file says (`[agents]
skills`); the dashboard says when a repository was set up with an older
devstack and starts a coding agent with its prompt (ADR-0046 amended). A
node's policy says what part of its free CPU and memory it offers. A lane
takes the main ports with a service stopped; the hub's failures that only
reached its log are shown; a lane on a node says which UDP ports are not
forwarded.

### Added

- **A node's policy says what part of its free CPU and memory it offers**
  (`share_percent`, 1 to 100; ADR-0031 point 3 amended). Until now a node
  offered half of what is free, below its caps: a dedicated server nobody
  works on can now offer more. An admin sets it in the dashboard's policy
  form ("Offers of what is free (%)") or with `devstack node members policy
  <node> --share-percent 80`; a node's own `policy.json` can too, and the
  smaller holds. `--max-cpus` and `--max-memory-gib` still cap it.

- **`[agents] skills` in the stack file: where the agent skills go.**
  `devstack skills install` writes the generated skills into each folder it
  names: `.claude/skills` (Claude Code, still the default), `.agents/skills`
  (Codex, Gemini CLI and most others), or both. `devstack init` fills it in
  from what the repository shows (`CLAUDE.md`, `AGENTS.md`, `.cursor/`, ...).
  A generated skill in another agent's folder (one written with `--dir`) is
  now found too: `devstack status`, `doctor`, `skills check` and the
  dashboard report it when it is out of date, and `skills install`
  refreshes it there. Skills are named by their folder in those reports
  (`.agents/skills/devstack`). A stack file that uses `[agents]` needs
  `[stack] requires` at this version.

- **The dashboard says when a repository was set up with an older
  devstack**, and hands a coding agent a prompt to bring it up to date. The
  generated agent skills name the devstack that wrote them; when they no
  longer match the one installed, a banner on the stack names both versions
  and offers the prompt (the changelog in between, the stack file against
  the reference, `devstack check` and `doctor`, the skills, a restart) and a
  plain "Refresh skills" (`devstack skills install`, by the hub). Skills that
  only no longer match the stack file get the refresh alone; skills a newer
  devstack wrote are left as they are. New in the hub's API:
  `GET`/`POST /hub/stacks/{id}/skills`.
- **A coding agent started with the dashboard's prompt** (ADR-0046,
  amended). Where the dashboard has a prompt, it also offers the agents it
  found that take one: Claude Desktop and Claude Code open in the folder
  with the prompt filled in (you send it), Orca starts on it at once (asked
  first). The hub writes every prompt; the page only names which. New
  prompts: a stack file that does not load ("Add a stack"), and a stack
  whose start from the dashboard failed (with the end of `devstack up`'s
  output and its log). New in the hub's API: `GET /hub/prompt`,
  `POST /hub/agent`, and `prompt` in `GET /hub/openers`.

### Changed

- **"Restart stack" switches the daemon to the installed devstack while
  lanes run too** (ADR-0052). Before, a restart with a lane running only
  restarted the main tree's services in the old daemon, so the banner
  "<stack> runs devstack X, devstack Y is installed" stayed until every lane
  was stopped. Now the daemon leaves its lanes to the next one: a lane on a
  node keeps running there (the next daemon renews its lease and forwards
  its ports again), a lane here starts again from the builds it ran, and
  the lane that served the main ports gets them back. The confirmation says
  which lanes go where; a daemon of an earlier release cannot do it, and
  then the confirmation says its lanes stop. New: `restart=true` on
  `POST /hub/stacks/{id}/down` and `POST /v1/shutdown`, `carries_lanes` on
  a stack's daemon. Telemetry: `lane_carried`, `lane_not_carried`,
  `main_slot_carried`, `daemon_stopping` with what a restart carries, and
  `daemon_outdated` from the hub (once per stack and release of its daemon).
- **A service's build list shows the newest ten**, the rest behind "Show
  more". The list is read from the diagnostic log (5 MB, one rotated file);
  what builds keep on disk is bounded apart from it: the newest five
  artifacts per service and whatever a tree or lane runs or may go back to,
  and the newest ten build logs. Each build now says what of it is still
  there (`artifact`, `log` in `/v1/services/{name}/builds`): a kept artifact
  is marked, and a build whose log is gone is shown faint and opens nothing.

### Fixed

- **A lane starting on a node no longer reads that the node cannot take
  it.** The start view ranks the pool's nodes for the lane, and its own
  lease, just admitted, counted against the node's offer for three minutes:
  the node it was starting on said "cannot take it: offers 2.1 CPU …, the
  lane needs 9.2 CPU". `GET /v1/placement` now counts the room a lane's own
  leases hold as the lane's, and the node it starts on says "the lane is
  starting here". The dashboard's policy form keeps the fields it does not
  edit (`keep_lanes_hours`, `keep_lanes_gib`) instead of dropping them.
- **A lane on a node forwards its TCP ports only, and says which UDP ports
  are not forwarded** (#192). The requester listened on a UDP port's number
  as TCP; a service's `53/tcp` and `53/udp` were one entry. The dashboard
  (the lane's header, the container row and page) and `devstack lane list`
  name a UDP port as not forwarded; `not_forwarded` on a container and a
  lane in the API. devstack forwards TCP only.
- **The hub's failures that only reached its log are shown** (#202): a
  failed check for a newer release in the version popover (`error` in the
  `release` event) instead of looking up to date; devstack's name not
  registered with Windows, and a click on a notification that could not
  open the dashboard (Linux), in the notifications popover (`trouble` in
  `GET /hub/notify`, and `devstack hub notify`).
- **A lane takes the main ports when one of its services does not run.**
  `promote --lane` (the dashboard's "Serve main ports") refused while a
  single service of the lane was stopped or failed ("does not run
  worker"); now that service's main port moves too and answers
  once it runs in the lane (ADR-0024 point 5, noted). The `main_slot` line
  names what did not run yet.
- **Stopping the main tree while lanes run keeps what serves them.** A
  service with `lanes = false` runs only in the main tree and serves every
  lane; `devstack down` (and "Stop stack") stopped it too, and the lanes
  lost it. It runs on now, with what it starts `after`; `devstack down`
  names it, `POST /v1/down` reports it as `kept`.
- **Giving the main ports back from a lane runs what the main tree ran
  before**, not a candidate held meanwhile (ADR-0013): the main tree started
  its services anew, which built its tree as it is and took a held build
  (one with a schema change) into the main slot without its migration. Each
  service stopped for the lane now starts again from the build it ran.
- **The hub's Docker check no longer reports a busy engine as stopped or
  missing.** One `docker version` that failed or took longer than 5 s on a
  busy machine made the dashboard say "Docker is not running" (or "not
  installed", for any error starting `docker`); now only a `docker` that is
  not found is missing, and a running engine counts as gone when two looks
  in a row say so. The `docker` line says why and how long the look took;
  a single failed look is `docker_look_failed`.
- **One changed file makes one `changed` candidate event**, not one per
  file: a checkout or an install sent hundreds of events (1925 in a minute)
  to the dashboard and the log.
- **A sync to a node skips a file Windows is deleting** ("access denied"
  until its last handle closes, a folder a package manager removes) as it
  skips one that is gone, instead of failing the whole sync.
- **A refused `promote --lane` says what each missing service is**
  (`worker (failed: build failed)`), and advises `up` only when
  they are stopped.
- **devstack raises its limit of open files to the hard limit** (Linux,
  macOS): a lane's daemon on a node ran out at the container's soft limit
  of 1024 ("No file descriptors available"). `daemon_start` says the limit.
- Telemetry: an OS error's code survives the cut to the first line when
  Windows wraps its text (`… (os error 10053)`); a Windows exit code of an
  exception reads in hex as well (`-532462766 (0xE0434352)`, in a failed
  service's reason and in `service_exited`); `remote_lane_synced` says how
  many files were read to hash them and where the time went.
- **A build left building, starting or switching is `interrupted`**: one
  the daemon's stop, or a stop or restart, cut short stayed in that state in
  the build list for good ("switching", 20 h). Only the candidate's build is
  still on its way.
- **A lane of a stack of Compose containers only is no longer yellow** in
  the dashboard's sidebar while its containers run ("0 of 0 services
  running"). A lane's containers now count as its services do, and its
  tooltip names them (`3 of 3 containers running`); `GET /v1/lanes` reports
  `containers_running` and `containers`, a lane on a node's too.

## [0.18.0] - 2026-10-21

Notices: what no request reports reaches the dashboard (ADR-0050). A lane
whose worktree is removed elsewhere shows it while it goes, and stays shown
until left (ADR-0024 point 7 amended). The stack header's path reads as a
menu whose programs can be ordered and hidden; the branch picker groups
lanes, local and remote branches; the sidebar marks what serves the main
ports. `down --all --infra` removes every container.

### Added

- **Notices: what no request reports reaches the dashboard**
  ([ADR-0050](docs/adr/0050-what-no-request-reports-reaches-the-dashboard-as-a-notice.md)).
  A condition the user should know of is listed in the tree's `notices`
  while it holds, shown as a banner, marked on the lane in the sidebar, and
  printed by `devstack status`: a lane's worktree missing (the lane goes
  after 10 minutes, with its containers and volumes), a worktree that gets
  no lane for want of ports, a lane's copy not brought up to date (its dev
  servers run old code), and `prepare` paths not linked into the worktree.
  Something that happened once is a toast and an entry on the Events page:
  the main ports taken back from a lane that is gone (and which services
  did not start again), a shared lane's tunnel refused, a desktop
  notification not shown. Before, all of these were only in the diagnostic
  log. The log stays as it is; the dashboard does not show it.
- **A lane whose worktree is removed shows it, and stays shown until left**
  (ADR-0024 point 7 amended). Removed from GitHub Desktop, an IDE or an
  agent, a running lane took some twenty seconds to go (its containers and
  volumes removed) and looked live meanwhile. The daemon now lists it with
  `removing` from the start (`devstack lane list` too); the dashboard shows
  "removing", then "removed", read only, with the lane as it was last,
  instead of switching to the main tree, and offers to make the worktree
  again on its branch while the branch is there (a fresh lane: the data
  went with the old one). `?mock=laneremoved` shows it in the mock.
- **The path menu's programs can be ordered and hidden**: "Manage
  programs…" at its end, kept in this browser (ADR-0046's list itself is
  unchanged).

### Changed

- **The stack header's path reads as a menu**: a chip like the branch's,
  with a folder and a caret; a long path is cut in its folder, so the
  worktree's name stays readable.
- **The branch picker groups the branches**: those with a worktree (the
  main tree's first), then the other local ones, then the remote ones, each
  by name. "New branch from" is always shown, as a ghost button.
- **The sidebar marks what serves the main ports**, the main working tree
  too.
- **The overview** gives the list more of the width, leaves out the states
  nothing is in, and shows the active filter in the accent with a "Reset
  filter" button.

### Fixed

- **`devstack down --all --infra` removes every container**, the lanes' and
  the main tree's (and `POST /hub/stacks/{id}/down?infra=true&all=true`).
  It stopped the lanes but left all containers running ("lanes were using
  it"): the containers were judged while the lanes still ran. The lanes now
  stop first, each with its own containers (a lane on the main ports gives
  them back first, a lane on a node is released), then the main tree's
  containers go (`POST /v1/down?infra=true&all=true`).
- **A lane reset says where its data stayed.** When removing a lane's
  containers and volumes on this machine failed, `POST /v1/lanes/{lane}/reset`
  still answered `removed: true`, and the dashboard said the lane starts
  fresh. That place now answers `removed: false` with the error, and the
  dashboard names every place that kept the lane's data.
- **A file watcher that misses edits is shown.** `watcher_error` (the watcher
  could not be set up, or lost events) was in `/v1/stack` but nothing showed
  it: edits then made no candidates without a word. The dashboard shows it as
  a banner and on the Events page (a new `watcher` event keeps it current),
  `devstack status` as a line.
- **Main services that do not start again are logged** when a lane on a node
  that served the main ports is gone (`main_slot_back_failed`); the error was
  dropped.
- **A stack file that is gone is no change**: a lane's worktree being
  removed took its stack file first, and the dashboard offered "Restart
  stack" for a change that applies after a restart.
- The branch chip no longer names a lane's branch twice; service details and
  the disk legend no longer break inside a value; a CPU share of 1,000 % and
  more gets its thousands separator.

## [0.17.0] - 2026-10-21

The dashboard makes a lane from a branch, and the main working tree's
checkout is never changed (ADR-0047); containers can serve the main ports,
so a lane of a stack of containers can take them over (ADR-0048); a lane's
need is measured where it ran, disk included (ADR-0049). A tree opens in
GitHub Desktop, and programs the dashboard opens come to the front on
Windows; a shared lane's links open its services.

### Added

- **A lane from a branch, in the dashboard** (ADR-0047): the branch in the
  stack header opens the repository's branches, local and remote, each with
  its lane. A click shows a branch's lane, or makes one: the hub runs `git
  worktree add`, beside the repository's other worktrees (else in
  `<repo>.worktrees/`), and the lane shows, not started. **+** makes a new
  branch from one, and a lane on it; a stopped lane's worktree can be removed
  (`git worktree remove`, which refuses one with changes). **Fetch** runs
  `git fetch --all --prune`, without a prompt. The main working tree's
  checkout is never changed: a branch runs in a lane, which can then serve
  the main ports. The CLI and the MCP server leave worktrees to git, as
  before.
- **Serve main ports** is not offered for a stack with nothing on main
  ports (#184): `StackView` says `no_main_ports`.
- **Containers can serve the main ports** (ADR-0048, #184):
  `[compose.<group>] main_ports = ["web"]` names containers whose published
  TCP ports devstack holds in the main tree. The main tree's container moves
  to a loopback port Docker assigns, devstack listens on the fixed port (on
  the Compose file's address) and forwards it there, and `promote --lane`
  points it at the lane's container. A stack of containers only can serve
  its main ports from a lane now. UDP ports stay Docker's (#192).
- **A lane's need is measured where it ran, disk included** (ADR-0049).
  A node measures each lane it runs (the peak of its memory, of its CPU
  over a minute, of its slot and of its images) and the coordinator keeps
  the last five runs per repository and profile: a lane is placed by the
  most each part took in them, or, before any ran in the pool, by what the
  requester estimates from its main tree (no longer the main tree's memory
  of the moment and 0.5 CPU for every stack). Disk is counted per node
  (nothing more where the lane's data is kept, its own part where the
  repository's images are) against what is free and what kept lanes take,
  held for each lease until it has written it, and kept lanes go before a
  lane that needs their room starts. `[lanes.need]` and a profile's `need`
  set a floor (`cpus`, `memory`, `disk`, `gpus`); a lane asking for GPUs
  goes only to a node that offers them. The lease says the need and where it
  came from; the dashboard shows the disk a lane needs on each node. A node
  short of disk says so with every renewal. A lane on this machine checks
  the disk of its worktree's drive too (`--force` starts it anyway).
- **Open a tree in GitHub Desktop** (Windows, ADR-0046): the path's menu
  in the stack header lists it when it is installed, in a group of its own
  for Git clients. A repository it does not know yet is added to its list.

### Fixed

- **Serving the main ports refuses a stack with nothing to move** (#184): a
  stack of Compose containers only answered that the lane served the main
  ports and moved nothing, as a container's published port is Docker's
  unless `main_ports` names it. It now says so (`409`), in the dashboard
  too.
- A link to a service or container of a lane shared with you (its port, in
  the list and on its page) opens it: a click opens the forward to it on
  your machine, as **Open** in the pool area does, and keeps the link's
  path. Before, it pointed at `localhost:<port>` of the lane's node, where
  nothing on your machine listens.
- **A tree opened in a program comes to the front on Windows** (ADR-0046):
  Explorer, the terminals, the editors, the agents and Orca opened behind
  the browser, as the hub runs in the background. The hub takes the
  foreground first and hands it to the program.

## [0.16.0] - 2026-10-21

The hub tells the desktop what needs attention (a failed build, a held
candidate, a crashing service, a lane of another member starting here) and
shows whose lanes run on this machine; Windows installs and updates through
winget; the dashboard opens a stack's folder in one's own programs, hands
agents links to a stack or lane, and stops a stack with its containers. The
share switch is gone: it never let a lane run (see Removed).

### Removed

- **The share switch is gone from the dashboard** (sidebar and pool area):
  it reported capacity but never started a node agent, so no member could
  start a lane on a machine that only switched it on; on Windows none can
  run at all (#168). The hub reports the machine (online, what it has, its
  devstack) and offers nothing; `PUT /hub/pool/share` is gone, `GET` says why
  (`unavailable`). A machine runs other members' lanes with `devstack node
  agent`, granted by an admin; a switch that starts it is #171.

### Changed

- **A lane started on a node opens its pages as soon as its daemon runs
  there** (#164, ADR-0025 noted 2026-10-21): the node creates the lane's
  containers, starts the lane container and answers, then brings the
  containers up under the running daemon, a Compose group at a time. The
  lane's page shows them created, starting and healthy, and its services
  start once their infrastructure is up, as on this machine. A container
  that does not get healthy within 300 s shows on the lane's page with its
  output and its group's error instead of failing the start.
- While a lane's containers come up on a node, its worktree syncs again;
  Compose builds nothing then (`--no-build`), since images are built before
  the lane runs (ADR-0033, noted 2026-10-21).
- `devstack node run-lane` waits for the lane's services past their
  infrastructure, and stops on a Compose group that failed.
- Dashboard: the overview's state filters are small badges above the list
  instead of a row of tiles; the detail pane shows the lane's CPU, memory and
  disk as the usage page does, with a link to it.

### Added

- **Stop stack can take the containers down too**: the dashboard's stop
  dialog (header and sidebar) offers "Stop its containers too", as
  `devstack down --infra` does; their volumes stay. Checked when the stack
  runs nothing but containers, where a stop without them changed nothing
  but the daemon. Not offered while lanes run: they keep the containers
  they share (ADR-0030).
- **Links to a stack's or a lane's dashboard page, for agents to hand on**:
  `devstack status`, `devstack up` and `devstack lane start` end with
  `dashboard: http://127.0.0.1:4250/#/s/<id>?lane=<lane>`; the MCP tools
  `status`, `up` and `lane_start` too, and `lanes` names each lane's page.
  `devstack ui` opens the dashboard on the stack it runs in, in a worktree on
  its lane (`--lane <name>` for another); `devstack ui --link` prints the page
  and the `devstack://open` link that pairs the browser first. The `devstack`
  skill tells agents to give the user that page after starting a stack or a
  lane, or creating a worktree (run `devstack skills install` again).
- **Open a stack's folder from the dashboard**
  ([ADR-0046](docs/adr/0046-the-hub-opens-a-worktree-in-the-users-programs.md)):
  the path in the stack header is a menu. It copies the path, or opens the
  shown tree (the main working tree or a lane's worktree) in Explorer or the
  file manager, Windows Terminal, PowerShell or a terminal, VS Code, Cursor,
  Windsurf, Zed, Claude Desktop, Claude Code or Orca: whichever of them the
  hub finds on this machine (an editor or agent by the URL scheme it
  registered). The hub opens only a registered stack's own trees, with a
  program from that list (`GET /hub/openers`, `POST /hub/open`). A lane
  shared with you offers the copy only.
- **winget**: `winget install nuetzliches.devstack` (once winget's catalogue
  has the release). Each release submits its manifests
  (`packaging/winget/`) to `microsoft/winget-pkgs`; the release workflow
  needs the secret `WINGET_TOKEN` for it. `devstack update` (and the
  dashboard's update) on a devstack winget installed runs `winget upgrade`,
  moving the running binary out of winget's way first, since winget cannot
  replace a file that runs; `devstack self uninstall` leaves that binary to
  `winget uninstall`.
- **Desktop notifications** ([ADR-0045](docs/adr/0045-the-hub-notifies-the-desktop.md), #156):
  the hub follows every running stack and each of its started lanes (on a
  node too) and tells the desktop when a build failed, a candidate is held
  for `promote`, a service exited by itself or failed to start, or a lane's
  start or move on a node failed; on request also when a lane took the main
  ports or a candidate went live. Only changes notify, and the same thing for
  the same service once in five minutes (a crash loop is one notification).
  Windows shows a toast, Linux uses the desktop's notification service over
  D-Bus (the binary stays static; without a desktop session nothing shows).
  A click opens the dashboard on that stack, lane and service. Each kind on
  or off, and a mute per stack or lane, behind the bell in the dashboard's
  top bar or with `devstack hub notify [on|off <kind>…|test]`;
  `DEVSTACK_NO_NOTIFY` switches them off.
- **Lanes of other members on this machine are shown**: a banner below the
  dashboard's top bar (hidden until a lane comes or goes), a tile in the
  sidebar, and *On this machine* in the pool area (whose, repository,
  since when, what it reserved); a lane that starts running here notifies
  (`guest_lane`, on by default). The hub reads them from the pool's leases
  every 15 s and sends them on `/hub/events` (`guests`).
- A `devstack://open?stack=…&lane=…&service=…` link opens the dashboard
  there, paired; `/auth` takes `next`, a dashboard route, and keeps the
  session of a browser that is paired already.
- The node's pool telemetry reports each Compose group of a lane brought up
  or failed (`node_lane_infra_up`, `node_lane_infra_failed`, with its
  duration and Compose's reason).
- **`prepare.link`** (ADR-0044, #159): directories `prepare` installs in a
  lane's copy (`link = ["web/node_modules"]`) are linked into the lane's
  worktree, a junction on Windows, so git hooks there (`npx eslint` in a
  pre-commit hook) find them without a second `npm ci`. Only where the
  worktree has nothing of that name; only when git ignores the link (write
  `node_modules`, not `node_modules/`); removed when the lane stops. Stop the
  lane before `git worktree remove`, which on Windows trips over a junction.

### Fixed

- A lane's failed start on a node no longer stays on its start page after
  the lane or the stack stopped: stopping the lane, stopping the main tree
  (`devstack down`) or starting the lane here clears it, and the dashboard
  drops it once the stack's daemon is gone. Before, it stayed ten minutes
  whatever happened.
- After **Stop stack** the dashboard shows the stack's services stopped.
  They did stop, but the daemon closes its API before it stops them and
  exits, so the page kept showing them as running.
- Stopping a lane keeps it shown, with its start, instead of switching to
  the main working tree, where the same button is "Stop stack". A lane whose
  worktree was removed still gives way to the main tree.
- A lane's dot in the sidebar follows its services: the daemon announces
  the lanes when their counts change (a lane on a node is read every 5 s),
  and the shown lane counts from its own stream. Before, a lane started on
  a node stayed yellow until the page switched to another tree.
- A daemon's last telemetry is sent as it exits (2 s at most): what it said
  in its last minute, its stop included, was dropped before (ADR-0037).
- A lane on a node no longer stops syncing when a file goes while it is
  sent (a package manager rewriting `node_modules`): the file is left out
  and the next sync sends what is there then.
- A browser or dev server closing a connection through a lane's tunnel is
  no longer a warning in the diagnostic log (Windows reports it as
  "aborted", 10053).
- Files of a write in progress no longer show among the paths that made a
  candidate: atomic writes of editors and agents' tools
  (`db.rs.tmp.<pid>.<hex>`), `sed -i`'s `sedXXXXXX`, vim's `4913` and swap
  files, Emacs' `.#` and `~` files.
- A dev server's failed rebuild goes to the diagnostic log with its error
  lines, not only with its tool's last line: Angular on Windows prints them
  after that line, and the log line now waits for them (2 s at most after
  the last).

- `--browser` / `DEVSTACK_BROWSER` on Windows: an address with `&` was cut
  there by `cmd` (none had one before `/auth?…&next=`).
- The dashboard, opened on a lane before it knew whether the stack runs (a
  link, a first visit), showed the lane without its list of lanes.
- The daemon log says why a lane whose worktree went is not removed at once:
  `lane_forget_deferred` said "it is being started" also when a removal of
  the same lane was under way already, or a move.
- Docs: a viewer of a shared lane reads its containers' logs, as it has
  since 0.11.0 (the node answers them itself); the docs and notes of 0.15.0
  said otherwise.

## [0.15.0] - 2026-10-21

A release of fixes from a review of the whole code base: the pool node runs
what it checked and nothing else, several node agents share a Docker engine,
the supervisor keeps edits and stops it lost before, and the stack file
keeps its paths in the repository. Some stack and Compose files that loaded
before are refused now (see Changed); devstack has no users outside its
maintainers yet, so there is no migration.

### Security

- **A node runs the Compose model it checked**, written beside the lane's
  mirror, and never reads the lane's files again: nothing the lane changes
  between the check and the start, or later, reaches Compose. Bind mounts of
  the mirror become `subpath` mounts of a volume bound to it (Docker refuses
  a link out of it at every container start); secret and config files are
  copied. A node takes no sync for a lane while it starts (`409`) and stops
  what of the lane still runs before it checks its files.
- Compose and Docker on a node run with only what Docker needs of the
  agent's environment; a service's or build's variable without a value stays
  unset, and secrets or configs `from environment` are refused.
- A node refuses Compose keys it does not know, and `use_api_socket`,
  `provider`, `oom_kill_disable`, a negative `oom_score_adj`, logging drivers
  that send elsewhere, privileged lifecycle hooks, non-GPU device
  reservations, `build.tags`, `build.cache_to` and a local
  `build.cache_from`; a build's secrets are checked like a service's.
- Two node agents on one Docker engine (one per pool) no longer remove each
  other's lane containers and network rules: each agent tags its containers,
  lane images and iptables chains (`devstack.agent=<tag>`,
  `ds-<tag>-<lease>-f/-i`) and sweeps only its own. Leftovers of an earlier
  agent (`dsl-<lease>` chains, untagged lane containers) are removed with
  their lease or by the next sweep. Update all agents on one engine together.
- Telemetry: paths on this machine no longer leave it inside error texts
  (the repository, a lane's worktree, devstack's state and the home directory
  go out as `<repo>`, `<worktree>`, `<devstack>`, `~`); the masking of
  `/users/` no longer touches URLs; a collector that answers `404` stops the
  sending at once.
- Releases come only from a tag on a commit of `main`. The installers check
  who built the archive (`gh attestation verify --signer-workflow
  …/release.yml`) and show gh's reason when it fails, so a network or login
  problem no longer reads like a tampered archive.

### Changed

- **Stack file paths stay in the repository** (ADR-0002): `cwd`, `output`,
  `prepare.cwd` and `hot_reload.cwd` are refused when absolute, on another
  drive or with `..` (`output` may start with `{repo}`); a build whose `cwd`
  or expanded `output` leaves its snapshot fails. Also refused now:
  `health.timeout = "0s"`, and `{port}`, `{artifact}` or `{is_main}` in a
  profile's `env` (commands get it too).
- A profile that changes a service's `kind` drops what only the old kind
  takes: a `kind = "static"` profile over a dev server with `rebuild` or
  `restart_on` (ADR-0041 over ADR-0042) made the whole stack file fail to
  load.
- `devstack build` no longer takes `--lane` (it always failed); a lane builds
  in its daemon (`devstack restart <service>` in its worktree).
- `devstack self uninstall` names the pool memberships it removes, refuses
  while the per-user state holds a pool coordinator unless
  `--with-coordinator`, and refuses while another devstack process of the
  user runs (a node agent, a coordinator, an MCP server).
- The static server caches only files whose name carries a content hash;
  every other file is sent with `no-cache` and an `ETag` (`304` while
  unchanged), so a promoted build shows at the next load.
- MCP `up`: `timeout_s` is one deadline for Docker, the daemon, the lane and
  its services.
- CI builds with `--locked` and checks the declared minimum Rust version.
- Docs: SECURITY.md says that a lane's uploads and data outlive its lease
  (ADR-0038), that releases are checked by checksum, not signature (ADR-0039,
  amended), and that the Windows binary is not code-signed. ADR-0017 is
  amended for ADR-0041's profiles. `docs/pool.md` says that
  images a node pulls are pulled with its credentials and can be run by any
  lane there.

### Added

- `devstack check` warns when one of the first three lanes would run a
  service on another service's port (`[lanes] port_step`).
- Pool: admins can withdraw a node update while it waits for its lanes
  (`DELETE /hub/pool/nodes/{id}/update`, **Cancel update** in the pool area);
  the node reports `cancelled`.

### Fixed

- **Pool node**
  - `devstack lane stop`, the end of a lease, purging a kept lane and
    removing a member remove the lane's infrastructure containers (and, on
    purge, its volumes) on the node; before, every group was skipped once it
    had started.
  - A `data = "fresh"` profile on a node no longer recreates the lane's
    networks without the node's flags and egress rules.
  - Admission no longer over-commits: a node checks and records a lease in
    one step, and the coordinator counts offered, not yet admitted leases
    against a node's capacity.
  - A node counts its kept lanes' volumes against a member's room, removes
    the images built for a lane with its kept data and lane images with
    their member or when disk runs short, and refuses a lane with less than
    5 GiB of disk free.
  - A node answers large syncs off its async workers, limits container log
    streams per member (16), asks the coordinator about unknown certificates
    at most every 5 s, and drops connections that send no request within
    30 s. Lease repository and lane names are bounded in length and
    characters; a `:` in a synced path is accepted on Linux nodes.
  - An update an admin orders gives up after eight hours of waiting for
    lanes; a node whose new release does not start keeps running the old
    one; the update replaces the binary the agent runs (the one its service
    unit starts again), not a copy in `~/.local/bin`.
- **Supervisor**
  - A first start after a daemon start that fails for a passing reason (a
    port still held, infra not reachable yet) no longer uses up the restore:
    the next start runs the build last promoted again, instead of building
    the tree into main past the promotion gate and the migrator.
  - An edit made while a service that exited by itself waits for its
    restart, or while it starts, is no longer lost: it follows as a
    candidate once the service runs again.
  - `devstack stop` while a candidate's migrator runs is final: the
    candidate no longer starts the stopped service afterwards; the same for
    a `restart` in flight.
  - "serving without background workers" stays in the status and the
    dashboard; the next health check no longer turns it into `healthy`.
  - Two services after the same job run it once for one change, not once
    per candidate.
  - A build ended by `devstack stop` is reported as stopped, not "superseded
    by a newer change". A build whose inputs changed while it ran is no
    longer published and then deleted.
  - After `devstack promote --lane main`, a service that does not run in the
    main tree answers "`x` is stopped" instead of "lane `y` is not
    answering".
  - A lane whose worktree is removed while the lane starts is forgotten
    after the start, not during it. On Windows, a lane's state directory
    that cannot be deleted at once is retried, logged, and swept at the next
    daemon start.
- **Builds and the stack file**
  - The build id follows a `${VAR}` in `build` and `output`: with another
    value devstack reused the old artifact. Ids of lines without `${VAR}`
    are unchanged.
  - A Docker call over its time budget ends with everything it started:
    before, only the `docker` CLI was ended and Compose's plugin kept
    running.
  - Publishing a build follows symbolic links and junctions
    (`node_modules/.bin`, pnpm layouts) instead of failing.
  - Env files: a byte order mark (Windows PowerShell 5.1) no longer hides
    the first variable; `${A:-${B}}`, `${VAR:+alt}` and `${VAR+alt}` work as
    in Compose. `{{port}}` in a dev server's `run` no longer counts as
    `{port}`.
- **CLI, daemon and dashboard**
  - `devstack down` against a daemon that refuses the token or hangs shows
    why instead of "no daemon is running"; `down --all` in the main tree
    ends it by its pid. The MCP tools pass that error on. `down` without
    `--all` leaves the daemon running for a lane started meanwhile.
  - A second `devstack up` while the first daemon is still starting waits
    for it instead of failing.
  - `devstack lane start --profile … --run` checks the profile's command
    before the lane starts.
  - `devstack node agent --print-unit` quotes paths with spaces, `%` and `$`
    for systemd; `--pool` is checked before it goes into a hub URL.
  - A lane on a node no longer hides a port that cannot be forwarded behind
    a sync that worked.
  - `self uninstall` no longer says "uninstalled" when the per-user state
    could not be removed; `logs --follow | head` no longer says the daemon
    ended the stream; `doctor` without a stack file warns about a missing
    Docker instead of failing.
  - A refused request whose JSON answer is larger than 64 KiB reaches the
    dashboard and the CLI whole; the request logs of the daemon and the hub
    no longer send an empty body for it.
  - The hub closes a dashboard WebSocket after two pings without an answer,
    so a connection that went away (a laptop that slept) no longer holds its
    daemon stream until the system's TCP timeout.
  - Opening a service of a lane shared with this machine with
    `?pool=default` and without `pool` uses one forward, not two.
  - A lane shared with this machine shows no control that would change it,
    the command palette included; before, the controls were only hidden by
    style rules.

## [0.14.1] - 2026-10-21

The release of 0.14.0 stopped at the advisory check: three advisories of
that day against the TLS certificate checks. 0.14.1 is 0.14.0 with them
fixed; 0.14.0 was tagged but never published.

### Security

- `rustls-webpki` 0.103.16 (RUSTSEC-2026-0382), `webpki-root-certs` and
  `webpki-roots` 1.0.10 (RUSTSEC-2026-0383 and its sibling): certificate
  paths through the distrusted emSign intermediates are refused. They
  check the TLS of the update and release checks (`ureq`); the pool's
  mutual TLS trusts its own CA only and was not affected.

## [0.14.0] - 2026-10-21

### Added

- **Where a lane starts without `--on` is the machine's choice**
  ([ADR-0025](docs/adr/0025-a-lane-can-run-on-another-node.md), amended).
  `devstack pool default-on pool|<pool>|<node>|local` (or the pool area)
  sets it; it is consent to send worktrees there without being asked, so it
  is never set by joining. `devstack up` in a worktree, `devstack lane
  start` and the MCP `up` and `lane_start` use it when no place is named;
  `--on local` keeps a lane here. Resolved by the client, so a daemon of an
  older release is asked as before.
- **`devstack pool placement <lane>` and the MCP tool `placement`**: before
  choosing where a lane runs, this machine's free CPU and memory and each
  node's load, free disk, lanes and the coordinator's rank and reason
  (computed from the nodes' reports when the coordinator is older).
- **The pool places a lane where it starts warm**
  ([ADR-0026](docs/adr/0026-placement-by-the-requester-admission-by-the-node.md)
  point 3, as decided and not built until now). With `--on pool` the
  coordinator prefers, with room to spare, a node that keeps this lane's
  data, then one the repository ran on (its images and builds are there),
  then the most free capacity for the lane's need (CPU and memory, not
  memory alone); a node with less than 5 GiB of disk free takes none. The
  lease says why (`remote_lane_placed`, the start's first step), and
  `GET /hub/pool/placement` gives the order with reasons. Nodes report
  their slots and free disk.
- **A lane's start on a node shows its phases**: while it has no pages yet
  (its daemon does not run on the node before its infrastructure is up),
  its start lists each phase over so far with its time (lease, sync, lane
  image, each Compose group's images, containers and health, the lane's
  daemon) and the current one with its time running. `moving` carries
  `phases` and `phase_since`.
- **Where to start a lane shows how busy each node is**: free CPU and
  memory, what its lanes use of what it has (with the last hour), its
  lanes, kept lanes and GPUs, and which node the pool would pick.

### Fixed

- A node's `node_lane_started` carries the start's whole time; it said `0`
  (the time since its last phase).
- A command run's line says how long it ran and, when it failed, why
  (`ms`, `error`); the pool's telemetry counts its time by command and
  result. Before, a failed run said only `failed`.

## [0.13.1] - 2026-10-20

### Fixed

- A service stopped while its health check ran no longer shows
  "unhealthy" in the dashboard: the check's result is dropped once the
  instance it checked is gone, and a service's events go out in the order
  its states were set (a stop's `stopped` could be overtaken by an
  `unhealthy` from just before it, and stayed on the page while the
  daemon knew it stopped).

## [0.13.0] - 2026-10-20

### Changed

- **A dev server's fixed port is devstack's**
  ([ADR-0043](docs/adr/0043-a-dev-servers-fixed-port-is-devstacks.md)). A
  dev server whose `run` takes `{port}` runs on a port of its own; devstack
  holds the fixed port and forwards it byte for byte (TLS, WebSockets, HMR
  unchanged). A restart (`restart_on`, the restart button) keeps the
  address: a request made meanwhile waits for the new instance instead of
  being refused; `promote --lane` switches the forward instead of binding
  the port anew; a stale process can block an instance port only. The view
  shows the fixed and the instance port, as for a proxied service.
  `proxy = false` keeps the dev server on the fixed port.

### Fixed

- A failed rebuild of a dev server is logged once (`devserver_rebuild` with
  `ms` and `result`); each error line that followed its marker logged it
  again, and the pool's telemetry counted it as often.

## [0.12.0] - 2026-10-20

### Added

- **A dev server's rebuilds show like builds**
  ([ADR-0042](docs/adr/0042-a-dev-servers-rebuilds-show-like-builds.md)).
  devstack reads a dev server's output (and a service's in hot-reload mode)
  for its rebuilds: the service row and page show "rebuilding", "rebuilt in
  11.9 s" or "rebuild failed" with the dev server's error lines, as a built
  service shows its candidate; a failed rebuild is no longer hidden behind
  "healthy". The tool is recognised from its lines (Angular CLI, Vite,
  webpack's dev server, Next.js, `dotnet watch`, `tsc --watch`); `rebuild`
  in the stack file names one, turns it off or gives a tool's own lines.
  Each finished rebuild is a `devserver_rebuild` line with `ms` and
  `result`, in `daemon.log` and the pool's telemetry.
- **A node's own lines reach the pool's telemetry** (ADR-0037 point 3): a
  lease admitted or refused (with the reason), a lane started on it (with
  its time) or not started (with the phase and the reason), stopped, its
  lease ended, an update refused or failed. Before, a node sent only its
  capacity, and why a lane did not start there was in nobody's log.
- A request a daemon or the hub refuses is logged with the first line of
  its `error`, in `daemon.log` and the telemetry alike: a `409` alone
  explained nothing afterwards.

### Changed

- **Breaking (CLI, API, MCP): sharing a lane includes viewing it**
  ([ADR-0040](docs/adr/0040-a-shared-lane-can-be-watched-like-ones-own.md),
  amended 2026-10-20). Whoever a lane is shared with opens its services and
  views it read only (state, logs, events, command runs, usage; never its
  environment). The separate grant is gone: `devstack lane share --view`,
  `view` in `POST /v1/lanes/{lane}/share` (ignored now), `view` on the MCP
  `lane_share` and `viewed_by` in `LaneView`. Viewers a 0.11 owner kept
  apart (`lane-views.json`) join the lane's sharing once. An owner still
  sends its list as `view` too, and the coordinator still lists shared lanes
  with `view: true`, so 0.11 coordinators, nodes and dashboards in the same
  pool let them view as well.
- **A shared lane looks like your own stacks in the sidebar.** Under
  "Shared with you" each one is a row as a stack is (`repo · lane`, its
  owner faint); a click opens its pages, read only. Its services open from
  there and from the pool area, where the lane's name links to it too. The
  share menu says what they see.

### Fixed

- **A server that cannot update itself says so** (ADR-0039): a node agent
  in a container, with `remote_update = false` in its policy or without a
  way to install reports why in `no_update`; the dashboard disables its
  **Update** and names the reason. Before, the order was accepted, refused
  by the node and shown as "update refused" only, and the refusal was in no
  log.
- A port another process holds names that process (`port 8091 is already
  in use by another process (node.exe, pid 4711)`, from `netstat`/`tasklist`,
  `ss` or `lsof`): a leftover of an earlier run is told apart from another
  program.
- A node sends its capacity every minute on average; it drifted to every
  67 s.
- **A lane on a node restarts its own containers** ([#128](https://github.com/nuetzliches/devstack/issues/128),
  [ADR-0025](docs/adr/0025-a-lane-can-run-on-another-node.md)). `devstack
  restart <group>` with Compose members ran `docker compose` with the main
  tree's project and files inside the lane container on the node, which has
  no Docker (and with one in reach would have hit the main tree's
  containers). The node's agent now restarts the lane's own containers (its
  project `<project>-<slot>`), for the lane's owner, only those the group
  starts, and the lane's daemon never runs Compose for them. A node older
  than this release is refused with what to update.
- **`devstack restart` (and `start`, `stop`) takes a Compose service**:
  `app.web`, the member form `compose.app.web`, or `web` when one compose
  group starts it, locally, in a lane and in a lane on a node (it answered
  `no service`). The same for `POST /v1/services/{name}/…` and the MCP's
  `restart_service`.
- **A file a node cannot write no longer stops a lane's sync.** The node
  writes the others and names it; the lane's trouble shows it, and
  `remote_lane_sync_failed` goes to the daemon's log (and the pool's
  telemetry), at most once per lane every ten seconds with how many were
  left out. It is tried again with the next change or full comparison, not
  every tick. Every failed sync is logged so, not only shown in the
  dashboard.

## [0.11.1] - 2026-10-19

### Fixed

- **A shared lane on a node opens** ([ADR-0035](docs/adr/0035-lanes-can-be-shared-with-the-pool.md)).
  Its owner told the pool the main tree's port of each service, but a lane
  on a node listens on its lane ports there, as it does on the owner's
  machine; every connection was refused with `port … is no service's or
  container's port in this stack`. The owner sends the lane's ports now
  (the change reaches the pool with its next renewal, once the owner's
  daemon runs this release).
- **A shared lane shares its Compose containers with a web page too.** Only
  services with a `port` were shared, so a container's web interface stayed
  out of reach for those it was shared with. Shared now: the containers the
  owner's dashboard links as a web page (a `urls` entry with `http`/`https`,
  or a published port without an entry), on the lane's ports; `urls = { db =
  "" }` keeps one out, a group's `shared` containers stay the main tree's.
- Dashboard: a lane's share menu opens to the left of its button, inside the
  window (it ran off the screen's right edge).

## [0.11.0] - 2026-10-19

### Added

- **Profiles: a tree runs for a purpose** ([#115](https://github.com/nuetzliches/devstack/issues/115),
  [ADR-0041](docs/adr/0041-a-profile-says-how-a-lane-runs-for-a-purpose.md)).
  `[profiles.<name>]` in the stack file changes how a lane or the main tree
  runs, chosen at start: background workers, fresh data (the tree's own
  volumes go first; on a node its slot's), variables for every service and
  command with the tree's addresses, which services start, per service how
  it runs (a frontend as a `static` build instead of a dev server), and the
  command it is for. `devstack up --profile <name> [--run]`, `devstack lane
  start <lane> --profile <name> [--run]`, the MCP `up` and `lane_start`
  with `profile` and `run`, and the dashboard's lane start offer them; the
  tree runs with it until it stops (`status`, `lane list`, the stack
  header). Each profile is checked as the stack it makes. A lane takes the
  profiles of its own worktree's stack file. A file with `[profiles]`
  needs this release (`requires = "0.11.0"`).
- **An admin updates a server's devstack from the dashboard**
  ([ADR-0039](docs/adr/0039-an-admin-can-update-a-server-node.md)).
  "Update" in the pool area, for a node of the kind server that is online:
  at its next report the node takes no new lane, waits until its lanes
  have ended, installs the latest release (checked against its
  `SHA256SUMS`) and starts its agent again on it; the version column says
  how it goes. The node's own `policy.json` can refuse it (`remote_update:
  false`), a node in a container refuses, and an older release needs
  `downgrade`. `devstack node agent ... --print-unit` prints a systemd unit
  that brings the agent back whatever happens. "Prune" removes the stopped
  lanes a node keeps (ADR-0038). Every order is in the audit log.
- **"Discard data" for a stopped lane in the dashboard** (ADR-0038): its
  containers and volumes go, here and on the nodes it ran on, so its next
  start is fresh (`devstack lane reset`).
- **A lane shared with you to view looks like your own** (ADR-0040). Under
  "Shared with you" it is a row like your lanes; it opens the same pages
  (overview, services and containers with their logs, infrastructure,
  commands' runs, events, usage), live, read through its node, with its
  owner and node named and nothing that would change it.
- **A shared lane can be shared to view** ([ADR-0040](docs/adr/0040-a-shared-lane-can-be-watched-like-ones-own.md)).
  `devstack lane share <lane> --view <member|tag|*>` (API: `view` beside
  `with`; MCP `lane_share` with `view`) lets them read the lane as its
  owner does: its state, events, services' and containers' logs, command
  runs and usage, never its environment, changing nothing. The node lets
  only those reads through (`GET /v1/leases/{id}/view/…`), checked with the
  coordinator at least every 5 s; the hub reads through it
  (`/hub/pool/shared/{lease}/api/…`). Shared lanes are listed with `view`.
- **`devstack lane reset` and `devstack lane prune`**
  ([ADR-0038](docs/adr/0038-a-lanes-data-outlives-its-lease.md)). `reset
  <lane>` throws a stopped lane's data away, here and on the nodes it ran
  on, so its next start is fresh. `prune [--older-than 7d] [--dry-run]`
  removes what lanes whose worktree is gone left behind: on this machine
  their Compose projects (only those whose files are in this repository's
  lane state), on the pool's nodes this machine's kept lanes of the
  repository, and with `--older-than` those not used for that long. A lane
  whose worktree is removed takes its kept data on the nodes it ran on
  along (`lane_data_removed`); a node that does not answer keeps it until
  its retention ends. API: `POST /v1/lanes/{lane}/reset`, `POST
  /v1/lanes/prune`.
- **Kept lanes are shown** (ADR-0038). A node reports what its stopped
  lanes take (`Report.kept`), and the pool area shows it per node. A lane
  that starts from data a node kept says so with its age (`devstack up
  --on`, `remote_lane_kept` in `daemon.log`), since it may be from another
  branch; `devstack lane reset` starts fresh.
- **A lane on a node keeps its data for its next start there**
  ([ADR-0038](docs/adr/0038-a-lanes-data-outlives-its-lease.md)). The end
  of a lease no longer removes the lane's mirror, builds, toolchain caches
  and volumes: they stay in a slot of the node for that member, repository
  and lane, and the next lease of the lane finds them (a sync of only what
  changed, a warm build, its databases). One lease at a time per lane. The
  node keeps a stopped lane a week if dedicated, a day otherwise, at most
  20 GiB per member (`keep_lanes_hours`, `keep_lanes_gib` in its policy),
  removes the kept lanes of a member the pool no longer lists, and on start
  what an earlier agent left behind. `GET /v1/slots` and `DELETE
  /v1/slots?repo=&lane=` on the node list and remove a member's own.
  `[lanes] keep_data = false` keeps nothing.
- **Check for updates in the dashboard.** The version in the top bar opens
  a popover with the hub's and the shown stack's devstack, a "Check for
  updates" button (`POST /hub/update/check`: the hub asks GitHub now instead
  of at its next 12-hour look) and, when there is one, the update to install.
- **Lanes can be started from the main tree**
  ([#103](https://github.com/nuetzliches/devstack/issues/103)). `devstack
  lane start <lane> [--on <node>]` and the MCP tools `lane_start` and
  `lane_stop` start and stop another worktree's lane from wherever they run,
  so an agent in the main tree can run another branch or commit in
  isolation instead of building a separate environment. `devstack status`
  (and the MCP `status`) in the main tree names the lanes in one line. The
  `devstack` skill has the recipe "run a commit beside the main stack".
- **The pool knows which devstack each party runs**
  ([ADR-0031](docs/adr/0031-a-coordinator-places-lanes.md) point 8;
  [pool.md](docs/pool.md#versions-in-a-pool)). Nodes and members
  report their version and a pool protocol number, the coordinator answers
  with its own and passes a node's on with a lease offer and a shared lane.
  The coordinator places no lane on a node with another protocol and names
  both releases when one is asked for by name. A node of another version, or
  one too old to say, gets the lane with a warning: in `daemon.log`
  (`pool_version_mismatch`), under the lane in the dashboard and `devstack
  lane list`, and from `devstack up --on`. Opening a shared lane warns the
  same way (dashboard and `devstack open`). The pool area shows each node's
  version and the coordinator's.

### Changed

- **Dashboard sidebar.** Every worktree of a running stack is listed (no
  more "N not started" fold), the main working tree as its own row first,
  and each tree's state is a dot, as a stack's is (the counts and the place
  are in its tooltip). A stack has a menu (its "…" button, or a right
  click): open, start, stop, copy its path, and remove it from the
  dashboard (`DELETE /hub/stacks/{id}`; nothing on disk changes). "Add a
  stack" is the "+" next to "Stacks". The top bar shows the hub's
  connection only; whether the shown tree is live is in its header.
- **API: `POST /v1/lanes` with `on` answers `202` once the lane is leased**
  (was `201` when it ran, after minutes on a first start), and syncs and
  starts it on the node in the background; the lane's `moving` shows the
  steps, and is gone once it runs there or carries the error
  ([ADR-0025](docs/adr/0025-a-lane-can-run-on-another-node.md), amended
  2026-10-19). A request held open for 4.4 minutes was cut off by proxies
  and clients with shorter timeouts. A missing worktree, a clash with where
  the lane runs and a refused lease are still answered at once (`409`).
  `devstack up --on`, the MCP `up` and the dashboard follow the start, so
  `up` still ends when the lane runs or fails with the reason; an
  interrupted `up --on` run again follows the start under way. A client of
  the API that starts lanes on nodes must follow `moving` before it calls
  the lane's `/v1/up`. `devstack lane list` shows a start or move under
  way, or one that failed lately.
- Each phase of a lane's start on a node is timed: the node measures its
  phases (`LaneState.phases`), each Compose group split into checking,
  images (pull, build) and containers, starting, and waiting until healthy;
  the requester logs every phase, the lease and the sync included, as
  `remote_lane_phase` with `ms`, which the pool's telemetry sends as the
  `devstack.duration` histogram labelled with `devstack.phase`.
  `devstack node run-lane` prints the phase times.
- A tunnel that fails (`remote_lane_tunnel`, `shared_lane_tunnel`) says what
  the node answered and names both versions when the node runs another
  release; the lane daemon's "no service's or container's port" names its
  version. Before, a 0.10 member opening a lane on a 0.9.8 node saw only a
  port refused.

### Fixed

- **The dashboard lets go of a lane whose worktree was removed.** The
  daemon removed such a lane (`lane_removed`), but a dashboard showing it
  followed the lane's own event stream, which does not carry the lanes:
  it said "reconnecting" for good and kept the lane in its lists. When the
  shown lane's stream breaks, the dashboard now asks the main tree for the
  lanes, and shows the main working tree with a note once the lane is gone.
- **Stopping the main working tree no longer stops its lanes**
  ([ADR-0024](docs/adr/0024-a-lane-is-a-supervisor-in-the-main-trees-daemon.md)).
  `devstack down` in the main tree, and "Stop stack" in the dashboard, shut
  the daemon down and with it every lane: a lane on a node lost its lease,
  one serving the main ports lost them without a word, and the next start
  began each lane cold. While a lane runs, they now stop the main tree's
  services only; the daemon and the infrastructure the lanes share stay,
  and a lane serving the main ports keeps them. `devstack down --all` (hub:
  `POST /hub/stacks/{id}/down?all=true`) stops everything as before. The
  main tree's `POST /v1/down` answers `200 {"lanes": [...]}` then and skips
  `infra`; `POST /v1/shutdown?unless_lanes=true` refuses with `409`. A
  service stopped in the main tree while a lane serves the main ports no
  longer takes its port from the lane, and a daemon that stops no longer
  takes the main slot back for services it stops anyway. The dashboard
  offers "Start stack" for a main tree whose daemon stayed for its lanes.
- **A Compose port is no longer taken for a lost forward while the server
  inside starts** ([#98](https://github.com/nuetzliches/devstack/issues/98)).
  Docker Desktop's proxy accepts a connection and closes it until something
  listens inside, which looked like a lost port forward: `status` warned
  about ports that worked, and a database still starting could be
  restarted. A container is judged once it has been ready (running, healthy
  if it has a check) for 20 s, a port is lost only when three probes a
  second apart say so, and one found lost is probed again every few seconds
  until it answers ("reachable from this machine again"). A restart from
  devstack, or a change of the container's state, clears the verdict, so
  `status` no longer shows one from before a restart. devstack restarts a
  container for a lost forward only when it has been ready for 20 s, and at
  most once in 10 minutes.
- **A lane on a node shows its containers' output and load, and they can be
  restarted** ([#101](https://github.com/nuetzliches/devstack/issues/101)).
  The lane's daemon has no Docker (ADR-0025 point 2), so its container log
  console failed (with a `docker:cli` lane image: `tcp://docker:2375`),
  its containers showed `0 B / 0%`, and start, stop and restart were
  refused. The node's agent now answers those routes itself, for the lane's
  owner and on the containers of the projects it started for the lease
  only (by their Compose labels, no Compose file of the mirror read), and
  writes the containers' states, health and load into the lane's file every
  5 s; the lane's daemon reports them as a local lane's (`top`, the
  dashboard), and says when a container's state changes. A node with an
  older devstack says it is too old instead of a Docker error. A lane
  started before the node was updated shows its containers once it is
  started again.
- **A lane's `[compose.<group>] urls` links follow its ports**
  ([#101](https://github.com/nuetzliches/devstack/issues/101), comment).
  In a lane, a link to a port on this machine (`localhost`, `127.0.0.1`)
  pointed at the main tree's port; it moves by the lane's offset now, with
  its path, as every port of the lane does. Another host stays as written.
- **A long-running service that exits by itself is started again**
  ([#103](https://github.com/nuetzliches/devstack/issues/103), comment). A
  lane's dev server exited with code 0 a minute after it was healthy, and
  nothing brought it back: tests against the lane found its port closed. A
  `service`, `devserver` or `static` that exits without a stop, restart or
  switch asking for it now starts again from the same build, after 1, 2,
  4, … s (at most a minute); after five such exits in a row it is
  `failed` with the reason, and an instance that ran for five minutes
  starts the count again. A `tool` stays exited (it may have been closed on
  purpose). `daemon.log` says why: `service_exited` (exit code, how long it
  ran, what of its process tree still ran), `service_restarting`,
  `service_given_up`; and `copy_synced` says what a sync changed in a
  lane's copy under what runs from it.
- **A lane on a node started again uploads only what changed**
  ([#99](https://github.com/nuetzliches/devstack/issues/99),
  [ADR-0038](docs/adr/0038-a-lanes-data-outlives-its-lease.md), first step).
  The end of a lease removed all of the member's uploaded files on the node,
  so stopping a lane and starting it again sent every file once more. They
  stay now, at most 8 GiB per member: what no lease needs goes once that
  would be exceeded (never what was uploaded in the last ten minutes, which
  also closes a race in which a new lease's uploads could be removed before
  it applied them), and all of a member's files go once the coordinator no
  longer lists the member.
- **A lane on a node is checked for what it starts, not for the whole
  Compose file** ([ADR-0033](docs/adr/0033-a-node-decides-what-runs-on-it.md)
  point 7). A group that names its `services` was refused for a service it
  never starts (a Docker socket or a host path mounted by a production-only
  service, an external network only such a service joins). The node now
  checks the named services, what they need (`depends_on`, `links`, a
  service's network or volumes) and the networks, volumes, secrets and
  configs those use; a group that names none is checked whole, as before.
- The file watcher honours the repository's ignore rules (`.gitignore` at
  any depth, `.git/info/exclude`, the global excludes): a change to an
  ignored file starts no candidate and no longer updates a lane's copy, as
  it is not in the snapshot a build runs in. A dev server starting up (Vite
  writing its prebundled dependencies into `.angular/cache`) no longer
  rebuilds every built service. The caches of frontend tools (`.angular`,
  `.vite`, `.next`, `.nuxt`, `.turbo`, `.cache`, `.svelte-kit`,
  `.parcel-cache`) never count, with or without a `.gitignore`.
  `restart_on` still sees ignored files.

- The dashboard offered stop, start and restart for every container of a
  Compose group's project, the routes knew only the services in the group's
  `services`: a container of the project the group does not start (started by
  hand, of a profile, left from an earlier stack file) showed a stop button
  that answered `404`. The routes now accept every container the view shows:
  such a container (`managed: false`) can be stopped, `start` and `restart`
  answer `409` with the reason, and the dashboard disables them with that
  reason as tooltip. A `404` names why.

- A request through the hub to a stack that is stopping or restarting is a
  `503` with `Retry-After` and a message that says so, not a `502`. A `down`
  from the dashboard let the daemon take new requests for as long as its
  services took to stop, then cut what it held 2 s after: a request in
  between (a new lane, say) ended as `502`. Now the daemon stops taking
  requests as soon as it is told to stop; the hub looks at `daemon.json` for
  every request, sends one that certainly never reached the daemon (and a
  `GET`) again to the daemon that replaced it, and answers `503` for one that
  was cut. The dashboard shows that message instead of "stack not running".
- `up` right after `down` (from the dashboard or the CLI) waits for the old
  daemon to be gone instead of attaching to it as it stops, or starting one
  that gives up on the state lock after 5 s.
- The hub no longer takes a stack for running when its `daemon.json` was
  left by a killed daemon and another process now has that port.

- **Telemetry** ([ADR-0037](docs/adr/0037-telemetry-goes-to-the-pools-collector-with-consent.md)
  amended), after a review of three days of a pool's telemetry:
  - A process's first lines (daemon start, restores, early errors, the main
    slot) were lost: lines were kept only once the first round, ten seconds
    in, had found a pool that collects. They are kept from the start now and
    sent only if that round finds a pool with this machine's consent, else
    dropped.
  - Durations promised by the ADR are measured now: lane stops (local and
    remote), local lane starts, service starts from the spawn to ready or
    failed (with `result` and `restarts`; a service without a health check
    reports its fixed wait as `settle_ms`, not as a duration), builds
    (`build`, with `result`), tunnel connections (duration and bytes, and
    tunnels open).
  - Log records carry `os.type` and `devstack.repository`; duration
    histograms carry repository, lane, node, place, service and result
    besides the event. The main working tree's lane is `main` in the log,
    not an empty name.
  - Nested values (`status`, `candidate`) go out as dotted attributes
    (`devstack.status.state`) instead of a JSON string; lists of plain values
    as OTLP arrays. Log records carry `observedTimeUnixNano`.
  - Histogram buckets add 180 s, 600 s, 900 s, 1200 s and 1800 s.
  - `scripts/telemetry/analyze.py` reads the old and the new shape.
  - A `prepare` line sent its command line (`run`) to the collector. Fields
    that hold a command line, an environment, process output or a path on
    the machine (`run`, `cmd`, `command_line`, `args`, `env`, `output`,
    `repo`, `worktree`, `file`, `cwd`, `dir`) now stay in `daemon.log`, at
    any depth; user names in home paths and credentials in URLs are masked
    in every text that leaves. Lane lines name the worktree's path
    `worktree` (was `path`).

## [0.10.1] - 2026-10-18

### Fixed

- A command may use `{compose.<group>.<service>.<port>}` (with `.host`,
  `.port`, `.address`): it resolves to the published address as it does for
  services. 0.10.0 refused stack files with such a command, so a running
  stack would not restart on 0.10.0; before, the command failed only when it
  ran.

## [0.10.0] - 2026-10-18

The fixes of a review of the whole repository at 0.9.8 (2026-10-17): the
pool's boundaries, two core promises (ADR-0013, ADR-0016) and the hub's
origin rules. Read **Changed** before updating: some stack files that loaded
before are refused now, and a pool needs its nodes granted.

### Security

- **Lanes on a node are confined** ([ADR-0033](docs/adr/0033-a-node-decides-what-runs-on-it.md)
  amended). The node reads a lane's Compose model in a throwaway container
  that sees only the lane's mirror and refuses privileged services, added
  capabilities or devices, host namespaces, `userns_mode`, `cgroup_parent`,
  `security_opt`, `sysctls`, `volumes_from` a container, mounts, builds and
  env files outside the mirror, external volumes, volume `driver_opts`,
  foreign external networks and non-bridge drivers. Before, a member's
  Compose file was root on the node.
- The mirror sync no longer follows symbolic links (writes through
  `O_NOFOLLOW`, a link in the way is replaced), so a lane cannot overwrite
  the agent's binary or files outside its mirror; the stack file, the lane
  Dockerfile and the lane daemon's token are read without following links.
  Compose and env files of the stack file must resolve beneath the mirror.
- Every container of a lane gets the lease's memory and CPU limits and a
  process limit; the lane container runs with `--cap-drop ALL` and
  `no-new-privileges`. Network rules go in before any container starts;
  `none` gets the `internet` rules plus a final drop.
- **Only members an admin granted are nodes**
  ([ADR-0032](docs/adr/0032-the-pool-is-administered-in-the-dashboard.md)
  amended): before, any member could report itself as a node with any
  capacity and receive `--on pool` lanes with their worktrees.
- Uploaded files are kept per member (8 GiB at most, removed with the
  lease); joins are bounded (request size, ten a minute per address, 64
  waiting); a node trusts its last member list for an hour at most while the
  coordinator does not answer; a node applies its own `policy.json` on top of
  the admin's.
- **Hub:** every request with the session cookie must come from the hub's own
  page, `GET`s included (`Origin`, or `Sec-Fetch-Site: same-origin|none`):
  `SameSite=Strict` does not separate loopback ports, so a page on another
  port of `127.0.0.1` could make the hub inspect a path. Paths are local
  only (no `\\host\share`, which made the hub connect to that host as the
  user). Every answer carries a `Content-Security-Policy` without inline
  script and with `frame-ancestors 'none'`, `X-Frame-Options: DENY`,
  `nosniff` and `no-referrer`
  ([ADR-0019](docs/adr/0019-control-api-security.md) amended).
- The CLI sends the token only to a hub that proves it knows it
  (`/hub/ping?nonce=`): a program of another local user on port 4250 learns
  nothing.
- `hub-sessions.json` is written `0600` and read again when it changes, so
  deleting it unpairs at once; any session cookie of the hub's name counts
  (another loopback server cannot lock a browser out); pairing codes expire.
- Shared services, service links and `devstack open` use `http` and `https`
  only; another scheme would reach a protocol handler of the machine.
  `POST /hub/pool/join` takes `https://host[:port]` only and passes on a
  coordinator's own error only.
- The daemon's token file is created `0600` from the start and never in a
  shared temporary directory; `DEVSTACK_LISTEN` is refused outside a lane
  container.
- What leaves the machine for an OTLP or a pool's collector has every text
  cut to its first line (a failed job's reason carried its output); the
  coordinator strips identity attributes from records and data points too.
- MCP: the `lane` argument is checked like every path segment, so
  `promote_lane` cannot reach other lane routes.
- **Releases** attest the build provenance of the archives, `SHA256SUMS` and
  the installers; the installers verify it with a logged-in `gh` and stop if
  it fails. Actions are pinned by commit, Dependabot proposes updates,
  `cargo deny check advisories` and `npm audit` must pass for a release.
  TLS to GitHub (update, release check) uses the system's certificate store.
  The landing page has a Content-Security-Policy.

### Changed

- **Breaking, stack file:** files that use any of the following no longer
  load (no outside users yet, so no migration and no `requires` bump; the
  frozen compatibility files still load):
  compose files, compose env files, `[stack] env_files` and `[lanes]
  dockerfile` outside the repository (absolute, a drive, `..`);
  placeholders without a value (`{port}` without `port`, `{artifact}`
  without `build`, anything but `{repo}` in `build`/`output`, slot
  placeholders in a command); placeholders in `cwd`, `hot_reload.cwd`,
  `prepare.cwd`, `prepare.run`; globs that do not compile; port 0,
  `port_step` above 10000, a port that leaves no room for a lane; Windows
  device names (`con`, `nul`, ...) as names; Compose project, service and
  network names Compose would misread; step keys of another action. The
  rules are in [stack-file.md](docs/stack-file.md).
- **Every service builds once after the update:** the build id now covers
  `cwd` and `prepare` (run, cwd, the content of its inputs).
- **Jobs time out** after 30 minutes unless they set `timeout`; `stop` ends a
  start in progress at once; a stopping daemon waits at most 90 s for its
  services.
- **`POST /v1/down` may answer `409`**, naming what did not stop, instead of
  `204` regardless.
- **A pool's nodes need an admin grant** (`devstack node members node <id>
  on`, `POST /v1/admin/members/{id}/node`); until then the coordinator
  ignores the node's API and the agent says why. Grant existing nodes after
  updating the coordinator.
- **Nodes with network `internet` or `none` build images without a network**
  (`[lanes] dockerfile`, Compose `build`); downloads in `RUN` need a `lan`
  node or a prebuilt `[lanes] image`. Their lane networks have no IPv6.
- A lane is taken to need at least 0.25 CPU and 256 MiB on a node.
- A daemon restart starts the build last promoted to main without building
  ([ADR-0016](docs/adr/0016-a-daemon-restart-is-a-clean-restart.md));
  changes made meanwhile arrive as a candidate.
- One build job per daemon, shared by its lanes (ADR-0020).
- Commands of a lane run in the lane's copy, `{repo}` is that copy (ADR-0024).
- Every process gets `DEVSTACK_LANE`; `DEVSTACK_SLOT` follows the slot.
- `devstack env --export dotenv` writes Compose's dialect (`$$`, escapes in
  double quotes) and env files are read the same way.
- Docker calls run with a time budget and are ended past it.
- A worktree whose directory is missing is forgotten (with `compose down
  --volumes`) only after ten minutes.
- A lane on a node syncs on change (a watcher, within two seconds) and
  compares everything every 30 s; sync, renewal and state reads no longer
  wait for each other.
- `devstack logs --follow` reads the daemon's log stream (with `--grep`) and
  needs a service name; `devstack skills check` exits 1 when the skills are
  outdated.
- `DEVSTACK_NO_HUB_INTEGRATION` works with both one-line installers and is
  kept: `devstack up` does not register the hub later either.
  `devstack update` leaves a `cargo install` build alone.
- The dashboard's pool area polls the coordinator (the one exception to "no
  polling", ADR-0021 amended).

### Added

- `timeout` for jobs; `POST /v1/runs/{id}/cancel`; `StackView.watcher_error`.
- `devstack node members node <id> on|off`, and the same grant in the
  dashboard's member list (`POST /hub/pool/members/{id}/node`).
- The outcome of an update started from the dashboard is reported by the new
  hub (installed version, or the failure with the end of `hub/update.log`).
- Unit tests for the dashboard (`npm test` in `ui/`, vitest).
- [SECURITY.md](SECURITY.md) describes the pool's listeners, what leaves the
  machine and the pool's trust model; this changelog.

### Fixed

- A held candidate (ADR-0013) no longer slips into main with the next
  change; `promote` takes the newest held build; the gate survives a daemon
  restart.
- `promote --lane` against a start in flight no longer leaves workers running
  in two trees (ADR-0008).
- `restart --rebuild` of a stopped or unproxied service or a job runs the new
  build, not the old artifact; `restart` and a take-over do not build twice.
- A monitor of an instance that was switched out leaves the slot alone; two
  services after the same job run it once; a chosen artifact is not pruned
  before it runs; a build whose inputs changed during it is discarded and
  built again.
- An event stream that falls behind gets a fresh snapshot instead of
  drifting; logs are read from their end, off the async workers.
- The proxy pools upstream connections, drops hop-by-hop headers, clears its
  last error and lets a body of known length finish when draining.
- `stop` no longer reports a graceful end when the process query failed
  (Windows and Linux); a process that cannot be resumed is killed.
- Snapshots: a case-only rename on NTFS no longer loses the file, a path that
  changed between file and directory no longer blocks syncs, checked-out
  submodules are included, copies are streamed.
- `build` and `output` are interpolated like the rest of the stack file.
- An admin's end of a lease works with several reporting machines; leases
  are known again after a coordinator restart; `members.json` changes hold a
  file lock across processes.
- Compose: nulls read as empty, external networks the group does not own are
  left alone, a published port's address is kept.
- CLI: the daemon no longer holds the caller's directory (a worktree could
  not be removed on Windows); a hanging daemon is reported, a stale
  `daemon.json` ignored, two `up` at once wait for each other; MCP `up`
  starts Docker Desktop like the CLI.
- `devstack self uninstall` removes the install directory on Windows;
  `devstack update` and `install.ps1` replace the binary without a
  half-written file; the PATH entry keeps its registry type.
- The file watcher judges an event by its path before it opens anything, and
  on Windows no longer lists new directories: `pnpm install` failed with
  `EBUSY` in about one run in four while a daemon watched the repository.
  A folder moved into the tree on Windows is reported as itself; its files
  count when they change.
- A daemon that lost the start race against another daemon for the same
  stack ends at once instead of running beside it.
- A lane on a node re-hashes only files whose size or modification time
  changed, and uploads stream; the node writes them to disk as they arrive.
- Publishing an artifact on Windows waits out a scanner holding one of its
  files instead of failing the candidate.
- Dependencies: `toml` 1, `rand` 0.10, `windows-sys` 0.61.
- Dashboard: an unknown candidate state no longer breaks every service row;
  a paused log view keeps its line limit; the folder dialog no longer stays
  "open" after the page gave up waiting.

[Unreleased]: https://github.com/nuetzliches/devstack/compare/v0.62.0...HEAD
[0.62.0]: https://github.com/nuetzliches/devstack/compare/v0.61.0...v0.62.0
[0.61.0]: https://github.com/nuetzliches/devstack/compare/v0.60.0...v0.61.0
[0.60.0]: https://github.com/nuetzliches/devstack/compare/v0.59.0...v0.60.0
[0.59.0]: https://github.com/nuetzliches/devstack/compare/v0.58.0...v0.59.0
[0.58.0]: https://github.com/nuetzliches/devstack/compare/v0.57.0...v0.58.0
[0.57.0]: https://github.com/nuetzliches/devstack/compare/v0.56.0...v0.57.0
[0.56.0]: https://github.com/nuetzliches/devstack/compare/v0.55.1...v0.56.0
[0.55.1]: https://github.com/nuetzliches/devstack/compare/v0.55.0...v0.55.1
[0.55.0]: https://github.com/nuetzliches/devstack/compare/v0.54.0...v0.55.0
[0.54.0]: https://github.com/nuetzliches/devstack/compare/v0.53.0...v0.54.0
[0.53.0]: https://github.com/nuetzliches/devstack/compare/v0.52.0...v0.53.0
[0.52.0]: https://github.com/nuetzliches/devstack/compare/v0.51.0...v0.52.0
[0.51.0]: https://github.com/nuetzliches/devstack/compare/v0.50.0...v0.51.0
[0.50.0]: https://github.com/nuetzliches/devstack/compare/v0.49.4...v0.50.0
[0.49.4]: https://github.com/nuetzliches/devstack/compare/v0.49.3...v0.49.4
[0.49.3]: https://github.com/nuetzliches/devstack/compare/v0.49.2...v0.49.3
[0.49.2]: https://github.com/nuetzliches/devstack/compare/v0.49.1...v0.49.2
[0.49.1]: https://github.com/nuetzliches/devstack/compare/v0.48.0...v0.49.1
[0.48.0]: https://github.com/nuetzliches/devstack/compare/v0.47.0...v0.48.0
[0.47.0]: https://github.com/nuetzliches/devstack/compare/v0.46.0...v0.47.0
[0.46.0]: https://github.com/nuetzliches/devstack/compare/v0.45.1...v0.46.0
[0.45.1]: https://github.com/nuetzliches/devstack/compare/v0.45.0...v0.45.1
[0.45.0]: https://github.com/nuetzliches/devstack/compare/v0.44.0...v0.45.0
[0.44.0]: https://github.com/nuetzliches/devstack/compare/v0.43.0...v0.44.0
[0.43.0]: https://github.com/nuetzliches/devstack/compare/v0.42.0...v0.43.0
[0.42.0]: https://github.com/nuetzliches/devstack/compare/v0.41.0...v0.42.0
[0.41.0]: https://github.com/nuetzliches/devstack/compare/v0.40.0...v0.41.0
[0.40.0]: https://github.com/nuetzliches/devstack/compare/v0.39.0...v0.40.0
[0.39.0]: https://github.com/nuetzliches/devstack/compare/v0.38.0...v0.39.0
[0.38.0]: https://github.com/nuetzliches/devstack/compare/v0.37.0...v0.38.0
[0.37.0]: https://github.com/nuetzliches/devstack/compare/v0.36.0...v0.37.0
[0.36.0]: https://github.com/nuetzliches/devstack/compare/v0.35.0...v0.36.0
[0.35.0]: https://github.com/nuetzliches/devstack/compare/v0.34.0...v0.35.0
[0.34.0]: https://github.com/nuetzliches/devstack/compare/v0.33.0...v0.34.0
[0.33.0]: https://github.com/nuetzliches/devstack/compare/v0.32.0...v0.33.0
[0.32.0]: https://github.com/nuetzliches/devstack/compare/v0.31.0...v0.32.0
[0.31.0]: https://github.com/nuetzliches/devstack/compare/v0.30.0...v0.31.0
[0.30.0]: https://github.com/nuetzliches/devstack/compare/v0.29.0...v0.30.0
[0.29.0]: https://github.com/nuetzliches/devstack/compare/v0.28.0...v0.29.0
[0.28.0]: https://github.com/nuetzliches/devstack/compare/v0.27.1...v0.28.0
[0.27.1]: https://github.com/nuetzliches/devstack/compare/v0.27.0...v0.27.1
[0.27.0]: https://github.com/nuetzliches/devstack/compare/v0.26.0...v0.27.0
[0.26.0]: https://github.com/nuetzliches/devstack/compare/v0.25.0...v0.26.0
[0.25.0]: https://github.com/nuetzliches/devstack/compare/v0.24.1...v0.25.0
[0.24.1]: https://github.com/nuetzliches/devstack/compare/v0.24.0...v0.24.1
[0.24.0]: https://github.com/nuetzliches/devstack/compare/v0.23.0...v0.24.0
[0.23.0]: https://github.com/nuetzliches/devstack/compare/v0.22.1...v0.23.0
[0.22.1]: https://github.com/nuetzliches/devstack/compare/v0.22.0...v0.22.1
[0.22.0]: https://github.com/nuetzliches/devstack/compare/v0.21.0...v0.22.0
[0.21.0]: https://github.com/nuetzliches/devstack/compare/v0.20.0...v0.21.0
[0.20.0]: https://github.com/nuetzliches/devstack/compare/v0.19.0...v0.20.0
[0.19.0]: https://github.com/nuetzliches/devstack/compare/v0.18.0...v0.19.0
[0.18.0]: https://github.com/nuetzliches/devstack/compare/v0.17.0...v0.18.0
[0.17.0]: https://github.com/nuetzliches/devstack/compare/v0.16.0...v0.17.0
[0.16.0]: https://github.com/nuetzliches/devstack/compare/v0.15.0...v0.16.0
[0.15.0]: https://github.com/nuetzliches/devstack/compare/v0.14.1...v0.15.0
[0.14.1]: https://github.com/nuetzliches/devstack/compare/v0.14.0...v0.14.1
[0.14.0]: https://github.com/nuetzliches/devstack/compare/v0.13.1...v0.14.0
[0.13.1]: https://github.com/nuetzliches/devstack/compare/v0.13.0...v0.13.1
[0.13.0]: https://github.com/nuetzliches/devstack/compare/v0.12.0...v0.13.0
[0.12.0]: https://github.com/nuetzliches/devstack/compare/v0.11.1...v0.12.0
[0.11.1]: https://github.com/nuetzliches/devstack/compare/v0.11.0...v0.11.1
[0.11.0]: https://github.com/nuetzliches/devstack/compare/v0.10.1...v0.11.0
[0.10.1]: https://github.com/nuetzliches/devstack/compare/v0.10.0...v0.10.1
[0.10.0]: https://github.com/nuetzliches/devstack/compare/v0.9.8...v0.10.0
