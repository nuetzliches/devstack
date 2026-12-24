# The stack file (`devstack.toml`)

One file in the repository root describes the local stack: the containers it
borrows from Compose, the native processes devstack builds and runs, and the
commands people and agents can trigger. Schema version 1 ([ADR-0017](adr/0017-stack-file-is-toml.md)).

- **Any folder of the repository will do.** Without `-f`, every command looks
  for `devstack.toml` in the current folder, then in each folder above it up
  to the repository root (the first folder holding `.git`), so a command run
  from an app's folder means the stack around it. `-f <file>` is taken as
  given, relative to the current folder.
- **Every table rejects unknown keys.** A typo is an error, never a silently
  ignored setting.
- **Validate after every edit:** `devstack check` (add `--compose` to let
  `docker compose config` validate each Compose group too). It reports every
  problem at once.
- **Editor support:** `devstack schema > devstack.schema.json` and point your
  editor's TOML extension at it (Taplo: `#:schema ./devstack.schema.json` as
  the first line).
- **A running daemon does not reload the file.** `devstack status` says when it
  changed since the start; it applies with `devstack down` + `devstack up`. A
  lane reads its worktree's file again at the `up` after its `down`; the main
  tree's daemon stays while lanes run (`devstack down --all` stops them too).
- **No file yet?** `devstack init` writes a first draft from what the repository
  shows (Compose files, .NET web projects, Node dev servers, Go main packages,
  Django, FastAPI and Flask apps, Spring Boot through Maven or Gradle), every guess marked
  `TODO`. The dashboard does the same under "Add a stack".

A complete example: [`examples/devstack.toml`](../examples/devstack.toml).

## Top level

```toml
version = 1

[stack]
name      = "shop"              # display name, prefix of the daemon's state
requires  = "0.20.0"            # oldest devstack that can run this file
reviewed  = "0.20.0"            # devstack this file was last brought up to date with
env_files = [".env.defaults", ".env"]   # for ${VAR} everywhere; missing files are skipped
secrets   = "keychain"          # provider of a secret reference that names none (see "Secrets")
```

`name` must not be empty. `requires` is a version like `0.11.0`, and is
checked before anything else: an older devstack asks to be
updated instead of failing on a key it does not know. Raise it when the file
starts using something new. A pre-release devstack (`0.9.8-rc1`) counts as
older than its release (`0.9.8`). Next comes `version`: a file of another
schema version says so, not which of its keys is unknown.

`reviewed` names the devstack the file was last brought up to date with:
what changed since read, the file held against this reference. While it is
older than the devstack installed, or not set, the dashboard offers a
coding agent the upgrade, whose prompt sets it at the end; `devstack init`
writes it. It is not the agent skills' version: refreshing them (`devstack
skills install`) does not bring the file up to date. A devstack before
0.20.0 does not know the key: `devstack check` warns while `requires` is
lower than that.

### Names, paths, env files

- **Names** of services, Compose groups, commands and groups use lowercase
  letters, digits and `-`, do not start with `-`, and are none of the names
  Windows reserves for devices (`con`, `prn`, `aux`, `nul`, `com1`-`com9`,
  `lpt1`-`lpt9`): they become directory names.
- **Paths** in `env_files`, `[compose.<group>] files` and `env_files`,
  `[lanes] dockerfile` and `sync`, and a service's `cwd`, `output`,
  `prepare.cwd` and `hot_reload.cwd` are relative to the repository and stay
  inside it: no absolute path, no drive (`C:`), no `..`, judged the same on
  every platform. `output` may start with `{repo}`; where `${VAR}` makes it
  absolute, the build fails unless it is in the snapshot.
- **Env files** are read in Compose's dialect: `KEY=VALUE` lines, `#`
  comments, an optional `export `; an unquoted value ends at ` #`; a
  `"double-quoted"` one may span lines and knows the escapes `\n`, `\r`,
  `\t`, `\\`, `\"`, `\$`, and `$$` for a `$`; a `'single-quoted'` one is
  taken as written. `${VAR}`, `${VAR:-default}`, `${VAR-default}` and `$VAR`
  in an unquoted or double-quoted value come from the process environment,
  then from what the files set before; an unknown one is empty. A default
  may hold another reference (`${A:-${B}}`); `${VAR:+alt}` and
  `${VAR+alt}` give `alt` when the variable is set (`:+`: and not empty).
  Unlike Compose, `${VAR:?message}` and `${VAR?message}` do not fail: they
  read as `${VAR}`. A byte order mark at the start of the file is skipped.
  (The stack file's own `${VAR}` knows `${VAR}` and `${VAR:-default}`
  only; see "Placeholders".)

## `[compose.<group>]`: the infra plane

Containers come from your deployment Compose files plus a dev overlay
([ADR-0004](adr/0004-infrastructure-is-delegated-to-compose.md)). devstack runs
`docker compose up --no-deps` for the listed services only.

```toml
[compose.app]
project   = "shop-dev"                                   # fixed, never derived from a path
files     = ["deploy/compose.yml", "deploy/dev/compose.dev.yml"]   # deployment first, overlay last
env_files = ["deploy/dev/.env.defaults", "deploy/dev/.env"]        # later files win
services  = ["db", "cache"]                              # everything else in the files stays down
networks  = ["shop-shared"]                              # external networks created before `up`
after     = ["search"]                                   # other groups that must be healthy first
restart_on = { db = ["deploy/dev/db/init/**"] }          # a change restarts that container (built first if it has `build`)
urls      = { scheduler = "http://localhost:5100/ui", db = "" }   # dashboard links (below)
shared    = ["mailbox"]                                  # deprecated: lanes use the main tree's (see [lanes])
main_ports = ["web"]                                     # their fixed ports move with `promote --lane` (below)
announced_ports = ["media:7881", "media:7882/udp"]       # ports the server tells its clients (below)
```

A service the Compose files build (`build:`) is built again before each
restart (#662): `restart_on`, `devstack restart compose.<group>.<service>`
and the dashboard's restart run `docker compose build <service>` with
Docker's build cache, then replace the container with one from the new image;
a failed build leaves the running container as it is. `devstack restart
--rebuild` (the dashboard's Rebuild) builds without the cache. Name the
files its image is built from in `restart_on`, so a change to them reaches
the running container: devstack does not watch a build context of its own
accord. Only a container that is there is built and replaced: one the
profile skips or `down` removed stays away. In a lane, a service with both
`image:` and `build:` is built as `<project>-<lane>-<service>`, so the lane's
build does not tag the image the main tree runs. In a lane on a node the
node restarts containers from the image they have; it does not build them
again yet.

`main_ports` names the services whose published TCP ports devstack holds in
the main tree ([ADR-0048](adr/0048-a-containers-main-port-can-move-with-the-main-slot.md)):
the main tree's container is published on a loopback port Docker assigns, and
devstack listens on the fixed port the Compose files name (on their address:
every interface without one) and forwards it there. `devstack promote --lane
<name>` points it at the lane's container (the fixed port plus the lane's
offset), `--lane main` back; the main tree's container keeps running, and the
main tree's services still reach it. Name what you reach directly from the
host (the UI, the API the browser calls), not what those use. The port answers
only while the stack's daemon runs. UDP ports stay Docker's and do not move
([#192](https://github.com/nuetzliches/devstack/issues/192)), and so do
`announced_ports`: a client learns those from the server it signalled with,
so it reaches that tree's server anyway.

`announced_ports` names ports whose number the server tells its clients
([ADR-0057](adr/0057-a-port-a-container-announces-moves-inside-it-too.md)): a WebRTC media server's ICE
candidates, a broker's advertised listeners, an "external port" setting.
`"media:7881"` is TCP, `"media:7882/udp"` UDP. Each is published 1:1 on a
fixed port in the Compose files (`7881:7881`). A lane moves such a port
inside the container too (`7981:7981` in the first lane), so the server
listens on, and announces, the lane's number. Every `docker compose` call for
the group, and every `exec` step of a command, gets
`DEVSTACK_PORT_<SERVICE>_<PORT>` (the service upper-cased, `-` as `_`; the
port as the files have it; TCP and UDP of one number share it) with the
number clients reach in this tree: the files' port in the main tree, moved by
the lane's offset in a lane (a `shared` service's stays the main tree's). It
wins over an env file's value. Pass it to the server's listen and announce
settings, with the files' port as default so the files run without devstack;
`ports` stays literal, devstack moves it:

```yaml
services:
  media:
    ports: ["7881:7881", "7882:7882/udp"]
    environment:
      RTC_TCP_PORT: ${DEVSTACK_PORT_MEDIA_7881:-7881}
      RTC_UDP_PORT: ${DEVSTACK_PORT_MEDIA_7882:-7882}
```

devstack keeps calling the port by the files' number:
`{compose.app.media.7881.port}` is `7981` in the first lane, and the
dashboard shows `7881->127.0.0.1:7981`. Inside the lane's network the server
listens on the moved number: another container, or a health check, that
addresses `media:7881` uses the variable too (`media:${DEVSTACK_PORT_MEDIA_7881:-7881}`,
which a native service's `rewrite_hosts` rewrites as well). A `docker
compose` run by hand without the variable recreates the container on the
files' port. Port ranges cannot be announced. `devstack check` warns about a
`DEVSTACK_PORT_*` the group's files or env files use that no entry defines
(a typo, or the entry missing: the lane would announce the main tree's
port), one read without a default, and an entry whose variable no file
uses. A file with `announced_ports` should say `requires = "0.20.0"` in
`[stack]`.

Every `docker compose` call for a group, and every `exec` step of a command,
also gets the tree's lane
([ADR-0064](adr/0064-every-compose-call-is-told-the-lane-it-runs-for.md)):
`DEVSTACK_LANE` (the lane's name, `main` in the main tree) and
`DEVSTACK_LANE_SUFFIX` (empty in the main tree, `_<lane>` in a lane), the
values `{lane}` and `{lane_suffix}` have for a native service. They win over
an env file's value. A lane on a node is told its name as its developer
calls it, and so are its native services (`{lane}`, `{lane_suffix}`,
`DEVSTACK_LANE`): the same values as a local lane of that name. Read them
with a default, so the files give the main tree's value
without devstack; what a browser keeps per name, such as a login cookie,
stays apart per tree that way:

```yaml
services:
  scheduler:
    environment:
      REFRESH_COOKIE: app_refresh${DEVSTACK_LANE_SUFFIX:-}
```

`devstack check` warns about one read without a default, and about a
`DEVSTACK_LANE_*` devstack does not set (a typo). They take no key in the
stack file; a devstack before 0.23.0 does not set them, and the files then
give the main tree's value in every tree.

#### A container calls a native service

A container that calls a native service of the same stack (an API in Compose
that talks to a native mock) is told where that service is in its tree
([#660](https://github.com/nuetzliches/devstack/issues/660)). Every `docker
compose` call for a group, and every `exec` step of a command, gets

- `DEVSTACK_SERVICE_<NAME>_PORT` for each native service with a `port`: the
  port it runs on in this tree, moved by the lane's offset in a lane (the
  name upper-cased, `-` as `_`, as `DEVSTACK_PORT_*`);
- `DEVSTACK_SERVICES_HOST`: the host under which the tree's containers reach
  its native services. On your machine `host.docker.internal`: Docker
  Desktop on Windows and macOS knows the name; on Linux, in a stack with a
  native service with a `port`, devstack's overlay gives every container of
  the group's Compose files `extra_hosts:
  ["host.docker.internal:host-gateway"]` (those Compose starts for another
  through `depends_on` too), except one with `network_mode: host`,
  `service:…` or `container:…`, for which Docker refuses it (it uses the
  other container's or the host's names). In a lane on a pool node it is the
  lane container's name on the lane's networks.

Read both with a default, so the files run without devstack:

```yaml
services:
  api:
    environment:
      MODEL_URL: http://${DEVSTACK_SERVICES_HOST:-host.docker.internal}:${DEVSTACK_SERVICE_MODEL_MOCK_PORT:-5211}
```

The native service has to listen where the containers come. Bind it to
`{bind}`, not to `localhost`:

```toml
[services.model-mock]
run  = "dotnet run --project mock"
port = 5211
env  = { ASPNETCORE_URLS = "http://{bind}:{port}" }
```

`{bind}` is `127.0.0.1` on Windows and macOS (Docker Desktop forwards
`host.docker.internal` to the host's loopback). On Linux it is the gateway
of Docker's default bridge, what `host-gateway` resolves to (normally
docker0's address, `172.17.0.1`), not every interface of the machine.
When Docker does not tell it, or it is no address of the machine (an engine
in a VM), `{bind}` is `127.0.0.1` and the daemon's log says why; devstack
asks Docker again at a later start. Behind devstack's proxy (a `service` or
`static` with a `port`) and a dev server's front, the instance keeps
`127.0.0.1` there and devstack listens on the gateway with the fixed port as
well, from the first start that knows the gateway on; a service with `proxy = false` listens
on the gateway itself, and its health check goes there. In a lane on a node
`{bind}` is `0.0.0.0`: every interface of the lane container, so every
container on the lane's networks reaches the service, and no other lane
does (the lane's networks are its own, and the lane container publishes
nothing). Only a service whose `run`, `stop`, `env` or worker switches take
`{bind}` gets its fixed port on that address; any other stays on the
loopback.

Who reaches the gateway on Linux: every container on the machine, of
every stack, lane and user, and a device on the same network segment
that routes Docker's subnets to your machine, unless a host firewall drops
it. devstack's proxy and front there take only the containers of this
tree (the subnets of the networks its Compose projects' containers run on,
read as each group starts) and the machine itself, and close any other
connection (the daemon's log names the sender, `bind_refused`). A service
with `proxy = false` that binds `{bind}` itself listens on the gateway
without that filter: anyone who reaches the address reaches it. Keep such a
service to what any container may call, or put it behind the proxy; and
use a host firewall that drops traffic to Docker's subnets from outside the
machine.

`devstack check` warns about a literal `host.docker.internal:<port>` in a
group's Compose files or env files whose port is a native service's (a lane
moves the port, a node has another host), about a `DEVSTACK_SERVICE_*` no
service with a port defines (a typo), and about one of the variables read
without a default. A file that uses `{bind}` should say `requires =
"0.57.0"` in `[stack]`; the variables take no key, and a devstack before
0.57.0 does not set them (the defaults apply).

The dashboard links every published port of a container to
`http://localhost:<port>`, as Docker Desktop does. `urls` sets the link of a
service where that is wrong: HTTPS, a path, or `""` for no link (a database,
SMB). Keys must be in `services`. In a lane, a `urls` port on this machine
(`localhost`, `127.0.0.1`) moves by the lane's offset like every other port
of the lane (`http://localhost:5100/ui` is `http://localhost:5200/ui` in the
first lane); another host stays as it is written.

- Keep dev-only changes (published ports on `127.0.0.1`, volumes, profiles) in
  the overlay, not in the deployment files.
- A container is ready when Compose reports it healthy, or running if it has no
  health check. Give important containers a health check in the overlay.

Rules `devstack check` enforces:

- `files` and `services` need at least one entry each; `project` is not
  empty and not used by another group.
- `project` uses lowercase letters, digits, `_` and `-`; names in
  `services` letters, digits, `_` and `-` (no `.`, which
  `compose.<group>.<service>` splits on); `networks` may also have `.`.
  Each starts with a letter or digit (a leading `-` would be a flag to
  `docker`).
- `shared`, `main_ports`, `restart_on` and `urls` name services of
  `services`; `main_ports` none of `shared`; `urls`
  are `http://` or `https://` addresses or `""`; `restart_on` holds globs.
- `announced_ports` entries are `service:port` or `service:port/udp` (no
  range), name services of `services`, each once, and no two give one
  variable name. Each is published 1:1 on a fixed port in the Compose files:
  `devstack check --compose` checks that on the model, as every start does.
- `after` names other groups, without cycles.

## `[services.<name>]`: native processes

```toml
[services.api]
kind   = "service"          # service (default) | job | devserver | tool | static
build  = "dotnet build src/Api/Api.csproj -c Debug -nologo -v q"
output = "src/Api/bin/Debug/net10.0"     # copied into an immutable artifact after the build
run    = "dotnet {artifact}/Api.dll"
cwd    = "src/Api"                       # working directory of `run`, relative to the repo
port   = 5080
health = { http = "/health", timeout = "60s" }
after  = ["migrate", "compose.app.db"]   # ready first: services or compose.<group>.<service>
watch  = ["src/Api/**", "Directory.Packages.props"]
```

| Kind | Lifetime | Health | Typical use |
| --- | --- | --- | --- |
| `service` | long-running, built into an artifact | `health` | APIs, workers |
| `job` | runs to completion before its dependants start | exit code | schema migrator, seed |
| `devserver` | builds and serves in one process, hot reload | `health` | `ng serve`, `vite` |
| `tool` | long-running, interactive, no health check | none | a test UI |
| `static` | a frontend's production bundle, built into an artifact and served by devstack | `health` | end-to-end runs on a pinned build |

Rules `devstack check` enforces:

- `service`, `job`: `build` and `output` go together (both or neither).
- `devserver`, `tool`: no `build`, no `output`.
- `static`: needs `build`, `output` and `port`, has no `run`; `spa` and
  `forward` belong to `static` only.
- Every other kind needs `run`.
- `job`: no `port`, no `health`. `tool`: no `health`.
- `health` needs `port`; `proxy = true` only for a `service`, `static` or
  `devserver` with a `port` (a `devserver`'s `run` then takes `{port}`).
- A service's `timeout` is more than 0.
- `after` never names the service itself (nor a Compose group itself).
- `port` is 1-65535 and leaves room for a lane (`port` + `[lanes]
  port_step` at most 65535). Two services may share a port only if at most
  one of them starts automatically (`autostart`).
- `after` names services or `compose.<group>.<service>` (a service its
  group starts), without cycles.
- `watch`, `restart_on`, `promote.hold_if_changed` and `prepare.inputs`
  are globs (`**`, `*`, `?`, `[...]`, `{a,b}`) that must compile.

### A static frontend (`kind = "static"`)

```toml
[services.web-e2e]
kind   = "static"
cwd    = "web"
build  = "npm run build -- --configuration production"
output = "web/dist/web/browser"   # the directory with index.html
port   = 4300
watch  = ["web/src/**", "web/angular.json"]
# spa = false                      # no index.html for unknown paths
```

devstack builds the bundle into an artifact like any service and serves its
files itself (no `run`), behind the proxy, with candidates: a test run against
`:4300` knows the build id it ran against (`x-devstack-build`). Paths without a
file extension get `index.html` (client-side routes) unless `spa = false`;
a file whose name carries its content hash (`index-Bd3x9_kQ.js`,
`main.3f2a1b9c.css`) may be cached for a year, every other file
(`index.html`, `config.json`, a manifest) is sent with `no-cache` and an
`ETag`, so a promoted build shows at the next load.

A bundle that calls its API on its own origin (a relative `/api`, as behind
a reverse proxy in production) names where those paths go with `forward`
([ADR-0110](adr/0110-a-static-service-forwards-paths-to-another-server.md),
devstack 0.49.0 and later):

```toml
forward = { "/api" = "{service.api.url}", "/file" = "{service.api.url}", "/otel" = "{compose.app.otel-collector.4318}" }
```

- A request whose path is a prefix or lies below it (`/api`, `/api/…`,
  `/api?…`; not `/apix`) goes to the target; the longest prefix wins. The
  path and query go on unchanged, and a forwarded path never gets a file or
  `index.html`.
- A prefix is a path of plain segments (letters, digits, `-._~`) without a
  trailing `/`; `/` alone is not one.
- A target is an origin, `http://host:port`, without a path; it takes the
  placeholders of `env` (`{service.<name>.url}`, `{compose.…}`, `${VAR}`)
  and gets their values when the site starts. HTTPS targets (a service with
  `health.insecure_tls`) are not supported; `devstack check` says so, and
  refuses a container the profile `skip`s.
- As a reverse proxy: `Host` stays as the browser sent it, `X-Forwarded-For`,
  `-Host` and `-Proto` are added (kept where a proxy in front set them), the
  answer is streamed (server-sent events, downloads) and a WebSocket upgrade
  passes. A target that does not answer is a `502` naming it, at once.
- Wherever the site's port is reachable, so are its forwards: a public link
  to the site (`devstack tunnel`) reaches the API through it too.

`forward` belongs to `kind = "static"` (a dev server has its own proxy
config) and can be set in a profile
(`[profiles.<name>.services.<service>]`), where it adds to the service's.
Without `forward`, the API must be reachable from the browser as the bundle
expects it (an absolute URL, or the same origin through your own proxy
setup).

### Builds and artifacts ([ADR-0002](adr/0002-processes-run-from-immutable-artifacts.md))

`build` runs in a snapshot of the working tree (the lane), not in your checkout,
with the normal output directories. In `build` and `output`, `{repo}` is
the snapshot and `${VAR}` comes from devstack's environment; devstack
expands both before the shell sees the line, the same under `cmd` and `sh`.
Other placeholders are not known to a build (lanes share its artifact), and
`cwd` is a plain path relative to the repository, without placeholders. `output` is copied into an artifact named by
the build id (a hash of the inputs); `run` starts from `{artifact}`. The same
inputs never build twice, and a rollback needs no build.

Snapshots, artifacts, logs and the daemon's state live in `.devstack/`
beside the stack file; a lane keeps its own in the main tree's folder. The
folder holds a `.gitignore` that ignores it, written at a daemon's start
when it is missing, so git never lists it and the repository's own `.gitignore`
needs no line for it. A `.gitignore` already there is left as it is.

What goes into the build id:

- the files `watch` matches (every file of the repository without `watch`),
  with their content;
- build-system files in the directory of a watched file or above it:
  `Directory.Build.props/.targets/.rsp`, `Directory.Packages.props`,
  `global.json`, `nuget.config`, `package.json` and lockfiles (npm, pnpm,
  yarn), `tsconfig.json` / `tsconfig.base.json`, `Cargo.toml`/`.lock`,
  `go.mod`/`.sum`, `pyproject.toml`, `pom.xml`, Gradle build and settings
  files. A change to one starts candidates like a watched file;
- the `build` command and `output` as the build runs them (a `${VAR}` in
  them with its value, `{repo}` as written, so lanes share the id), `cwd`
  and `prepare` (`run`, `cwd`, `inputs`, and the content of the files
  `inputs` matches).

Not in it: ignored files (they are not in the snapshot either), the SDK and
anything outside the repository. When one of those changed, `devstack restart
<service> --rebuild` builds again anyway; the build gets the id
`<inputs>-<n>`, and every input file of the service gets a time in the
build's copy of the tree newer than anything earlier builds wrote, so an
incremental build tool compiles all of it again (`build_restamped`; nothing
is removed). After a build that was discarded (a source changed while it
ran), the next build does the same with the sources that changed meanwhile.
The daemon log says when a build was reused (`build_reused`) or a change was
not an input (`candidate_unchanged`).

### How a change arrives ([ADR-0003](adr/0003-changes-flow-through-candidates.md), [ADR-0010](adr/0010-promotion-mechanism.md))

- `watch`: a saved change starts a candidate build (debounced 2 s; a newer
  change cancels an older build). The candidate starts on an internal port and
  takes over the fixed port once `health` answers, without dropped requests.
  A failed build or health check leaves the running instance alone.
- No `watch` (a service or job with `build`): an edit makes no candidate;
  the running build stays until `devstack restart`. The first start after a
  daemon start (`up` after `down`, a lane stopped and started again) builds
  from the tree; an unchanged tree reuses its artifact. With `watch` that
  start runs the build last promoted and the edits come as a candidate
  ([ADR-0016](adr/0016-a-daemon-restart-is-a-clean-restart.md)).
- `restart_on` (dev servers): restart in place, for files hot reload does not
  pick up (`tsconfig.json`, `angular.json`), debounced 2 s like `watch`. A
  pattern that names a folder (`src/api`) covers what it holds, as
  `src/api/**` does; the same goes for a Compose service's `restart_on`. The
  daemon log has a `restart_on` line for each restart, with the paths that
  caused it and when the first of them changed (`restart_on_skipped` when the
  dev server was not running). A change while the dev server starts or
  restarts restarts it once more when it is up.
- `rebuild` (dev servers, [ADR-0042](adr/0042-a-dev-servers-rebuilds-show-like-builds.md)):
  how devstack reads a dev server's rebuilds from its output, to show them
  as a built service's build (rebuilding, rebuilt in how long, failed with
  its error lines). Absent or `"auto"`: the tool is recognised from its
  lines: the Angular CLI, Vite (and Nuxt, SvelteKit, Astro), webpack's dev
  server, Next.js, `dotnet watch`, `tsc --watch`. A tool by name
  (`"angular"`, `"vite"`, `"webpack"`, `"next"`, `"dotnet-watch"`,
  `"tsc"`), `"none"`, or its own lines as regular expressions:
  `rebuild = { start = '^rebuild: start', ok = '^rebuild: done in (?P<ms>\d+)', failed = '^rebuild: broken' }`
  (TOML literal strings, so a backslash stays one; `start` optional; a group
  `ms` or `s` in `ok` is its time). A service in
  hot-reload mode is read the same way (`auto`). `rebuild` belongs to
  `kind = "devserver"` only; an unknown tool name or a pattern that is no
  regular expression is an error.
- `proxy = false`: no proxy; a restart happens in place on the fixed port (a
  short gap). Only for services the proxy cannot carry.
- A dev server whose `run` takes `{port}` runs on a port of its own, and
  devstack holds its fixed port and forwards it byte for byte (TLS,
  WebSockets and HMR pass unchanged;
  [ADR-0043](adr/0043-a-dev-servers-fixed-port-is-devstacks.md)): a restart
  keeps the address (new connections wait for the new instance), and
  `promote --lane` switches the forward. `proxy = false` makes it bind the
  fixed port itself, as does a `run` without `{port}`. The dev server prints
  its own port in its log; the address to open is the fixed one.

Generated directories never count as changes: `bin`, `obj`, `node_modules`,
`target`, `.git`, `.devstack`, the caches of frontend tools (`.angular`,
`.vite`, `.next`, `.nuxt`, `.turbo`, `.cache`, `.svelte-kit`,
`.parcel-cache`) and of Python (`__pycache__`, `.pytest_cache`,
`.mypy_cache`, `.ruff_cache`), even where `.gitignore` does not list them,
and neither does the folder that holds one when one is created in it. The watcher
does not open them either, so a package install running in one is never held
up by devstack.

A file git ignores (`.gitignore` at any depth, `.git/info/exclude`, the
global `core.excludesFile`) starts no candidate, even when `watch` matches
it: it is not in the snapshot a build runs in, so it cannot change the build.
To make a file a build input, take it out of the ignore rules. `restart_on`
is not affected: dev servers and containers read the working tree itself, so
`restart_on = [".env"]` restarts on an ignored `.env`.

A folder that is moved or renamed is reported by its own path, not by its
files; the files in it count when they are created or saved. A `watch`
pattern that names file types (`src/**/*.cs`) does not match the folder, so
moving a folder of sources into place starts no candidate; a pattern that
covers the folder (`src/Api/**`) does. After such a move, save one of its
files or run `devstack restart <service>`, which builds first.

### Health

```toml
health = { http = "/health/ready", timeout = "180s", insecure_tls = true }
```

- `http`: a path on the service's port; any 2xx is healthy. Prefer a
  **readiness** endpoint that checks what the service needs (database), not a
  bare liveness probe: devstack switches traffic to a candidate only once it is
  healthy.
- `timeout`: how long a start may take until it counts as failed; more
  than 0.
- `insecure_tls` (default `false`): the service speaks HTTPS with a
  self-signed certificate. The service's URL (`{service.x.url}`, the
  dashboard link) then uses `https`.

`http` and `timeout` are required.

### Promotion ([ADR-0013](adr/0013-schema-changes-hold-promotion.md))

```toml
promote = { hold_if_changed = ["src/Data/Migrations/**"] }   # auto = true by default
```

A candidate that changed one of these paths is built and started, but waits
(`held`) until someone runs `devstack promote <service>`. Use it for schema
changes, where switching means running a migration. `auto = false` holds every
candidate. While one is held, every later candidate is held too (it carries the
held change); `promote` takes the newest. The gate opens with `promote`, with a
manual `restart` (which builds the tree as it is), or when the tree is back
where main is; it survives a daemon restart.

### Background workers ([ADR-0008](adr/0008-background-workers-run-only-in-the-active-slot.md))

```toml
[services.api.workers]
env = { Jobs__Enabled = "{is_main}" }
```

While a candidate and the main instance run side by side, only the main one may
run schedulers and queue consumers. `{is_main}` is `true` in the main slot and
`false` in a candidate; devstack starts the takeover instance with workers on.

### Environment ([ADR-0014](adr/0014-native-services-take-their-configuration-from-compose.md))

```toml
[services.api]
compose       = { group = "app", service = "api" }   # base: that Compose service's environment
rewrite_hosts = ["db", "cache"]                       # db:5432 -> 127.0.0.1:<published port>

[services.api.env]
ASPNETCORE_URLS = "http://{bind}:{port}"           # where the stack's containers reach it too
Telemetry__Endpoint = "http://127.0.0.1:4317"
```

On Windows and macOS `{bind}` is `127.0.0.1` anyway; a service no container
calls can keep `http://127.0.0.1:{port}` (see "A container calls a native
service").

- With `compose = {…}` the native process gets the environment the container
  would get, with container host names rewritten to the published addresses.
  `env` wins over it.
- `inherit = false` makes the Compose service a **reference only**: nothing is
  taken over, and `devstack check --compose` lists every variable of it that the
  stack file neither sets nor names in `ignore = [...]` (globs). That way a new
  production setting is noticed instead of silently missing.
- `devstack env <service>` shows the resulting environment with the origin of
  every variable; `--export dotenv --out <file>` exports it for running the
  service without devstack ([ADR-0015](adr/0015-devstack-is-optional.md)).
- The export is in Compose's env-file dialect (every value double-quoted,
  `$` as `$$`): Compose's `env_file`, `docker compose --env-file` and
  devstack's own `env_files` read it back as it was. `docker run
  --env-file` takes lines verbatim and does not.
- Every process also gets `DEVSTACK_SERVICE` (its name), `DEVSTACK_LANE`
  (its lane, `main` in the main working tree; in a lane on a node the
  lane's name, as `{lane}`), `DEVSTACK_BUILD_ID` (the
  build it runs, a built service only) and `DEVSTACK_SLOT` (`main`, or
  `candidate` while it starts beside the running one; a lane's own instance
  is `main` too), so it can tell its instances apart in its own logs or
  telemetry.
- On Windows, variable names that differ only in case are one variable: the
  later layer wins, and `${PATH}` finds `Path`.
- On Windows, Python opens text files in the ANSI code page (cp1252) unless
  the code passes `encoding=`; in a container the same code reads UTF-8. Give
  native Python services and commands `PYTHONUTF8 = "1"` in `env` (harmless
  on Linux and macOS); `devstack init` writes it for the Python apps it finds.
- `rewrite_hosts` needs `compose`; each entry is a service the service's own
  group starts, or `<group>.<service>` of another. `workers.env` names at
  least one variable.

### Secrets ([ADR-0121](adr/0121-secret-references-in-a-services-env.md))

A real secret of development (a partner's sandbox key, a mail account) is
named in the stack file, never written there:

```toml
[stack]
secrets = "keychain"            # the provider of a reference that names none (the default)

[services.api.env]
PARTNER_API_KEY = { secret = "partner/sandbox/api-key" }
MAIL_PASSWORD   = { secret = "dev/mail/password", provider = "exec:vault" }
```

- The daemon resolves a reference when it starts the service and sets the
  value in that process's environment only. It is never written to a file,
  the journal, a log, `devstack status` or `devstack env` (which show
  `# secret <path>`), the API, the MCP or the dashboard.
- A reference that does not resolve fails the start, naming the variable,
  the path and the provider: never an empty variable.
- Providers:
  - `keychain`: this machine's keychain (Windows Credential Manager, at
    most 1280 characters a secret; macOS Keychain; the Secret Service on
    Linux, and a Linux without one keeps them in a file in devstack's
    profile directory only the user may read). Filled with
    `devstack secret set <path>` (typed without echo, or piped in) and
    emptied with `devstack secret rm <path>`. A keychain secret is bound
    to the projects that may use it ([ADR-0131](adr/0131-a-keychain-secret-is-bound-to-the-projects-that-may-use-it.md)):
    `set` binds it to the repository of the current directory, compared
    by its `origin` (`https://github.com/owner/name` and
    `git@github.com:owner/name.git` are one project; every worktree and
    lane of it too), and without an `origin` by the main working tree's
    path. `--for <origin|dir>` (repeatable) adds projects, `--any` lets
    every project use it; outside a repository one of them is required.
    An origin typed without a scheme names its host
    (`github.com/owner/name`, not `owner/name`). The project is the
    repository, not the stack file: every stack file in its tree (a
    subfolder without a `.git` of its own included) gets its secrets.
    The binding is kept with the value and changes only with it: setting
    a secret again replaces both. A stack of another project that names
    it fails its start with `refused (keychain)`. A secret set before
    0.60.0 is bound to none and refused until it is set again.
  - `env`: `DEVSTACK_SECRET_<PATH>` (upper case, every character other
    than a letter or a digit as `_`, so `a/b` and `a-b` read the same
    variable) in the environment the daemon started with; for CI. The
    daemon takes these out of its own environment at once: no service,
    build or command inherits one, and `${DEVSTACK_SECRET_…}` in the stack
    file is an error.
  - `exec:<name>`: a helper `devstack-secret-<name>` on `PATH` (a `.cmd`
    on Windows too) that devstack runs as `devstack-secret-<name> get`
    with `{"refs": ["<path>", …], "project": "<origin of the repository,
    without credentials>"}` on stdin, and that answers `{"values":
    {"<path>": "<value>"}, "errors": {"<path>": "<why>"}}` on stdout
    within 10 s; a nonzero exit is the provider not available, and after
    10 s the helper and what it started end. A failure shows the first
    line of its message, cut short. The helper signs in by itself;
    devstack never sees its credentials.
- `devstack secret list` names each reference of the stack, its provider
  and whether it is set here (and for this project); `GET
  /v1/services/{name}/env` gives a secret as `{"value": "", "secret":
  "resolved (keychain)"}` (or `missing (…)`, `refused (keychain)`), and
  `devstack env --export dotenv` writes it as a comment.
- A secret reference goes into a service's `env`, or a profile's
  `[profiles.<name>.services.<service>.env]`; not into a profile's `env`
  for every service and command, a command's or `workers.env`.
- A lane whose stack file (its worktree's own, else the main tree's) has a
  secret reference runs on this machine only: `devstack up --on`, `lane
  move` and a restart on a node refuse, so no value leaves it.
- A stack file of a repository you do not trust can name any secret path
  of this machine, but gets a keychain secret only if it is bound to that
  repository (or `--any`). This is hardening, not a wall: `devstack up`
  runs the repository's commands anyway, and on Windows and Linux any
  process of yours can read the keychain. Run only stacks you trust.
- A devstack before 0.55.0 does not know secret references: `devstack
  check` warns while `requires` is lower.

### Hot-reload mode

```toml
[services.api.hot_reload]
run = "dotnet watch run --non-interactive"   # instead of the build and `run`
cwd = "src/Api"                              # default: the service's `cwd`
```

`run` is required and interpolated like the service's `run`, without
`{artifact}` (there is no build); `cwd` is a plain path.

`devstack hot-reload api on` (or the dashboard) stops the built instance and
any candidate and runs this command from the **source tree** behind the same
port, with the same environment and health check. Edits are applied by the
toolchain's own watcher in place; devstack's watcher and candidates stay quiet
for the service, and a broken edit is no longer kept away from it. `off` builds
and starts it as usual again. For a debugging session, not as the default
([plan §3.4a](plan.md)); only for `kind = "service"` with `build` (a dev
server reloads itself).

### Other keys

| Key | Meaning |
| --- | --- |
| `autostart = false` | started only on demand (`devstack start <service>`) |
| `singleton = true` | runs once per machine, in the main working tree only, never in a lane: for a tray app or something holding a global lock; see `[lanes]`. Before 0.33.0 spelled `lanes = false`, which still works and is reported as deprecated ([ADR-0080](adr/0080-the-main-tree-answers-as-a-lane-shared-is-deprecated.md)). A file with it should say `requires = "0.33.0"` |
| `platforms = ["windows"]` | only on these platforms (`windows`, `linux`, `macos`); default `[]`: every platform |
| `ensure_dirs = ["{repo}/data/files"]` | created before start |
| `prepare = { run = "npm ci", inputs = ["web/package-lock.json"] }` | installs what a copy of the source lacks (see below) |
| `timeout = "10m"` | `kind = "job"` only: how long it may run before it counts as failed and is stopped; default 30 minutes. `devstack stop <job>` ends it at once |
| `tunnel = false` | offers no public link to it (below); for a service with a `port` only. A file with it should say `requires = "0.37.0"` |
| `stop = "docker rm -f api{lane_suffix}-{port}"` | ends what `run` started outside its process tree, a container ([ADR-0059](adr/0059-a-services-stop-command-ends-what-its-run-started.md), below); not for `kind = "static"` |
| `link = { from_log = 'ui: (http://\S+)' }` | its dashboard link, from its output (below); not for `kind = "static"`. A file with it should say `requires = "0.44.0"` |
| `shortcut = true` | the dashboard shows it as a card of its own, above the groups and the pins, with a button that opens its link; several services may have one, ordered by name; the service starts and stops as before. A file with it should say `requires = "0.48.0"` |

### A link from the output (`link`)

A service whose page needs more than its port, such as a token or a path
printed at start (Jupyter's `?token=…`, an admin UI's one-time login link),
gets its link from its output:

```toml
[services.lab]
kind = "tool"
run  = "jupyter lab --no-browser --port {port}"
port = 8888
link = { from_log = '(http://127\.0\.0\.1:\d+/lab\?token=\S+)' }
```

- `from_log` is a regular expression over the instance's output lines; the
  first capture group of the first match is the link, an `http://` or
  `https://` address. `devstack check` compiles it and wants a group.
- The link belongs to the running instance: a candidate's line does not
  replace it until the candidate takes the main slot, and a restart shows
  the plain port link until the new instance printed its own.
- A link to the instance's internal port (behind the proxy) is moved to the
  service's `port`; `0.0.0.0` becomes `localhost`.
- The dashboard opens it (and shows it without its query or fragment), and
  `devstack status` lists it under the service table. It may hold a secret:
  it stays on this machine, apart from public links, the pool, the
  diagnostic log and the browser's storage.

### Public links (`devstack tunnel`)

A service with a `port` can be opened to the internet by hand: the
dashboard's globe button on its row, or `devstack tunnel <service>`, runs a
[Cloudflare Quick Tunnel](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/do-more-with-tunnels/trycloudflare/)
(`cloudflared tunnel --url`, no account) to its fixed port and shows the
`https://<words>.trycloudflare.com` address. Anyone with the address reaches
the service, without a login. The stack file never opens one; `tunnel =
false` keeps a service from it (an admin UI, something that is no HTTP).

- It goes to the fixed port (`localhost`, with the `Host` header a browser
  here sends, so a dev server's host check lets it through), so a restart,
  a rebuild and `promote --lane` keep it. It ends when it is closed
  (`devstack tunnel <service> --stop`, the dashboard), with a stop of the
  service by hand, `devstack down`, and the daemon; the address is new
  every time.
- A lane's link goes to the lane's port. A lane on a node gets one through
  a named tunnel on its owner's machine (your own, or a pool's): its ports
  are forwarded there, and your hub carries the link, so it answers while
  your machine is on. A lane shared with you (ADR-0035) gets none from you:
  only its owner opens one.
- One service per link: a front end that calls its API on
  `localhost:<port>` only works from outside when it proxies the API
  itself (Vite's `server.proxy`, `ng serve --proxy-config`). Quick Tunnels
  carry no server-sent events and at most 200 requests at once.
- Needs `cloudflared` on the daemon's `PATH` (`winget install
  Cloudflare.cloudflared`, `brew install cloudflared`; `devstack doctor`
  says whether it is there), or its path in `DEVSTACK_CLOUDFLARED`. Its
  output is kept in the service's log folder (`public-link.log`).
- **The whole lane at once:** the dashboard's *Make public* in the lane's
  header, or `devstack tunnel --all` (`--all --stop` closes them), opens
  a link to every service of the lane that may have one and runs.

#### Stable addresses: your own named tunnel

With a domain on Cloudflare, set up a tunnel of your own once, and public
links answer at stable addresses below it,
`https://{service}-{lane}-{stack}.<domain>` (without the lane for the main
tree; one DNS label, as the wildcard's certificate covers one level):

```
cloudflared tunnel login                                   # once, in the browser
cloudflared tunnel create devstack                         # writes ~/.cloudflared/<id>.json
cloudflared tunnel route dns devstack "*.dev-example.com"  # the wildcard to the tunnel
devstack tunnel --setup ~/.cloudflared/<id>.json --domain dev-example.com
```

- devstack takes the tunnel's credentials only (the `<id>.json`), never
  `cert.pem` or an API token: they can run this tunnel, not change your
  zone. The hub keeps them in the keychain (a file only you may read on a
  Linux without a Secret Service); the `.json` may be deleted then.
  `devstack tunnel --remove-setup` forgets them.
- The hub runs the one `cloudflared` of the tunnel while a link is open
  (two connectors of one tunnel would share its requests at random), and
  sends every host to a router of its own: only the hosts of open links
  reach a service, every other one is answered 404. `devstack tunnel`
  shows the connector and the links it carries. Links need the hub
  running (`devstack ui` starts it).
- `{service.<name>.public_url}` is that address, whether a link is open or
  not (without a tunnel set up, `{service.<name>.url}`): a front end that
  calls its API at `{service.api.public_url}` works from outside once the
  lane is public. The environment is read at a service's start: a tunnel
  set up later applies after a restart. A file that uses it should say
  `requires = "0.37.0"`.
- devstack sets up no login in front: a Cloudflare Access application for
  `*.<domain>` in Cloudflare's dashboard puts one before every link.
- **Through the pool** instead: a pool can offer its members a tunnel
  below a zone of its own (`devstack tunnel` lists the offers, `devstack
  tunnel --pool <name>` takes one); links then answer at
  `…--<member>.<domain>`. See [pool.md](pool.md#public-links-through-the-pool).

### A container as a service (`docker run`)

A service whose runtime needs Linux tools can run as a container and still
get `watch`, candidates and a lane's own port, which a Compose container
does not:

```toml
[services.ocr]
build = "docker build -t ocr:dev ocr"
run   = "docker run --rm --init --name ocr{lane_suffix}-{port} -p {port}:8000 ocr:dev"
stop  = "docker rm -f ocr{lane_suffix}-{port}"
port  = 5100
health = { http = "/health", timeout = "60s" }
watch = ["ocr/**"]
```

devstack owns the `docker` CLI's process tree, not the container, which
runs in Docker's VM ([ADR-0009](adr/0009-the-daemon-owns-every-process-tree.md)):

- **The graceful stop reaches the container** through the CLI, which
  passes it on: `CTRL_BREAK` on Windows arrives there as `SIGINT`,
  `SIGTERM` elsewhere as `SIGTERM`. The process in the container must end
  on it: a container's PID 1 ignores a signal it has no handler for, so
  use `--init` or an entrypoint that handles both. Otherwise the CLI is
  killed after 20 s and the container keeps running.
- **`--rm`** removes the container once it ended.
- **A name with `{lane_suffix}-{port}`** (`{port}` is the instance's own,
  internal behind the proxy) keeps a candidate apart from the main instance
  and a lane from the main tree. A fixed name, or a `docker rm -f` before
  `docker run` in `run`, would remove the main instance while a candidate
  starts.
- **`stop`** runs whenever an instance ends (a stop, a restart, the old
  instance a candidate replaced, a start that failed, one that ended on its
  own), before the graceful signal, with that instance's placeholders, at
  most 30 s; its output and a failure go into the instance's log, and the
  stop goes on regardless. After the daemon died, its next start runs the
  `stop` of every instance it had (with devstack's environment, not the
  service's). It covers what the signal does not: a process that ignores
  it, a CLI that ended by itself. In hot-reload mode it does not apply.

A file with `stop` should say `requires = "0.21.0"` in `[stack]`.

### `prepare`: what a copy of the source lacks

devstack builds in a snapshot, and a lane runs its dev servers from one
(below); a snapshot holds tracked and untracked non-ignored files only, so
`node_modules` and the like are not in it. `prepare` runs in the snapshot
before the service is built there, and in a lane's copy before the service
starts from it; again only when a file of `inputs` changed (none: once per
copy). `cwd` defaults to the service's. `run` is required and, like `cwd`,
used as written: placeholders and `${VAR}` are an error there. `inputs` are
globs. Its output goes to
`.devstack/logs/<service>/prepare-*.log`; a failure stops the build or start
with its tail. The main working tree runs dev servers in place: there
`prepare` runs in the tree itself before the service starts (`up`, `start`,
`restart`), when the files of `inputs` changed since it last ran there or a
directory of `outputs` is gone (#630). A restart then stops the running
instance first, so `npm ci` can replace files it holds open, and the other
running services whose `prepare` names the same `outputs` (they start again
after it); a plain start that would prepare under one of them is refused. The main tree
does not use the store (`outputs` below) and links nothing. While a service
runs, here or in a lane, a change to a file of its `inputs` is a notice: it
runs on what `prepare` made before until its next start. To have that start
come by itself, add the lockfile to the dev server's `restart_on`.

```toml
[services.web]
kind    = "devserver"
cwd     = "web"
run     = "npx ng serve --port {port}"
port    = 4200
prepare = { run = "npm ci", inputs = ["web/package-lock.json"], link = ["web/node_modules"] }
```

`link` ([ADR-0044](adr/0044-a-lanes-prepared-directories-can-be-linked-into-its-worktree.md))
makes what `prepare` installed usable in a lane's worktree, where git runs its
hooks (a pre-commit hook with `npx eslint`): each directory, relative to the
repository, is linked from the worktree to the lane's copy (a junction on
Windows, a symbolic link elsewhere) once `prepare` ran. Only where the
worktree has nothing of that name: your own `npm ci` there wins. Git has to
ignore the link: write `node_modules` in `.gitignore`, not `node_modules/`,
which on Linux and macOS ignores directories only (the daemon log says
`prepare_not_linked` with why). `devstack lane stop` removes the links again;
**stop the lane before `git worktree remove`**: on Windows, depending on the
Git version, it follows the junction and empties the copy's directory (the
next start prepares it again), or leaves the worktree behind with the junction
in it.
The main tree makes no links. A lane on a node links its worktree to a
copy on this machine, with `outputs` (below).

`outputs` ([ADR-0062](adr/0062-what-prepare-makes-is-kept-in-a-store-per-machine-and-repository-keyed-by-its-inputs.md))
names the directories `prepare` makes, relative to the repository, for the
store: after a `prepare` that succeeded they are kept per machine and
repository (`.devstack/store/` of the main tree; on a node per member and
repository), under a key of `run`, `cwd`, the files of `inputs`, the
operating system and architecture, and on a node the lane image. The next
copy with the same key gets them copied and does not run `prepare`; a second
lane with the same lockfile starts without `npm ci`. Name everything
`prepare` makes that the service needs: what it writes elsewhere is not in
the store. `version` is a command whose output, run in `prepare`'s `cwd`,
is part of the key too, so that a toolchain update makes a new entry
(`node --version` for native packages); it needs `outputs`. The key
covers `outputs` too: two services whose `prepare` has the same `run`, `cwd`,
inputs, `outputs` and `version` share one entry, and in one copy the second
does not prepare again what the first made there (its build may be reading
it). With `outputs`,
each `link` is one of them or inside one: a lane on a node links its
worktree to a copy from this machine's store
([ADR-0063](adr/0063-a-lane-on-a-node-links-its-worktree-to-a-copy-from-the-local-store.md)).

```toml
prepare = { run = "npm ci", inputs = ["web/package-lock.json"], outputs = ["web/node_modules"], link = ["web/node_modules"], version = "node --version" }
```

A hit copies many files at once (`prepare-*.log` says `prepare: from
store`, with the time); measured on Windows, a `node_modules` of 24,500 files
took 23 s to `npm ci` on NTFS and 5 s to copy, 45 s and 2 to 3 s on a Dev
Drive. Where a copy of an entry once took longer than the `prepare` that
made it, `prepare` runs instead; an output that holds files git tracks
keeps `prepare` out of the store (a notice says so). A second copy that needs a key another one
is preparing waits for it and copies what it made. Entries no copy used for
14 days go by themselves; `devstack lane prune --older-than <age>` removes
them sooner. A copy never shares a file with the store: what a dev server
writes into its `node_modules` stays in its copy.

**A lane on a node** ([ADR-0063](adr/0063-a-lane-on-a-node-links-its-worktree-to-a-copy-from-the-local-store.md))
runs `prepare` there, and its worktree here still gets `link`: devstack
checks the worktree's inputs every 15 seconds and, when their key is new,
copies the entry of this machine's store into `.devstack/lane-<name>/linked/`
or, without one, runs `prepare` there once (with a copy of the worktree's
source) and keeps its outputs in the store; then it links the worktree
there, by the rules above. The worktree's hooks get what is built for this
machine (Windows here, Linux on the node). `devstack lane list`, `devstack
status` and the dashboard say per path `linked`, `linked (store)`,
`preparing`, `linked (stale)` or `not linked` with why. New inputs are
prepared in a second copy while the worktree keeps the one it has; the link
moves once that copy is whole, and stays where it was when its `prepare`
fails (`linked (stale)`, with why). A linked directory that lost most of
what `prepare` made (a reinstall in the worktree goes through the link into
the lane's copy) is prepared again: for a lane here when its service next
starts, with a notice, for a lane on a node at the next look. Without `outputs` it is not linked, and
says so. The links go when the lane stops on its node, moves or goes; the
copy stays for its next start.

**On a node** the member has a store of its own per repository: the lane's
container reads it (mounted read-only), and what a lane prepares there goes
into it through the lane's slot, taken in by the node within seconds, so
the next lane of the member with the same inputs, platform and lane image
copies it there instead of running `prepare`. The node keeps entries no
lane used for as long as it keeps a stopped lane, counts them with the
member's kept lanes, and lets them go first when the member is over its
room ([pool.md](pool.md)). A node of an older devstack has no store: its
lanes prepare in every copy.

A file with `outputs` or `version` should say `requires = "0.23.0"` in
`[stack]`.

### `[prepare] warm`: the store made ahead for a ref

```toml
[prepare]
warm = ["origin/main"]
```

([ADR-0065](adr/0065-the-store-is-warmed-for-a-ref-before-a-lane-needs-it.md))
The first lane after a lockfile change pays the whole `prepare`; with
`warm`, the main tree's daemon pays it ahead, in the background. It reads
each ref's commit every minute and never fetches: whoever fetches decides
when the ref moves. A new commit, unchanged for two minutes, is checked
out under `.devstack/warm/` as git checks it out (line endings and filters,
so the key is a checkout's), with an index of its own: your worktree, your
index and the list of worktrees stay as they are. First only each
service's `inputs`: when the store has their key, that is all. Otherwise
the whole ref is checked out there and `prepare` runs once, under the same
one-at-a-time lock as every `prepare` (a lane that needs the key meanwhile
waits and copies), and its `outputs` go into the store. Then the nodes this
repository's lanes ran on, while one of them is kept or runs there, get a
**warm lease**: a short lease of yours that runs only the `prepare` their
store lacks, without containers, and ends ([pool.md](pool.md)). A commit is
warmed once (also over a restart); a failure is a notice, retried at the
next commit. Each service whose `prepare` names `outputs` is warmed; a
`warm` without such a service is an error. A file with `warm` should say
`requires = "0.24.0"` in `[stack]`.

## `[lanes]`: other worktrees ([ADR-0024](adr/0024-a-lane-is-a-supervisor-in-the-main-trees-daemon.md), [ADR-0030](adr/0030-each-lane-has-its-own-infrastructure.md); on other machines [ADR-0025](adr/0025-a-lane-can-run-on-another-node.md), [ADR-0028](adr/0028-lane-images.md), [ADR-0029](adr/0029-source-sync-and-port-forwarding-for-remote-lanes.md), [ADR-0035](adr/0035-lanes-can-be-shared-with-the-pool.md), and [pool.md](pool.md))

```toml
[lanes]
port_step = 100   # the default: lane 1 runs api 5000 on 5100, lane 2 on 5200
# For lanes on another machine of the pool (ADR-0025, ADR-0028), one of:
image      = "registry.example/shop-lane:1"   # a Linux image with the stack's toolchains
dockerfile = "dev/lane.Dockerfile"            # or one the node builds from the lane's source
sync       = ["web/certs/*.pem"]              # ignored files such a lane needs all the same
share      = ["team:qa"]                      # whom such a lane is shared with by default (`*`: everyone); none: nobody
keep_data  = true                             # the default: such a lane keeps its data on its node for its next start there (ADR-0038)

[lanes.need]                                  # what a lane needs at least (ADR-0049): a floor, never an override
cpus   = 2
memory = "6G"                                 # sizes: 512M, 6G, 25GiB (powers of 1024); a bare number is bytes
disk   = "25G"                                # in all: images, source, dependencies, builds, volumes
gpus   = { count = 1, memory = "16G" }        # a lane in the pool goes only to a node that offers them
```

Without `image` or `dockerfile` a lane runs on this machine only: a start on
a node is refused before anything is leased, and the dashboard and
`devstack pool placement` say so.

`port_step` is 1-10000. `dockerfile` and `sync` stay inside the repository
(see "Names, paths, env files"); `sync` holds globs; `image`, if set, is
not empty. Two services whose ports differ by a multiple of `port_step`
(`api = 5000`, `web = 5100`, step 100) collide in a lane: the daemon skips
those lane numbers, and `devstack check` warns where that hits one of the
first three lanes.

On Windows a new lane also skips a number that moves one of its ports into a
TCP range Windows reserves (Hyper-V, WSL and Docker Desktop take them;
`netsh interface ipv4 show excludedportrange protocol=tcp` lists them, those
marked `*` can be opened and do not count). The ranges can change when
Windows restarts. A lane that started before keeps its number: `devstack up`
then refuses it before anything starts and names the service or container, the
port and the range. Give that one another base port in the worktree (a
container's in the `.env` its Compose files read, a service's as `port` in the
stack file), then `devstack down` and `devstack up`.

Every `git worktree` of the repository is a **lane** of the main tree's
daemon, the moment git creates it; the dashboard shows it under the stack,
named by its branch. `devstack up` in it starts it: its own build, its own
ports (moved by `port_step` times the lane's number), **its own containers**
([ADR-0030](adr/0030-each-lane-has-its-own-infrastructure.md)), no background
workers (`devstack up --workers` turns them on). Every devstack command in the
worktree acts on its lane, and so does an MCP server started there. An MCP
server stays in the tree it was started in: one started in the main working
tree acts on the main stack even after its client moved into a worktree (its
`up` then says so while lanes exist); `lane_start <lane>` starts that lane.

A lane runs with its worktree's own stack file, at the main one's path
(`devstack.toml`, or where `-f` names it below the repository). A branch
without one (older than devstack in the repository, or the file was never
committed) runs with the main working tree's, on a node of the pool too
([ADR-0055](adr/0055-a-lane-without-a-stack-file-says-so-and-can-be-given-one.md)).
The dashboard says so: the branch picker marks such a branch, and the lane's
page offers to copy the main tree's file into the worktree (to change for the
branch and commit with it), or a prompt for a coding agent that adapts it.

Worktrees are git's (or your tool's): devstack never creates or removes one,
and nothing of a lane runs inside its worktree. Builds run in the lane's
snapshot, and so do its dev servers, tools and hot-reload mode; the snapshot
follows the worktree within moments of a change (hot module replacement keeps
working), and `{repo}` is the snapshot for them. So `git worktree remove`
works while the lane runs, and the lane stops with it (with `prepare.link`,
stop the lane first: see `prepare`). Ignored files are not in the snapshot:
`prepare` installs what is missing.

- A lane's containers are a Compose project of their own,
  `<project>-<lane>`, from its worktree's Compose files, with an overlay
  devstack writes (`.devstack/lane-<name>/compose/<group>.yml`): host ports
  moved by the lane's offset (an `announced_ports` port inside the container
  too), no fixed `container_name`, fixed-name networks
  and volumes renamed `<name>-<lane>`. Its first start migrates and seeds its
  own data. `lane stop` removes its containers and keeps their volumes; a
  removed worktree takes them all. `{compose.<group>.project}` is the
  project as the tree runs it: a command's `docker compose -p` with it
  reaches the lane's containers in a lane (see `[commands]`).
- `share`: a lane on a node is private unless shared (ADR-0035): this is
  whom it is shared with until its owner says otherwise (`devstack lane
  share <lane> --with <id|tag|*>`, or the lane's share button). Members it
  is shared with see it in their dashboard and open its services (those
  with a `port`, and its Compose containers the dashboard links as a web
  page: a `urls` entry with `http`/`https`, or a published port without
  one; `urls = { db = "" }` keeps a container out) through its node, and
  view it read only: its state, logs and events (ADR-0040, never its
  environment); they do not control it. A group's `shared` containers are the main tree's and
  never shared.
- `need` ([ADR-0049](adr/0049-a-lanes-need-is-measured-disk-included.md)):
  what a lane needs **at least**. The pool places a lane by what the
  repository's lanes took where they ran (the most of each part over the
  last five runs, measured by the nodes), or, before any ran there, by what
  this machine estimates from the main tree; `need` raises either to what it
  says, it never lowers them. Every key is optional; `cpus` is above 0, a
  `gpus` table asks for `count` GPUs (1 if not given) with at least
  `memory` each. On a node the lane holds them alone, its container gets
  them, and its Compose services may ask for no other GPU: a service that
  asks for one in a lane without `gpus` is refused there
  ([ADR-0112](adr/0112-a-node-gives-a-lane-the-gpus-it-asked-for.md)). A lane on this machine checks its disk against what the
  main tree's snapshot, artifacts, logs and volumes take, not against
  `need`: it shares the images, and its worktree is there already. A file
  with `need` should say `requires = "0.17.0"` in `[stack]`.
- `sync`: a lane on another machine gets the worktree's files without the
  ignored ones, like a local lane's snapshot. What it needs all the same, a
  TLS certificate made for `localhost` by a local CA the browser trusts, say,
  is named here: globs relative to the repository, taken from the worktree
  or, where it has none, from the main tree. Without it, a dev server that
  makes its own certificate on the node makes one no browser here trusts.
- `[compose.<group>] shared = ["mailbox"]`: services a lane uses from the main
  tree instead of starting its own, for what holds nothing per lane (a
  telemetry dashboard, a fake SMTP server); reached by their published ports.
  **Deprecated since 0.33.0** ([ADR-0080](adr/0080-the-main-tree-answers-as-a-lane-shared-is-deprecated.md)):
  it works as before and `devstack check` says so; it goes with `version = 2`.
  It couples a lane to the main tree, reaches only native services (a lane's
  containers do not find it by name), behaves differently for a lane on a
  node (which runs its own), and lets the lanes' telemetry mix. Drop it: every
  lane then starts its own containers. To save memory, a profile leaves
  containers out (`skip`, see `[profiles.<name>]`).
- Before a lane starts, devstack checks that the machine has about the memory
  the main tree takes now and refuses otherwise (`devstack up --force` starts it
  anyway).
- `{lane}` and `{lane_suffix}` (empty in the main tree) are still there, e.g.
  for a name that shows up outside the stack; data needs them no longer.
- `singleton = true` (formerly `lanes = false`) keeps a service in the main working tree: a lane neither
  starts it nor waits for it (`after`), `devstack start` refuses it there, and
  the main tree's instance serves every lane. A command's `start`, `stop` or
  `restart` step on it is skipped in a lane, with a line in the run's log,
  so a command written for both trees does not fail there. It keeps its
  background workers while a lane holds the main slot, and `promote --lane`
  leaves it alone.
- A dev server runs in a lane only if it takes `{port}`, in its `run` or in
  its `env` (a Vite or Angular config that reads its port from a variable):
  otherwise its fixed port is the main tree's. In `env` only, it binds the
  lane's port itself (as with `proxy = false`); a `run` with `{port}` gets
  devstack's forward (ADR-0043).
- A dev server in a lane runs from the lane's copy, without the ignored
  files: one that needs `node_modules` needs `prepare` (`devstack check`
  warns about a dev server whose `cwd` has a `package.json` and no
  `prepare`). Without `prepare`, one that ends in a lane before it is
  ready says in its error that the copy lacks the ignored files.
- The main tree and every lane are on `localhost`, and browsers do not tell
  cookies apart by port: a login in a lane's frontend replaces the main
  tree's in the same browser. A cookie name with `{lane_suffix}` (in the
  service's `env`) keeps them apart; in a Compose service, with
  `${DEVSTACK_LANE_SUFFIX:-}` in its `environment` (above). Both hold for a
  lane on a node too, whose ports are on your `localhost` as well.
- `{service.<name>.url}` is `http://127.0.0.1:<port>`, while the dashboard
  links `http://localhost:<port>`: an Origin check (CORS, CSRF) built from
  the URL refuses a browser that came through the dashboard's link. Build
  the allowed origins from `{service.<name>.port}`, with both hosts.
- `devstack promote --lane <name>` lets a lane's services answer on the main
  ports (dev servers through a TCP forward); `--lane main` gives them back.
  The main ports are the fixed ports of `[services.*]` and of the
  containers `[compose.<group>] main_ports` names, but for their
  `announced_ports`; any other container's
  published port is Docker's and stays with the main tree's container, so a
  stack with nothing of either has nothing to move, and `promote --lane`
  refuses it.
- `devstack lane list`, with a column `DONE` per lane ([ADR-0118](adr/0118-lane-list-says-which-lanes-are-done.md)):
  `merged` or `squashed <sha>` when its work is on the base branch
  (`origin/HEAD` as last fetched, else `origin/main`, `main` or `master`)
  and nothing keeps it, with the commands that remove it in their order;
  `dirty`, `busy` (the lane runs, or a process has its folder or command
  line in the worktree), `open`, or `new` (no commit of its own yet).
  devstack removes nothing itself.
  `devstack lane start <name>` starts a lane from
  anywhere in the repository, as `devstack up` in its worktree does;
  `devstack lane stop <name>` stops a lane (its builds stay, the worktree
  too); `devstack lane reset <name>` throws a stopped lane's data away (its
  containers and volumes, here and on the nodes it ran on), so it starts
  fresh. In a lane's worktree, `start`, `stop` and `reset` take that lane
  without a name; `devstack lane prune [--older-than 7d] [--dry-run]` removes what
  lanes whose worktree is gone left behind, here and on the pool's nodes
  (ADR-0038); without a running daemon, only what they left here. With
  `--older-than`, also entries of the store of `prepare`
  that no copy used for as long (ADR-0062).

## Several stacks on one machine

Stacks of different repositories often give the same ports (5000, 4200,
5432). Nothing in the stack file is about that: a stack can run on one
machine moved by a **port shift**, which is that machine's own
([ADR-0082](adr/0082-the-ports-of-a-machine.md)).

- **Claims.** Every daemon writes the ports it claims into its stack's
  entry in the user's registry of stacks: the main slot's (its services'
  ports, its containers' host ports, its announced ports and the ports its
  `urls` name, after its shift) and the range of each lane it numbered.
  They stay when the stack stops: whoever was first keeps its ports. A new
  lane number avoids every other stack's claims too. A stack whose folder
  or stack file is gone claims nothing.
- **`devstack up` checks them** in the main working tree before the daemon
  starts. When a running stack claims one of its ports, it starts nothing,
  names that stack and its ports, and offers a shift; when only a stopped
  stack does, it warns and starts. `devstack doctor` lists every port two
  stacks share.
- **`devstack up --shift auto`** runs the stack moved by the lowest
  multiple of 1000 whose ports, and three lanes' above them, are free of
  every claim and of what runs on this machine; `--shift <n>` (a multiple
  of 1000) by that one; `--shift none` on the stack file's ports again.
  The shift sticks to the stack on this machine until `--shift none`, and
  `devstack status` and the stack's page show it (`shifted +1000`).
  `devstack status` and `devstack doctor` also say whether `--shift none`
  would start now. If it would not, they name the stack or program that
  holds which of the stack file's own ports, by the same check `up` makes.
  doctor makes that check at the stack's shift as well while the stack is
  down. A
  daemon that runs keeps its shift: `devstack down` first. The dashboard's
  *Start with shift* and the MCP `up` tool's `shift` do the same.
- **What moves:** everything a lane's offset moves. Each service's `port`
  (its proxy, a dev server's front, `{service.<name>.port}` and
  `{service.<name>.url}`), every host port the Compose files publish (a
  `main_ports` container's held port too), each announced port, inside the
  container as well (its `DEVSTACK_PORT_*` variable follows), the ports on
  this machine a group's `urls` name, and the lanes, whose offset is added
  to the shifted ports.
- **What stays:** the Compose project, container names, networks, volumes
  and their data: a shifted stack is the same stack on other ports. The
  stack file is not changed.
- **What does not follow:** a port written outside devstack's placeholders,
  in an app's own configuration file or a hard-coded URL, and bookmarks.
  Use `{service.<name>.port}`, `{service.<name>.url}` and
  `{compose.<group>.<service>.<port>.port}` where a port matters.

## `[commands.<name>]`: operations

```toml
[commands.reset-db]
description = "Drop the database, migrate, seed"
confirm     = "The local database will be dropped. Continue?"   # nothing runs without a yes
requires    = ["api"]                                           # enabled only while these are healthy
steps = [
  { stop = "api" },
  { exec = "docker compose -p {compose.app.project} exec -T db dropdb -U dev shop" },
  { run = "migrate" },                                          # a job service, to completion
  { start = "api" },
  { http = "POST {service.api.url}/dev/seed", headers = { "X-Dev" = "1" }, timeout = "60s" },
]
```

`description` and `steps` (at least one) are required; `requires` names
services. Each step has exactly one action: `exec` (with `cwd`, `timeout`),
`http` (`METHOD url`, METHOD one of `GET`, `POST`, `PUT`, `PATCH`, `DELETE`;
with `headers`, `body`, `timeout`), `start`, `stop`, `restart` or `run` (a
service of kind `job`). A key of another action (`cwd` on an `http` step,
`headers` on an `exec` step) is an error. `timeout` bounds an `exec` step too
(default: none; `http` 30 s); a run can be cancelled
(`POST /v1/runs/{id}/cancel`). `exec` runs in the repository, `cwd` relative
to it; in a lane in the lane's copy, never in its worktree, and `{repo}` is
that copy. Steps may use `{repo}`, `{lane}`, `{lane_suffix}`,
`{service.<name>.url}`, `{service.<name>.port}`, `{compose.…}` (the
published address of a Compose service's port, as for services, and
`{compose.<group>.project}`) and `${VAR}`; `{port}`, `{artifact}` and
`{is_main}` have no value in a command.

An `exec` line is run by the platform shell: `cmd /d /s /c` on Windows,
`sh -c` on Linux and macOS (as a service's `run` and `build`). devstack
expands the placeholders before the shell sees the line; everything else
is the shell's syntax, and that is not portable. Handing a variable to the
step's program, say the address a test suite runs against:

```toml
{ exec = 'E2E_URL={service.web.url} npx playwright test' }          # sh: Linux, macOS
{ exec = 'set "E2E_URL={service.web.url}" && npx playwright test' }  # cmd: Windows
```

Each line fails under the other shell. A file used on both needs no shell
syntax for it: a profile's `env` reaches every `exec` step
(`[profiles.<name>]`, below), or the step runs a script that takes
`{service.web.url}` as an argument (`node e2e/run.mjs {service.web.url}`).

Name a Compose project with `{compose.<group>.project}`, never literally:
the same command runs in a lane, whose containers are the project
`<project>-<lane>`. With `-p shop-dev` written out, the example above would
stop the lane's API and drop the **main tree's** database. `docker compose
-p <project> exec` finds a running project's containers without its files.
A file that uses `{compose.<group>.project}` should say `requires =
"0.20.0"` in `[stack]`. An `exec` step gets the `DEVSTACK_PORT_*` of every
group's `announced_ports` as the tree has them, so `docker compose -p
{compose.app.project} up -d media` in a lane keeps the moved port, and the
tree's `DEVSTACK_LANE` and `DEVSTACK_LANE_SUFFIX` (ADR-0064).
In a lane, a `start`, `stop` or `restart` step on a `singleton` service
is skipped (the main tree's instance serves the lane), with a line in the
run's log.

Commands run with
`devstack run <name>`, from the dashboard and through MCP (`run_command`). A
command with `confirm` runs from MCP only with `confirm: true`, which an agent
sends only after the user agreed.

## `[profiles.<name>]`: how a tree runs for a purpose ([ADR-0041](adr/0041-a-profile-says-how-a-lane-runs-for-a-purpose.md))

A lane, or the main tree, runs the stack as written for daily work: dev
servers that watch, no workers in a lane, the data the seed jobs made once.
A profile is a named overlay chosen when a tree starts, for another purpose:
an acceptance run of a given commit, say.

```toml
[profiles.acceptance]
description = "the end-to-end suite on a build"
workers   = true                         # background workers in a lane (as --workers)
data      = "fresh"                      # the tree's own volumes go first: seeded anew
autostart = ["api", "web", "worker"]     # these start, instead of each service's autostart
env       = { BASE_URL = "{service.web.url}", JOBS_URL = "{compose.app.scheduler.4000}" }
command   = "e2e"                        # `up --profile acceptance --run` runs it once ready
need      = { memory = "8G" }            # a lane with it needs at least this, over [lanes.need] (ADR-0049)

[profiles.acceptance.services.web]
kind   = "static"                        # a build served as files instead of a dev server
build  = "npm run build -- --configuration e2e"
output = "dist/web/browser"
forward = { "/api" = "{service.api.url}" }   # the relative /api the dev server's proxy served

[profiles.lite]
description = "daily work without the heavy containers"
skip      = ["compose.search", "compose.app.cache", "worker"]   # a group, a container, a service
```

```sh
devstack up --profile acceptance [--run]              # in a worktree: its lane
devstack lane start <lane> --profile acceptance --run  # from the main tree
```

- **What it may set:** `workers`, `data` (`keep`, the default, or
  `fresh`), `env` (for every service and every command's `exec` steps, with
  the placeholders a command has: no `{port}`, `{artifact}` or
  `{is_main}`), `autostart`, `skip` (below), `limits` (below), `command` (one of `[commands]`), `need` (as
  `[lanes.need]`, each part the larger of the two; a lane with the profile
  is measured on its own, its runs are the profile's), and
  per service `kind`, `build`, `output`, `run`, `stop`, `spa`, `forward`,
  `cwd`, `health` and `env`. A service it does not name runs as the file says. Its `env` is
  added to every service's, a service's own `env` in the profile on top;
  a service's `forward` in the profile adds to its own.
  `watch`, `port` and the other keys stay as the file says.
- **`skip`** ([ADR-0058](adr/0058-a-profile-can-leave-out-containers-and-services.md))
  leaves out what the profile does not need: a container
  (`compose.<group>.<service>`, one of the group's `services`), every
  container of a group (`compose.<group>`), or a service (as `autostart =
  false`; a name in `autostart` too is an error). A skipped container does
  not start with the tree, and one an earlier start left running is
  stopped. It stays part of the stack: `devstack start
  compose.app.cache` starts it on demand, and a port `main_ports` holds
  for it stays held and refuses connections while it is down. A service
  that starts and needs a skipped container's address (a `{compose.…}`
  placeholder in its `run`, `env`, `workers.env`, `ensure_dirs` or `forward`, the
  profile's `env` included, or a `rewrite_hosts` entry) is an error, since
  its start would fail: skip it too, or keep the container. One that only
  waits for it (`after`) starts without waiting. On a node a skipped
  container is not created, so it cannot be started there later in that
  run. A file with `skip` should say `requires = "0.21.0"` in `[stack]`.
- **`extends`** (#661) builds a profile on others, so domain profiles do
  not repeat a base's `skip` list and `env`:

  ```toml
  [profiles.lite]
  skip = ["compose.search", "compose.app.scanner", "mailer"]
  env  = { SEARCH_ENABLED = "false" }

  [profiles.search]
  extends = "lite"                 # or a list: ["lite", "debug"]
  unskip  = ["compose.search"]     # takes back what `lite` skips
  env     = { SEARCH_ENABLED = "true" }
  ```

  The bases are applied left to right, the profile's own keys last. A
  single value (`description`, `workers`, `data`, `command`, `autostart`,
  each part of `need`, each key of a service in `services`) is the last one
  given; `env`, a service's `env` and its `forward` merge key by key, the
  later value winning; `skip` is the union of all, less `unskip`. An
  `unskip` entry must be in an inherited `skip`, not in the profile's own;
  `compose.<group>.<service>` also takes one container out of an inherited
  `compose.<group>`, the group's others stay skipped. A profile that gives a
  service another `kind` takes none of the base's `run`, `stop`, `build`,
  `output`, `spa`, `forward` and `health` for it, only `cwd` and `env`.
  A base is a profile like any other and can be chosen itself; a name that
  is no profile and profiles that extend each other in a circle are errors.
  `devstack check` checks each profile as the stack its whole chain makes.
  A file with `extends` or `unskip` should say `requires = "0.56.0"`.
- **`limits`** (#666) caps single containers, where `need` is only a floor
  for placement: for a comparison under equal conditions (two engines for
  the same application, each with the budget of its production host).

  ```toml
  [profiles.load-a.limits]
  "compose.app.sql" = { cpus = 4, memory = "8G" }

  [profiles.load-b.limits]
  "compose.app.pg" = { cpus = 4, memory = "8G" }
  ```

  A key names one container the group starts (`compose.<group>.<service>`);
  `cpus` is a number of cores, at least 0.01, `memory` a size as in `need`,
  at least `6M` (Docker's least), and at least one of the two; more cores
  than the machine has Docker refuses at the start. The tree's start gives
  the container Compose's `deploy.resources.limits` in an overlay of its
  own, after the other files; of the files' own limits only the one the
  profile replaces goes (`mem_limit` for `memory`, `cpus` for `cpus`). A
  lane on a node has the node's limit per container too, and the tighter
  one holds. The overlay follows the profile the tree runs with now, also
  for a single container's restart; a changed limit takes effect when the
  container is created again (the tree's next start). `extends` takes a
  base's `limits` entry by entry, a profile's own entry for a container
  replaces the base's. A limit on a container the profile skips, or that a
  lane takes from the main tree (`shared`), caps nothing. `devstack top`
  and the dashboard's usage show the profile's limit beside what the
  container uses (a node's tighter one is not shown). A file with `limits`
  should say `requires = "0.56.0"`.
- **Another `kind` drops what only the old one takes:** a dev server made
  `static` loses its `run` and `stop` (unless the profile gives them), `rebuild` and
  `restart_on`; a `devserver` or `tool` loses `build` and `output`; `spa`
  and `forward` stay with `static` only, `hot_reload` with `service`, `timeout` with
  `job`; a `job` or `tool` loses `health` and `proxy`. What the profile sets
  itself comes on top.
- **Its name** uses letters, digits, `-` and `_`; `description` is optional,
  shown where a profile is chosen.
- **Checked like the rest of the file:** each profile's result must be a
  valid stack (a `static` needs `build`, `output` and `port`); a service, a
  command or a key that is not there is an error.
- **A tree runs with it until it stops.** `status`, `lane list` and the
  dashboard show it; a start without `--profile` runs without one. The main
  tree takes it with its own start too, not with the daemon's: while it runs,
  another profile needs `devstack down` in it first (the lanes keep running),
  and `data = "fresh"` there needs `--yes` (its data usually matters). The
  dashboard's start card of the lane `main` offers the profiles as a lane's
  does.
- A lane takes its profiles from its own worktree's stack file, so a branch
  can bring one. On a node, `fresh` empties its slot's volumes (ADR-0038).
- A file with `[profiles]` should say `requires = "0.11.0"` in `[stack]`.

## `[environments.<name>]`: where a pushed commit is deployed

> `devstack deploy to <env>` deploys a pushed commit to an environment
> declared here, through a deploy target a pool grants
> ([pool.md](pool.md#deploy-targets),
> [ADR-0128](adr/0128-a-pushed-commit-is-deployed-through-a-deploy-target-the-pool-calls.md)).
> What of this table a target honours is the target's: one that reads the
> commit (a control plane) uses all of it; the reference target
> (`devstack node deploy-target`) runs a command and holds by its own file.

```toml
[environments.staging]
files           = ["deploy/compose.yml"]   # the deployment's Compose files, no dev overlay
keep            = ["db"]                   # stays across deploys; never runs twice
entry           = "web:8080"               # what the target's proxy switches to a new deployment
health          = { http = "/health", timeout = "60s" }   # on entry's port
hold_if_changed = ["db/migrations/**"]     # such a commit waits for a person

[environments.production]
project = "shop-production"                # default: <stack name>-<environment>
files   = ["deploy/compose.yml"]
confirm = true                             # every deploy waits for a person
```

An environment says **what** runs when a pushed commit is deployed there,
never **where** or **who**: which target serves it, who may deploy, from
which branch, and its secrets are the pool's and the target's. The file names
no host, token or grant, so a public repository can carry it, and a branch
that changes the table cannot give itself a deploy. Where the deployment is
built (the repository's own CI, a build worker) and how it is isolated is the
target's: it reads this table from the commit it deploys, and may run less
than it asks, never more.

- `files` (required): the Compose files the deployment runs, relative to the
  repository. The dev overlay does not belong here: what runs is what the
  deployment files describe.
- `services`: the services started; empty starts every service of the files.
- `keep`: services that stay across deploys (a database, a broker). They are
  started once and never twice; a deploy replaces every other service.
- `entry`: `service:port`, the container port the environment's address goes
  to. A new deployment starts beside the running one and the target's proxy
  switches to it once it is healthy. Without `entry` the new deployment
  replaces the running containers once it is built, with a short gap. It is
  not in `keep`.
- `health`: what the switch waits for, on `entry`'s port (`http`, `timeout`,
  `insecure_tls` as for a service). Without it the Compose files' health
  checks decide.
- `confirm`: every deploy waits for a person's confirmation in the CLI or the
  dashboard. A coding agent cannot give it.
- `hold_if_changed`: globs relative to the repository. A commit that differs
  from the running one in a matching file (a migration) waits for a person's
  confirmation, as a held candidate does
  ([ADR-0013](adr/0013-schema-changes-hold-promotion.md)).
- `project`: the Compose project on the target. Default: the stack's name and
  the environment's, in lowercase letters, digits, `_` and `-`. Two
  environments of a file cannot share one.

Nothing in the table expands: no placeholders, no `${VAR}`. The target reads
the values as they are. A file with `[environments]` should say
`requires = "0.59.0"`; `devstack check` warns while it does not.

## `[groups.<name>]`: views

```toml
[groups.app]
label   = "Application"
order   = 1
members = ["api", "web", "compose.app.db", "command.seed"]
```

Labels for the dashboard and `devstack status`, not dependencies: a member may
be in several groups, and members of no group appear under "Other".
`label` defaults to the group's key; groups without `order` follow those
with one, alphabetically. `devstack start|stop|restart <group>` and the
group's buttons in the dashboard act on every member, its containers too
(a lane leaves the main tree's `shared` ones alone); `restart --rebuild`
builds its services again even for inputs built before.
`members` is required, not empty, lists each member once, and names what
exists (a `compose.<group>.<service>` member is a service its group starts).

## `[agents]`: what devstack writes for coding agents

```toml
[agents]
skills = [".claude/skills", ".agents/skills"]   # default: [".claude/skills"]
```

`skills` names the folders `devstack skills install` writes the generated
agent skills to, relative to the stack file. The skills are local to the
working tree ([ADR-0079](adr/0079-skills-local-to-a-working-tree.md)):
each folder holds a `.gitignore` that ignores it, so they are not
committed; the hub writes them, for the agents switched on on its Skills
page, into those agents' folders, whatever this key names. Claude Code reads
`.claude/skills` only, Codex `.agents/skills` only; Copilot, Cursor,
Gemini CLI, OpenCode, Amp and Windsurf read `.agents/skills`, most of them
`.claude/skills` too, and then find each skill twice: name both only when
the repository's agents need both. `devstack init` fills it in from what the
repository shows (`.claude/` or `CLAUDE.md`; `AGENTS.md`, `.agents/`,
`.codex/`, `.cursor/`, `.gemini/` and the like). Each folder must stay
inside the repository and be named once; the list must not be empty.

A generated skill (its marker line says so) is also looked for in the other
agents' folders (`.github/skills`, `.cursor/skills`, `.gemini/skills`, ...),
and `skills install` refreshes it there. The hub keeps the generated skills
current on its own, so no command reports them as outdated
([ADR-0087](adr/0087-the-generated-skills-are-the-hubs-no-tool-reports-them-outdated.md));
`devstack skills check` fails on a generated skill git still tracks, which
the hub leaves alone, and prints the `git rm -r --cached` that takes it out.
A skill the project wrote itself is never touched.

## Placeholders

| Placeholder | Value |
| --- | --- |
| `{repo}` | absolute path of the lane's source root |
| `{artifact}` | artifact directory of the build being started |
| `{port}` | port of the instance being started (an internal one behind the proxy) |
| `{is_main}` | `true` in the main slot, `false` in a candidate and in a lane without the main slot |
| `{lane}` | the lane's name, `main` in the main working tree; in a lane on a node the lane's name as you call it, as on your machine |
| `{lane_suffix}` | empty in the main working tree, `_<lane>` in a lane (on a node too): `app{lane_suffix}` keeps the main tree's name |
| `{bind}` | the address a native service listens on so the containers of its tree reach it (see "A container calls a native service"): `127.0.0.1` on Windows and macOS, the Docker bridge's gateway on Linux (`127.0.0.1` behind devstack's proxy), `0.0.0.0` in a lane on a node. `ASPNETCORE_URLS = "http://{bind}:{port}"`. Since 0.57.0 |
| `{service.<name>.url}` | URL of that service's main slot (`http(s)://127.0.0.1:<port>`) |
| `{service.<name>.port}` | that service's port |
| `{service.<name>.public_url}` | its public link's stable address with a named tunnel (`https://{service}-{lane}-{stack}.<domain>`, see "Public links"), else as `{service.<name>.url}` |
| `{compose.<group>.project}` | the group's Compose project as this tree runs it: `project` in the main working tree, `<project>-<lane>` in a lane, on a node the project the node runs for the lane (for `docker compose -p` in a command; a `shared` service stays in the main tree's) |
| `{compose.<group>.<service>.<port>}` | where a container port is published, as a URL (`http://127.0.0.1:15432`) |
| `{compose.<group>.<service>.<port>.host}`, `.port`, `.address` | its host (`127.0.0.1`), its port (`15432`), or both (`127.0.0.1:15432`), for connection strings: `Server={compose.app.sql.1433.host},{compose.app.sql.1433.port}`, `Host=…host;Port=…port`. In a lane: the lane's own container, or the main tree's for a `shared` one |
| `${VAR}`, `${VAR:-default}` | from the env files and the process environment; placeholders inside a default are resolved too |

`{{` and `}}` are literal braces, inside a `${VAR:-default}` too (where a
single `}` ends the default). Durations: `500ms`, `30s`, `5m`, `1h` (a bare
number is seconds).

Where they have a value: `{port}` only in a service with a `port`,
`{artifact}` only in a service with `build` (not in `hot_reload.run`),
`{service.<name>.…}` only for a service with a `port`, `{compose.…}` only
for a service its group starts (`{compose.<group>.project}`: for a group
the file has). `build` and `output` take `{repo}` and
`${VAR}` only (every lane shares the artifact); commands (their `exec`, an
`exec` step's `cwd` included) no `{port}`, `{artifact}`, `{is_main}` or
`{bind}`; a
service's `cwd`, `prepare.run`, `prepare.cwd` and `hot_reload.cwd` none at
all.
