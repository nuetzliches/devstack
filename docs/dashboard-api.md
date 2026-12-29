# Dashboard API (hub and daemon)

The contract between the dashboard (`ui/`) and the hub (ADR-0021). The
dashboard talks to the hub only; the hub forwards `/hub/stacks/{id}/api/...` to
that stack's daemon (`/v1/...`). All JSON uses `snake_case`; times are Unix
milliseconds. Examples live in [`ui/mock/`](../ui/mock).

**No polling.** Every live value of the hub and the daemons arrives on an
event stream. The streams are server-sent events (one JSON object per `data:`
line), which the CLI reads as they are; the dashboard reads every one of them
over the hub's WebSocket (`GET /hub/ws?path=<stream>`, one message per event,
ADR-0021 as amended). On (re)connect a stream starts with a snapshot, so a
client never needs a timer to stay current. A client may fetch a resource once
in reaction to an event (e.g. the stack view after an `infra` event); it never
fetches on a schedule. The pool too: the hub follows each coordinator's
stream (ADR-0073) and tells which parts of a pool changed (`pools` on
`/hub/events`), and the pool area reads `/hub/pool...` then. The one
exception is a machine whose request to join waits for an admin: it has no
certificate to follow a stream with, and the pool area reads every 10 s
until it is approved.

## Hub

Origin `http://127.0.0.1:4250` (or `localhost:4250`); another port with
`DEVSTACK_HUB_PORT`.

**Auth.** `cookie` means the session cookie *and* a request from the hub's own
page: a `GET` names the hub's `Origin` or says `Sec-Fetch-Site: same-origin`
(or `none`, the user's own navigation); `+ Origin` means the hub's own
`Origin` is required, which a mutation and the WebSocket handshake always need.
A browser that says `Sec-Fetch-Site: same-site` or `cross-site` is refused
(`403`) whatever else it sends: a page on another loopback port is same-site
with the hub and its requests carry the cookie (ADR-0019, addendum
2026-10-18). Requests with `Authorization: Bearer <user token>` (the CLI) pass
without either.

**Headers.** Every answer carries `Content-Security-Policy` (`default-src
'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self'
data:; connect-src 'self' ws://127.0.0.1:<port> ws://localhost:<port>;
frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src
'none'`, abridged), `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`
and `Referrer-Policy: no-referrer`. The dashboard has no inline script.

| Method and path | Auth | Answer |
|---|---|---|
| `GET /`, `/assets/*`, `/theme.js`, `/manifest.webmanifest`, `/sw.js`, the icons | none | the app shell (works offline once cached) |
| `GET /auth?code=<code>[&next=<route>]` | none | sets the session cookie (one year, survives a hub restart), redirects to `/`, or to `next` when it is a dashboard route (`/#/…`, characters of a path and query only; a notification's, [ADR-0045](adr/0045-the-hub-notifies-the-desktop.md): a lane's views `/#/s/<id>/l/<lane>[/services/<name>]`, `main` for the main working tree, or a stack's page `/#/s/<id>`, [ADR-0081](adr/0081-a-stack-has-a-page-every-lane-the-same-view.md); the form before 0.33.0, `/#/s/<id>[/services/<name>]?lane=<lane>`, still lands on that lane). A browser that sends a valid session already keeps it: no second cookie |
| `GET /hub/ping` | none | `{"devstack":true,"version":"<x.y.z>"}`; CORS for the landing page only (ADR-0021; `OPTIONS /hub/ping` answers its preflight). With `?nonce=<16 to 128 characters>` also `"proof"`: hex of blake3 `keyed_hash(derive_key("devstack hub ping proof v1", token), nonce)`. The CLI asks with a fresh nonce and sends the token only to a hub whose proof matches |
| `GET /hub/public-links` | token or cookie | the user's named tunnel ([ADR-0091](adr/0091-public-links-through-the-users-own-named-tunnel.md)), never its credentials: `{"configured", "domain", "tunnel_id", "credentials_in": "keychain"\|"file", "connector": {"state": "off"\|"starting"\|"running"\|"failed", "error"?, "since", "pid"}, "hosts": [string], "links": [{"stack", "stack_name"?, "lane", "service", "host"}], "router_port"}`; a daemon asks it while a link through the tunnel opens |
| `PUT /hub/public-links/tunnel` | token or cookie + Origin | `{"credentials": "<the JSON cloudflared tunnel create wrote>", "domain": "dev-example.com"}`: kept in the keychain, the domain and the tunnel's id in `named-tunnel.json` beside the token (for the daemons); `400` for a domain or credentials it cannot use; answers as `GET` |
| `DELETE /hub/public-links/tunnel` | token or cookie + Origin | forget it, the connector ends; links opened afterwards are Quick Tunnels. A pool's tunnel is told first that the machine carries no hosts |
| `GET /hub/public-links/pools` | token or cookie | what each pool this machine is in offers of public links ([ADR-0092](adr/0092-public-links-through-the-pool.md)): `[{"pool", "offer"?: {domain, mode, allowed, why?, suffix?}, "error"?}]` |
| `PUT /hub/public-links/pool {pool}` | token or cookie + Origin | use the tunnel that pool offers (the member's acceptance): its credentials into the keychain; `409` while the user's own named tunnel, or another pool's, is set up. `GET /hub/public-links` then names the `pool` and `suffix`, and `refused` (host -> why the pool gave it no record) |
| `GET /hub/notify` | cookie | desktop notifications ([ADR-0045](adr/0045-the-hub-notifies-the-desktop.md)): `{"available": bool, "unavailable": string\|null, "trouble": string\|null, "kinds": [{"kind", "label", "on", "default"}], "muted": [scope]}`; `unavailable` says why nothing shows (no desktop session, switched off in the system's settings, `DEVSTACK_NO_NOTIFY`, "not on macOS yet", on Windows a notification platform that has not answered for 30 s; there the setting is the one asked last, at most a minute ago or with the last notification); `trouble` what does not work as it should while notifications show: on Windows devstack's name not registered at hub start (they may show without it, or not at all), on Linux the last click that could not open the dashboard (`xdg-open` did not start; gone with a click that does). Older hubs leave `trouble` out. Kinds: `build_failed`, `held`, `service_failed`, `lane_failed` (on by default), `main_ports`, `live` (off). A scope is a stack id or `<stack id>/<lane>` |
| `PUT /hub/notify` | cookie + Origin | `{"kinds"?: {kind: bool}, "muted"?: [scope]}` (`muted` replaces the list): the new settings, as `GET`; `400` for an unknown kind or scope. Kept per machine in the hub's state (`notify.json`) |
| `POST /hub/notify/test` | cookie + Origin | one notification whatever the settings say: `204`, or `503` with why nothing shows. A click opens the dashboard |
| `GET /hub/session` | cookie | `200 {"version": "<x.y.z>", "link_unavailable": string\|null}`, or `401` (not paired: show "run `devstack ui`"). `link_unavailable` says why this platform has no `devstack://` link (macOS: "not on macOS yet", ADR-0054): the page keeps it and offers `devstack hub start` instead of its "Start hub" link while the hub is down. Older hubs leave it out |
| `GET /hub/stacks` | cookie | `[StackEntry]` |
| `GET /hub/summary` | cookie or token | every registered stack at a glance, for the tray ([ADR-0060](adr/0060-the-tray-is-a-client-of-the-hub.md)): `{"state", "version", "stacks": [{id, name, repo, running, state, ready, total, lanes, jobs, lane_ready, lane_total, trees, attention: [{lane, service, text, detail}]}]}`. A stack's `state`: `stopped`, `starting`, `stopping` (a start or stop the hub runs), `ok` or `attention`; the whole `state` is the worst: `attention`, `starting`, `ok` (a stack runs) or `idle`. `ready` of `total`: the main tree's services running, healthy or done; a job that still runs is not ready, and does not make the stack `starting` either. `lanes`: started lanes. `jobs`: jobs running, in the main tree and the started lanes. `lane_ready` of `lane_total`: the started lanes' services, summed (the start page shows them while nothing of the main tree is up). Older hubs leave the last three out. `trees`: each tree whose stream the hub follows, the main tree first, none while the stack does not run: `{lane, ready, total, starting, jobs, active}` (`lane` `null` for the main tree; `active`: it runs something of its own, a service that runs, starts or failed; of the main tree, a service it keeps for its lanes, `kept_for_lanes`, does not count while a lane runs; a tree without services is active while its stream runs; the hub does not see containers, so the dashboard takes such a tree by its containers); the dashboard's sidebar takes each tree's dot from it and from `attention`; older hubs leave it out. `attention`: what notifies (ADR-0045) and is still so, in the main tree and every started lane (`lane` names it): a failed service (not one the user stopped, not one held back by another's failure), an unhealthy one (it fails its health check; since ADR-0126), a candidate `held` or whose build `failed`, a lane whose start or move on a node failed (`service` `null`); and a failed start from the dashboard (`service` `null`). Each item's `level` ([ADR-0097](adr/0097-the-dashboards-mark-says-what-needs-attention.md)): `warn` for a candidate held, `error` for the rest; older hubs leave it out. Containers are not in it. `version`: the hub's devstack |
| `GET /hub/ports` | cookie or token | the ports of every registered stack on this machine and where two stacks meet ([ADR-0082](adr/0082-the-ports-of-a-machine.md)): `{"stacks": [{id, name, running, containers?, ports: [PortEntry]}], "overlaps": [{port, proto, stacks: [{id, name, lane, holder?, kind}]}]}`. A running stack's `ports` are its daemon's `GET /v1/ports` (see [Ports](#ports)); a stack whose daemon does not run, or does not answer it (an older devstack), has what its stack file declares for the main working tree, each `kind: "declared"`, `lane: "main"`, moved by its shift on this machine: its services' `port`, its Compose groups' `announced_ports` and the ports on this machine their `urls` name (other published ports of the Compose files are not read). What a stopped stack's containers publish that run all the same (Docker started them again by their restart policy, or a stop kept them) is asked of Docker: those ports are `kind: "published"`, `listening: true`, in place of a declared entry of the same port, and the stack has `containers: true` ([ADR-0096](adr/0096-a-port-held-now-refuses-the-start-one-up-of-a-tree-at-a-time.md)). A stopped stack whose stack file is gone is left out; one whose file does not load has no ports. An overlap is one `port` and `proto` in more than one stack, each use listed once; an `instance` port does not count (the OS hands it out). Computed on request, nothing is polled |
| `GET /hub/ws?path=<stream>` | cookie + Origin | WebSocket that carries the server-sent event stream at `<stream>` (`/hub/events`, `/hub/stacks/{id}/api/v1/...`, or `/hub/pool/shared/{lease}/api/v1/...[?pool=]` for a lane shared with this machine), one text message per event's `data`; how the dashboard reads every stream (a browser allows six HTTP/1.1 connections per host across all its tabs, WebSockets do not count; ADR-0021). The upstream is opened before the upgrade: `503` for a stack not running, `400` for another path. When the stream ends the socket closes |
| `GET /hub/events` | cookie | SSE: `{"type":"stacks","stacks":[StackEntry]}` and `{"type":"docker","docker":DockerEngine}` and `{"type":"release","current","newer":string|null,"error":string|null}` (a newer devstack; checked at start, every 12 h by the clock and when a dashboard connects and the last answer is over an hour old, unless `DEVSTACK_NO_UPDATE_CHECK`; `error` why the last check failed, no network or GitHub's rate limit, tried again after an hour and `null` once one succeeds, while a `newer` found before stays; older hubs leave it out) and `{"type":"update","update":{"running":bool,"error":string|null,"installed":string|null,"finished":ms|null}}` (the dashboard's update; `finished` is when the last one ended, `installed` the version it installed, told by the hub it started) and `{"type":"guests","guests":[Guest]}` (lanes of other members on this machine, every pool: `{pool, lease, member, owner, repo, lane, state: "offered"\|"running", since: unix s, cpus, memory}`, the leases whose node is this machine; read when the pool's stream says its leases or nodes changed) and `{"type":"worktrees","worktrees":{"<stack id>":"<version>"}}` (a version of each registered stack's worktrees, running or not, ADR-0078: the hub looks at their folder once a second; a stack's lanes are read again when its version changes; older hubs never send it. Since ADR-0088 the version also moves when a checked-out branch or its upstream moves: their loose ref files, `packed-refs` and `FETCH_HEAD`, looked at without running git; the dashboard reads `branches` again then) and `{"type":"activity","at":ms}` (a record was added to the agents' activity, [ADR-0098](adr/0098-the-skills-page-shows-the-flow-of-the-hooks-and-the-agents-activity.md): read `/hub/activity` again; looked at every two seconds while a dashboard listens; older hubs never send it) and `{"type":"attention","items":[{stack, lane, service, text, detail, level}]}` (what needs attention in every stack, the items of `/hub/summary` with their stack's id, [ADR-0097](adr/0097-the-dashboards-mark-says-what-needs-attention.md): sent again when one changed; the dashboard's dot on its mark and favicon; older hubs never send it) and `{"type":"summary","stacks":[{id, state, ready, total, lanes, jobs, lane_ready, lane_total, trees}]}` (every stack's figures for the dashboard's start page, [ADR-0104](adr/0104-the-start-page-shows-every-stack-as-a-tile.md): `/hub/summary`'s stacks without their attention items; sent again when one changed; a start or stop the hub runs shows only once the daemon came or went; older hubs never send it) and `{"type":"pools","pools":{"<pool>":{"live":"connecting"\|"live"\|"lost"\|"old","error"?,"versions":{"members","nodes","leases","upstreams","telemetry"}}}}` (the pools this machine follows over their coordinators' streams, ADR-0073: `old` for a coordinator without one, whose parts are read when the pool area opens; `versions` of each part, read again when one is not the one read last; older hubs never send it), each first and on every change |
| `POST /hub/update` | cookie + Origin | `202`: `devstack update` in the background (output in `hub/update.log`); on success it restarts the hub on the new version, so the dashboard reconnects to it, and the new hub's `update` event names the installed version (the old hub leaves `hub/update.json` for it; a hub that starts on the old version while the updater runs waits for it and reports a failure); on failure the `update` event carries the end of its output. `409` while one runs (checked and claimed in one step). Running stacks switch at their next restart |
| `POST /hub/update/check` | cookie + Origin | look for a newer release now: `{"current", "newer": string\|null}`, the same as the next `release` event; asked again within 30 s, the last answer (GitHub allows 60 unauthenticated requests an hour), and the last answer too while GitHub's rate limit lasts (its error names the time it ends). `409` with `DEVSTACK_NO_UPDATE_CHECK`, `502` when GitHub cannot be asked, `504` after 30 s |
| `POST /hub/stacks/scan` | cookie + Origin | `{"path", "add"?, "depth"?, "git_only"?, "configured_only"?}`: the folders below a folder (default one level, `depth` is clamped to 1 to 6; a repository only at its root, linked worktrees skipped) that are git repositories (`git_only`, default `true`) and have a `devstack.toml` (`configured_only`, default `true`); both `false` is a 400 (ADR-0089). `[{repo, id, name, error, configured, registered, added}]`: `configured` false is a folder without a stack file, named after the folder; with `add` the valid new ones are registered |
| `POST /hub/pick-folder` | cookie + Origin | the operating system's folder dialog, shown by the hub (Windows: Explorer picker, Linux: XDG portal, macOS: `osascript` `choose folder`): `{"path": "..."}`, `{"path": null}` when cancelled, `501` without a desktop, `409` while one is open |
| `GET /hub/openers` | cookie | what this machine opens a stack's folder with ([ADR-0046](adr/0046-the-hub-opens-a-worktree-in-the-users-programs.md)), in menu order: `[{id, label, kind, prompt?}]`, `kind` one of `files`, `terminal`, `editor`, `git`, `agent`; `prompt` for an agent `POST /hub/agent` starts: `prefill` (`claude`, `claude-cli`: the prompt is filled in, the user sends it) or `send` (`orca`: it starts on it at once). Ids: `files` (Explorer, the file manager, Finder), `wt`, `powershell` (Windows), `terminal` (Linux; Terminal on macOS), `vscode`, `vscode-insiders`, `cursor`, `windsurf`, `zed`, `github-desktop` (on Linux a community build of it), `claude`, `claude-cli`, `orca`; only those found (a scheme registered, on macOS as LaunchServices knows it, a program on `PATH` or in its install folder). Empty without a desktop |
| `GET /hub/stacks/{id}/branches` | cookie | the repository's branches ([ADR-0047](adr/0047-the-dashboard-makes-a-lane-from-a-branch.md)), local ones first, each group newest first: `{branches: [{name, remote?, upstream?, ahead?, behind?, worktree?, main, date, stack_file}], fetched?}`. `ahead`, `behind`: a local branch's commits its upstream has not and the other way round, from the local refs (`%(upstream:track)`, [ADR-0088](adr/0088-a-lane-shows-how-far-its-branch-is-ahead-and-behind.md)): as of the last fetch, whoever made it; absent without an upstream or when it is gone. `remote`: a remote-tracking branch (`origin/feat/x`), listed only when no local branch is named after it or tracks it; `worktree`: the folder that has it checked out, `main` when that is the main working tree; `date`, `fetched` (when the repository last fetched): Unix seconds; `stack_file`: the branch has a stack file at the main one's path ([ADR-0055](adr/0055-a-lane-without-a-stack-file-says-so-and-can-be-given-one.md)), in its worktree when it has one (committed or not), else in its last commit (one `git cat-file --batch-check` for all). Read while the stack is stopped too |
| `POST /hub/stacks/{id}/worktrees {"branch", "new"?}` | cookie + Origin | a worktree (a lane, not started) on `branch`, which must be one `branches` lists and no worktree has; with `new`, on a new branch of that name made from `branch` (git's rules for a name, `400` for one taken). A remote-tracking `branch` gets a local branch of its name that tracks it. The folder is the hub's: beside the repository's most recently added worktree, else `<repo>.worktrees/` beside the repository, named as the lane will be: `{path}`. `409 {"error"}` with what git said |
| `GET /hub/stacks/{id}/worktrees` | cookie | the stack's worktrees but the main one, as lanes not started (`LaneView` with `active: false`, `main_stack_file`, `not_in_pool`), from git, whether its daemon runs or not ([ADR-0078](adr/0078-the-hub-follows-every-stacks-worktrees.md)); for a stopped stack's sidebar and start card |
| `POST /hub/stacks/{id}/lanes/start {"path", "on"?, "profile"?}` | cookie + Origin | start the lane of the worktree `path` (one git lists for the stack, not the main tree) as `devstack up` in it does: the stack's daemon comes up, the main working tree's services stay stopped; `on` a node, `<pool>:<node>` or `pool`, else this machine; `profile` a profile of the stack file (ADR-0041). `202`; `400` for another path or `on`; a start that fails before the daemon runs is the stack's `start_error` (ADR-0078) |
| `POST /hub/stacks/{id}/worktrees/remove {"path"}` | cookie + Origin | `git worktree remove` (never `--force`) of a linked worktree of the stack (`400` for the main working tree or anything else): `{}`; `409 {"error"}` with git's refusal, a worktree with changes. The branch stays |
| `POST /hub/stacks/{id}/fetch` | cookie + Origin | `git fetch --all --prune`, without a prompt (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`) and within 120 s: `{}`; `409 {"error"}` with what git said |
| `POST /hub/stacks/{id}/push {"path"}` | cookie + Origin | `git push` of the branch the worktree `path` (the stack's folder or one git lists) has checked out to its own upstream ([ADR-0117](adr/0117-the-dashboard-pushes-a-branch-that-is-ahead-of-its-upstream.md)): `git push --porcelain -- <remote> refs/heads/<branch>:<the upstream's branch>`, never forced, without a prompt (`GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`), within 120 s, the user's hooks running. Only when the local refs say the branch is ahead and not behind: `{}`; `400 {"error"}` for another folder, a branch that is behind, level, detached or without a remote branch; `409 {"error"}` with what git said |
| `GET /hub/stacks/{id}/deploy?path=` | cookie | what a tree of the stack would deploy (#701; `path`: a worktree git lists, none: the main tree), from local refs only: `{head: {commit, branch, dirty} \| null, head_error, declared: [environment], environments: [{pool, target, repository, environment, refs, deployments: [Deployment], error?}]}`; `environments` are those the pools this machine is in grant for the tree's remote, each with its last five deployments, newest first |
| `POST /hub/stacks/{id}/deploy {"path"?, "environment", "pool", "target", "commit"}` | cookie + Origin | deploy the tree's HEAD through that pool's target: the deployment; `commit` is the one the person confirmed, and another HEAD by now is `409`; `400` for an environment the stack file does not declare, `409` for a HEAD the remote does not have (no upstream, ahead, detached), `404` when the pool grants no such target for it; the coordinator's refusals keep their status |
| *(none)* | | No route writes a file of a repository ([ADR-0071](adr/0071-the-dashboard-writes-no-file-of-a-repository.md); the hub's skill folders that ignore themselves are no file of it, [ADR-0079](adr/0079-skills-local-to-a-working-tree.md)): a first stack file and a worktree's stack file are prompts for a coding agent (`GET /hub/prompt`, kinds `setup`, `lane-file`). `POST /hub/stacks/init`, `POST /hub/stacks/{id}/skills` and `POST /hub/stacks/{id}/worktrees/stack-file` are gone since 0.27.0 (`405`/`404`). `GET /hub/stacks/{id}/skills` and the prompt kind `skills` are gone too: the hub keeps the generated skills current itself ([ADR-0087](adr/0087-the-generated-skills-are-the-hubs-no-tool-reports-them-outdated.md)) |
| `GET /hub/stacks/{id}/upgrade` | cookie | how far the stack file is behind this devstack, apart from the agent skills (the hub keeps those current): `{reviewed, from, current, behind, file, error}`. `reviewed`: `[stack] reviewed`, the devstack the file was last brought up to date with (`null` when not set); `from`: the devstack to read the changes after, `reviewed`, or for a file without it the agent skills' `from` when older than `current` (`null` when unknown); `behind`: `reviewed` is older than `current`, or not set. `behind` is `false` when the stack file does not load. `file`: `ok`, `missing` (a setup broken off after the stack was registered, or the file removed since: the dashboard offers the `setup` prompt) or `invalid` (it does not load; `error` says why, `null` otherwise). Read while the stack is stopped too |
| `GET /hub/stacks/{id}/mcp` | cookie | whether a coding agent finds devstack's MCP server for the repository: `{registered, files, doubles}`, `files` the agent configuration files with a server that runs `devstack mcp` (command `devstack`, a path to it or `devstack.exe`, first argument `mcp`). The project's first: `.mcp.json`, `.vscode/mcp.json` (`servers`), `.cursor/mcp.json`, `.codex/config.toml` (`[mcp_servers.*]`); then the user's: `~/.claude.json` (its `mcpServers`, and those of its entry for the repository under `projects`), `~/.cursor/mcp.json`, `~/.codex/config.toml`. A file that does not parse (JSON with comments) counts when it names devstack. Read only; the dashboard offers the prompt `mcp` where `registered` is `false`; `doubles`: `[{agent, file, name}]`, an entry that runs `devstack mcp` under another name than `devstack` beside another one of the same agent, which then loads it twice ([ADR-0100](adr/0100-the-user-chooses-devstacks-mcp-server-for-every-folder.md)) |
| `GET /hub/mcp/scope` | cookie | where devstack's MCP server is registered for each coding agent ([ADR-0100](adr/0100-the-user-chooses-devstacks-mcp-server-for-every-folder.md)): `{agents: [{id, name, scope: "repository"\|"user", file, installed, registered, error?}]}` (Claude Code, Codex, Cursor; `file` the agent's user configuration, `installed` its folder is there, `registered` that file runs `devstack mcp` already, by the hub or not) |
| `PUT /hub/mcp/scope` | cookie | `{agents: {<id>: "repository"\|"user"}}`: `user` writes the entry `devstack` into the agent's user configuration (only that entry, the rest of the file kept), `repository` removes the entry the hub wrote (one the user had before stays); answers as `GET`, an agent's `error` saying why its file was not changed; 400 for an unknown agent |
| `GET /hub/openers/{id}/icon` | cookie | the program's own icon as this machine shows it, read from the installed program ([ADR-0046](adr/0046-the-hub-opens-a-worktree-in-the-users-programs.md), addendum 2026-11-23): `200` `image/png` (32 px, `Cache-Control: private, max-age=86400`); `404 {"error"}` for an id not found here or a program without one, and always on macOS and Linux for now. The page then shows the kind's icon |
| `POST /hub/open {"stack", "path", "with"}` | cookie + Origin | open `path` with the program `with`: `204`. `path` must be the stack's repository or one of its worktrees (`git worktree list`), `with` an id `GET /hub/openers` lists now; `400` otherwise, `404` for an unknown stack, `502 {"error"}` when the program could not be started |
| `POST /hub/clone {"with", "url"?}` | cookie + Origin | start the Git client `with` to clone a repository not on this machine yet ([ADR-0046](adr/0046-the-hub-opens-a-worktree-in-the-users-programs.md), amendment 2026-11-24): `204`. With `url`, its clone dialog with the address filled in (GitHub Desktop: `x-github-client://openRepo/<url>`); without, the program alone. `with` must be an id of `kind: "git"` `GET /hub/openers` lists now; `url` an `https://` address with a host and only the characters of a path (no query, fragment or space); `400` otherwise, `502 {"error"}` when the program could not be started |
| `GET /hub/prompt?kind=&stack=`, `?kind=&path=` or `?kind=&stack=&path=` | cookie | a prompt for a coding agent, written by the hub ([ADR-0046](adr/0046-the-hub-opens-a-worktree-in-the-users-programs.md), amendment 2026-10-22): `{text, path}`, `path` the folder it works in. `kind` with `path` (a folder, checked as for `/hub/inspect`): `setup` (a stack file to write; says whether a draft is there), `fix-file` (one that does not load: `409` when there is none or it loads). With `stack`: `upgrade` (from the devstack `/hub/stacks/{id}/upgrade` names to this one), `start-failed` (the end of the last failed start from the dashboard and its log; `409` when there is none), `mcp` (register `devstack mcp` in the project's agent configuration, next to the servers there). `setup` and `upgrade` offer the same registration, suggested yes. With `stack` and `path`: `lane-file` (a linked worktree of the stack without a stack file of its own: take the main tree's over and adapt it to the branch, [ADR-0055](adr/0055-a-lane-without-a-stack-file-says-so-and-can-be-given-one.md); `path` in the answer is the worktree, `400` for anything else), `lane-image` (a worktree of the stack, the main one too, whose lane cannot go to a node because the stack file it runs with names no lane image: name one, [ADR-0028](adr/0028-lane-images.md) addendum 2026-10-29; `path` in the answer is the folder of that file, `409` when it names one). `400` for another kind or a missing target, `404` for an unknown stack. Below 5,000 characters: what is quoted is cut |
| `POST /hub/agent {"kind", "stack" \| "path" \| both, "with"}` | cookie + Origin | start the agent `with` in the prompt's folder with the prompt `GET /hub/prompt` writes for the same `kind` and target: `204`. The page never sends text. `with` must be an id `GET /hub/openers` lists now with `prompt`; `400` otherwise, the refusals of `/hub/prompt`, `502 {"error"}` when the program could not be started |
| `GET /hub/inspect?path=` | cookie | `{repo, is_dir, has_stack_file, valid, registered, id}` for an absolute folder path (the "Add a stack" dialog). `valid` is `null` without a stack file, `{"Ok":null}` when it loads, `{"Err":"<why>"}` when not; `registered` is the id or `null`. Every route that takes a `path` takes a local one only: `400` for a network path (`\\host\share`, `//host/share`; on Windows anything but a drive, `C:\` or `\\?\C:\`) |
| `POST /hub/stacks/add {"path"}` | cookie + Origin | registers a folder; one without a `devstack.toml` is registered "not set up" (`no_file`), named after the folder until the file names it (ADR-0089); `{id, name}` |
| `GET /hub/docker` | cookie | `DockerEngine`: `{"state":"running","version"}`, `{"state":"stopped","starter":"Docker Desktop"\|"OrbStack"\|null,"hint"}` (OrbStack on macOS without Docker Desktop) or `{"state":"missing"}`; the hub looks every 10 s |
| `POST /hub/docker/start` | cookie + Origin | `202 {"started":"Docker Desktop"}` (or `"OrbStack"`), `200` when it already runs, `409 {"error"}` where devstack cannot start it (Docker Engine as a system service on Linux needs root) |
| `POST /hub/stacks/{id}/up {"shift"?, "profile"?, "yes"?}` | cookie + Origin | `202`; the stack starts (its daemon, and the main working tree in it: infrastructure, autostart services), as `devstack up` does. `profile`: the main tree runs with that profile of the stack file from this start on, `yes` confirms one with `data = "fresh"` (`devstack up --profile <name> --yes`, [ADR-0041](adr/0041-a-profile-says-how-a-lane-runs-for-a-purpose.md) point 2); `400` for a name that is none. Right after a `down` from the hub, the start waits until the old daemon is gone (at most 2 minutes). `shift` (`"auto"`, `"none"` or a multiple of 1000, a number or a string) is `devstack up --shift` ([ADR-0082](adr/0082-the-ports-of-a-machine.md)): the stack runs on this machine with its ports moved by it, and keeps it until `"none"`; `400` for anything else. A start that a running stack's ports refuse (see [Several stacks on one machine](stack-file.md#several-stacks-on-one-machine)) is the stack's `start_error`, which names that stack and offers `--shift auto` |
| `POST /hub/stacks/{id}/down?infra=true&all=false&restart=false` | cookie + Origin | `202`; the containers are removed first (`POST /v1/down?infra=true`, volumes stay; the default since 0.25.0, [ADR-0068](adr/0068-a-stop-takes-the-containers-too.md)), then the daemon is told to shut down (`POST /v1/shutdown`): from then on it takes no requests, stops its services, and exits. With `infra=false` (deprecated, ADR-0095) the containers keep running and the daemon shuts down at once (`POST /v1/shutdown?unless_lanes=true`). While a lane runs, only the main tree's services and its containers stop and the daemon stays for the lanes, with what serves them and the `shared` containers they use (ADR-0024, ADR-0030, ADR-0068); `all=true` stops the lanes too and exits, and with `infra=true` their containers and the main tree's go as well (`POST /v1/down?infra=true&all=true`). `restart=true` (the dashboard's "Reload", followed by `up`; `infra` does not apply) exits while lanes run too and leaves them to the next daemon (`POST /v1/shutdown?restart=true`, [ADR-0052](adr/0052-a-restart-carries-the-lanes-over.md)); a daemon without `carries_lanes` stops them. A stack whose daemon does not run: with `infra=true` its main tree's containers that Docker has are removed (`docker compose -p <project> down`, volumes kept; with `all=true` its lanes' too), `200` with `{"removed": [projects]}`; `503` (`stack not running`) when there were none ([ADR-0096](adr/0096-a-port-held-now-refuses-the-start-one-up-of-a-tree-at-a-time.md)) |
| `DELETE /hub/stacks/{id}` | cookie + Origin | `204`; forget a stack (it registers again when it starts) |
| `ANY /hub/stacks/{id}/api/<path>` | cookie (+ Origin for non-GET) | the daemon's `/<path>`, streams passed through; the daemon is the one its `daemon.json` names at that moment. `503 {"error":"stack not running…"}` when it is down or does not take the connection within 5 s; `503` with `Retry-After: 2` and an `error` that says so when the stack is starting, stopping or restarting (see below). The daemon's `Set-Cookie` and hop-by-hop headers are not passed on |
| `GET /hub/pools` | cookie | the pools this machine belongs to or asked to join, the default one first: `[{name, joined, state?, coordinator?, addresses?, in_use?}]`, `addresses` where this machine reaches the coordinator (the preferred one first), `in_use` the one that answered last; known without asking it ([ADR-0034](adr/0034-a-machine-can-belong-to-several-pools.md)). Every `/hub/pool...` route below takes `?pool=<name>`; without it, the default pool |
| `GET /hub/pool/default-on`, `PUT {on}` | cookie (+ Origin) | where this machine's lanes start without `--on` ([ADR-0025](adr/0025-a-lane-can-run-on-another-node.md), amended 2026-10-21): `{on}`, `null` here; `PUT` sets it (`null` or `local`: here; else a pool this machine is an approved member of, `409` otherwise) |
| `GET /hub/pool/placement?repo=&lane=&cpus=&memory=&profile=&gpus=&gpu_memory=` | cookie | where the coordinator would start a lane of this machine's, best first, at least what its stack file declares (CPUs, memory, disk and GPUs, the GPUs raised by `gpus`; the hub sends them to the coordinator's `GET /v1/placement` as `floor_cpus`, `floor_memory`, `floor_disk`, `gpus`, `gpu_memory`, held as the lease's floor, [ADR-0114](adr/0114-a-start-in-the-pool-can-ask-for-gpus.md) and its addendum 2026-12-22) ([ADR-0026](adr/0026-placement-by-the-requester-admission-by-the-node.md) point 3), by what the lane's runs with `profile` took ([ADR-0049](adr/0049-a-lanes-need-is-measured-disk-included.md)): `[{node, name, eligible, why, cpus, memory, disk, disk_room?, need?, need_from?, steady?}]`; `why`: the reason for its rank (a node that keeps the lane's data says how much and until when, `keeps this lane's data (14.0 GiB, until 2026-12-16 18:40 UTC)`, and a node that keeps less of a member's stopped lanes than the lane's disk need says so, [ADR-0133](adr/0133-a-lanes-last-kept-data-outlasts-the-cap-and-its-loss-is-said.md)), or why it cannot take the lane (every node `eligible: false` with the same `why` when the stack file the lane runs with names no lane image, [ADR-0028](adr/0028-lane-images.md) addendum 2026-10-29); `need` (`{cpus, memory, …}`): what the lane would hold there, the same on every node, and `need_from` where that comes from (its footprint in the pool, or the estimate), absent from an older coordinator; `steady` (`{cpus, memory}`): what the lane uses once up, its build not counted, the most of its last runs' 95th percentile, shown and never admitted by ([ADR-0075](adr/0075-a-lanes-steady-use-is-measured-and-shown-never-admitted-by.md)), absent until a run measured it; `disk`: what the lane needs there beyond what is there already; `disk_room`: what the node has for lanes; a node where the lane holds a lease counts that lease's room as the lane's |
| `GET /hub/pool/history?node=&range=1h\|24h` | cookie | a node's capacity over time, or the pool's without `node` ([ADR-0036](adr/0036-the-pool-shows-its-capacity-over-time.md)): `[{at, total_cpus, total_memory, offered_cpus, offered_memory, used_cpus, used_memory, gpus, gpus_offered, gpu_load, gpu_memory, gpu_memory_used}]`; the last hour as reported (every 15 s), or with `range=24h` the last day by minute (any other `range` is the hour); kept by the coordinator in `history.json`, so it survives a restart |
| `GET /hub/pool/telemetry` | cookie | `{consent, collects, what}`: whether this machine agreed to send the pool telemetry, whether the pool collects it (its coordinator has a collector), and what is sent ([ADR-0037](adr/0037-telemetry-goes-to-the-pools-collector-with-consent.md)) |
| `PUT /hub/pool/telemetry {"enabled"}` | cookie + Origin | agree to send it, or take it back; off until given, per pool |
| `GET /hub/pool/public-links` | cookie | admins only: the pool's public links ([ADR-0092](adr/0092-public-links-through-the-pool.md)): `{"settings": {domain?, mode: "off"\|"access"\|"open", tag?, zone_id?, account_id?}, "token": bool, "access"?: {"Ok": bool}\|{"Err": string}, "links": [{host, member, name, since}], "blocked": [host]}`; the token never |
| `POST /hub/pool/public-links {domain?, mode, tag?}` | cookie + Origin | admins only: set them; a changed domain removes the records and the tunnels of the old one; audited |
| `POST /hub/pool/public-links/close {host}` | cookie + Origin | admins only: remove a link's record; its member is refused it until it stops reporting it; audited |
| `GET /hub/pool/upstreams` | cookie | the MCP upstreams the pool names for its members: `[{name, url, prefix?, allow?, auth: {kind: "none"} \| {kind: "token"} \| {kind: "oauth", client_id?, client_secret?, scopes?}, exclusive?}]` (`exclusive: true`: the pool reaches the service only through devstack, from 0.62.0; absent: off), never a user's credential: an OAuth app's client secret is answered as `client_secret: true` (one is set; members' hubs get the value from the coordinator) ([pool.md](pool.md#mcp-upstreams-for-the-members)) |
| `POST /hub/pool/upstreams {name, url, prefix?, allow?, auth, exclusive?}` | cookie + Origin | admins only: add one, or change the one of that name; the list after it. `auth.client_secret` (with a `client_id`): a string sets it, `""` takes it away, left out keeps the one set. `exclusive` is set as sent: left out turns it off. `400` with why (a URL over `https://` only, a prefix another entry has, at most 64, a client secret without a client id); the coordinator audits it |
| `DELETE /hub/pool/upstreams/{name}` | cookie + Origin | admins only: take one off the list: `204`, `404` when the pool names none such; audited |
| `GET /hub/pool/deploy/{target}/deployments/{id}/log?offset=` | cookie | a deployment's log from `offset`: `{text, offset, done}` (#701) |
| `POST /hub/pool/deploy/{target}/deployments/{id}/confirm` | cookie + Origin | the person at the dashboard lets a held deployment go on: the deployment; only a member the pool lets deploy its branch there; audited |
| `POST /hub/pool/deploy/{target}/rollback {"environment", "to"?}` | cookie + Origin | put an earlier deployment back (the one before the live one without `to`): the new deployment; audited |
| `GET /hub/pool/deploy-targets` | cookie | admins only: the pool's deploy targets with their grants, a token only as `true` |
| `POST /hub/pool/deploy-targets` | cookie + Origin | admins only: add a target or change the one of its name, grants included (`{name, url, token?, repository, environments, grants: [{who, environments, refs}]}`; without `token` the one set stays, `""` takes it away): the list; audited |
| `DELETE /hub/pool/deploy-targets/{name}` | cookie + Origin | admins only: `204`; audited |
| `GET /hub/pool/skills` | cookie | admins only ([ADR-0074](adr/0074-a-pool-hands-out-skill-sets-the-hub-installs-them-for-the-agents.md)): `{sets: [{name, source: {kind: "github", repo, ref, path} \| {kind: "folder", path}, to: [string], repos?: [string], folders?: [{path, to, repos?}], manifest: {source, fetched?, commit?, error?, skills: [{name, description, sha256, size, group?, tags?, repos?, folder?}], skipped?}}], github_token, refresh_signed}`; `404` from a coordinator before skill sets. `repos` binds the skills without `metadata.repos` of their own to repositories; `folders` (then `to` and `repos` are empty) are folders below the source's path, each given to its own members ([ADR-0079](adr/0079-skills-local-to-a-working-tree.md)) |
| `POST /hub/pool/skills {name, source, to, repos?, folders?}` | cookie + Origin | admins only: add a set, or change the one of that name, and have it fetched; `400` with why; audited |
| `DELETE /hub/pool/skills/{name}` | cookie + Origin | admins only: stop handing it out: `204`; audited |
| `POST /hub/pool/skills/refresh[?set=]` | cookie + Origin | admins only: have the coordinator fetch the sets (or one) again: `202` |
| `GET /hub/skills` | cookie | the pools' skill sets on this machine (ADR-0074), the agents looked for again (one installed since shows, switched off) and the state told on `/hub/events` too: `{agents: [{id, name, dir, project?, enabled, hooks}], sets: [{pool, set, source, state: "offered"\|"accepted"\|"declined"\|"changed", auto, fetched?, commit?, error?, skills: [{name, description, sha256, installed, pending, enabled, group?, tags?, updated?, agents, repos?, trees?, hooks?}]}], conflicts: [{dir, name, reason}], errors?, synced?}`; also on `/hub/events` as `{"type":"skills","skills":...}`, first and on every change. Per skill ([ADR-0077](adr/0077-a-sets-skills-are-grouped-and-switched-one-by-one.md)): `enabled` (switched on; older hubs leave it out), `group` and `tags` (from `metadata` in its frontmatter), `updated` (when this hub wrote it, Unix ms), `agents` (the names of the agents whose folder holds it). [ADR-0079](adr/0079-skills-local-to-a-working-tree.md): an agent's `project` is its skill folder in a working tree; a skill's `repos` binds it to repositories (it goes into the agents' folders of their working trees, not the user folders), `trees` are the working trees it is in, and `installed` means in every folder it goes to. [ADR-0094](adr/0094-a-skill-carries-hooks-that-give-text-to-the-agents.md): a skill's `hooks` is how many hooks its `hooks.toml` has (left out when none), an agent's `hooks` whether it gets them. [ADR-0098](adr/0098-the-skills-page-shows-the-flow-of-the-hooks-and-the-agents-activity.md): a skill switched on carries `hook_details: [{index, event: "session-start"\|"prompt-submit"\|"lane-stop"\|"session-end"\|"stop"\|"subagent-start"\|"subagent-stop", pattern?, once: "session"\|"match", upstream?, preview, agents, applies, why?}]` (`preview` the first 160 characters of its text; `agents` the names of the agents that get it; `applies` whether its upstream is there, accepted or set up in an agent, `why` when not); older hubs leave it out |
| `GET /hub/activity?tree=&session=&since=` | cookie | what devstack did for the coding agents ([ADR-0098](adr/0098-the-skills-page-shows-the-flow-of-the-hooks-and-the-agents-activity.md)), kept on this machine for seven days: `{sessions: [{agent, session, tree, started, last, ended}], records: [Record]}`, a record `{kind: "hook", at, event, agent, session?, tree, hooks: [{pool, set, skill, index}], recorded?}` (a hook given; `recorded`: a `session-end` kept for the next start) or `{kind: "tool", at, tool, client?, tree, pid, ms, ok, session?, agent?, upstream?, skills?}` (a tool call through `devstack mcp`; `upstream` and `skills` for a pool's upstream's tool: the skills whose hooks name it). Never a prompt, a hook's text, a tool's arguments or its answer. A record without a session (a tool call, a lane's stop) is put to the latest session that started in its working tree (`tree`, the folder holding `.git`, lower case on Windows) before it; `tree` (taken in any case and with either separator; it narrows the sessions too), `session` and `since` (Unix ms) narrow the answer, at most the latest 500 records; on `/hub/events` `{"type":"activity","at"}` says a record was added |
| `GET /hub/activity/timeline?session=&agent=` | cookie | a session in time ([ADR-0099](adr/0099-a-lane-shows-its-agents-sessions-in-time-from-their-transcripts-when-switched-on.md)): the session's `{agent, session, tree, started, last, ended}` and `source: "transcript"\|"activity"`, `why?: "off"\|"agent"\|"missing"` (the transcript was not read: not switched on, no reader for this agent, not found), `turns: [{at, model?, input, cache_write, cache_read, output, sidechain?}]` (an answer of the model; `input` not from the cache), `calls: [{at, ms\|null, tool, kind: "devstack"\|"upstream"\|"mcp"\|"builtin"\|"agent", ok, upstream?}]` (`at` its start; `upstream` the upstream's or the MCP server's name), `marks: [{at, kind: "prompt"\|"interrupt"\|"compact"\|"clear"\|"error"}]` and `hooks: [Record]` (the hooks given in it). Without the transcript, `calls` are devstack's records and `turns`/`marks` empty. Never a prompt, a text, an argument or an answer; 404 for a session not known |
| `GET /hub/activity/transcripts` | cookie | `{enabled}`: whether the hub reads the agents' transcripts for the timeline; off until switched on |
| `PUT /hub/activity/transcripts` | cookie | `{enabled}`: switch it on or off; answers the setting |
| `PUT /hub/skills/agents/{id} {enabled}` | cookie + Origin | install into that agent's user skill folder (and, for bound skills and devstack's generated ones, its folder in the working trees), or no longer (what devstack installed there goes); the state after it, `409` with why |
| `PUT /hub/skills/sets/{pool}/{set}/skills/{name} {enabled}`, `PUT /hub/skills/sets/{pool}/{set}/groups/{group} {enabled}` | cookie + Origin | switch a skill of an accepted set, or every skill of a group (`-`: the skills without one), on or off (ADR-0077); off, it goes from the agents' folders unless changed there; the state after it, `409` with why |
| `POST /hub/skills/sets/{pool}/{set}/accept {auto}`, `.../decline`, `.../update`; `PUT /hub/skills/sets/{pool}/{set} {auto}` | cookie + Origin | accept a set from its source (updates at once with `auto`, else they wait), decline or remove it, take its waiting updates, change `auto`; the state after it |
| `POST /hub/skills/sync` | cookie + Origin | bring the agents' folders to the accepted sets again (a skill removed by hand comes back); the state after it |
| `GET /hub/pool/shared` | cookie | the lanes others share with this machine ([ADR-0035](adr/0035-lanes-can-be-shared-with-the-pool.md)): `[{lease, repo, lane, owner, owner_name, node: {id, name, api, devstack?}, services: [{name, port, scheme, here, forwarded?}], owner_devstack?}]`; `devstack`, `owner_devstack`: `PoolRelease` of the node and of the owner, absent when they do not say (older); `forwarded`: the port here the service is forwarded to while this machine is connected to the lane ([ADR-0053](adr/0053-whoever-a-lane-is-shared-with-connects-to-it.md)), absent when it is not. Listing brings the connections in line ([ADR-0085](adr/0085-a-connection-to-a-shared-lane-outlasts-its-restarts.md)): a connected lane listed under a new lease is connected again, a service no longer shared closes, a lane missing keeps its ports for two minutes |
| `GET /hub/pool/shared/{lease}/api/<path>?pool=` | cookie | a lane shared with this machine, viewed ([ADR-0040](adr/0040-a-shared-lane-can-be-watched-like-ones-own.md)): the lane daemon's `<path>` through its node, streams passed through (also over `/hub/ws`). Reads only: `/v1/stack`, `/v1/events`, `/v1/usage`, `/v1/logs`, `/v1/journal` (since 0.27.0), a service's `logs`, `logs/stream`, `logs/files`, `builds`, `build-log`, `/v1/commands/<c>/runs`, `/v1/runs/<id>[/log[/stream]]`, and a container's `/v1/infra/<group>/<service>/logs[/stream]` (the node answers those itself); anything else `403`. Whoever a lane is shared with may view it (up to 0.11.1 only those it was shared with `view`) |
| `POST /hub/pool/shared/{lease}/connect` | cookie + Origin | connect to the lane ([ADR-0053](adr/0053-whoever-a-lane-is-shared-with-connects-to-it.md)): a forward on this machine to each service it shares with `http` or `https` that has none yet, through its node (which checks the sharing at every connection), on the owner's port `here` if free, else another; `{services: [{name, port, url}], warning?}` (`warning` as for `open`). The connection is to the lane (owner, repository, lane), kept in `connected.json` in the pool's directory: it outlasts a new lease of the lane and a restart of the hub, and ends with `disconnect`, or when its owner stops sharing the running lane with this machine ([ADR-0085](adr/0085-a-connection-to-a-shared-lane-outlasts-its-restarts.md)); up to 0.34 it ended with the hub, and with the lane missing from one listing |
| `POST /hub/pool/shared/{lease}/disconnect` | cookie + Origin | its forwards close, the connections through them too, the ports are free again, and the lane is no longer connected; `{closed}`: how many (`0`: it was not connected) |
| `POST /hub/pool/shared/{lease}/open {"service"}` | cookie + Origin | connect the lane if it is not (as `connect` does; ADR-0053 point 2), and answer for that service: `{url, port, warning?}`. Up to 0.19 it forwarded that service only, until the hub stopped. `warning`: the node runs another devstack than this machine or does not say which, or the owner's and the node's pool protocols differ ([ADR-0031](adr/0031-a-coordinator-places-lanes.md) point 8) `502` for a service shared with a scheme other than `http` or `https` |
| `GET /hub/upstreams` | cookie | the user's MCP upstreams ([ADR-0069](adr/0069-devstack-mcp-can-carry-the-tools-of-upstream-mcp-servers.md)): `{store, upstreams: [{name, url?, command?, env?, token_var?, prefix, allow?, auth: {kind: "none"} \| {kind: "token", env?} \| {kind: "oauth", client_id?, client_secret?, scopes?}, logged_in, pool?}]}`, kept in `upstreams.toml` in the hub's state directory, never a secret: an OAuth app's client secret is `client_secret: true` (one is set; it is in the keychain, or for a pool's upstream with the pool's list). `store`: `keychain`, or `file` on a Linux machine without a Secret Service. The upstreams the machine's pools name follow the user's own, named `<pool>:<name>`, with `pool: {pool, name, status, why?, pool_prefix, direct?, exclusive?}` (`exclusive: true` when the pool reaches the service only through devstack, from 0.62.0): `status` `offered` (not answered), `accepted` (in use), `declined`, `changed` (the pool changed its URL since it was accepted) or `conflict` (`why`: one of the user's has its name or prefix, or another pool's accepted one its prefix); only `accepted` ones are used ([pool.md](pool.md#mcp-upstreams-for-the-members)). `direct` lists where a coding agent has a server of its own at the same URL (read from the agent's configuration, names and URLs only): `[{agent, agent_name, scope: "user" \| "local" \| "project", name, url, folder?, file, remove}]`, `remove` the command (for Codex, the table to delete) that takes the own entry out |
| `POST /hub/upstreams {name, url, prefix?, allow?, auth}` | cookie + Origin | add an upstream or change the one of that name: `204`; `400` with why (a name of a-z, 0-9, -; https, plain http on this machine only; a prefix another upstream has). Instead of `url`, `command` (program and arguments) makes it a command the hub starts (stdio), with `env` (no secret) on top of a base environment; with `auth.kind = "token"` the kept token goes into the variable `token_var`; OAuth is not for a command. A change restarts it. A new URL or another kind of login forgets its credential. `auth.client_secret` (with a `client_id`, for a server that wants one even with PKCE, such as GitHub): a string goes into the keychain, `""` takes it away, left out keeps the one set; logging out keeps it |
| `DELETE /hub/upstreams/{name}` | cookie + Origin | it and its credential go: `204` |
| `POST /hub/upstreams/pool/{pool}/{name}/accept {prefix?}` | cookie + Origin | use an upstream a pool names, at the URL it names now, with `prefix` instead of the pool's if given: `204`; `400` with why (the pool names none such; a prefix one of the user's or another accepted one has). A login for another URL goes |
| `POST /hub/upstreams/pool/{pool}/{name}/decline` | cookie + Origin | do not use it; its login goes: `204` |
| `POST /hub/upstreams/{name}/token {token}` | cookie + Origin | the static token of an upstream with `auth.kind = "token"` and no `env`, into the keychain: `204` |
| `POST /hub/upstreams/{name}/login` | cookie + Origin | start its OAuth login: the authorization server found from the upstream (RFC 9728, RFC 8414), the hub registered where the server allows it (RFC 7591), else the configured client id (with its client secret, sent to the token endpoint only), PKCE with S256, the upstream as `resource`: `{url}` to open in the browser; `502 {"error"}` when the server cannot be found or refuses |
| `GET /hub/upstreams/tools` | user token (or cookie) | the upstreams' tools as `devstack mcp` offers them: `{tools: [Tool]}`, each named `<prefix>__<tool>`, the allowlist applied, the description saying which upstream. One that cannot be asked (logged out, refused, unreachable) keeps the tools it listed last (kept in `upstream-tools.json` beside `upstreams.toml`), its description saying why; one never listed shows `<prefix>__login`. Asked at most once a minute per upstream |
| `GET /hub/upstreams/instructions` | user token (or cookie) | the `instructions` each upstream gave when its session opened, for the `initialize` answer of `devstack mcp` (which keeps all of it within 4096 characters, each upstream a fair share) and its tool `instructions` (one upstream's whole text): `{instructions: [{name, prefix, instructions, cut}], exclusive: [{name, prefix}]}`, `exclusive` (from 0.62.0) the accepted pool upstreams the pool makes exclusive, by the name the pool gives them and the prefix their tools have here, whether or not they gave instructions (`devstack mcp` puts a sentence for them before the quoted instructions); `instructions` at most 4000 characters each (`cut` when it was longer), control characters other than line ends and tabs taken out; never a URL, command or credential. Upstreams whose session is not open are asked side by side for at most 3 s; one that is slow, down or logged out is left out unless a session of it gave some before (kept in `upstream-instructions.json` beside `upstreams.toml`, used only while its URL or command is the same) |
| `POST /hub/upstreams/hook {pool, name, tool, arguments}` | user token | a skill's tool hook (#672), as `devstack hook` calls it: the tool `tool` of the upstream `name` in the list of `pool`, only while the member accepted it, under the prefix the member gave it; otherwise as `/hub/upstreams/call` (filters, allow list). Not accepted: a result with `isError` |
| `POST /hub/upstreams/call {name, arguments}` | user token (or cookie + Origin) | call the tool `<prefix>__<tool>` on its upstream with the hub's credential (refreshed once when refused; a refresh the authorization server refuses for good, such as a revoked refresh token, logs the upstream out): the upstream's `CallToolResult`, or one with `isError` and why (not logged in, with the dashboard's page; not allowed; unreachable; a filter that refused the result). The credential never leaves the hub. A filter on the tool runs on the result first (below) |
| `GET /hub/upstreams/filters` | cookie | the filters on the upstreams' results: `{filters: [{upstream, tool, paths, command, write?: {tool, arguments}}]}`. `upstream` is the user's own upstream or `<pool>:<name>`; `paths` are names joined by `.`, `[*]` for an array's items; an argument of `write` is a text, `$write` or `$args.<name>`. Kept as `[[filter]]` in `upstreams.toml`, the user's alone (a pool hands out none) |
| `PUT /hub/upstreams/filters {filters}` | cookie + Origin | keep these as the filters: `204`, or `400` with why (a path that is no path, a write-back with more than one path or a `[*]`, an upstream that does not exist). On a call of the filtered tool the hub parses each text item of the result as JSON (and `structuredContent` alike), gives each field at a path to the command on stdin, and puts the command's `text` in its place; exit 0 or 1 with `{text, write?}` on stdout is an answer, anything else (another exit, 30 s, no such answer, a result that is not JSON or holds more than text) makes the call an error, never the raw field. An absent field is left alone; an upstream's error result is handed on. When the command answers with `write`, the hub calls the write-back tool with the user's login before it answers; one that fails is logged in `upstreams/filters.log` (never content) and the agent gets the filtered result. Removing an upstream removes its filters |
| `POST /hub/upstreams/filters/test {filter, text}` | cookie + Origin | run the filter's command on `text` as a call would: `{text, write?}`, or `400` with why it gave no answer |
| `POST /hub/upstreams/{name}/logout` | cookie + Origin | its credential goes: `204` |
| `GET /oauth/upstream/callback?code&state` | none | where the authorization server sends the browser back: a navigation from another site, so without a session; the one-time `state` of a login the hub started (within ten minutes) admits it. Exchanges the code for tokens, kept in the keychain; a page that says whether it worked |
| `GET /hub/pool` | cookie | `PoolOverview`: this machine's pool, read from the coordinator with its member certificate (ADR-0032); `{"joined":false}` in no pool; `502 {"error"}` when the coordinator does not answer |
| `POST /hub/pool/members/{id}/approve {"role"?}` | cookie + Origin | admins only: approve a request, as `member` (default) or `admin`; the member's `PoolMember` |
| `POST /hub/pool/members/{id}/remove` | cookie + Origin | admins only: remove a member or reject its request; `409 {"error"}` for the last admin |
| `POST /hub/pool/nodes/{id}/pause`, `.../resume` | cookie + Origin | admins only: a paused node takes no new lanes (the coordinator refuses leases on it); running ones stay |
| `POST /hub/pool/nodes/{id}/update {"version"?, "drain"?, "downgrade"?}` | cookie + Origin | admins only, a server that is online ([ADR-0039](adr/0039-an-admin-can-update-a-server-node.md)): `202`; the node updates its devstack after its next report (`drain`, the default: once its lanes have ended); `report.update` says how it goes (`draining`, `installing`, `restarting`, `done`, `refused`, `failed`, `cancelled`); a node gives up after eight hours of `draining`; `report.no_update` says beforehand why it would refuse (an agent in a container, its own policy). `409` for a node that is no server or offline |
| `DELETE /hub/pool/nodes/{id}/update` | cookie + Origin | admins only: withdraw the update a node waits for its lanes for; `204`, the node reports `cancelled` and takes lanes again after its next report. `404` without an order, `409` once it installs |
| `POST /hub/pool/nodes/{id}/prune` | cookie + Origin | admins only: `202`; the node removes the stopped lanes it keeps (ADR-0038) at its next report |
| `POST /hub/pool/leases/{id}/end` | cookie + Origin | admins only: `202`; the node stops that lane at its next report (within about 15 s); its requester sees the lease over |
| `POST /hub/pool/members/{id}/tags {"tags"}` | cookie + Origin | admins only: replace a member's tags (ADR-0033); the member's `PoolMember` |
| `POST /hub/pool/members/{id}/node {"node"}` | cookie + Origin | admins only: let an approved member run the pool's lanes as a node (`true`), or take that back (`false`; the coordinator places no new lanes there); the member's `PoolMember` |
| `POST /hub/pool/members/{id}/provision {"on"}` | cookie + Origin | admins only: let a member's lane that no node can take make a machine through the pool's provisioner (`true`), or take that back ([ADR-0051](adr/0051-a-pool-can-grow-by-nodes-a-provisioner-makes.md) point 3); the member's `PoolMember` |
| `POST /hub/pool/nodes/{id}/confirm` | cookie + Origin | admins only: confirm a provisioned node where the pool asks for it (ADR-0051 point 6); the member's `PoolMember` |
| `POST /hub/pool/nodes/{id}/give-back` | cookie + Origin | admins only: `202`; the provisioned node's membership is revoked and its machine deleted, its lanes with it |
| `GET /hub/pool/provisioning` | cookie | admins only: `{provisioner?, settings, machines}`: the provisioner's URL, the pool's settings (`per`, `confirm`, `idle_minutes`, `max_nodes`, `max_cpus?`, `max_memory?`) and the machines the coordinator asked for (`request`, `machine`, `address`, `size?`, `repo?`, `state`: `provisioning`, `ready` or `returning`, `requester`, `member?`, `idle_since?`, `alarm?`, `error?`); also in `GET /hub/pool` as `provisioning` for admins |
| `PUT /hub/pool/provisioned {"on"}` | cookie + Origin | whether this machine's lanes may run on provisioned nodes (ADR-0051 point 10); `GET /hub/pool` says it as `me.no_provisioned`. A provisioned node is `provisioned` in a node of `GET /hub/pool` (`machine`, `address`, `size?`, `since`, `idle_left?`, `unconfirmed`, `key?`, `repo?`) |
| `POST /hub/pool/nodes/{id}/policy` (a `NodePolicy` or `null`) | cookie + Origin | admins only: what the node lets run on it, `{allow, repos, memory_headroom?, max_cpus?, share_percent?, network: "lan"\|"internet"\|"none"}`; `null` lifts it |
| `PUT /hub/pool/addresses {"addresses"}` | cookie + Origin | reach the pool's coordinator at these from now on, the preferred one first ([ADR-0134](adr/0134-a-member-reaches-its-coordinator-and-nodes-at-several-addresses.md)): `{"addresses": [{address, problem?}]}`, `problem` why one does not answer now (it is kept); `400` for what is no `https://<host>[:<port>]`, for none or more than eight, and for a new address where something else than this coordinator answers |
| `POST /hub/pool/join {"coordinator", "fingerprint", "name"?}` | cookie + Origin | ask a pool to admit this machine (`devstack join` without waiting); `GET /hub/pool` shows it pending until an admin approves. `coordinator` is `https://<host>[:<port>]` and nothing more (`400` otherwise). Errors of every `/hub/pool...` route pass on the coordinator's own `{"error"}` only, never the body of whatever else answered |
| `POST /hub/pool/members/{id}/role {"role"}` | cookie + Origin | admins only: `member` or `admin`; `409 {"error"}` for the last admin. A member who is no admin gets `403` from all three |
| `GET /hub/pool/share?pool=` | cookie | this machine in the pool, per pool: what it has and what is free (`total`, `free`), whether it is an approved member, the last report (`reported_at`, `error`), whether a node agent of the same membership runs here and reports the machine instead of the hub (`agent`, [#170](https://github.com/nuetzliches/devstack/issues/170)), the `PoolRelease` the coordinator answered it with (`coordinator?`), the machine's GPUs as measured (`gpus?`: `[{name, memory, memory_used, load, offered}]`; the switch's `max_gpus`: the most GPUs other members' lanes hold, `0` none, since ADR-0115), the share switch (`switch`: `{enabled, max_cpus?, max_memory?, max_gpus?, distro?, port?}`) and the node agent it runs (`host`: `{state: off\|unsupported\|blocked\|starting\|running\|draining\|failed\|foreign, detail?, api?, granted?, guests, checks?: [{name, ok, detail, fix?, fix_note?, optional?}], distros?, prompt?, output?}`, [ADR-0113](adr/0113-the-share-switch-runs-the-node-agent.md)); `fix` is the command alone, `fix_note` where it runs ("In `Ubuntu` as root"; since 0.51.0, before that `fix` said both) |
| `PUT /hub/pool/share?pool= {enabled, max_cpus?, max_memory?, max_gpus?, distro?, port?}` | cookie + Origin | change the share switch: saved in `node-host.json` beside the membership and acted on within seconds; answers like `GET`. `400 {"error"}` for a machine that is no approved member, a cap of 0 or less, port 0, or a distribution name `wsl -l` would not show |
| `POST /hub/pool/share/check?pool= {enabled, max_cpus?, max_memory?, max_gpus?, distro?, port?}` | cookie + Origin | what the node agent would find with that switch, without saving or starting anything (since 0.51.0): `{ready, problem?, checks?, distros?, prompt?}` as in `host` above; `ready` is false while a required check fails, the switch is impossible, no address of this machine reaches the coordinator, or on macOS. Runs the checks (on Windows `wsl.exe` and PowerShell, seconds). `400 {"error"}` for a machine that is no approved member. The setup dialog asks it before the switch goes on |
| `POST /hub/shutdown` | `Authorization: Bearer <user token>` | `202`; the hub exits (`devstack hub stop`) |
| `POST /hub/pair` | `Authorization: Bearer <user token>` | `{"code": "...", "url": "http://127.0.0.1:4250/auth?code=..."}` (CLI only) |

```ts
type StackEntry = {
  id: string;            // stable, from the stack file path
  name: string;          // [stack].name
  file: string;          // absolute path of devstack.toml
  repo: string;
  running: boolean;      // its daemon answers
  daemon: { pid: number; port: number; started: number; version: string;
            carries_lanes: boolean } | null; // carries_lanes: a restart leaves its lanes to the next daemon (ADR-0052)
  last_seen: number | null; // when the hub last saw it running
  last_commit?: number;  // Unix seconds of the newest commit on any ref of its repository (the sidebar's "Last edited first"); read by the hub once a minute, absent until known or without commits; older hubs omit it
  sync?: { branch: string; upstream: string; ahead: number; behind: number }; // how far the branch of its main working tree is from its upstream as of the last fetch (ADR-0088, ADR-0117); absent without an upstream and while level; the hub reads it when the stack's refs move; older hubs omit it
  start_error?: string;  // why the last start from the dashboard failed (end of `devstack up`'s output; hub/up-<id>.log), until it runs
  shift: number;         // what its main tree's ports are moved by on this machine (ADR-0082), 0: the stack file's; older hubs omit it
  no_file?: true;        // its stack file is gone (a setup broken off, or removed since it was registered)
};
```

```ts
// Times in the pool are Unix seconds, as the coordinator keeps them.
type PoolOverview = {
  joined: boolean;
  me?: { id: string; name: string; state: 'pending' | 'approved' | 'removed'; role?: 'member' | 'admin'; coordinator: string };
  members?: PoolMember[];   // approved ones for a member; every one, with `address`, for an admin
  leases?: { id: string; node: string; member: string; repo: string; lane: string; state: 'offered' | 'running'; created: number; expires_in?: number }[];
  join?: { coordinator: string; fingerprint: string; command: string }; // what another machine runs to join
  nodes?: {
    id: string; name: string; online: boolean; paused?: boolean; seen?: number;
    kind?: 'server' | 'node' | 'machine' | 'unknown';   // dedicated node, node, a machine that asks for lanes, never reported
    report?: {
      sharing: boolean; cpus: number; memory: number;  // what it offers now
      api?: string; dedicated?: boolean;
      leases?: { id: string; member: string; repo: string; lane: string; expires_in: number }[];
      total?: { cpus: number; memory: number };        // what the machine has (ADR-0036)
      used?: { cpus: number; memory: number };         // what its lanes use
      gpus?: { name: string; memory: number; memory_used: number; load: number; offered: boolean; lane?: string; busy?: boolean }[]; // `lane` (`<repo>/<lane>`): the lane holding it, not offered then (ADR-0112); `busy`: in use on the machine, not offered (ADR-0115)
      kept?: { lanes: number; bytes: number; store_bytes?: number }; // stopped lanes it keeps (ADR-0038) and the members' stores of what `prepare` makes (ADR-0062), together in `bytes`; `store_bytes` the stores' part (older nodes omit it)
      devstack?: PoolRelease;                           // what it runs; absent from a release before version reporting
    };
  }[];
  audit?: { at: number; by: string; action: 'approve' | 'reject' | 'remove' | 'role' | 'pause' | 'resume' | 'end' | 'tags' | 'policy' | 'node' | string; member: string; name: string; detail?: string }[]; // admins only, newest first
};
type PoolMember = {
  id: string; name: string; state: 'pending' | 'approved' | 'removed'; role: 'member' | 'admin'; requested_at: number;
  address?: string;           // admins only
  tags?: string[];            // ADR-0033
  policy?: NodePolicy;        // as a node
  node?: true;                // an admin granted it to run the pool's lanes (`devstack node members node <id> on` or the dashboard; ADR-0032 as amended); absent: not granted
};
// Which devstack a party of the pool runs; releases with the same `protocol` work together (ADR-0031 point 8).
type PoolRelease = { version: string; protocol: number };
type NodePolicy = { allow?: string[]; repos?: string[]; memory_headroom?: number; max_cpus?: number; share_percent?: number; network?: 'lan' | 'internet' | 'none' };
```

### A stack that starts, stops or restarts

A daemon can go between the moment the hub looks for it and the request:
it was told to stop, closes its port, and gives the requests it holds 2 s
before it cuts them. The hub reads the stack's `daemon.json` for every
forwarded request (not the stack list of up to a second ago), then:

- A request that certainly never reached the daemon (no connection, or
  hyper handed it back unsent), and a `GET`, `HEAD` or `OPTIONS` without a
  body, is sent again for up to 3 s, to the daemon `daemon.json` names then.
- A request the daemon took and cut, when that daemon is no longer the one
  `daemon.json` names (it stops, or is gone or replaced), is a `503` with
  `Retry-After: 2`; its `error` says that the request may have been carried
  out in part. The hub never sends a request with a body again once it went
  out.
- `503` with `Retry-After: 2` too while the hub's own `up` runs and no daemon
  answers yet (`"stack is starting…"`), and from the hub's `down` until that
  daemon is gone (`"stack is stopping or restarting…"`).
- `502` only for a daemon that still serves and broke the exchange.

The dashboard shows the `error` of such a `503`; for `"stack not running"`
it asks to start the stack.

## Daemon (through the hub)

Paths below are relative to `/hub/stacks/{id}/api`.

### State

`GET /v1/stack` -> `StackView` (see `ui/mock/stack.json`):

```ts
type StackView = {
  name: string; repo: string; version: string;
  services: ServiceView[]; infra: InfraView[]; groups: GroupView[]; commands: CommandView[];
  config_changed: boolean;              // the stack file differs from what the daemon read at start; applies with the next start
  shift?: number;                       // what the main tree's ports are moved by on this machine (ADR-0082); absent: none
  lane?: string;                        // in a lane's view: its name
  branch?: string;                      // the checked-out branch of this tree
  main_served_by?: string;              // the lane that serves the main ports, if not the main tree
  main_served?: { lane: string; via: Client; at?: number };  // with it: who put it there (ADR-0067), from the journal
  no_main_ports?: true;                 // nothing moves with the main slot (no service on a port, none with workers: Compose containers only): serving the main ports is refused
  watcher_error?: string;               // the file watcher could not be set up, or lost events: edits make no candidates (or every built service got one)
  notices?: Notice[];                   // what the user should know of this tree and no request reports, while it holds (ADR-0050)
};
// A condition, listed while it holds (ADR-0050). Ids so far: `copy` (a lane's copy not brought
// up to date), `prepare.<service>.<path>` (not linked into the worktree), `worktree_missing`
// (a lane's, which goes after 10 min), `no_ports.<worktree>` (in the main tree: a worktree without a lane),
// `waits.<service>` (it failed, and a change to its files waits for a restart).
type Notice = { id: string; level: "warn" | "error"; text: string; since: number };
type ServiceView = {
  name: string; kind: "service" | "job" | "devserver" | "tool" | "static";
  groups: string[]; port: number | null; autostart: boolean;
  url: string | null;                   // https://localhost:4200 (https when the health check speaks TLS)
  status: Status; build_id: string | null; pid: number | null;
  since: number; log: string | null;
  instance_port: number | null;          // internal port behind the proxy
  proxy: ProxyView | null;               // a dev server's forward too (ADR-0043): port, upstream (its instance's port), active, served
  candidate: Candidate | null;           // a newer build on its way, or why it did not arrive
  rebuild?: Rebuild;                     // a dev server's last rebuild, from its output (ADR-0042): {state: rebuilding|ok|failed, since, ms?, tool, errors?}; an ok one for a minute, a failed one until the next. While it starts (`status` starting): its first build, when that failed, and what follows it until it builds (ADR-0120)
  waiting_for?: { service: string; reason: string }; // while it waits to start for a service it comes `after`: which, and why that one is not ready (`its first build failed`, `starting`, `building`, …; ADR-0120)
  hot_reload: boolean;                   // the toolchain's watcher runs it now
  hot_reload_available: boolean;         // the stack file has `hot_reload` for it
  public_link?: { state: "starting" | "open" | "failed"; url?: string; since: number; error?: string };
                                         // its public link (a Cloudflare Quick Tunnel to its fixed port), while one is open or failed
  public_link_available: boolean;        // one may be opened: it has a `port`, and no `tunnel = false`
  link?: string;                         // the running instance's own link, from its output (`link = { from_log }`, ADR-0101); may hold a token,
                                         // so apart from `url`; absent until printed. Since 0.44.0
  shortcut?: boolean;                    // the stack file says `shortcut = true`: the overview shows it as a card of its own (several may). Since 0.48.0; older daemons omit it
                                         // (StackView.public_link_domain: the named tunnel's domain, when one is set up (ADR-0091);
                                         //  links then answer at https://{service}-{lane}-{stack}.<domain>, and open once the hub's connector carries them)
  singleton?: boolean;                   // it runs once per machine, in the main working tree only (`singleton = true`, or the deprecated `lanes = false`, ADR-0080); the dashboard's stack page lists it (ADR-0081). Since 0.33.0; older daemons omit it
  kept_for_lanes?: boolean;              // the main tree's stop keeps it while lanes run: a singleton, or a service one comes `after`, transitively (ADR-0119). Since 0.54.0; older daemons omit it
  prepare?: PrepareView;                 // where its last `prepare` outputs came from (ADR-0062), since the daemon started; absent before its first `prepare` (and from older daemons)
  last_action?: { via: Client; at: number; action: string };  // the last `/v1/services/<it>/<action>` that succeeded, and its client (ADR-0067), from the journal
  not_forwarded_here?: string;           // a lane on a node: its port is held here by something else, so this machine reaches that instead (#615); why, as the lane says it. Since 0.53.0
};
type PrepareView = {
  source: "store" | "run";               // copied out of the store, or `prepare` ran
  at: number;                            // unix ms, when it was done
  ms: number;                            // how long: the copy, or the run
  key?: string;                          // the store's key: of the entry copied, or of the one the run put
  prepare_ms?: number;                   // `store`: how long the `prepare` that made the entry took
  miss?: string;                         // `run`: why the store gave nothing (no entry for these inputs on this machine; copying the entry took longer than running prepare; its `version` failed; an output git tracks; the node gives the lane no store); absent: the `prepare` names no `outputs`
  stored?: true;                         // `run`: what it made went into the store
};
type Status =
  | { state: "stopped" | "starting" | "running" | "healthy" }   // a job: "running" from its launch until it ends (since 0.48.0; "starting" before)
  | { state: "building"; build_id: string | null }
  | { state: "unhealthy" | "failed"; reason: string }
  | { state: "completed" | "exited"; exit_code: number };
type Candidate = {
  state: "changed" | "building" | "superseded" | "starting" | "switching" | "held" | "failed";
  build_id: string | null; since: number; reason: string | null;  // reason: compiler errors, why held
};
type ProxyView = { port: number; upstream: number | null; build: string | null; pending: string | null;
                   active: number; served: number; last_error: string | null };
type InfraView = { group: string; project: string; containers: ContainerView[]; error: string | null };
type ContainerView = { service: string; name: string; state: string; health: string; exit_code: number; ports: string[];
  urls: string[];                        // see below
  unreachable: string[];                 // published ports Docker no longer forwards
  not_forwarded?: string[];              // a lane on a node: its published ports not forwarded to the developer's machine (`5353/udp`): another protocol than TCP and UDP (#192), UDP too unless the requester relays it (ADR-0056)
  not_forwarded_here?: string;           // a lane on a node: a published TCP port something else holds here (#615), as on services; `StackView.not_forwarded_here: [{port, error}]` lists every such port (`port` this machine's)
  held?: { port: number; upstream: number | null; active: number; served: number }[];
                                         // its fixed ports devstack holds (`main_ports`, ADR-0048): `upstream` the container's instance port, or the lane's port while a lane serves the main ports; `ports` then names the fixed port
  managed: boolean;                      // the group starts it (in its `services`); false: another container of the project
  built?: boolean };                     // built from a `build` section: a restart builds its image first, a rebuild without the cache (#662), in a lane on a node by its node (#665); absent when false
type GroupView = { name: string; label: string; order: number | null; members: string[] };
  // members: "<service>", "compose.<group>.<service>", "command.<name>"
type CommandView = { name: string; description: string; confirm: string | null; requires: string[] };
```

```ts
type LaneView = {
  name: string; path: string; branch: string | null; number: number; port_offset: number;
  active: boolean;                       // started (`devstack up` in it)
  owns_main: boolean;                    // it serves the main ports
  running: number; services: number;
  containers_running: number; containers: number;  // its Compose containers devstack starts: running, all
  node?: string; pool?: string;          // on a node of the pool (ADR-0025, ADR-0034); absent: this machine
  shared_with?: string[];                // ADR-0035: member ids, tags, `*`
  node_error?: string;                   // a sync or renewal that failed lately
  node_warning?: string;                 // its node or the coordinator runs another devstack, or does not say (ADR-0031 point 8)
  not_forwarded?: string[];              // its containers' published ports not forwarded here (`5353/udp`): UDP its node does not relay (ADR-0056), another protocol than TCP and UDP (#192)
  not_forwarded_reason?: string;         // why: the node's devstack forwards TCP only (with its release), the lane was started by an older devstack here, or the protocol is neither TCP nor UDP
  moving?: { kind: "start" | "move"; to: string; step: number; steps: number; what: string; since: number;
             phases?: { phase: string; ms: number }[]; phase_since?: number;
             error?: string; failed_at?: number };  // a start on a node or a move under way, or failed lately
  removing?: boolean;                    // its worktree is gone: it stops and its data goes (ADR-0024 point 7); gone from the list after
  notices?: Notice[];                    // its tree's while it runs here, and what the main tree knows of it (`worktree_missing`, `kept_data_gone`)
  start_notes?: { level: "warn" | "info"; text: string }[];  // a lane on a node, while it starts or runs there: what its start said once (#735)
  links?: { path: string; service: string;
            state: "linked" | "linked (store)" | "preparing" | "linked (stale)" | "not linked";
            why?: string }[];            // a lane on a node: what `prepare` makes, linked into its worktree from a copy on this machine (ADR-0063); `linked (stale)`: the prepare for new inputs failed (`why`), the worktree keeps the copy for its inputs before
};
```

`GET /v1/events` -> SSE, first event `{"type":"snapshot","stack":StackView}`, then
(see `ui/mock/events.jsonl`):

```ts
type Event = { seq: number; at: number } & (
  | { type: "snapshot"; stack: StackView }
  | { type: "service"; service: string; status: Status; build_id: string | null }
  | { type: "candidate"; service: string; candidate: Candidate | null }
  | { type: "devserver_rebuild"; service: string; rebuild: Rebuild | null } // started, over, or gone from the view (ADR-0042)
  | { type: "waiting"; service: string; waiting_for: ServiceView["waiting_for"] | null } // waits to start for another, its reason changed, or waits no longer (null, ADR-0120)
  | { type: "public_link"; service: string; link: ServiceView["public_link"] | null } // opened, registered, failed, or closed (null)
  | { type: "service_link"; service: string; link: string | null } // the running instance's own link, or gone (null); never in the diagnostic log
  | { type: "infra"; group: string; message: string }        // a container changed: fetch /v1/stack once
  | { type: "command"; command: string; run: number; status: "running" | "succeeded" | "failed" }
  | { type: "config"; changed: boolean }   // the stack file changed since start (true) or back (false); a stack file gone is neither
  | { type: "watcher"; error: string | null } // the file watcher failed or lost events, or works again (null): StackView.watcher_error
  | { type: "lanes"; lanes: LaneView[] }  // a worktree added or removed, a branch checked out, a lane started or stopped, the main ports moved, a lane's notices changed
  | { type: "notices"; notices: Notice[] } // this tree's notices changed: all of them (ADR-0050)
  | { type: "notice"; level: "warn" | "error"; text: string } // something happened once that no request reports (the main ports taken back from a lane that is gone): a toast
  | { type: "journal"; entry: JournalEntry } // a change the journal recorded (ADR-0067), as `GET /v1/journal` gives it: the main tree's stream those without `lane` (its own and the stack's) or with `lane: "main"`, a lane's those of its lane
  | { type: "usage" } & UsageReport                           // every 2 s, without history
);
type JournalEntry = { at: number; via: Client; lane?: string; method: string; path: string; status: number; error?: string };
```

A client that falls more than 1024 events behind (it stalled, or a burst
came) gets a fresh `snapshot` in place of what it missed: the state it holds
is replaced, never patched with a gap. A `snapshot` always replaces the whole
state, whenever it arrives; `seq` counts the daemon's events (a snapshot has
`0`), so a gap in it is visible.

### Usage

`GET /v1/usage?history=true` -> `UsageReport` with `history` (the last ten
minutes) per entry, see `ui/mock/usage.json`. Live values arrive as `usage`
events; append them to the history client-side.

```ts
type Load = { cpu: number /* % of one core */; memory: number /* bytes */ };
type Point = { at: number; cpu: number; memory: number };
type UsageReport = {
  at: number;
  services: ({ name: string; cpu_time_ms?: number; processes?: number; history?: Point[] } & Load)[];
  builds: { name: "builds"; cpu_time_ms?: number; processes?: number; history?: Point[] } & Load;
  containers: ({ group: string; service: string; history?: Point[];
                 limit?: { cpus?: number; memory?: number } } & Load)[];   // limit: the hard limit of the tree's profile (#666), cores and bytes
  groups: ({ name: string } & Load)[];
  lanes: ({
    name: string;
    disk?: { snapshot: number; artifacts: number; logs: number; volumes: number | null };
    /** A lane on a node holding GPUs (ADR-0115), while its node measures them: load in % of one GPU, summed. */
    gpu?: { count: number; name: string; memory: number; memory_used: number; load: number };
  } & Load)[];
  docker_error?: string;
};
```

### Ports

`GET /v1/ports` -> `{"ports": [PortEntry]}`: every port the tree holds or
uses on this machine ([ADR-0082](adr/0082-the-ports-of-a-machine.md)). The
main tree's daemon includes its lanes': a lane here from its supervisor, a
lane on a node by the ports this machine forwards for it.
`/v1/lanes/<lane>/v1/ports` is that lane's own (of a lane on a node: what
its daemon there holds, on the node). `listening` is what devstack knows,
not a probe.

```ts
type PortEntry = {
  port: number;
  proto: "tcp" | "udp";
  lane: string;        // "main" for the main working tree, else the lane's name
  kind:
    | "fixed"          // a service's port: the main slot's in main, moved by the offset in a lane
    | "instance"       // a running instance's port behind the proxy or a dev server's front
    | "published"      // a container's host port, published by Docker
    | "held"           // a `main_ports` container's fixed port devstack holds (ADR-0048)
    | "node"           // a port of a lane on a node, forwarded (TCP) or relayed (UDP) here
    | "declared";      // GET /hub/ports only: named by a stopped stack's stack file
  holder?: string;     // a service, or a container as "<group>.<service>"; absent: not known
  via: "proxy" | "forward" | "direct" | "docker";
                       // devstack's HTTP proxy (ADR-0010); a devstack forward (a dev
                       // server's front, a held port, the main slot's forward to a
                       // lane, a lane on a node); the process itself; Docker
  target?: number;     // where it leads: the instance's port, the lane's port, the
                       // container's own port, the port on the node
  target_lane?: string;// the lane `target` is in when another lane serves the main slot
  node?: string;       // the node of a lane on a node
  listening: boolean;  // something listens on it now
};
```

One entry of each kind:

```json
{"port": 5000, "proto": "tcp", "lane": "main", "kind": "fixed", "holder": "api", "via": "proxy", "target": 49821, "listening": true}
{"port": 4200, "proto": "tcp", "lane": "main", "kind": "fixed", "holder": "web", "via": "forward", "target": 4300, "target_lane": "feat", "listening": true}
{"port": 49821, "proto": "tcp", "lane": "main", "kind": "instance", "holder": "api", "via": "direct", "listening": true}
{"port": 15432, "proto": "tcp", "lane": "main", "kind": "published", "holder": "data.db", "via": "docker", "target": 5432, "listening": true}
{"port": 8081, "proto": "tcp", "lane": "main", "kind": "held", "holder": "app.ui", "via": "forward", "target": 51234, "listening": true}
{"port": 5200, "proto": "tcp", "lane": "review", "kind": "node", "holder": "api", "via": "forward", "target": 5200, "node": "build-server", "listening": true}
```

### The store of what `prepare` makes

One per repository and machine
([ADR-0062](adr/0062-what-prepare-makes-is-kept-in-a-store-per-machine-and-repository-keyed-by-its-inputs.md)),
in the main working tree's `.devstack/store/`. A lane's API (`/v1/lanes/{lane}/v1/store`)
answers from the same store; a lane on a node from the member's store on its
node, read-only there.

| Method and path | Answer |
|---|---|
| `GET /v1/store` | JSON `StoreView` |
| `DELETE /v1/store/{service}/{key}` | `204`: the entry is gone; the next `prepare` of its inputs runs and makes it again. `404` for no such entry, `409` when a `prepare` of that key in this daemon uses it (for more than 5 s) or the store is a node's. `POST /v1/lanes/prune` with `older_than` removes entries not used for that long too |

```ts
type StoreView = {
  owned: boolean;          // this daemon writes and sweeps it; false: a node's store, seen from a lane there
  bytes: number;           // all entries
  entries: {               // the largest first
    service: string; key: string;   // `key`: 20 hex digits, the entry's directory
    outputs: string[];              // its directories, relative to the repository
    bytes: number; files: number;
    created: number;                // unix ms
    last_used: number;              // unix ms of the last copy out of it, else of its making
    prepare_ms: number;             // how long the `prepare` that made it took
    copy_ms?: number;               // how long the last copy out of it took
    used_by: string[];              // the trees (lane names, "" the main tree's builds) whose service's last `prepare` came from it or went into it, since the daemon started
  }[];
};
```

### Logs

| Method and path | Answer |
|---|---|
| `GET /v1/services/{name}/logs?tail=200&grep=` | text, the last (matching, case-insensitive) lines of the current instance; `tail` at most 20 000 |
| `GET /v1/services/{name}/logs?build=<id>` | text, the build log of that build and the logs of every instance that ran it (an id prefix is enough), each after a `── … ──` header; `tail` counts across them, cut lines are announced; `404` when none is kept |
| `GET /v1/services/{name}/logs?since=30m` | text, the logs of every instance written to within that time, oldest first, with headers (lines carry no time of their own) |
| `GET /v1/services/{name}/logs?file=<name>` | text, one kept log (a name from `logs/files`; no other path) |
| `POST /v1/infra/check` | probe every ready container's published ports from this machine: `[{group, service, ports}]` that accept and close at once on three probes a second apart (Docker lost the port forward, or nothing listens inside); recorded as `ContainerView.unreachable`. The daemon also judges each container once it has been ready for 20 s, and probes a port found lost again every few seconds until it answers; a restart from devstack clears the verdict. A service with `after = ["compose.<group>.<service>"]` restarts such a container before it starts, if it has been ready for 20 s and was not restarted for this in the last 10 minutes |
| `GET /v1/infra/{group}/{service}/logs?tail=200&grep=&since=` | text, a container's output (`docker compose logs`), stdout and stderr merged by Docker's timestamps, each line starting with one; `since` as Docker takes it (`30m`); `502` when Docker fails. `/v1/services/{name}/logs` answers the same for a name that is no service but exactly one Compose service |
| `GET /v1/infra/{group}/{service}/logs/stream?tail=500` | SSE (`tail` at most 5000): `{"type":"line","text":"..."}` per line of `docker compose logs --follow` (timestamped), the same events as a service's log stream; in a lane its own container, the main tree's for a `shared` one |
| `GET /v1/lanes` | JSON, the lanes: the repository's other worktrees ([ADR-0024](adr/0024-a-lane-is-a-supervisor-in-the-main-trees-daemon.md)), `[{name, path, branch, number, port_offset, active, owns_main, running, services, containers_running, containers, node?, pool?, shared_with?, profile?, workers?, node_error?, node_warning?, not_forwarded?, not_in_pool?, logs_note?, notices?, start_notes?}]`; `active`: started; `logs_note`: of a stopped lane that ran on a node, what of its logs there could not be kept here at its stop ([ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)); `start_notes` (`[{level: warn|info, text}]`): of a lane on a node, while it starts or runs there, what its start said once ([ADR-0133](adr/0133-a-lanes-last-kept-data-outlasts-the-cap-and-its-loss-is-said.md)): it starts from nothing because the node removed its kept data (when and why; also the notice `kept_data_gone`), its disk need is above what the node keeps of a member's stopped lanes (`warn`), and how long it outlives this machine's daemon (its lease's grace, `info`); `containers_running`/`containers`: its Compose containers devstack starts that run, and all (a stack of containers only shows by them that it runs); `node`: the node of the pool it runs on (absent: this machine), `pool`: that node's pool, `shared_with`: whom it is shared with (member ids, tags, `*`; absent: nobody), `profile`: the profile it runs with, `workers`: `true` while its background workers run (`--workers` or its profile, here or on a node, #314), `node_error`: what goes wrong with it now (a sync, a renewal, a port that cannot be forwarded here), each until it works again, several joined by `; `, `node_warning`: the node or the coordinator runs another devstack than this machine, or does not say which (from the lease on, so while it starts too; [ADR-0031](adr/0031-a-coordinator-places-lanes.md) point 8); `not_forwarded`: its containers' published ports that run on the node but are not forwarded here (`5353/udp`): UDP ports a node older than 0.20.0 does not relay ([ADR-0056](adr/0056-a-lane-on-a-node-relays-its-udp-ports-through-a-tunnel-per-session.md)), ports of another protocol than TCP and UDP (#192; a lane daemon of an older devstack does not say), `not_forwarded_reason`: why; `moving`: `{kind: start|move, to, step, steps, what, since, phases, phase_since, error?, failed_at?}` (`phases`: `[{phase, ms}]` over so far, `phase_since`: when the current one began) while a start on a node or a move runs, and for ten minutes after one failed; `removing`: `true` while the lane of a worktree that is gone is stopped and its data removed (it leaves the list after); `main_stack_file`: `true` while its worktree has no stack file at the main one's path, so it runs with the main working tree's, here and on a node ([ADR-0055](adr/0055-a-lane-without-a-stack-file-says-so-and-can-be-given-one.md)); `not_in_pool`: why it cannot start on a node: the stack file it runs with names no lane image (a start or move there is refused before the lease, [ADR-0028](adr/0028-lane-images.md) addendum 2026-10-29) |
| `POST /v1/lanes` | `{"path", "infra"?, "workers"?, "force"?, "on"?, "profile"?, "gpus"?}`: start the lane of that worktree (`gpus`, with `on` only: `{count, memory?}`, GPUs it needs beyond its stack file, [ADR-0114](adr/0114-a-start-in-the-pool-can-ask-for-gpus.md)), with `profile` with that profile of its stack file ([ADR-0041](adr/0041-a-profile-says-how-a-lane-runs-for-a-purpose.md); `409` when the worktree's stack file has no such profile or it does not apply); with `on` (a node's name or member id, or `pool` for the coordinator to choose; in another pool than the default one `<pool>:<node>`, or `<pool>` for its coordinator to choose, [ADR-0034](adr/0034-a-machine-can-belong-to-several-pools.md)) on that node of the pool instead, leased, synced and started there, its API passed through under `/v1/lanes/{lane}/v1/...` ([ADR-0025](adr/0025-a-lane-can-run-on-another-node.md)) (what `devstack up` in it does; `infra` starts the main tree's `shared` Compose services if needed, the lane's own containers start with its `up`; `workers` runs its background workers; `force` skips the memory check, which otherwise answers `409` with what the lane needs and what is free, ADR-0030; with Docker Desktop its containers are checked against its VM's free memory and its services against the host's, #309), then `/v1/lanes/{lane}/v1/up` starts its services and its containers. `201` with its entry. With `on`: `202` with its entry once the lane is leased and admitted by the node; its sync and its start there (minutes on a first start: images pulled and built, containers created) go on in the background, shown as the entry's `moving` (`kind: "start"`, in `lanes` events and here). It runs there once `moving` is gone and `active` is `true`, which is once the lane's daemon answers there: its containers come up after, under it (#164; a node of an earlier release answers once they are healthy), and show as `created`, then `starting` and `healthy` in its `InfraView`s (then call `/v1/up`, which starts its services once their infrastructure is up); it failed when `moving` carries `error` (for ten minutes, until the lane stops, the main tree's `/v1/down` or a start of it here). What can be told at once is refused at once: no such worktree, a lane that runs elsewhere, no lease (`409` with the reason: no node, the coordinator or the node refuses, a node with another pool protocol). The same start asked again while it goes on answers `202` too; `201` when the lane runs on that node already. Up to 0.10.1 a start on a node answered `201` only when done. Worktrees are git's: there is no route that creates or removes one |
| `POST /v1/lanes/{lane}/share` | `{"with"}`: share a lane on a node with others in its pool: member ids, tags, `*` for every member; `[]` for nobody ([ADR-0035](adr/0035-lanes-can-be-shared-with-the-pool.md)). They open its services and view it, read only ([ADR-0040](adr/0040-a-shared-lane-can-be-watched-like-ones-own.md)); `view`, a separate list up to 0.11.1, is ignored. Kept per lane, told the coordinator while it runs on a node. Answers with the lanes (`LaneView.shared_with`) |
| `POST /v1/lanes/{lane}/restart` | `{"mode"?: "warm" \| "rebuild" \| "cold"}` ([ADR-0072](adr/0072-a-restart-is-warm-a-rebuild-or-cold.md)): restart a started lane where it runs. `warm` (the default) restarts its running services from the builds there are for their inputs, `rebuild` builds them again even so; both keep its data and its containers up, and on a node go through the lane's own API (the lease, the node and the ports stay); they answer when the services ran. `cold` stops it, throws its data away as `reset` does (its kept logs excepted, [ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)) and starts it again at the same place (this machine or its node), with its profile and workers: built again and seeded again. It answers once the lane is started again; its services start after (on a node its `moving` shows the start). The lanes after it; `400` for another mode, `409` with the reason (not started, serves the main ports for `cold`, data that did not go: then it stays stopped) |
| `POST /v1/lanes/{lane}/reset` | a stopped lane's data goes, here and on the nodes it ran on (ADR-0038), its kept logs with it ([ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)): `[Pruned]` (`{place, lane, bytes, why, removed, error}`; `removed: false` with `error` where it did not go, this machine's containers too); `409` while it runs |
| `POST /v1/lanes/prune` | `{"older_than"?: "7d", "dry_run"?: bool}`: what this repository's lanes leave behind: on this machine the Compose projects of lanes whose worktree is gone (only those whose files are in this repository's lane state), on the pool's nodes this machine's kept lanes of this repository that are gone or not used for `older_than`; with `older_than` also the kept logs of stopped lanes not written for that long ([ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)); `[Pruned]` |
| `POST /v1/lanes/{lane}/move` | `{"to"}`: a node of the pool (name or member id, `<pool>:<node>` in another pool) or `local`; the started lane moves there, a cold start that takes over once its autostart services are ready ([ADR-0025](adr/0025-a-lane-can-run-on-another-node.md) point 10). Answers when done, with the lanes; `409` with the reason when it could not (the lane stays where it was) |
| `POST /v1/lanes/{lane}/stop` | its services stop and it is no longer started (its builds and its logs stay); `409` while it serves the main ports. The lanes after it. A lane on a node has its services' kept logs and its daemon's diagnostic lines (`GET /v1/logs/daemon`) copied into its state here first, in the layout a lane here keeps them in, before its lease is released, at most 30 s ([ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)); meanwhile it is still listed on its node, and a start or move of it is refused ("is being stopped"). What could not be copied (a node that does not answer) does not hold the stop up and is said in that lane's `logs_note` until it starts again. `down --all` copies the lanes on nodes side by side |
| `POST /v1/lanes/{lane}/main` | that lane serves the main ports (`main`: the main tree again), workers move with them. A lane on a node only on a dedicated one (ADR-0025 point 4): the fixed ports forward to its ports here, its workers run on the node, and the main tree takes the ports back by itself when the lane is gone (its lease over, its node silent for longer than a lease lives). The main ports are the fixed ports of `[services.*]`, not a Compose container's published ones: `409` for a stack with no service on a port and none with workers, which would move nothing (#184) |
| `POST /v1/main-slot {"owns"}` | only the daemon in a lane container on a node: it holds its requester's main slot, or no longer; its worker services restart with the switch. The requester says it again with each renewal. Answers `{"owns"}` |
| `/v1/lanes/{lane}/v1/...` | the lane's own API, every route of this table; `StackView` then carries `lane`, the main one `main_served_by` while a lane serves its ports. `/v1/lanes/main/v1/...` is the main working tree's own `/v1/...` (since 0.33.0, [ADR-0080](adr/0080-the-main-tree-answers-as-a-lane-shared-is-deprecated.md)), so a client can address every tree the same way; no lane is ever named `main`. Of a known lane that is not started, only its logs answer, from what it kept in its state ([ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)): `GET …/v1/services/{name}/logs` (without a selection its last run's log; `since`, `build`, `file`, `grep`, `tail` as above; `404` when it kept none of that service), `…/logs/files` (none `current`) and `…/v1/logs?grep=`; everything else, `…/logs/stream` too, answers `404` "not started" |
| `GET /v1/logs/daemon?tail=200&grep=` | text, the last lines of this daemon's diagnostic log as written (JSON lines; `tail` at most 20 000), in a lane's API only the lane's lines; what a lane on a node leaves its requester to keep at its stop ([ADR-0132](adr/0132-a-stopped-lane-keeps-its-logs-readable.md)) |
| `GET /v1/services/{name}/builds?limit=50` | JSON, the builds of the service newest first, read from the diagnostic log (so across daemon restarts): `[{build, started_ms, updated_ms, outcome, reason, current, artifact, log}]` (`artifact`: the store still has it, so it can be gone back to; `log`: its build log is still kept; older builds outlive both in the list); `outcome` is `live`, `failed`, `superseded` (a newer change replaced it before it went live), `held`, `interrupted` (it was building, starting or switching and is no longer: the daemon stopped, or a stop or restart came between), `running` (a job's build while the job runs; live once it completed, `failed` with its reason when it failed), or the state it is in now (only the candidate's build) |
| `GET /v1/services/{name}/logs/files` | JSON, the kept logs newest first: `[{file, kind: "run"\|"build", started_ms, modified_ms, build, port, bytes, current}]` |
| `GET /v1/logs?grep=…&tail=50` | text, matching lines of every service's current log as `service \| line` (`grep` is required, `400` without it; `tail` counts per service); with `since=` every instance written to within that time |
| `GET /v1/services/{name}/logs/stream?tail=200` | SSE: `{"type":"line","text":"..."}` for the last lines (`tail` at most 5000), then every new one; `{"type":"instance","build_id":...}` when another instance takes over (the lines that follow are the new one's). With `build=<id>` it follows the newest instance of that build instead (a candidate's console), from before it exists to after it takes over |
| `GET /v1/services/{name}/build-log` | text, the latest build log of the service (full compiler output) |
| `GET /v1/runs/{id}/log/stream` | SSE: `{"type":"line","text":"..."}`, then `{"type":"end","status":"succeeded"|"failed","error":...}` |

### Actions

| Method and path | Answer |
|---|---|
| `GET /v1/journal?since=` | what changed the stack at runtime ([ADR-0067](adr/0067-a-change-at-runtime-says-who-made-it.md)), oldest first, the last 500, kept across restarts in `.devstack/journal.ndjson`: `[{at, via, lane?, method, path, status, error?}]`. Every request but `GET`/`HEAD` (and `POST /v1/telemetry/take`, a requester's take every 30 seconds) that came through the main tree's API (a lane's under `/v1/lanes/<lane>/...`, with `lane`; a lane's start, `POST /v1/lanes`, with the lane it started, since 0.36.0), refused ones with their `status` and `error`; devstack's own change of the main slot as `method: "AUTO"`, `via: "auto"`, with the path the API would have taken. `since`: Unix ms. A lane's API answers the same, the stack's journal. `via` is the client the request named in `X-Devstack-Client` (`cli`, `mcp`, `dashboard`, `tray`; `auto` for what a lane's requester asks of its daemon on a node), else `unknown`; the hub sets `dashboard` for a request with its session cookie and drops what a browser sent |
| `POST /v1/up` | `{"profile"?, "yes"?}`: `202`; the tree starts its infrastructure and autostart services. In the main tree, `profile` is the profile it runs with from this start on (`""`: none; absent: the one it ran with last): the daemon carries none of its own ([ADR-0041](adr/0041-a-profile-says-how-a-lane-runs-for-a-purpose.md) point 2). `409` while the main tree runs with another one (stop it first: the lanes keep running), or for a profile with `data = "fresh"` without `"yes": true`; `400` for a profile there is none of, and for one in a lane's API (a lane's comes with its `POST /v1/lanes`). One `up` of a tree at a time ([ADR-0096](adr/0096-a-port-held-now-refuses-the-start-one-up-of-a-tree-at-a-time.md)): while one is under way, another answers `202` with `{"joined": true}` and starts nothing of its own, or `409` when it asks for another profile |
| `POST /v1/down?infra=true&all=false` | `204` when every service stopped and, with `infra=true` (the default since 0.25.0, [ADR-0068](adr/0068-a-stop-takes-the-containers-too.md)), the containers were removed, volumes kept; `infra=false` (deprecated, [ADR-0095](adr/0095-the-daemon-ends-with-the-last-tree.md)) leaves them running. `409 {"error"}` naming what did not stop. In the main tree while lanes run: `200 {"lanes": [...], "kept": [...], "containers": [...]}`; `kept`: the services that serve the lanes and keep running (`lanes = false`, and what they start `after`); `containers` (`<group>.<service>`, or a whole `<group>` that lists no `services`): what `infra` left running, the containers a kept service comes `after` and, while a lane runs on this machine, the `shared` ones (ADR-0030); every other container of the main tree goes. With `all=true` the lanes stop first, each with its own containers (a lane on the main ports gives them back first, a lane on a node is released), so `infra` then removes the main tree's containers too |
| `POST /v1/shutdown?unless_lanes=false&restart=false` | `202`; the daemon stops its lanes and services and exits (`devstack down`). It also ends by itself once nothing runs in it any more ([ADR-0095](adr/0095-the-daemon-ends-with-the-last-tree.md)): no tree with a service (a failed one counts) or a container up and no `up` under way, no lane on a node, starting or moving, no command run; only after something ran, and not within 5 s of a request that may start something (any non-`GET`, and any request with `X-Devstack-Client: cli` or `mcp`). From then on such a request is answered `503 {"error", "ending": true}` with `Retry-After: 1`: start a new daemon and ask again; a stop (`…/down`, `…/stop`, `/v1/shutdown`, `…/cancel`) is still answered. With `unless_lanes=true` and a lane running: `409 {"error", "lanes"}`, and it stays. With `restart=true` it exits whatever runs and leaves its lanes to the next daemon ([ADR-0052](adr/0052-a-restart-carries-the-lanes-over.md)): it writes `.devstack/restart.json` (the lanes here with their profile, those on nodes with their lease and ports, who serves the main ports) and keeps the leases of its lanes on nodes; a daemon started within two minutes renews them and follows those lanes again, starts the lanes here again from the artifacts they ran, and gives the main slot back to its lane once the main tree's `up` is done |
| `GET /v1/services/{name}/env?export=false` | JSON, its environment with each variable's origin (`devstack env`); `export=true`: only what Compose and the stack file give, for running it without devstack. A secret reference ([ADR-0121](adr/0121-secret-references-in-a-services-env.md)) has `"value": ""`, `origin` `secret <path> (<provider>)` and `secret`: how its last start resolved it (`resolved (keychain)`, `missing (env)`, `refused (keychain)` for a secret bound to other projects ([ADR-0131](adr/0131-a-keychain-secret-is-bound-to-the-projects-that-may-use-it.md)), `not started yet`); its value is never served |
| `GET /v1/runs/{id}/log` | text, a command run's output so far (the last 20 000 lines) |
| `POST /v1/runs/{id}/cancel` | `202`; the run stops: its `exec` step's process tree is killed, its `run` step's job stopped, no further step starts; it ends `failed` with error `cancelled`. `409` when it is not running, `404` for no such run |
| `GET /v1/warm` | `{"warm": bool, "done": bool, "results": [{"service", "done"?: "from the store" \| "prepared" \| "prepared before", "error"?, "ms"?}]}`: in the daemon of a warm lease on a node ([ADR-0065](adr/0065-the-store-is-warmed-for-a-ref-before-a-lane-needs-it.md)), whether its `prepare` runs are done and what each did; `warm: false` in any other daemon |
| `POST /v1/telemetry/take` | `{"lines": [...]}`: in the daemon of a lane on a node, the diagnostic lines it kept since the last take, which its requester sends with its own telemetry, under its consent ([ADR-0037](adr/0037-telemetry-goes-to-the-pools-collector-with-consent.md), addendum 2026-10-26); `{"lines": []}` in any other daemon |
| `GET /v1/tunnel/{port}` with `Upgrade: devstack-tcp` | a raw TCP connection to that port on the daemon's machine (ADR-0029 point 4): a service's port on its loopback, or a lane's container port on the lane's network; other ports `403`. How the requester reaches the services of its lane on a node: each port it forwards here connects, through the node agent, to the lane daemon's tunnel there |
| `GET /v1/tunnel/{port}` with `Upgrade: devstack-udp` | a UDP session to the lane's container published on `port` as UDP ([ADR-0056](adr/0056-a-lane-on-a-node-relays-its-udp-ports-through-a-tunnel-per-session.md)): each datagram a frame, its length as two bytes big-endian, then its bytes, both ways; the daemon sends them from a socket of the session's own. Other ports `403`, a container that does not resolve yet `502`. The requester opens one per client address of a UDP port it relays, and ends it after 60 s without a datagram either way |
| `POST /v1/services/{name}/start` \| `stop` \| `restart` \| `rebuild` \| `promote` \| `rollback` | `200 StackView`, or `409 {"error": "..."}` (e.g. compiler errors; the running instance stays). `rebuild` is `restart` that builds even when an artifact for the same inputs exists (`devstack restart --rebuild`; the build gets the id `<inputs>-<n>`). A `stop` ends a start in progress (a build, a health wait, a job) at once. For a name that is no service but a group, `start`/`stop`/`restart` act on the group; for a name that is neither but a Compose service (`<group>.<service>`, the member form `compose.<group>.<service>`, or `<service>` when exactly one compose group lists it in `services`) they and `rebuild` act on that container as `/v1/infra/{group}/{service}/…` does, and answer `200 StackView`. `404` for a name that is none of these. `hot-reload-on` / `hot-reload-off` switch a service with `hot_reload` in the stack file into and out of hot-reload mode (`ServiceView.hot_reload`, `hot_reload_available`) |
| `POST /v1/services/{name}/public-link` | open a public link to the service's fixed port: `cloudflared tunnel --url` (a Cloudflare Quick Tunnel) runs under the daemon, and `200 StackView` answers with `public_link.state: "starting"`; `public_link` events follow (`open` with its `url`, or `failed` with its `error`). One already open stays. `409` when the service is stopped, has no port, the stack file says `tunnel = false`, the port is the hub's or the daemon's, `cloudflared` is not found, or the daemon runs a lane on a node. It ends with `DELETE`, a `stop` of the service (not a restart), `/v1/down` and the daemon |
| `POST /v1/public-link` / `DELETE /v1/public-link` | open a public link to every service of the tree that may have one and runs ("make the lane public"), those open kept; `409` with the reasons when none opened. `DELETE` closes every link of the tree. `200 StackView` |
| `DELETE /v1/services/{name}/public-link` | close it (a failed one is cleared); `200 StackView`, also when there was none |
| `POST /v1/groups/{name}/start` \| `stop` \| `restart` \| `rebuild` | every member of the group, its containers too ([ADR-0072](adr/0072-a-restart-is-warm-a-rebuild-or-cold.md)): `start` its containers first, then its services in member order; `stop` its services in reverse, then its containers; `restart` its services (built when no build for their inputs exists) at the same time, then its containers; `rebuild` as `restart`, building the services with a `build` even when a build exists, and the containers with a `build` section without Docker's build cache (#662). A lane leaves the main tree's `shared` containers alone; commands are left out. `200 StackView`, or `409` naming each member that failed (the others ran) |
| `POST /v1/infra/{group}/{service}/{start\|stop\|restart\|rebuild}` | `204`; one container (in a lane its own; a `shared` one: `409`). One with a `build` section (`ContainerView.built`) is built first on `restart` (with Docker's build cache) and `rebuild` (without it), then replaced by a container from the new image; a failed build answers `409` and leaves the running one; one without `build` restarts in place, `rebuild` as `restart` (#662). `{service}` is the Compose service name, as `ContainerView.service` gives it, never the container name (`container_name:`). The routes accept every container the view shows: one the group does not start (`managed: false`: started by hand, of a profile, left from an earlier stack file) can be stopped (`docker stop` by its name), `start` and `restart` answer `409` with the reason; a service that is neither in `services` nor a container of the project: `404` with the reason; another action: `400`. The dashboard shows each container on a page of its own (`/s/<stack>/infra/<group>/<service>`) with its log |
| `POST /v1/commands/{name}` with `{"confirm": false}` | `202 {"run": 7}`, or `428 {"confirm": "text"}` (ask the user, then send `confirm: true`), `409 {"error"}` (a required service is not ready) |
| `GET /v1/commands/{name}/runs` | `[Run]` |
| `GET /v1/runs/{id}` | `Run` = `{ id, command, started, finished: number|null, status, error: string|null, log }` |

**A lane on a node** (ADR-0025): its daemon has no Docker, so its node's
agent acts on its containers, for the lane's owner only, under the same
paths (`/v1/lanes/<lane>/v1/...` on the requester's daemon). It answers
`/v1/infra/{group}/{service}/{start|stop|restart|rebuild}` itself (since
0.11.0, #101; `rebuild` since 0.57.0, #665); `start`, `restart` and
`rebuild` only for a service the lane's compose group
lists in `services` (on a node its `shared` ones are the lane's own too),
`stop` for any container of the lane's project. A container with a `build`
section is built on the node on `restart` (with the build cache) and
`rebuild` (without), from the lane's Compose files checked again as at its
start, then created anew; a failed build answers `409` and leaves the
running one (#665). For
`POST /v1/services/{name}/{start|stop|restart|rebuild}` and
`POST /v1/groups/{name}/{start|stop|restart|rebuild}` that name containers
(a Compose service by its name, a group's container members; `restart` and
`rebuild` build the built ones as above) it acts on them, by
container name in the projects it started for the lease, then passes the
request on with `X-Devstack-Node-Acted: 1` for the daemon's answer (#128); a
container it could not act on makes the answer `409` naming it. The daemon
never runs Compose for them itself: a request that names containers and
lacks the header (it came past an agent that could not read the stack file,
or an older one) is answered `409`. The requester's daemon answers `409`
with what to update when the node's devstack is older than the release that
does this (0.12.0; 0.11.0 for `/v1/infra/...`; 0.28.0 for a group's
`start`, `stop` and `rebuild` that name containers; 0.57.0 for one
container's `rebuild`).

A container's `restart_on` in a lane on a node (#665): the daemon writes a
file `{"group", "service"}` into `.devstack/node-restarts/` of the lane's
copy (one per container, named by a hash of both); the agent takes the files
with its refresh (about every 5 s), carries out the restart (building a
built container as above) for a container of the lane's own groups and
`services` only, one at a time per lane, and drops any other. It writes the
outcome into the lane's `external-infra.json`, per service
`restarted: {at, built?, error?}`, beside `built: true` for a container with
a `build` section; the daemon shows `built` as `ContainerView.built` and
tells each new `restarted` as an `infra` event (`built and restarted after a
change`, `restart after a change failed: …`).

Its daemon answers before its containers run (#164): the agent starts them
after, a Compose group at a time, and `POST /v1/up` there waits for each
group as a local one does, with the same `infra` events (`starting`,
`ready`, `failed: …`), before it starts the services. A group the node could
not bring up (a container that did not get healthy within 300 s) has its
reason in its `InfraView.error`, its containers stay listed with their
state and output, and `up` stops there, as locally.

Long actions (`restart`, `promote`, `rollback`) answer when done; progress
arrives meanwhile as `candidate` and `service` events. What can take many
minutes answers `202` at once and goes on in the background: `POST /v1/up`,
and a lane's start on a node (`POST /v1/lanes` with `on`, followed in the
lane's `moving`). `POST /v1/lanes/{lane}/move` still answers when done.
