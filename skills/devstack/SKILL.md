---
name: devstack
description: "Runs and watches this repository's local stack with devstack ({{devstack:stack_file}}): checks that devstack is installed and current, starts and stops the stack, tells whether a code change is live yet, reads logs, promotes or rolls back builds, runs the stack's commands, and reports devstack problems upstream with the user's consent. Use it whenever the local stack, a service, its logs or its dashboard is involved, e.g. \"start the stack\", \"is my change live\", \"the API does not pick up my change\", \"restart the service\", \"show the logs\", \"run the seed\", \"devstack up/status/down\", \"the dev stack does not start\", \"port is taken\", \"Docker is not running\", and whenever a devstack command or its MCP server fails. Not for editing {{devstack:stack_file}} itself (skill `devstack-config`)."
---

<!-- {{devstack:marker}} -->

# devstack: run the local stack ({{devstack:stack_name}})

devstack runs the stack described in `{{devstack:stack_file}}`: containers from
Compose, native processes built into immutable artifacts, and commands. A saved
code change is built in the background and replaces the running instance only
once it is healthy, so the stack keeps answering while you work.

## 1. Is devstack installed and current? (check first)

```bash
devstack --version          # this file needs {{devstack:requires}} or newer
devstack doctor             # Docker, Compose, the tools this stack runs, ports, hub, PATH
```

Missing (`command not found`) or too old: tell the user how to install, do not
install it yourself.

```powershell
# Windows
irm https://github.com/nuetzliches/devstack/releases/latest/download/install.ps1 | iex
# or, once winget has the release: winget install nuetzliches.devstack
```

```bash
# Linux
curl -fsSL https://github.com/nuetzliches/devstack/releases/latest/download/install.sh | sh
```

https://nuetzliches.github.io/devstack/ shows the same commands and whether devstack runs on
the user's machine.

The installer updates in place; a running daemon keeps the old version until
`devstack down` + `devstack up`. A freshly installed devstack may not be on the
PATH of an already running agent process: then use the full path
(`%LOCALAPPDATA%\Programs\devstack\devstack.exe`, `~/.local/bin/devstack`).

## 2. Operate

Run from anywhere in the repository: without `-f`, devstack looks for `devstack.toml` in the current folder and the folders above it, up to the repository root (`{{devstack:stack_file}}` under another name needs `-f`).

| Command | Effect |
| --- | --- |
| `devstack up` | Docker check, infrastructure, jobs, every autostart service; starts the dashboard hub. First run takes minutes (images, builds), later ones well under a minute |
| `devstack status` | state per service (`SERVICE`: the `[services.*]` entries) and per Compose container (`CONTAINER`, by group); `-> not yet active: …` means the latest change is not running yet |
| `devstack status --wait [--timeout 10m]` (MCP `status` with `wait: true`) | waits until the stack is ready instead of a polling loop: every started service healthy / running / completed (0), no `not yet active`, the lane's prepared links made; a stack or lane still starting (an `up` in the background) is waited for. Exit code 0 ready, 1 a service failed (named on stderr), 2 timed out; prints the status table at the end |
| `devstack logs <service> --follow` | console output, then every new line (`-n 500` for more history, `--grep X` for matching lines only) |
| `devstack logs --grep <text>` | matching lines of every service's log ("where did this error come from"); with a service only its log |
| `devstack logs <service> --since 2h` | every instance of that time, not only the current one: what a crashed or replaced instance printed (`--build <id>`: that build's log and its instances; `--list`, `--log <file>`). In a worktree whose lane is stopped these, `--grep` and plain `logs <service>` (its last run) still read what the lane kept, also of a run on a node; only `--follow` needs it started. `devstack lane reset` removes them |
| `devstack logs <container>` | a Compose container's output by its service name (`docker compose logs`, timestamped; `--grep`, `--since 30m`) |
| `devstack builds <service>` | the service's builds, newest first: live, failed (with the reason), superseded by a newer change, held; answers "did my change ever go live" and "since when is it broken" |
| `devstack hot-reload <service> on\|off` | for a debugging session: the toolchain's watcher (e.g. `dotnet watch`) from the source tree instead of builds and candidates; needs `hot_reload` in the stack file. Switch it off again afterwards |
| `devstack up` refuses: "the stack `<other>` … runs on <ports>" | another repository's stack on this machine runs on the same ports. Nothing started. Ask the user, then `devstack up --shift auto` (MCP `up` with `shift: "auto"`): this stack runs on its ports + 1000 (2000, ...) on this machine, services, containers and links alike, its data unchanged, and keeps the shift until `devstack up --shift none`. Ports written into app config outside devstack's placeholders do not move. A stopped stack on the same ports only warns while they are free. `devstack status` shows `shifted +1000`, and whether `--shift none` would start now or who holds the stack's own ports. Before `devstack down` to take a shift back, check that line (or `devstack doctor`): if it names a holder, `--shift none` will be refused and the stack stays down |
| `devstack up` refuses: "the containers of the stack `<other>` … hold <ports>, though its daemon does not run" | Docker started that stack's containers again (their restart policy) while its daemon stayed down. Nothing started. Ask the user, then `devstack down` in that stack's repository: its containers go, its volumes and data stay. Or shift this stack as above. "another program holds <ports>": find it with `Get-NetTCPConnection -LocalPort <p>` (Windows) or `lsof -nP -iTCP:<p> -sTCP:LISTEN` |
| `devstack up` in a `git worktree` | starts that worktree's **lane** (every worktree is one) in the main tree's daemon: its own builds, ports moved by +100 (+200, ...), its own containers (a Compose project per lane, ports moved alike; the deprecated `shared` services come from the main tree), no background workers (`--workers` turns them on; `--force` skips the memory check). Every command in the worktree then acts on the lane (`devstack lane list` shows all) |
| `git worktree add <path> -b <branch>` | a new worktree is a lane at once, not started (devstack never creates or removes worktrees; use git or your tool); tell the user its dashboard page (`devstack ui --link` in it). A lane runs from a copy of its worktree, so removing the worktree stops the lane and takes its state along. `devstack lane stop <name>` stops a lane and keeps the worktree; in the lane's own worktree `devstack lane stop` (likewise `lane start`, `lane reset`) needs no name. **When the lane links directories into its worktree** (`devstack lane list`: `linked`, from `prepare.link`), run `devstack lane stop <name>` before `git worktree remove`: on Windows Git follows the junction and empties the lane's copy, or leaves the worktree behind with the junction in it; the stop removes the links. Without links the remove works while the lane runs |
| a directory in a worktree that `prepare` links (`node_modules`, see `devstack lane list`: `linked`) | it is **the lane's copy**, not the worktree's own: on Windows a junction, which looks like a folder. Do not reinstall, delete or clean it there (`npm ci`, `rm -rf`, `git clean -x`, an IDE's "delete node_modules"): that empties what the lane runs from (for a lane on a node, its copy from the store), and a running dev server then fails. To install your own, ask the user, then stop the lane (`devstack lane stop <name>` removes the link) or remove only the link (`cmd /c rmdir <dir>` on Windows, without `/s`; `rm <dir>` elsewhere, no trailing slash), then install. devstack prepares a copy emptied this way again (a notice says so), but the lane's dev server fails until then |
| `devstack lane start <name> [--on <node>]` | start a lane from the main tree (or anywhere in the repository), as `devstack up` in its worktree does; `status` in the main tree lists the lanes in one line. **To run another branch or commit beside the main stack** (an end-to-end run against a given commit, a review): `git worktree add <dir> <commit>`, `devstack lane start <name>` (its ports are the main ports plus its offset, `devstack lane list`), test against those, `devstack lane stop <name>`, `git worktree remove <dir>`. A commit without a stack file of its own runs with the main tree's. **For an acceptance run** use the stack file's profile if it has one (`status` lists none; `[profiles]` in the file): `devstack lane start <name> --profile <p> --run` starts the lane as the profile says (a build instead of a dev server, workers, fresh data, the suite's env) and runs its suite command. A worktree another tool or script created is a lane too: starting it gives its own ports, containers and database without building a separate environment |
| `devstack lane reset <name>` / `devstack lane prune [--older-than 7d] [--dry-run]` | throw a stopped lane's data away (it starts fresh, seeded again); remove what lanes whose worktree is gone left behind, here and on the pool's nodes (without a running daemon, only here). A lane on a node keeps its data there between starts. Ask the user before either: data goes |
| cleaning up worktrees: which lanes are done? | `devstack lane list` (MCP `lanes`: `done`) says it per lane: `merged` or `squashed <sha>` (its work is on the base branch, `origin/HEAD` as last fetched, squash merges included) and nothing keeps it, then with the commands that remove it in their order; `dirty` (uncommitted or untracked changes), `busy` (the lane runs, or a process has its folder or command line in the worktree: on Windows it would stop `git worktree remove` half way) `open` (work not on the base) or `new` (no commit of its own yet: not done). A name with characters a shell reads gets no command; remove that one by hand. devstack removes nothing itself: run the listed commands only for the worktrees the user wants gone, and only your own |
| `devstack promote --lane <name>` | the lane's services, dev servers included, answer on the main ports; ask the user first, `--lane main` gives them back. A lane on a node may take them only on a dedicated node (a server) |
| `devstack up --on <node>` in a worktree | the lane runs on that machine of the pool (`pool`: the coordinator picks one, warm first, `<pool>:<node>` in another pool, `local`: here): build, services, its own containers; its ports are forwarded here as if it ran locally, a container's UDP ports relayed too (a node older than 0.20.0 relays no UDP, and `devstack lane list` says so). Without `--on` it goes where this machine starts lanes by default (`devstack pool default-on`; here unless the user set it). A lane that needs a GPU for this run only: `--gpus 1` (`1:12G` with 12 GiB or more; MCP `gpus`): the pool places it only where one is free; one that always needs one says so in the stack file (`[lanes.need] gpus`). Ask the user first before starting elsewhere than that default: the worktree's files go to that machine, untracked env files git does not ignore included. **A lane on a node lives only while this machine's daemon renews it**: gone (asleep, shut down, offline) for longer than the lease's grace (the start says how long, `note: the lane ends on ...`), the lane ends, a long job with it; for a run of hours keep this machine awake and the daemon running. Stopped, its data stays on the node by the node's rules; a start that finds it gone says `starts from nothing: its kept data on <node> went at <time> (<reason>)`, and `warning: the lane's disk need ... is above what <node> keeps` means a stopped lane of that size is kept only while it is your last one stopped there |
| `devstack pool placement <lane> [--profile <name>]` (MCP `placement`) | before choosing `--on`, by the need its stack file declares with that profile (else the one it runs with), GPUs included: this machine's free CPU and memory, and each node of the pools with its load, free disk, lanes and the coordinator's rank and reason (`keeps this lane's data (14.0 GiB, until <time>)`, `the repository ran there`, `free capacity`, or why it cannot take it; and whether the lane's disk need is above what the node keeps of a stopped lane); and the default. Read only |
| `devstack deploy to <env>` (MCP `deploy`) | this tree's HEAD to an environment the stack file declares (`[environments.<name>]`), through the deploy target a pool grants for this repository. Only a pushed commit goes: push first (ask the user). Ask the user before deploying to an environment others use. `devstack deploy status` (MCP `deploy_status`) lists what you may deploy where and the last deployments, `logs <id>` (MCP `deploy_logs`) a deployment's log, `rollback <env>` (MCP `rollback`, ask first) puts the one before back. A deployment `held` (the environment asks for it, or a migration) waits for **the user's** confirmation: tell them to run `devstack deploy confirm <id>` on a terminal or to confirm it in the dashboard; never confirm it yourself, and do not look for another way |
| `devstack pool address [<url>…]` | where this machine reaches the pool's coordinator (it moved, or is also reached over a VPN): shows the addresses, or replaces them, the preferred one first; membership and approval stay |
| `devstack pool default-on [pool\|<node>\|local]` | where lanes start without `--on`; setting it is the user's consent to send worktrees there without being asked, so only on the user's word |
| `devstack lane move <name> --to <node\|local>` | move a started lane: a cold start there that takes over once ready; its data comes from the seed jobs again |
| `devstack lane share <name> --with <id\|tag\|*>` | let others in the pool open the lane's services and view its state, logs and events, read only (they do not control it). Ask the user first: they read what its services print. Without `--with`: nobody again |
| `devstack pool` / `devstack pool shared` / `devstack open <lane> [service]` | the pools and their machines; lanes others share with you; open one of their services here (connects the lane) |
| `devstack pool connect <lane>` / `devstack pool disconnect <lane>` | forward all of a shared lane's services here, on its owner's ports if free; close them again and free the ports |
| `devstack tunnel <service>` / `--stop` / `--all` | a public link: the service (with `--all` every service of the lane) on the internet, for anyone with the address and without a login, until closed or the service stops; a `trycloudflare.com` address, or a stable one below the user's domain once they set up a named tunnel (`devstack tunnel` shows it, and what the pools offer; `--setup` and `--pool` are theirs to run). Only when the user asks for it, and tell them the address; never for something with real data or keys in it. Needs `cloudflared` |
| `devstack logs --daemon` | devstack's own log: every decision with its reason (`--grep <service>`, `--hub` for the dashboard hub); in a worktree whose lane ran on a node, with that lane's daemon's lines from there once it stopped (an `upstream_error`, say) |
| `devstack restart <service>` | rebuild now; the running instance stays until the new one is healthy. `--rebuild` builds again although an artifact for the same inputs exists (an input devstack does not see changed: the SDK, a file outside the repository), and compiles every input of the service again (nothing is removed). A Compose container with a `build:` section (`devstack restart compose.<group>.<svc>`) has its image built first; `--rebuild` builds it without Docker's cache |
| `devstack restart <group>` | every service of a group from the stack file, built at the same time, and its containers (`start`/`stop` take a group too, its containers with it; `--rebuild` builds its services again even for inputs built before) |
| `devstack restart <group>.<service>` | one Compose container (`compose.app.web` or `web` work too; `start`/`stop` as well); in a lane its own container, on a node through the node |
| `devstack promote <service>` | take over a candidate that is held (schema change, see below) |
| `devstack rollback <service>` | back to the build before the last replacement, without building |
| `devstack start <service>` / `stop <service>` | one service |
| `devstack run <command>` | a command of the stack file (list below) |
| `devstack secret list` / `set <path>` / `rm <path>` | the stack's secret references (`env` values like `{ secret = "<path>" }`): where each is and whether it is set here, never a value. A start that fails with `secrets: … not set`, `not bound to this project` or `set before secrets were bound` needs the user: ask them to run `devstack secret set <path>` themselves in the repository (the value from stdin; `--for <origin|dir>` for each other project that may use it). A keychain secret is bound to the projects it was set for; never try to bind it yourself. Never ask for a secret's value, never put one into a file, a command line or the stack file |
| `devstack top` | CPU, memory, disk per service, container, group and lane |
| `devstack ui` | dashboard in the browser, on this stack (in a worktree on its lane; `--lane <name>` on another), and pairs the browser once; `--browser chrome\|edge\|firefox\|brave\|<path>`, else `DEVSTACK_BROWSER`, else `BROWSER` picks the browser, else the dashboard's installed app, else the default browser. The link works once: to pair a second browser, `--browser <name>` or `--print` and open the link there. `--link` prints the lasting links instead (see "Tell the user where to look"), `--print` the one-time pairing link |
| `devstack hub notify` | the desktop notifications the hub shows (a build failed, a candidate held, a service crashed, a lane's start on a node failed) and whether they show; `on\|off <kind>…\|all`, `test`. The user's own choice: change it only when asked |
| `devstack hub tray` | whether the tray icon runs (the hub starts it); `on\|off`. The user's own choice: change it only when asked |
| `devstack update` | install the newest devstack (`--check` only asks); stacks switch at their next restart |
| `devstack down` | stop this tree's services and remove its containers (volumes, and with them the data, stay); the daemon ends by itself once no tree runs. In the main tree, lanes that run keep what serves them and the `shared` containers they use (only the main tree's services and its other containers stop); `down --all` stops the lanes too: ask first, they may be someone else's. `--keep-infra` is deprecated. Without a running daemon it removes the main tree's containers that still run |

### Is my change live?

Changes arrive by themselves: saving a file under a service's `watch` paths
starts a candidate build. **Before testing a change, check that `devstack status`
shows no `not yet active` line for the service.** `devstack status --wait` (MCP
`status` with `wait: true`) waits for that itself and fails with the reason on
`failed` or `held`. The states:

| Candidate | Meaning | What to do |
| --- | --- | --- |
| `changed`, `building`, `starting`, `switching` | on its way | wait; `devstack status` again |
| `failed` | build or health check failed; the old build keeps running | read the reason in `devstack status` (compiler output), fix the code |
| `held` | built and healthy, waits for `promote` (it touched a path like a migration) | ask the user, then `devstack promote <service>` |

A `devserver` (hot reload) has no candidates: it picks up changes itself.

A folder that was moved or renamed (`mv`, `git mv`, an IDE's "move folder")
counts as one change, on the folder's own path. A `watch` pattern like
`src/**/*.cs` does not match it, so no candidate starts and `devstack status`
shows nothing pending although the running build lacks the folder's files.
After moving a folder with sources, run `devstack restart <service>`.

## 3. This stack

{{devstack:services_table}}

{{devstack:held_paths}}

{{devstack:commands_table}}

Commands with a confirmation text (and anything else that deletes data) run only
after the user said yes; never answer a confirmation on the user's behalf.

## 4. After starting: verify (required before saying "it runs")

```bash
devstack status --wait      # every service healthy / running / completed, no "not yet active"
{{devstack:start_check}}
```

Check, do not assume: if something "does not run", `devstack status` and the
port tell within a second, and they are the evidence to quote.

### Tell the user where to look

Whenever you started the stack or a lane, or created a worktree, give the user
its dashboard page: one link to its services, logs, builds and events.
`devstack status`, `devstack up` and `devstack lane start` end with it
(`dashboard: http://127.0.0.1:<port>/#/s/<stack id>/l/<lane>`, the lane
`main` is the main working tree; `/#/s/<stack id>` alone is the stack's page,
its lanes and who serves the main ports); for a worktree not started yet,
`devstack ui --link` in it (or `--lane <name>` from the main tree) prints it.
Quote it as printed, never build it yourself. The page opens in a browser that
was paired before; `devstack ui --link` also prints a
`devstack://open?stack=…&lane=…` link that pairs the browser first (where the
chat or terminal makes it clickable), and `devstack ui` opens the page paired.

## 5. Agents: MCP

`devstack mcp` is an MCP server (stdio) with `status`, `journal`, `up` (`on` for a lane on a
node), `down`, `start_service`, `stop_service`, `restart_service`,
`promote_service`, `rollback_service`, `hot_reload`, `logs`, `builds`,
`diagnostics`, `doctor`, `run_command`, `usage`, `lanes`, `lane_start`,
`lane_stop`, `lane_move`, `lane_share`, `promote_lane`, `placement`,
`deploy`, `deploy_status`, `deploy_logs`, `rollback`,
`hub_status`, `hub_start`, `instructions`. `status`, `up` and `lane_start` end with the
`dashboard:` page, `lanes` names each lane's. `lane_start` and `lane_stop` work from the main tree too: an
agent there runs another worktree's lane without moving to it. The MCP server
acts on the tree it was started in and does not follow the agent: after
moving into a worktree during the session (Claude Code's `EnterWorktree`),
`up` still starts the main stack (it says so while lanes exist); start the
worktree's lane with `lane_start <lane>`, or `devstack up` in the worktree. `up` also
takes `profile`, `run`, `yes` and `shift` (as `--profile`, `--run`, `--yes`, `--shift`) and
`timeout_s` (how long it waits for the services and containers; the stack keeps starting);
`lane_start` takes `profile`, `run` and `timeout_s` too; `logs` takes `file` (one kept log, from its
list); `diagnostics` takes `source: "hub"` for the hub's log. Each tool
describes its parameters.
Tools named `<prefix>__<tool>` are not devstack's: they are the user's MCP
upstreams, which the hub logs in to (the dashboard's *MCP upstreams*), some
of them named by the user's pool and accepted there. One that answers it is
not logged in needs the user, in the dashboard; tell them, do not look for
another way in. The user can set a filter on a tool's result there (such as
veilq on a ticket's description): what you read is already filtered, and a
call that answers that the filter refused the result is withheld on
purpose; tell the user, do not read the content another way.
devstack passes their instructions on in its own, within what the client keeps
(4096 characters); one shortened or left out there says so, and the tool
`instructions` with its `prefix` returns its full text.
A pool can make one of its upstreams exclusive: devstack's instructions then
name it (*Your pool reaches these services only through devstack*). Use only
its `<prefix>__` tools for that service, never the same service from another
MCP server or a connector, not even as a fallback; tell the user once per
session which one is duplicated and recommend removing it. Remove an entry
you can edit (`~/.claude.json`, a `.mcp.json`, Codex `config.toml`) only
after the user agrees; a claude.ai or Claude Desktop connector you cannot
reach: say where to disconnect it.
Register it once (project `.mcp.json` or user configuration; the dashboard
shows *no MCP* in the stack's head while neither has it, and on *MCP
upstreams* the user can have the hub register it for every folder; `devstack
doctor` says whether it is registered where you are):

```json
{ "mcpServers": { "devstack": { "command": "devstack", "args": ["mcp"] } } }
```

`run_command` for a command with a confirmation text runs only with
`confirm: true`, and that comes from the user, never from the agent. A held
deployment has no tool at all: only the user confirms it.

## 6. When something goes wrong

| Symptom | Cause and fix |
| --- | --- |
| a state looks wrong (a lane on the main ports, a service stopped, containers gone) | look before reporting or undoing it: `devstack status` says who gave a lane the main ports and who stopped a service last, `devstack journal` (MCP `journal`) every change with its client (`dashboard`, `cli`, `mcp`, `tray`, `auto`). A change a client made is the user's decision, not a fault: ask before you undo it, and do not report it upstream |
| anything does not start, before guessing | `devstack doctor` (MCP `doctor`): what this machine lacks for this stack, one line each, with the fix |
| something happened and nothing says why (a restart, a switch, a stop) | `devstack logs --daemon --grep <service>` (MCP `diagnostics`): service and candidate states with reasons, every request that changed something, daemon start and stop; it works with the daemon stopped |
| `devstack up`: Docker is not running | `up` (CLI and MCP) starts Docker Desktop and waits; with Docker Engine as a Linux service it names `sudo systemctl start docker` for the user |
| "the daemon of this stack (pid …) does not answer" or "… refused: missing or wrong token" | it hangs, or the token changed since it started: `devstack logs --daemon -n 50` says what it did last; `devstack down --all` in the main tree ends it by its pid, lanes included (ask the user first), then `devstack up` |
| a port is taken | another process (often a second copy of the stack, an IDE run, a leftover process) holds it; find it (`Get-NetTCPConnection -LocalPort <p>` / `ss -ltnp`) and ask before ending it |
| "Windows reserves ports it needs" / "in a range Windows reserves" | no process holds it: Hyper-V, WSL or Docker Desktop took the range, and it can change when Windows restarts. Give the service or container the message names another base port in this worktree (a container's in the `.env` its Compose files read, a service's as `port` in the stack file), then `devstack down` and `devstack up` |
| `failed` candidate | the old build keeps running; `devstack status` shows the reason, the build log is in `.devstack/logs/<service>/build-<id>.log` |
| `held` candidate | waits for `devstack promote <service>` after the user agreed |
| `devstack status`: "the stack file changed since the daemon started" | the daemon reads the file once: `devstack down` + `devstack up` (ask first if others use the stack) |
| `devstack status`: another `!` line (a lane's worktree missing, a worktree without a lane, a lane's copy behind, `prepare` not linked, the file watcher) | a condition that holds until it is fixed; the line says what follows from it. Tell the user; `devstack logs --daemon --grep <lane>` has the details |
| a service exits right after start | `devstack logs <service> -n 200`; every start has its own log in `.devstack/logs/<service>/run-*.log` |
| dashboard: "hub not reachable" | `devstack ui` (or the "Start hub" button once `devstack hub install` ran; macOS has none yet: `devstack hub start`) |
| this skill names services or commands the stack file no longer has | the devstack hub writes it again within seconds of a change; without a running hub, `devstack skills install` refreshes it. `devstack skills check` fails when git still tracks it: the hub leaves such a copy alone, and the `git rm -r --cached` it prints takes it out of git |
| dashboard: "runs devstack X, Y is installed" | the stack still runs the old daemon: "Reload" on the stack's page, or `devstack down` + `devstack up` |
| a job `failed` after a long wait | jobs end after 30 minutes unless the stack file sets `timeout`; read its log, then ask the user before raising it (skill `devstack-config`) |
| `devstack down` names services that did not stop | they still run: `devstack status`, then `devstack stop <service>`; ask before ending a process yourself |
| `devstack up --on`: the node refuses the lane | the message names what the lane's Compose files ask that a node does not allow (privileged, host mounts, devices, build `tags`, a service key the node does not know, ...) or that the pool has not granted that node; the lane can still run on this machine with `devstack up --on local` (a plain `devstack up` goes to the machine's default, which may be the pool again) |
| `devstack up`: "no node of the pool can take the lane now" | the pool is this machine's default (`devstack pool default-on`) and is full: `devstack pool placement <lane>` says what is free where; try again later, or run it here with `devstack up --on local`. The user chose the pool as the default: ask before running it here |
| `devstack up --on` (or the MCP `up` with `on`) was interrupted or timed out while the lane started on the node | the start goes on there: `devstack lane list` shows its step; the same `devstack up --on <node>` again follows it to the end. A first start can take minutes (images pulled and built). It ends when the lane's daemon answers; its containers come up after, and its services start once those are healthy. A container that does not get healthy shows in `devstack status` with its group's error; `devstack logs <container>` has its output |

## 7. Problems in devstack itself

devstack is young. **If you find a bug or a rough edge in devstack, or something
that would make the work between this repository, devstack and the agent harness
smoother (a missing MCP tool, an unclear message, a status that was wrong or did
not say enough), ask the user for permission to open an issue in
`nuetzliches/devstack`.** Do not open it without a yes.

What the issue needs: devstack version (`devstack --version`), OS, what you did,
what happened and what you expected, the relevant lines of `devstack status`,
`devstack logs --daemon` and the service log, and a minimal stack file excerpt
that shows it.

**Keep the project out of it.** The issue goes to another repository (and may
become public): no names of this project, its customers, hosts, internal paths,
ticket numbers or credentials. Describe the shape of the setup generically ("a
.NET API behind the proxy with a migrator job") and replace names in excerpts.

```bash
gh issue create -R nuetzliches/devstack --title "<what is wrong>" --body-file <file>
```
