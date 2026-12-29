# The pool: lanes on other machines

A **pool** is a group of machines that run lanes for each other. A worktree
on your laptop can run on the team's build server instead: build, services
and its own containers there, its ports forwarded to your machine as if it
ran locally. One machine runs the **coordinator**: it admits members, issues
their certificates and places lanes. Machines that run lanes run a **node
agent**. Data never goes through the coordinator, only between your machine
and the node.

Decisions behind it: [ADR-0025](adr/0025-a-lane-can-run-on-another-node.md)
to [ADR-0037](adr/0037-telemetry-goes-to-the-pools-collector-with-consent.md).

- [Set up a coordinator](#set-up-a-coordinator)
- [Join a pool](#join-a-pool)
- [Run a node](#run-a-node)
- [Run a lane on a node](#run-a-lane-on-a-node)
- [Share a lane](#share-a-lane)
- [Administer](#administer): roles, tags, what a node runs
- [Several pools](#several-pools)
- [Capacity and telemetry](#capacity-and-telemetry)
- [Versions in a pool](#versions-in-a-pool)
- [Reference](#reference): files, environment

## Set up a coordinator

On a machine every member reaches (a server in the office network, say):

```sh
devstack node init --address 10.0.0.5 --address build.example.internal
devstack node serve --listen 10.0.0.5:4260
devstack node fingerprint        # what members pass to `devstack join`
```

`init` creates the pool's certificate authority and a server certificate for
the addresses members use; `serve` runs the coordinator in the foreground
(as a service in practice: a container or a systemd unit). Its directory
(`--dir`, `DEVSTACK_COORDINATOR_DIR`, default devstack's per-user state)
holds the CA key: back it up, and keep it private. Losing it means every
member joins again; no lane data is lost.

The first member you approve as admin (`devstack node members approve <id>
--admin`, on the coordinator) administers the pool from the dashboard from
then on.

Anyone who reaches the coordinator's port may ask to join. It takes ten
requests a minute per address, a request of normal size, and at most 64
waiting for an admin at once.

## Join a pool

On your machine, with the coordinator's address and fingerprint (an admin
copies the full command from the dashboard's pool area):

```sh
devstack join https://10.0.0.5:4260 --fingerprint <64 hex digits>
```

It waits until an admin approves the request (Ctrl-C stops waiting, or
`--no-wait` asks and returns; `devstack join` again picks it up). With
`--name` the machine shows under another name than its host name, with
`--telemetry` it agrees to send the pool telemetry ([below](#capacity-and-telemetry)).
The dashboard's **Pool** area does the same with a
form. `devstack pool` then lists the machines, what each offers, and which
lanes run where.

### The coordinator's address

When the coordinator moves (its IP changed), or when you also want to reach
it from outside its network (over a VPN), change where this machine looks
for it. Membership, key and approval stay, and it works while the
coordinator does not answer at the old address:

```sh
devstack pool address                                   # shows the addresses, the one in use marked
devstack pool address https://10.0.0.9:4260             # it moved
devstack pool address https://10.0.0.5:4260 https://100.64.0.5:4260   # the office's, and the VPN's
```

The dashboard does the same under **Pool → Overview → Coordinator →
Change**. The list replaces the one there was, eight at most, the preferred
address first. devstack asks them all and uses the first that answers, keeps
to it, and asks again when it stops answering (and every five minutes while
it is not the first). A write goes to another address only when none of it
was sent.

Whatever the address, the coordinator proves itself with a certificate of
the pool's CA for the name this machine joined at, so its certificate need
not name the new address. A new address where something else answers is
refused; one where nothing answers now is kept, and said. A devstack before
0.63.0 uses the first address only, and checks the certificate for that one.

A machine that **joins** checks the certificate for the address it is given,
so it joins at one of the addresses `devstack node init --address` named.

The nodes have addresses of their own: a lane's data goes to its node
directly. For lanes over the VPN the node must be reached there too
([`--api`](#run-a-node), more than once; the share switch does it by itself).

### What a member runs

A member that only asks for lanes needs nothing else. A machine runs other
members' lanes only with a node agent, which an admin grants. The **share
switch** (the sidebar, **Pool → This machine**) runs one
([ADR-0113](adr/0113-the-share-switch-runs-the-node-agent.md)); a server
runs it by hand ([below](#run-a-node)). The hub reports the machine (online,
what it has, its devstack) and offers nothing itself. While a node agent of
the same membership runs, the hub does not report for that pool and the
agent reports the machine: the agent holds `node/lock` in the membership's
folder while it runs
([#170](https://github.com/nuetzliches/devstack/issues/170)), and the hub
knows the agent it runs itself.

### The share switch

Switching it on opens a setup dialog: what sharing does, then the WSL
distribution and the caps with what the agent needs checked before the
switch goes on (`POST /hub/pool/share/check`), each missing piece with the
command that sets it up, then the start; an admin can grant the machine as
a node in the same step. The switch turns green only while the agent runs
and the machine is granted; amber, with a link back into the dialog, while
something is missing.

On, the hub runs the node agent for the current pool and starts it again
when it ends (after a failed start, a minute later); the switch, its caps,
the WSL distribution and the port are kept in `node-host.json` beside the
membership. The agent offers half of what is free, never more than the caps;
it listens on port 4261 (`port` in the switch) on every address, and
requesters reach it at the address this machine reaches the coordinator
from; with several [addresses of the
coordinator](#the-coordinators-address), at its address toward each. It looks these up when it
starts the agent: when the VPN connected later, turn the switch off and on. Until an admin grants the machine as a node, the switch says it waits
for one. Turned off while other members' lanes run here, the agent takes no
new lanes (`devstack node agent --no-new-lanes`) and ends once the last one
did; their owners stop them, or an admin ends the lease.

- **Linux:** the agent runs inside the hub, with Docker of the user who runs
  it. An agent started by hand for the same membership wins: the switch
  says so and starts none.
- **Windows:** lanes are Linux containers, so the agent runs in a WSL2
  distribution you name: one with Docker Engine of its own, not Docker
  Desktop's (turn Desktop's WSL integration off for it), with
  `networkingMode=mirrored` in `.wslconfig`, and devstack of the same
  version installed as root, without a hub of its own
  (`DEVSTACK_NO_HUB_INTEGRATION=1`: with mirrored networking the hub on
  Windows answers on its port). The hub copies the machine's membership into
  it (`/var/lib/devstack-node/<pool>`, root only: one member per machine)
  and runs `wsl.exe -d <distro> -u root --exec sh -c 'exec devstack node agent
  --membership …'` (with `~/.local/bin`, where `install.sh` puts devstack, on
  `PATH`). It never sets the distribution up: it checks it (the networking mode,
  the engine, devstack's version, an NVIDIA GPU and the container toolkit,
  the Hyper-V firewall rule `devstack-node` for the port) and shows what is
  missing with the command for it, and a prompt a coding agent can work
  through. What needs an elevated shell stays with you:

  ```powershell
  New-NetFirewallHyperVRule -Name devstack-node -DisplayName "devstack node agent" `
    -Direction Inbound -VMCreatorId '{40E0AC32-46A5-438A-A0B2-2B479E8F2E90}' `
    -Protocol TCP -LocalPorts 4261
  ```

  `.wslconfig`'s `memory=` caps the whole distribution, so what the agent
  offers stays below it.
- **macOS:** not yet.

Lanes of other members on your machine always show: a banner below the
dashboard's top bar (it can be hidden until a lane comes or goes), a tile in
the sidebar, and **This machine** in the pool area, with whose lane
it is, its repository, since when and what it reserved. A lane that starts
running here also notifies the desktop (`guest_lane`,
[ADR-0045](adr/0045-the-hub-notifies-the-desktop.md)). The hub reads them from
the pool's leases after each share report.

## Run a node

A machine that runs lanes for others, typically a server, runs the node
agent. It needs Linux with Docker (lanes run in containers; a Windows
machine runs it in WSL2 through the [share switch](#the-share-switch)) and
must have joined the pool:

```sh
devstack join https://10.0.0.5:4260 --fingerprint <fp> --name build-server
devstack node members node build-server on      # an admin, on the coordinator
devstack node agent --listen 10.0.0.7:4261 --dedicated --max-cpus 12 --max-memory-gib 48
```

A machine runs the pool's lanes only once an admin granted it (`devstack node
members node <id> on`, or `off` to take it back): until then the coordinator
ignores the API its agent reports, places nothing there, and the agent says
why; so does the share switch. The admins see such a machine under **Admin**
in the pool area as asking to run lanes, with what it offers and a button
to grant it, counted in the pool's badge and marked in **Machines**; their
hub notifies the desktop when one starts asking (`machine_asks`,
[ADR-0116](adr/0116-admins-see-a-machine-that-asks-to-run-lanes.md)). Where
another member looks like the same machine (the same address, or the same
name with a suffix such as `-wsl`), the request says so, so the right one
gets the grant.

- `--no-new-lanes`: take no new lanes; those running go on. The share
  switch turned off while others' lanes run uses it.
- `--membership <dir>`: the membership's folder instead of this machine's
  for `--pool`; the share switch on Windows runs the agent in WSL with a copy
  of the machine's.

- `--dedicated`: a server its owner never reclaims. The pool shows it as a
  server, and only a lane on such a node may take the main ports.
- `--max-cpus`, `--max-memory-gib`: caps on what its lanes take together;
  below them, half of what is free right now, or the part its policy says
  (`share_percent`).
- `--max-gpus`: the most GPUs its lanes hold together; `0` offers none. A
  GPU a process on the machine uses (more than a quarter of its memory) is
  never offered.
- `--api https://host:port`: where requesters reach it, when `--listen` is
  every address (`0.0.0.0:4261`). Give it again for each further network it
  is reached in (`--api https://10.0.0.7:4261 --api
  https://100.64.0.7:4261`), the preferred one first: a requester uses the
  first that answers. The coordinator and the requester need 0.63.0 for the
  further ones; older ones know the first.
- `--pool <name>`: the pool it serves (one agent per pool, see [Several
  pools](#several-pools)).
- In a container, give it the Docker socket, mount its directory at the same
  path as on the host (Docker resolves the lanes' mounts there), and set
  `DEVSTACK_NODE_CONTAINER` to its container name: it joins each lane's
  network to reach the lane.
- `policy.json` in its state (`node/` beside its membership): what this
  node lets run on it, in the form of an admin's policy (below), for a
  server deployed as code. It holds on top of the admin's: both must admit
  a lane, the smaller limits and the stricter network win. Beyond an
  admin's fields it takes `keep_lanes_hours` and `keep_lanes_gib`: how long
  and how much of stopped lanes it keeps (ADR-0038), and `warm`: `false`
  refuses warm leases (ADR-0065), which an admin's policy can say too.
  `lease_grace_minutes`, in either policy (the smaller wins), says how long
  a lease lives without a renewal: an hour on a dedicated node, 15 minutes
  on another by default. A lane survives that long when its requester's
  machine restarts, sleeps or loses the network, and its daemon follows it
  again when it starts; for as long, a requester that never comes back
  holds the lane's CPU, memory and disk on the node. Ending the lease in
  the pool area frees them at once. A lane whose start there was cut off
  (its daemon ended before the start was over) is not followed: the next
  daemon releases its lease (#563), and `devstack up` starts it again.
  `devstack up --on` says the grace once at the start. **A long job on a
  node** (a test suite of hours, a training run) runs only while its
  requester renews the lease: a laptop that sleeps, shuts down or loses the
  network for longer than the grace ends the lane, job and all, and its
  data is kept only by the node's rules for a stopped lane. Keep the
  requester awake and its daemon running for as long as the job runs, or
  ask the node's owner for a longer `lease_grace_minutes`.
  Two leases do not wait for their
  grace (#565): one whose lane container no longer runs (stopped by hand,
  exited, removed) ends within half a minute, as an expired one does, so
  the lane can start again at once; a warm lease lives at most 3 minutes
  without a renewal. `"public_links": true` (here only; an
  admin cannot set it for the node) lets the node carry its lanes' public
  links itself, through a tunnel of the pool: see [Public links through the
  pool](#public-links-through-the-pool). Read when the agent starts.
- Docker's networks: each lane takes one or more (its own, one per Compose
  project, and its groups' fixed-name ones). With Docker's default address
  pools an engine has about 30 bridge networks in all, which a host that
  runs other services too fills quickly; a lane then fails with "this
  node's Docker has no network address left". Give the engine smaller
  networks in `/etc/docker/daemon.json` and restart it (every container on
  the host restarts with it):

  ```json
  { "default-address-pools": [{ "base": "10.200.0.0/16", "size": 24 }] }
  ```

  That is 256 networks of 254 addresses each; choose a `base` no network
  of yours uses.
- The agent removes what a lane left behind: lane containers no lease
  holds when it starts, and every ten minutes the Compose projects of a
  lane whose slot is gone (its volumes stay), only its own (they ran under
  its slots).
- It reads each lane's Compose model in a throwaway `docker:cli` container
  (`DEVSTACK_NODE_COMPOSE_IMAGE` names another image with `docker
  compose`), pulled once.

The stack must say what a lane runs in on Linux:

```toml
[lanes]
image      = "registry.example/shop-lane:1"   # a Linux image with the stack's toolchains
# or
dockerfile = "dev/lane.Dockerfile"            # the node builds it from the lane's source
sync       = ["web/certs/*.pem"]              # files git ignores that such a lane needs
```

## Run a lane on a node

In a worktree:

```sh
devstack up --on build-server     # that node
devstack up --on pool             # the coordinator picks: warm first, then free capacity (below)
devstack up --on pool --gpus 1    # only a node with a free GPU (`1:12G`: with 12 GiB or more), ADR-0114
```

A lane starts on this machine unless told otherwise. A machine may start
its lanes elsewhere by default
([ADR-0025](adr/0025-a-lane-can-run-on-another-node.md), amended
2026-10-21); that is the user's consent to send worktrees there without
being asked each time, so it is set by hand, never by joining:

```sh
devstack pool default-on pool          # or a pool's name, a node, <pool>:<node>; or the pool area
devstack pool default-on local         # back to this machine
devstack pool placement <lane>         # where it could go: each node's load, the coordinator's order and why
devstack pool placement <lane> --profile face   # as it would start with that profile (its need, GPUs included)
```

`devstack up` in a worktree, `devstack lane start` and an agent's `up` and
`lane_start` without `--on`/`on` use it; `--on local` keeps one lane here.

With `pool` the coordinator places the lane
([ADR-0026](adr/0026-placement-by-the-requester-admission-by-the-node.md)
point 3): of the granted, online, sharing nodes that are not paused, admit
the lane by their policy, run a devstack of the same pool protocol, offer
what the lane needs, have the disk it needs there with 5 GiB to spare, and
offer the GPUs it asks for, it takes, among those with room to spare (half as much again as the need), one that keeps
this lane's data (a start from its mirror, builds and volumes), then one the
repository ran on (its images and builds are there); otherwise, and among
equals, the one with the most free capacity for the need (the lower of free
memory and free CPU, each over the need). The lease says why, in the lane's
start and in `daemon.log` (`remote_lane_placed`); the dashboard shows the
order and the reasons beside the nodes to start on.

**A lane starting on a node** holds its need off the node's offer for three
minutes after the node admitted it, while its use is measured too. A start
that no node takes only for that **waits** rather than be refused: when a
node would take it once the lanes starting there have settled, the start
shows a `settle` phase ("waiting for build-box: a lane is starting there
(9.0 CPU and 4096 MiB held, about 120 s)") and is placed as soon as a node
takes it, leases that waited longer first. It waits at most a minute past
the node's estimate, five minutes in all; past that, or once no node would
take it even then, it is refused as before, and `--on local` starts it here.
A warm lease does not wait, nor does a requester or node of an earlier
release. `devstack pool placement` says beside such a node how long its
starting lanes hold the room.

**What a lane needs**
([ADR-0049](adr/0049-a-lanes-need-is-measured-disk-included.md)): CPU,
memory, disk and GPUs. A node measures each lane it runs: the peak of its
memory, of its CPU averaged over a minute (at most half of the most the node
offers its lanes, its share of its cores capped by `--max-cpus`: a build
takes what is free, [ADR-0066](adr/0066-a-measured-cpu-need-is-capped-at-half-of-what-its-node-gives-lanes.md)),
of its slot (mirror, caches,
builds, volumes) and of the images its containers run, and reports it with
its report; a run counts once its lane ran for three minutes. The
coordinator keeps the last five runs of each repository and profile
(`footprints.json` in its directory), and a lane's need is the most each
part took in them. A run that left the last five stays out while its lane
runs on, though its node still reports it. Before any ran in the pool, the requester's estimate
from its main tree stands for them: the most its services, builds and
containers each took over the last ten minutes, and as disk its tree
(without `.git` and its state), its snapshot, artifacts, logs and volumes,
and its Compose images; with nothing running, 0.5 CPU, 1 GiB and 10 GiB of
disk. `[lanes.need]` and the profile's `need` in the stack file raise each
part to what they say, measured or not; the placement preview (`devstack
pool placement`, the MCP `placement`, the dashboard) holds the same floor,
since 0.62.0 for CPU, memory and disk as well as GPUs, so a node it shows as
able to take a lane is one the lease takes
([ADR-0114](adr/0114-a-start-in-the-pool-can-ask-for-gpus.md) addendum
2026-12-22; a coordinator before 0.62.0 holds it for GPUs only). The lease says the need and where it came from, in
the lane's start and in `daemon.log` (`remote_lane_need`). Of its memory it
names the builds' part (`builds`, [ADR-0119](adr/0119-a-lanes-memory-counts-what-it-owns-and-names-its-builds.md)):
the compilers and the build servers that stay warm after a build, the most
of them the lane's daemon measured (a node asks it, since it sees the lane as
one container). The part is said, not added, and a node before 0.54.0 sends
none.

The need is a peak, its build included, and decides only whether a start
fits the room free now: running lanes count by what they use. Besides it a
node measures a run's steady use, the 95th percentile of its CPU and memory
once the lane is up, and the coordinator keeps the most of the last five.
The dashboard and `devstack pool placement` show both ("starts with up to
8.7 CPU and 7.2 GB, its build included, then runs on about 0.8 CPU and
2.1 GB"); admission never uses the steady use
([ADR-0075](adr/0075-a-lanes-steady-use-is-measured-and-shown-never-admitted-by.md)).

Disk counts per node: one that keeps this lane's data needs nothing more,
one the repository ran on (its images are there) the lane's own part, any
other both. A node reports what a new lane can take of its disk
(`disk_room`): what is free, and what its kept lanes no lease uses take,
less what its running lanes are still expected to write; it removes kept
lanes, the least recently used first, before a lane that needs their room
starts. A node short of disk (less than 5 GiB free) says so with every
renewal of its leases; the lane goes on, and its requester logs
`remote_lane_disk`.

devstack leases the lane, syncs the worktree to the node (by content, only
what changed: a change within two seconds of saving, and everything compared
every 30 s besides), starts it there and forwards its ports to your machine:
`localhost:<port>` reaches it as if it ran locally, its containers' ports too.
A container port published as UDP (`53/udp`, a game's voice port) is
relayed too ([ADR-0056](adr/0056-a-lane-on-a-node-relays-its-udp-ports-through-a-tunnel-per-session.md)):
a datagram to `localhost:<port>` reaches it, each client through a tunnel of its own,
which ends after 60 s without a datagram. Nothing is held while the container
starts: a datagram before it answers is lost, as on a network, and the
client's next one tries again. A datagram crosses whole, up to 64 KiB; the
container sees it come from the lane daemon, one source port per client.
A node older than 0.20.0 relays no UDP: the lane's page, its container's row
and `devstack lane list` say so ("UDP port 5353 is not forwarded to this
machine (the node … runs devstack 0.19.0, which forwards TCP only …)"); update
devstack on the node, or keep such a lane local. Ports of another protocol
(SCTP) are not forwarded (#192).
A port the server tells its clients (`[compose.<group>] announced_ports`,
[ADR-0057](adr/0057-a-port-a-container-announces-moves-inside-it-too.md)) moves inside the container on the
node as it does locally: the node's agent gives Compose
`DEVSTACK_PORT_<SERVICE>_<PORT>` with the files' port plus the lane's offset,
the container listens there, and your machine forwards and relays that same
number, so a client that follows what the server announces (an ICE
candidate on `127.0.0.1:7981`) reaches the lane's server. The agent's
Compose calls get the lane's `DEVSTACK_LANE` and `DEVSTACK_LANE_SUFFIX` as
well ([ADR-0064](adr/0064-every-compose-call-is-told-the-lane-it-runs-for.md)),
with the lane's name as you call it, as a local lane's do; so do its
native services' `{lane}`, `{lane_suffix}` and `DEVSTACK_LANE`, though the
lane's daemon there runs as a main tree (ADR-0064's addendum). A login
cookie named with `{lane_suffix}` stays apart from your main tree's.
The dashboard shows where each lane runs, its start step by step, and offers
**Start here / on a node / in the pool** for a lane that is not started.

**Its daemon starts first.** The node checks the lane's Compose files, pulls
and builds their images, creates its containers and starts the lane
container; the lane runs once its daemon answers, and its page opens. Its
containers then come up under it, a compose group at a time, as a local
lane's do: the page shows them created, starting, healthy, and its services
start once their infrastructure is up. A container that does not get
healthy within 300 s shows as such, with its output, and its group's error
(Compose's reason) instead of a failed start.

**Its containers** are the lane's own, on the node, in its Compose project
`<project>-<lane slot>` (they never touch the main tree's). From the worktree
you control them as a local lane's: `devstack restart app.web` (also
`compose.app.web`, or `web` when one compose group starts it), `start` and
`stop` the same, `devstack restart <group>` with its container members, `devstack
logs web`, and the dashboard's container page. The lane container has no
Docker: the node's agent does it, for the lane's owner only, and only for a
service the group lists in `services` (`stop` for any container of the
lane's project). A node older than this machine's devstack says so instead
(`409`: update devstack on the node).

**A container with a `build` section** is built again on the node, as on
your machine: `restart` builds its image first (with Docker's build cache),
`devstack restart app.web --rebuild` and the dashboard's **Rebuild** build it
without the cache, a group's rebuild builds its built containers, and then
the container is created anew; a failed build leaves the running one as it
was and says why. The node reads the lane's Compose files again for that and
checks them as at the lane's start (what it refuses below), and builds the
same way: without a network unless the node's is `lan`, without privileges,
under the image name it gave the member. What it builds is a copy of the
build context it checked, made beside the lane's files and removed once
built (at the lane's start too): a context that is a symlink, a Dockerfile
or `.dockerignore` that is one, or a context of more than 2 GiB or 200,000
entries is refused (the copy takes the whole context; `.dockerignore` does
not make it smaller), and a symlink inside a context stays a link. The
developer's machine counts the same before it goes there (#685, ADR-0127):
`devstack check --compose` warns when a group's contexts are over a node's
limits and notes when they are at four fifths of one, and `devstack up --on`
refuses such a lane before the lease, with the node's words. Both count the
contexts as they are on that machine, build outputs and `node_modules`
included (a lane builds them on the node too), and need Docker there; without
it the node is the first to say. A build
is not held to the lane's limits (neither is the first), and a lane builds
one image at a time; the image a build replaced is removed. A
`rebuild` needs a node of devstack 0.57.0 or later; an older one refuses it.
A container's `restart_on` works through the node too: the lane's daemon
leaves the wish in the lane's `.devstack/node-restarts/`, the node takes it
within about 5 s (at most one round of them every 30 s per lane; a change
within that waits for the next), restarts (and builds) that container if it
is one of the lane's own, and the lane's events say how it went. A group still starting
holds such wishes until it is up. A change to a group's Compose project or
its networks needs a restart of the lane.

**A file the node cannot write** (a directory in the lane's copy that its
code made another user's) does not hold up the others: the rest is synced,
the lane's trouble in the dashboard names the file, `remote_lane_sync_failed`
goes to `devstack logs --daemon` (and the pool's telemetry, with consent),
and the file is tried again with the next change or the next full
comparison.

**What goes to the node:** every file of the worktree git does not ignore,
tracked or not (an untracked `.env` that git does not ignore goes too), and
the ignored files `[lanes] sync` names, from the worktree or else the main
tree. The node's owner can read them. Placing a lane on a node means trusting
its owner with that; keep a lane local whose secrets must not leave your
machine ([SECURITY.md](../SECURITY.md#the-pools-trust-model)).

```sh
devstack lane list                      # RUNS ON: local, build-server, customer:gpu-box
devstack lane move login-fix --to local # a cold start there, takes over once ready
devstack promote --lane login-fix       # its services answer on the main ports (dedicated nodes only)
devstack promote --lane main            # back to the main working tree
```

A lane's containers reach its native services at
`${DEVSTACK_SERVICES_HOST}:${DEVSTACK_SERVICE_<NAME>_PORT}`, the lane
container's name and the lane's port
([stack-file.md](stack-file.md#a-container-calls-a-native-service)). There
`{bind}` is `0.0.0.0`: a native service that takes it listens on every
interface of the lane container, so every container on the lane's networks
reaches it. No other lane does: each lane's networks are its own, and the
lane container publishes nothing on the node's host.

What a lane's Compose files may ask of a node is less than on your machine:
the node runs them on its own Docker engine. It refuses, naming each, a
service that is privileged, adds capabilities or devices (GPUs with the
`nvidia` driver excepted, limited to the lane's: see GPUs below), asks for
devices by annotation (`cdi.k8s.io/…`, `nvidia.com/…`) or sets a `runtime`
other than `runc`, shares a namespace of the host (`pid`, `ipc`,
`network_mode: host`, ...), sets `userns_mode`, `cgroup_parent`,
`security_opt`, `sysctls`, `oom_kill_disable` or a negative `oom_score_adj`,
uses `use_api_socket` or a `provider`, logs through a driver other than
`json-file` or `local`, runs a privileged `post_start`/`pre_stop` hook, or
mounts, builds from or reads an env file outside the lane's files; a build
with `tags` (the node names the images it builds), `cache_to` or a local
`cache_from`; a secret or config from `environment` (the node's own);
external volumes, volumes with `driver_opts`, external networks the stack
file does not list under `[compose.<group>] networks`, network drivers other
than `bridge`, and, on an `internet` or `none` node, subnets or IPv6 of its
own. A service key the node does not know yet is refused too, by name. Only
what the lane starts is checked: the services `[compose.<group>] services`
names, what they depend on, and the networks, volumes and secrets those
(and their builds) use; a Compose file shared with production may hold other
services (a socket-mounting admin tool, a reverse proxy) that the lane never
starts. Compose files, env files, `extends` and `include` are read from the
lane's files only, and the sync never follows a link out of them.

The node runs what it checked, not the lane's files again: it writes the
checked model beside the lane's copy, where the lane cannot write, and
Compose takes it from there. Its bind mounts of the lane's files become
mounts of one volume bound to the lane's copy, each at its path as a
`subpath` (Docker refuses a link out of a volume, at every start of the
container); its secrets' and configs' files are copied. A variable a service
or build leaves without a value (`environment: [NAME]`) stays unset: nothing
of the node's environment reaches a lane, and Compose on the node runs with
only what Docker needs (`PATH`, `HOME`, `DOCKER_*`). While a lane starts,
the node takes no sync for it (`409`; the lane's own start syncs before),
until its daemon answers: its containers start after that from what the
node checked and built, and Compose builds nothing then (the lane runs by
that time, and its files are its own to change). A later restart or rebuild
of a built container checks the lane's files anew before it builds (above).
Before it checks, it stops whatever of the lane still runs; `devstack lane
stop`, the end of a lease and the removal of a member remove every container
of the lane's Compose projects, whatever its files say by then.

Images are not the member's alone: an image a lane pulls (`[lanes] image`,
a service's `image:`) is pulled with the node's registry credentials, and
any lane on the node can then run it by its name. Only images the node
builds for a member (`[lanes] dockerfile`, a Compose `build`) have names
other lanes cannot tell. Keep a private image off a shared node, or give the
node no credentials for it.

Every container of the lane gets
the node's limits and a process limit; the lane container drops every
capability. What a member uploads is kept per member, at most 8 GiB: the
end of a lease keeps it, so the same lane started again sends only what
changed ([ADR-0038](adr/0038-a-lanes-data-outlives-its-lease.md)). The
node removes what no lease of the member needs once the 8 GiB would be
exceeded (never what was uploaded in the last ten minutes), and all of a
member's files once the coordinator no longer lists the member.

This confines what a lane asks for, not the engine it runs on: the lanes of
all members share the node's kernel and Docker engine, and a container escape
is not contained. Running the pool's lanes on a machine trusts the members
who place them that far; that is why an admin grants which machines are
nodes.

A lane on a node keeps its data there when it stops
([ADR-0038](adr/0038-a-lanes-data-outlives-its-lease.md)): its mirror, its
builds, its toolchain caches and its containers' volumes stay in a slot of
that node, for the member, repository and lane, so the next start of the
lane there syncs only what changed, builds warm and finds its databases.
The node keeps a stopped lane a week if it is dedicated, a day otherwise
(`keep_lanes_hours` in its policy), and at most 20 GiB of one member's kept
lanes, mirrors, builds and volumes together (`keep_lanes_gib`; the least
recently used goes first); it removes them at once when the pool no longer
lists the member. The member's most recently stopped lane there is kept over
that cap as long as its slot is not larger than the disk need its lease was
admitted with (the stack file's `[lanes.need] disk` at least; the node made
that room at its start): the cap takes the member's older kept lanes first,
and it only beyond its need. It still goes when its time is over or a lane
starting there needs the disk
([ADR-0133](adr/0133-a-lanes-last-kept-data-outlasts-the-cap-and-its-loss-is-said.md)).
A slot an agent before this change kept has no need noted: no exemption. A
kept lane the node removed by its own rule (its time, the cap, a lane's
room, an admin's prune) is remembered with when and why, as long as the node
keeps a stopped lane (at most 256, in `kept-gone.json`); the lane's next
start there says "starts from nothing: its kept data on <node> went at
<time> (<reason>)" instead of starting silently, and the lane shows the
notice `kept_data_gone` while it runs. `devstack pool placement` names a
kept lane's size and until when it is kept, and a node that keeps less of a
member's stopped lanes than the lane's disk need; `devstack up --on` warns
at the start when the lane's disk need is above what its node keeps. A stack with `[prepare] warm` (ADR-0065) asks the nodes
its lanes ran on for a **warm lease** after the ref moved: placed and
admitted like a lane, on the ref's checkout as its mirror (its slot is the
ref's, `warm--<ref>`), its container runs only the `prepare` the member's
store there lacks, starts no container of the stack, and the lease ends
when it is done. A node before 0.24.0 is not asked (it would start a whole
lane); a node whose policy says `warm = false` refuses it. A member's store on a node also keeps its builds' artifacts (keyed by the
build id and the lane image): the member's next lane with the same inputs
copies them instead of building (ADR-0062 addendum). A member's store of what `prepare` makes
([ADR-0062](adr/0062-what-prepare-makes-is-kept-in-a-store-per-machine-and-repository-keyed-by-its-inputs.md)),
one per repository on the node, counts with its kept lanes: an entry no lane
used for as long as a stopped lane is kept goes, and over the room the
store's least recently used entries go before a kept lane does. A lane's
container reads the store read-only; what it adds waits in its slot until
the node takes it in. The node reports what its stores take beside its kept
lanes; the dashboard's pool view shows both. The images Compose built for a lane go with its slot, and
the lane images built from `[lanes] dockerfile` with the member, or when the
node has less than 10 GiB free. A node takes no lane without the disk it
needs there and 5 GiB to spare (see "What a lane needs"). A stack with `[lanes]
keep_data = false` keeps nothing. `devstack lane reset <lane>` throws a
stopped lane's data away, here and on the nodes it ran on;
`devstack lane prune [--older-than 7d]` removes what this repository's
gone lanes left (both ask the node with `DELETE /v1/slots`). A move to another node is a cold start
there: data never moves between nodes. It runs without background workers unless it holds the
main ports, or was started with `devstack up --workers` (or a
profile with `workers = true`), as a lane here; a node before 0.26.0 does
not take `--workers`, and `up` warns. When its lease ends (an admin ends it, the node goes away for
longer than a lease lives), the main working tree takes the main ports back
by itself.

## Share a lane

A lane on a node is private. Its owner shares it with members (by id or tag)
or everyone in the pool:

```sh
devstack lane share login-fix --with team:qa    # or --with '*'; without --with: nobody again
```

or with the lane's **share** button in the dashboard; `[lanes] share = [...]`
in the stack file sets the default. Members it is shared with see it under
**Shared with you** (in the sidebar listed as your stacks are, and in the
pool area) and open its services:

```sh
devstack pool shared
devstack open login-fix web                     # connects the lane, then the browser
devstack pool connect login-fix                 # every service it shares forwarded here
devstack pool disconnect login-fix              # the forwards close, the ports are free again
```

Nothing of a shared lane is forwarded to your machine until you **connect**
to it ([ADR-0053](adr/0053-whoever-a-lane-is-shared-with-connects-to-it.md)):
in its header (*Connect*), in the pool area, or by opening one of its
services. Connecting forwards every service it shares at once, each on the
port its owner has it on if that is free here (so a front end that calls its
API on `localhost` works), else on another one, which the header names.
*Disconnect* closes them, connections in flight too, and the ports are free
for your own stack again. In the sidebar a shared lane you are not connected
to is dimmed. A connection is to the lane, not to one run of it
([ADR-0085](adr/0085-a-connection-to-a-shared-lane-outlasts-its-restarts.md)):
its owner starting it again, the coordinator restarting, or your hub
updating, it is connected again by itself, on the same ports where they are
free. A lane missing from the pool's list keeps its ports for two minutes;
past that they close, and come back when the lane does. It ends when you
disconnect, or when its owner stops sharing it with you while it runs.

Its owner sharing a lane that has no service to open gets an error, not a
lane that looks shared and is not: the stack declares no service with an
`http` or `https` port, and the main tree's Compose files publish none.

Its services are those with a `port` and the Compose containers the dashboard
links as a web page (a `urls` entry with `http`/`https`, or a published port
without an entry); `urls = { db = "" }` in `[compose.<group>]` keeps a
container out, a database, say. The node
checks every connection against the coordinator, so unsharing holds from the
next one.

They also **view** it ([ADR-0040](adr/0040-a-shared-lane-can-be-watched-like-ones-own.md),
amended 2026-10-20): a click on it opens the same pages as one's own lane,
read only. A click on a service's or container's link there opens the
forward to it as `devstack open` does, the link's path kept. They see its
state, its services' and containers' logs, its
events, its command runs and its usage, never its environment, and change
nothing: no restart, no stop. Logs show what the services print: share a
lane only where that is fine. The node asks the coordinator at least every
5 seconds whether a viewer still may. (Up to 0.11.1 viewing was a separate
grant, `--view`; it is gone, sharing includes viewing.)

## Administer

Admins do this in the dashboard's pool area (a machine's page under
*Machines*, the requests under *Admin*), or on the coordinator:

```sh
devstack node members                           # who asked, who is in
devstack node members approve <id> [--admin]
devstack node members role <id> admin|member    # the last admin stays one
devstack node members remove <id>
devstack node members tags <id> team:backend customer:acme
devstack node members node <id> on|off          # whether the pool runs lanes there
devstack node members policy build-server --allow team:backend --repo shop \
    --memory-headroom 2 --max-cpus 8 --share-percent 80 --network internet
```

`devstack node members policy <node>` without options prints the node's
policy; with any option it **replaces** the whole policy: what the command
does not name goes back to its default (no `--allow` or `--repo` limit,
no memory or CPU limit, `--network lan`): repeat every option the node
should keep. `--clear` removes the policy.

A node's **policy** (ADR-0033): who may run lanes there (member ids or
tags), which repositories (`[stack] name`; a guard against mistakes, not
against a member who lies), a memory limit (the lane's expected need times
the headroom, at least 2 GiB), a CPU limit per lane, both on every container
of the lane, what of its free CPU and memory it offers (`--share-percent`,
1 to 100; default 50: a dedicated server nobody works on can offer more),
and its network:

| `--network` | A lane there reaches |
|---|---|
| `lan` (default) | the internet and the local network |
| `internet` | the internet, not the local network and not the node itself (iptables rules per lane, IPv4; the lane's networks have no IPv6) |
| `none` | only its own containers (`internal` networks and the same rules) |

On an `internet` or `none` node, the lane's images (`[lanes] dockerfile`,
Compose `build`) are built without a network: `RUN` steps that download
need a `lan` node, or a prebuilt `[lanes] image`.

A lane is taken to need at least 0.25 CPU and 256 MiB, whatever it asks
for, and its GPUs are GPUs the node has free.

**GPUs** ([ADR-0112](adr/0112-a-node-gives-a-lane-the-gpus-it-asked-for.md)):
a lane that asks for GPUs (`[lanes.need] gpus`) holds that many of the
node's, the first free ones with the memory it asks for, for as long as its
lease lives (in the node's `leases.json`: a restart of the agent keeps it);
no other lane gets them. Its container gets exactly those (`docker run
--gpus device=…`), so its native services see them, and a Compose service
that asks for a GPU (`gpus`, or a `deploy.resources.reservations.devices`
entry with the `nvidia` driver) gets those too: `count: n` the first n,
`all` every one, `device_ids` only ids among them. A lane that holds no GPU
may ask for none: the start says to set `[lanes.need] gpus`. A warm lease
holds none. What a node offers of its GPUs
([ADR-0115](adr/0115-a-machine-keeps-its-gpus-and-a-lane-shows-its-own.md)):
at most `--max-gpus` held and offered together (the share switch's GPU
cap; `0` keeps them all for the owner, not set: every one), and none whose
memory is more than a quarter used by processes on the machine (its owner
works on it). The node reports each GPU as free, held by a lane, in use on
the machine, or not offered; the pool area shows which, and the lane's
usage shows its GPUs' load and memory, measured by the node and written
into the lane's file with its containers. The node needs `nvidia-smi` and the
NVIDIA Container Toolkit. A GPU reaches a lane only this way: `runtime:
nvidia` is refused, and every container of the lane (its own included)
is told exactly its GPUs, or none, in `NVIDIA_VISIBLE_DEVICES`, whatever
its image says. Set `accept-nvidia-visible-devices-envvar-when-unprivileged
= false` in the toolkit's `/etc/nvidia-container-runtime/config.toml` too:
then the variable alone gives no container a GPU.

The coordinator places by the policy and the node admits by it, and by
its own `policy.json`. An admin can
also pause a node (no new lanes) and end a lease; every change is in the
admin log.

Removing a member (`devstack node members remove <id>`) revokes it: nodes
take the member list from the coordinator and refuse who is not on it. While
the coordinator does not answer, a node trusts its last list for at most an
hour; after that it refuses every member, renewals included, until the
coordinator is back.

## Grow by provisioned nodes

A pool can rent machines for the hours it needs more than its members
have (ADR-0051): a lane placed by the pool (`--on pool`) that no node can
take makes a machine, which enrols itself as a node, is filled with the
lanes that come after it, and is given back once idle.

```sh
devstack node serve --listen 10.0.0.5:4260 --provisioner https://provisioner.internal:8443
devstack node members provision <id> on         # who may cause it: it costs money
devstack node provisioning --max-nodes 3 --idle-minutes 30
devstack node provisioning --per repo           # a machine runs one repository's lanes
devstack node provisioning --confirm admin      # each machine waits for an admin
devstack node confirm <node>                    # compare machine and address first
devstack node give-back <node>                  # by hand; its lanes go with it
devstack pool provisioned off                   # a member: my lanes stay off them
```

**The provisioner** is an HTTP service of your own that holds the cloud
provider's credentials; the coordinator never does. devstack ships none:
it is the contract below, and a mock to try it. It is a root of trust like
the coordinator's host: whoever runs it, or holds the provider account
behind it, can read every lane on its machines, their environment files
included. A member who does not accept that runs `devstack pool
provisioned off`; a lane on a provisioned node says so when it starts.

**When.** Only for a lane the pool places, of a member an admin allowed
(`members provision <id> on`, off by default), that does not keep its
lanes off provisioned nodes, within the caps (`--max-nodes`, default 2;
`--max-cpus`, `--max-memory-gib` of all of them together), and never for a
warm lease or a named node. A machine on its way that holds the lane too
is waited for instead of making another. Otherwise the start is refused as
before, with the reason added.

**The wait.** The requester's start shows a `provision` phase ("the
provisioner makes machine m-3; it enrols from 203.0.113.7"), for at most
the provisioner's estimate (between 60 s and 10 min). Past it, or if the
machine is given back meanwhile, the start fails and the machine is
deleted. A requester of an earlier release is refused as before rather
than told to wait.

**Enrolment.** With each request the coordinator sends a single-use token,
good for the wait. The machine runs `devstack join <coordinator>
--fingerprint <fp> --enrol <token>` and `devstack node agent --dedicated`;
it is then an approved member and a granted, dedicated node at once,
marked provisioned (and, with `--per repo`, bound to the repository by its
policy). The coordinator takes the enrolment only from the address the
provisioner named for the machine. A second use of the token, or one from
another address, is an **alarm**: the node enrolled with it is revoked,
the machine deleted, and the dashboard's pool area, `devstack node
provisioning` and the coordinator's log show both addresses (the admin log
too, when a node had enrolled). With `--confirm admin` a machine takes no lease until an
admin confirms it (the start waits for that within its limit).

**Placement** fills provisioned nodes: after the members' own nodes of the
same rank (warm, then free), the provisioned node with the least free
capacity that takes the lane comes first, so the others empty. A running
machine is never resized, a lane never moved: one long-lived lane keeps its
machine.

**Giving back.** A provisioned node without a lease for the pool's idle
time (`--idle-minutes`, default 30) is revoked and its machine deleted;
nothing of its lanes is kept elsewhere. A deletion that fails is retried
every 15 s; the machine stays listed, with the error, until the provisioner
confirms it. Not built yet: dropping one stopped lane's kept data after the
idle time while other lanes still run on the machine.

### The provisioner's API

The coordinator calls it with `Authorization: Bearer <token>` (from
`DEVSTACK_PROVISIONER_TOKEN`, else `provisioner.token` in the
coordinator's directory; none without either). JSON throughout.

| Call | Body | Answer |
|---|---|---|
| `POST /machines` | `{request, need: {cpus, memory, disk_repo?, disk_lane?, gpus?}, repo?, devstack: {version, protocol}, enrol: {coordinator, fingerprint, token, expires_in, command}}` | `{accepted: true, machine, address, size: {cpus, memory}, estimate}` (seconds), or `{accepted: false, reason}` |
| `DELETE /machines/{machine}` | | `2xx`, or `404` (gone already) |
| `POST /events` | `{kind, request, machine, at, size?, lease?: {id, member, repo, lane, need, began, ended?}}` | `2xx` |

- `machine` is the provider's id, `address` the public IP address the
  machine enrols from (required: a machine without one is deleted
  unused), `size` what it holds (choose one that holds several such lanes),
  `memory` in bytes, times in unix seconds.
- The machine runs `enrol.command` (or `devstack join enrol.coordinator
  --fingerprint enrol.fingerprint --enrol enrol.token`), then `devstack node
  agent --listen <its address>:<port> --dedicated`, with a devstack of the
  same pool protocol as `devstack` (`version` is the coordinator's).
- `kind`: `node_ready` (enrolled, with its size), `lease_begun`,
  `lease_ended` (a lease on it, with member, repository, lane and need),
  `node_returned` (deleted). They are all devstack says about cost; it
  counts no money. An event the provisioner does not take is not sent
  again.

### Try it without a cloud

A mock provisioner comes with devstack (hidden from `--help`). Its
"machines" are this one: each runs `--exec` with the enrolment in its
environment (`DEVSTACK_ENROL_COMMAND`, `DEVSTACK_ENROL_COORDINATOR`,
`DEVSTACK_ENROL_FINGERPRINT`, `DEVSTACK_ENROL_TOKEN`, `DEVSTACK_MACHINE`),
or, without `--exec`, prints the line to enrol one by hand.

```sh
devstack node mock-provisioner --listen 127.0.0.1:4270 --cpus 8 --memory-gib 16 \
    --exec 'DEVSTACK_POOL_DIR=/tmp/$DEVSTACK_MACHINE $DEVSTACK_ENROL_COMMAND'
devstack node serve --listen 127.0.0.1:4260 --provisioner http://127.0.0.1:4270
```

It names `127.0.0.1` as each machine's address (`--address` another, to
see the alarm), can refuse (`--refuse <reason>`), fail deletions
(`--fail-deletes 2`) and expect a token (`--token`); it prints each event
and deletion. The tests in `crates/devstack-node/tests/provision.rs` use
the same mock (`devstack_node::provision::mock`).

## Deploy targets

Decided in [ADR-0128](adr/0128-a-pushed-commit-is-deployed-through-a-deploy-target-the-pool-calls.md).
A stack's page in the dashboard has a *Deploy* card; the pool's *Admin* tab
lists the targets.

```sh
devstack pool targets set shop-target.json   # an admin: the target and its grants
devstack deploy status                       # what you may deploy where, the last deployments
devstack deploy to staging                   # this tree's pushed HEAD; follows its log
devstack deploy confirm d7                   # a held one, by a person on a terminal
devstack deploy rollback production          # the one before the live one
```

`devstack deploy` finds the target by the tree's remote (the one its branch
tracks): a target serves `owner/name`, the last two parts of that URL's
path. It deploys HEAD only when the remote has it, as this clone last saw it
(devstack never fetches): a branch without an upstream, or with commits the
upstream lacks, is refused, and changes not committed are not deployed. The
environment must be one the stack file declares. With several targets for
the repository, `--target` (or `--pool`) picks one. `confirm` asks on a
terminal and nowhere else, and no MCP tool confirms: a held deployment is a
person's to let go. The MCP tools are `deploy`, `deploy_status`,
`deploy_logs` and `rollback`.

A pool can deploy a pushed commit to an environment (`staging`,
`production`) through a **deploy target**: an HTTP service whoever hosts
the environments runs (a control plane, or an adapter in front of an
existing deploy pipeline). devstack carries the request; the target
builds, checks and runs. The stack file says what an environment runs
(`[environments.<name>]`, [stack-file.md](stack-file.md)); the pool says
who may deploy where; the target decides where the deployment is built and
how it is isolated, and may run less than the stack file asks, never more.

- **A target is a root of trust**, as the provisioner is: whoever runs it
  decides what runs in its environments. The coordinator calls it with a
  bearer token it keeps; members never hold the hosting's credentials.
- **It serves one repository** (`owner/name`) and the environments it
  names.
- **Grants, off by default:** each names members (an id, a tag, or `*`),
  environments of the target (or `*`) and branch patterns (`main`,
  `release/*`; `*` matches any text). Without a grant a member does not
  see the target at all.
- **Only a pushed commit:** a member names the full commit id and the
  branch it is on. The target resolves both from a source it trusts
  itself (its own access to the repository, or an image built from that
  commit) and never takes a tree or an image from the member.
- **A deployment moves as a candidate does:** `queued`, `building`,
  `starting`, `held` (waits for a person: `confirm = true`, a change
  `hold_if_changed` names), `live`, `failed`, and `replaced` once a later
  one is live. Only a member who may deploy that branch there confirms a
  held one. A rollback puts an earlier deployment back: any member granted
  the environment may ask for one.
- **Audited:** every deploy, confirmation and rollback, and every change of
  a target or its grants, is in the audit log (`deploy`, `deploy-confirm`,
  `deploy-rollback`, `deploy-target`, `deploy-target-remove`).
- **Live:** the event stream's `deploy` part changes for a member when a
  target granted to them, or its grants, changes, and when the coordinator
  carries a deploy, confirmation or rollback to one. A deployment's further
  states are the target's: the dashboard asks for them every few seconds,
  and only while one is under way.

An admin names a target, its grants included, with `POST
/v1/admin/deploy-targets` (a change without `token` keeps the one set,
`""` takes it away; `GET` shows it only as `true`):

```json
{
  "name": "shop",
  "url": "https://deploy.example.com/v1",
  "token": "…",
  "repository": "acme/shop",
  "environments": ["staging", "production"],
  "grants": [
    { "who": ["team:dev"], "environments": ["staging"], "refs": ["*"] },
    { "who": ["ops"], "environments": ["*"], "refs": ["main", "release/*"] }
  ]
}
```

`url` is `https://`, or `http://` on the coordinator's own loopback (an
adapter beside it). Members use `GET /v1/deploy` (what is granted to them),
`POST /v1/deploy/{target}` (`{environment, commit, ref}`),
`GET /v1/deploy/{target}/deployments?environment=`,
`GET …/deployments/{id}`, `GET …/deployments/{id}/log?offset=`,
`POST …/deployments/{id}/confirm` and `POST /v1/deploy/{target}/rollback`
(`{environment, to?}`). A target that cannot be reached, or refuses the
coordinator's token, answers the member `502`; a refusal of its own
(`4xx`) arrives as `409` with its text.

### The deploy target's API

The coordinator calls it with `Authorization: Bearer <token>`, paths
relative to its `url`, JSON throughout, times in unix seconds.

| Call | Body | Answer |
|---|---|---|
| `POST /deployments` | `{repository, environment, commit, ref, requested_by: {id, name}}` | a deployment |
| `GET /deployments?environment=` | | the environment's deployments, newest first |
| `GET /deployments/{id}` | | a deployment |
| `GET /deployments/{id}/log?offset=` | | `{text, offset, done}`: the log from `offset` (bytes), where the next part starts, and whether more comes |
| `POST /deployments/{id}/confirm` | `{confirmed_by: {id, name}}` | the deployment, going on |
| `POST /rollbacks` | `{repository, environment, to?, requested_by}` | the new deployment; without `to` the one before the live one |

A deployment is `{id, environment, commit, ref, state, reason?,
requested_by, confirmed_by?, rollback_of?, created, updated}`; `state` as
above, `reason` why it is `held` or `failed`. `id` uses letters, digits,
`-`, `_` and `.`. A target refuses what it will not do with a `4xx` and a
sentence the member reads: a commit not on the branch, no image for it, a
deployment that is not held.

The tests in `crates/devstack-node/tests/deploy.rs` use a mock target
(`devstack_node::deploy::mock`): it records every call, holds the
environments it is told to, and checks the token. `devstack node
mock-target --listen 127.0.0.1:4280 [--token] [--hold production]` serves
the same, to try `devstack deploy` on one machine.

### A deploy target in front of your pipeline

`devstack node deploy-target --config target.toml` is a deploy target for a
pipeline that already exists. It is no hosting agent: per environment it
runs **your** command and reports what it prints and how it ends.

```toml
listen     = "127.0.0.1:4280"     # beside the coordinator, or behind a TLS proxy
token_file = "token"              # the bearer token the coordinator sends
repository = "acme/shop"          # the one repository it deploys
# state_dir = "state"             # its deployments and logs; default beside this file

[environments.staging]
deploy = ["./deploy.sh"]          # a program with a path is this file's folder's

[environments.production]
deploy  = ["./deploy.sh"]
confirm = true                    # every deploy waits for a member's confirmation
```

- The command runs in this file's folder (`cwd` to change it) with
  `DEVSTACK_DEPLOY_ID`, `_COMMIT`, `_REF`, `_ENVIRONMENT`, `_REPOSITORY`,
  `_REQUESTED_BY` and, for a rollback, `_ROLLBACK_OF`. Exit 0 is `live`;
  anything else `failed`, with the exit status as the reason. What it
  prints is the deployment's log. The values are plain: a branch is
  letters, digits and `. _ - + / @` (the pool refuses others), a name
  letters, digits, space and `. _ -`. Quote them in your script all the
  same, and never pass one to `eval`.
- Deployments of an environment run one after the other, in the order they
  came; a held one is let go once, however many confirm it at the same
  time.
- **It must resolve the commit itself**: pull the image your CI built and
  tagged with that commit, or check it out from your own clone. Never trust
  more than the id.
- One deployment per environment at a time; later ones wait, `queued`. A
  rollback runs the same command with the earlier commit and waits for
  nobody.
- Its deployments are kept in `state/deployments.json`, the logs in
  `state/logs/`; one that ran while it stopped is `failed` on the next
  start.
- Without `token_file` it serves only on a loopback address.
- It reads nothing of the repository: the stack file's `confirm`,
  `hold_if_changed`, `keep`, `entry` and `health` are for a target that
  reads the commit (a control plane); here `confirm` in this file holds,
  and your command decides the rest.

An admin then names it in the pool with its URL and the same token
(`devstack pool targets set`), and grants it.

## MCP upstreams for the members

A pool can name the MCP servers its members work with
([ADR-0069](adr/0069-devstack-mcp-can-carry-the-tools-of-upstream-mcp-servers.md),
option B): name, URL, prefix, tool allowlist and how each logs in. Never a
user's credential, and never a command: an entry is a URL over `https://`, so
an admin cannot run anything on a member's machine.

```sh
devstack pool upstreams add tracker https://mcp.example.com/mcp      # OAuth by default
devstack pool upstreams add wiki https://wiki.example.com/mcp --login token --allow search,get_page
devstack pool upstreams add github https://api.githubcopilot.com/mcp/ \
  --client-id <id> --client-secret <secret> --scope repo,read:org      # an OAuth app of the pool's
devstack pool upstreams add timetrack https://time.example.com/mcp --exclusive   # only through devstack
devstack pool upstreams remove wiki
devstack pool upstreams                                              # the list, for any member
```

`--login` is `oauth` (each member's hub logs in, in the browser; `--client-id`
where the server registers no clients itself, `--scope` for what the login
asks for), `token` (each member gives their hub one) or `none`.

Some servers want a client secret even with PKCE: GitHub does, for its OAuth
apps and GitHub apps alike. For those, register an app for desktop clients
(GitHub: an OAuth app with the callback URL
`http://127.0.0.1/oauth/upstream/callback`; GitHub takes any port on a
loopback address) and give its id and secret. Such a secret is not
confidential by nature (RFC 8252 §8.5; the `gh` CLI ships its own): members'
hubs get it with the list and send it only to the token endpoint, while the
dashboard, `devstack pool upstreams` and the audit log only say that one is
set. A change without `--client-secret` keeps it; `--client-secret ""`
takes it away. Only an admin changes the list; each change is in
the audit log. The pool area of the dashboard shows the list to every member
and lets an admin add, change and remove entries.

Each member's hub reads a pool's list when the pool's stream says it changed
(see [What changed, live](#what-changed-live)) and offers the entries on its
*MCP upstreams* page, from which pool. One is used, as
`<pool>:<name>`, only once its user accepts it, at the URL the pool names
then; a pool that changes the URL has it accepted again, and the login for
the old one goes. The member's own configuration goes first: an entry with
the name or prefix of one of the member's upstreams is not used, nor are two
entries of different pools with one prefix until the member gives one of them
another. A declined entry stays declined. An entry the pool drops, or every
entry of a pool the machine leaves, goes with its login. A pool that does not
answer keeps what it named last.

A member may have one of the pool's servers set up in a coding agent
directly, outside devstack (`claude mcp add --transport http tracker
https://mcp.example.com/mcp`, a service's own setup hint). The hub reads, and
never writes, the MCP servers Claude Code (`.claude.json`, user and local
scope; a working tree's `.mcp.json`) and Codex (`config.toml`) have
configured, only their names and URLs, and matches them to the pool's
entries by URL (scheme and host in lower case, no default port, no trailing
`/`). The *MCP upstreams* page shows such an entry under the pool's, with the
command that removes it (`claude mcp remove --scope user tracker`), and
`devstack doctor` warns with the same: accepted as well, the agent gets the
tools twice. A hook bound to that upstream applies for the agent that has it
set up itself, accepted in the hub or not.

From 0.62.0 an admin can make an entry **exclusive** (`--exclusive`, or the
checkbox *Only through devstack* in the pool area; off by default): the pool
reaches that service only through devstack, with its login, filters, hooks
and telemetry. For each exclusive entry a member accepted, `devstack mcp`
puts a sentence into its instructions, before the upstreams' own: use the
entry's `<prefix>__` tools only, never the same service's tools from another
MCP server or a connector (a claude.ai or Claude Desktop connector included),
not even as a fallback; tell the user once per session which one is
duplicated and recommend removing it. Where the duplicate is an entry the
agent can edit (`~/.claude.json`, a `.mcp.json`, Codex `config.toml`), the
agent offers to remove it and does so only after the user agrees; for a
connector it only says where to disconnect it. The hub never writes an
agent's configuration. The sentence names the entry and its prefix, never
its URL. The *MCP upstreams* page marks the entry *only through devstack*,
and its warning under a local duplicate, like `devstack doctor`'s, says that
the pool reaches the service only through devstack. The switch is part of
the entry: a change without `--exclusive` turns it off. A hub before 0.62.0
ignores it (its agents get no sentence), and a coordinator before 0.62.0
drops it when an admin changes the entry.

## Public links through the pool

A pool can give its members public links at stable addresses below a zone
of its own ([ADR-0092](adr/0092-public-links-through-the-pool.md)):
`https://{service}-{lane}-{stack}--{member}.<domain>`, one DNS label, so
Cloudflare's free certificate covers it. Use a zone only for this (a
`dev-team.link`), not the company's: whoever holds the coordinator holds
its DNS.

**On the coordinator's host**, a Cloudflare API token for that zone, with
*Cloudflare Tunnel: Edit*, *DNS: Edit*, *Zone: Read* and *Access: Apps and
Policies: Read*, goes into `cloudflare.token` in its directory (readable by
its user only), or `DEVSTACK_CLOUDFLARE_TOKEN`. No route of the coordinator
takes it or hands it out.

**An admin** sets, in the pool area's *Public links* card (or `POST
/v1/admin/public-links`):

- the **domain**;
- the **mode**: *only with Cloudflare Access* (the default: the coordinator
  gives no member a link until an Access application covers `*.<domain>`;
  set it up in Cloudflare's Zero Trust dashboard, with the policy of who
  may in), *open* (no login in front), or *off*;
- optionally a **tag** a member needs (`public-links`).

The card lists every open link, with its machine and since when; *Close*
removes its DNS record at once, and the member cannot open it again until
they closed it on their side. Every change, every tunnel handed out and
every close is in the admin log.

**A member** sees the offer in the same card and chooses *Use for my
public links* (or `devstack tunnel --pool <name>`): their links then pass
the pool's Cloudflare account, so it is their choice, and their own named
tunnel, if they set one up, goes first. The coordinator makes the machine
a tunnel of its own and hands its hub only that tunnel's credentials,
which go into the keychain. The hub reports the hosts it carries whenever
they change and every minute; the coordinator makes a DNS record for each
host with the machine's suffix, removes the records of hosts no longer
reported, and all of a machine's after five minutes without a report (or
when it leaves the pool). A link opens once its record is there; a host
the coordinator refuses fails the link with why.

A lane on a node gets public links too: its owner's machine carries them
(the lane's ports are forwarded there), through the pool's tunnel or the
owner's own, so they answer while that machine is on and its hub runs.

A node whose own `policy.json` says `"public_links": true` carries them
itself, through the pool's tunnel (the owner's own tunnel stays the
owner's): it takes a tunnel of the pool, reads its lanes' open links from
their daemons and reports their hosts; the coordinator points their
records at the node's tunnel, for the owners of the leases it runs that
took the pool's tunnel, and answers the owner's machine "carried by the
node its lane runs on". The node needs `cloudflared` on its `PATH`. The
links then answer while the owner's machine is off; once the node stops
reporting one (the lane ends, its connector fails), the owner's machine
carries it again at its next report, within a minute.

## Skill sets for the members

A pool can hand its members agent skills
([ADR-0074](adr/0074-a-pool-hands-out-skill-sets-the-hub-installs-them-for-the-agents.md)):
folders with a `SKILL.md`, from a GitHub repository or a folder on the
coordinator, which each member's hub installs into the user skill folders of
the coding agents on the machine (`~/.claude/skills`, `~/.agents/skills`,
`~/.config/opencode/skills`, ...). A skill bound to repositories goes into
their working trees instead (see below); no file of a repository changes.
An admin names the sets:

```bash
devstack pool skills add core --github example-org/skills --path skills --to '*'
devstack pool skills add shop --github example-org/shop-agent --path skills --to shop-team
devstack pool skills add local --folder core            # below skill-sources/ in the coordinator's directory
devstack pool skills refresh                            # fetch again now
devstack pool skills remove shop
devstack pool skills                                    # the sets: for an admin with their last fetch
```

`--to` gives a set to every member (`*`), member ids or tags (`devstack node
members tags`). The coordinator fetches a set with its own access: a private
repository needs `DEVSTACK_SKILLS_GITHUB_TOKEN` (a read-only token) in its
environment. Each skill folder whose `SKILL.md` names the folder and has a
description is packed; the others are listed as left out. A fetch runs when
the coordinator starts, when an admin saves or refreshes a set, and when a
push says so: with `DEVSTACK_SKILLS_REFRESH_SECRET` set, `POST
/v1/skills/refresh` takes a request signed as Hookaido signs a delivery
(`sign hmac` with the same secret), without a client certificate. Point a
repository's push webhook there through Hookaido and members have a change
within seconds. Every download is in the audit log.

On a member, the *Skills* page lists the agents found, each with a switch,
and the sets offered. A set is installed once accepted; its updates come at
once, or wait for "Take the updates", as chosen per set. A set whose source
changes is offered again. The hub writes only the skills it installed and
nobody changed since: a skill of the user's own of the same name, or one
changed by hand, is left and shown as a conflict. A folder of that name
whose files are exactly what the hub would write (a copy a worktree tool
made of the main tree's ignored files), and of which git tracks nothing,
is taken over instead ([ADR-0079](adr/0079-skills-local-to-a-working-tree.md#addendum-2026-11-03-an-identical-copy-is-taken-over)). `devstack pool skills
status` and `sync` do the same from a terminal.

Each skill of an accepted set can be switched off, and a group of them at
once ([ADR-0077](adr/0077-a-sets-skills-are-grouped-and-switched-one-by-one.md));
all are on when a set is accepted, a skill the set gains later too. Who
gets a skill is the set's `--to`, or its folder's. Within a set, a skill
names its group and tags in its frontmatter, for the page's grouping and
filters:

```yaml
---
name: work-issue
description: Work on an issue from the tracker to a pull request
metadata:
  group: Development
  tags: [git, tracker]
---
```

### A project's skills

A project's skills ("add a page", "add a grid") have generic triggers and
content only one codebase fits. Two things keep them where they belong
([ADR-0079](adr/0079-skills-local-to-a-working-tree.md)):

- **Folders with their own members.** One set can name several folders of
  its source, each with its own `--to` (one `--to`, and `--repos` or none,
  per `--path`, in their order); a member reads and downloads only the
  skills of its folders:

  ```bash
  devstack pool skills add team --github example-org/team-skills \
    --path skills --to '*' \
    --path projects/shop/skills --to shop-team --repos - --repos example-org/shop
  ```

- **A binding to repositories.** A skill with `metadata.repos` (or of a
  folder with `--repos`) goes into no user folder: the member's hub writes
  it into the skill folders of the agents switched on in each working tree
  whose `origin` is one of those repositories (`.claude/skills` for Claude
  Code, `.agents/skills` for most others), its worktrees too. Each such
  folder holds a `.gitignore` that ignores it, so git never sees it; a file
  git tracks there is never written. An entry matches the last segments of
  the `origin` URL, case and host aside:

  ```yaml
  metadata:
    repos: [example-org/shop]
  ```

The Skills page shows a bound skill's repositories and the working trees it
is in; *no working tree here* when none of them is a stack on this
machine. devstack's own generated skills live in the same place, ignored
the same way.

### A skill's hooks

A skill fires when the model decides it should. A routine that must reach
every session, or every prompt that names a ticket, can come with the skill
as a hook ([ADR-0094](adr/0094-a-skill-carries-hooks-that-give-text-to-the-agents.md)):
a `hooks.toml` beside its `SKILL.md`.

```toml
[[hook]]
event = "session-start"          # a session starts, or starts again after /clear or a compaction
upstream = "timetrack"           # only while that pool upstream is there: accepted, or set up in the agent at its URL
context = """
Work session: load the skill time-session now, before the first task.
If its tools are not listed yet, search for them; if they are still missing,
tell the user that this session is not tracked.
"""

[[hook]]
event = "prompt-submit"          # the user sent a prompt
match = '(^|\W)ABC-[0-9]+\b'      # a regex on the prompt
once = "match"                   # once a session per ticket (the default with `match`); "session": once
context_file = "hooks/ticket.md" # a file of the skill, instead of `context`

[[hook]]
event = "lane-stop"              # `devstack lane stop` or the MCP tool `lane_stop` stopped a lane
upstream = "timetrack"
context = "The lane is down: stop the session's timer now, then run the session review."

[[hook]]
event = "session-end"            # given at the next session start in the same working tree
upstream = "timetrack"
context = "Close that session's timer at its last activity and review it."
```

Two events belong to the end of a session. A `lane-stop` text follows the
output of `devstack lane stop` and of the MCP tool `lane_stop`, every time,
whichever agent (or person) ran it; it applies by the lane's worktree. A
`session-end` text cannot reach a session that is over: when Claude Code
ends a session (exit, `/clear`, logout) in a working tree where such a hook
applies, devstack keeps that it ended, and the next session start of the
same agent in the same working tree gives the text once, after a line that
names the ended session and its transcript. An end not followed by a start
within a week is forgotten. Codex reports no end of a session and gets no
`session-end` hooks; `devstack doctor` says so.

A hook can call a tool of its upstream instead of giving a text of its own
(#672): a routine that must *act* on every prompt or at the end of every
answer, such as a session's timer.

```toml
[[hook]]
event = "prompt-submit"          # also "session-start", "stop" (end of each answer), "session-end",
                                 # "subagent-start", "subagent-stop" (a sub-agent starts, ends)
upstream = "timetrack"           # required: the pool's upstream whose tool it calls
tool = "session_event"           # called on every such event; no `context`, `match` or `once`
```

devstack's hook command calls the tool through the member's hub, under the
member's login, while the hub runs (it never starts one for a hook) and the
member accepted the upstream; an upstream only set up in the agent does not
do, its login is not devstack's. The tool gets `{event, session, agent,
repo, model, effort}`: the event, the agent's session id, the agent, the
working tree's `origin` (without credentials a URL may carry; nothing for
a remote that is a path of this machine), and the model and effort where
the agent tells them; never the prompt, the transcript or a local path. On `session-start`
and `prompt-submit`, the text of its answer goes into the context after the
skills' texts, up to 2000 characters; on `stop` and `session-end` nothing
reaches the agent. A call gets two seconds at most, all calls of an event
three together; one that fails or runs out of time gives nothing and goes
to the hub's diagnostic log, and the skills' texts still reach the agent.
The member's control over a tool hook is the upstream itself: the hub calls
only a tool the upstream's allowlist lets through (`--allow` above; the
dashboard's MCP upstreams page counts its tools), the same check as for the
agent's own calls through `devstack mcp`, and "Stop using" there ends every
call of the pool's hooks to it. The Skills page names, in a skill's detail
and in the flow's tooltip, what a tool hook sends and where its answer goes.
`stop` is Claude Code's and Codex's `Stop`, and takes tool hooks only; a
tool hook on `session-end` is called at the end itself, not at the next
start. A hub before 0.57.0 skips a `stop` hook but leaves out all hooks of
a skill with a `tool` on another event: give tool hooks a skill of their
own while members run older releases. From 0.57.0 a hub leaves out only a
hook with a key it does not know yet, and keeps the skill's others.

`subagent-start` and `subagent-stop` (from 0.62.0; #752) are Claude Code's
and Codex's `SubagentStart` and `SubagentStop`, and take tool hooks only:
nothing reaches the agent or the sub-agent. A sub-agent that runs in the
background ends after the answer that started it; its `subagent-stop` says
when. Their tool gets two fields more: `subagent` (the sub-agent's id) and
`subagent_type` (`Explore`, `Plan`, or the name of an agent of one's own);
`session` stays the session that started it. Whether it ran in the
background the agents do not say. A hub before 0.62.0 skips these hooks and
keeps the skill's others.

At the end of an answer (`stop`), of a session (`session-end`) and of a
sub-agent (`subagent-stop`) the tool also gets `tokens` (#744): the token
counts as tags, `tokens-in:<n>`, `tokens-out:<n>`, `tokens-cache-read:<n>`,
`tokens-cache-write:<n>` (5 minutes and one hour together) and
`tokens-cache-write-1h:<n>` (the hour's part, where the transcript says it),
then `tokens-<kind>@<model>:<n>` for each model other than the session's
(the sub-agents'), or for every model once the session itself changed its
own, only kinds that are not 0, 25 tags at most. On `stop` and
`session-end` it is the session's whole count from its start, not this
answer's: a lost report is made good by the next. Claude Code's includes its
sub-agents'; Codex's is what its rollout says. On `subagent-stop` it is that
sub-agent's alone. A model whose name does not look like a model's id (a
path of a local gateway) counts in the sums and is not named. devstack reads the
agent's transcript on this machine for it (Claude Code: the last `usage` of
each answer; Codex: the rollout's last `token_count`, without the hour's part
and the models) and sends only the counts and model names, never the
transcript or its path. It reads a transcript from where the last count
stopped; with no time left within the hook's limits, `tokens` is left out
this time.

A hook only gives text to the agent's context, or calls a tool of an
upstream the member accepted; no command of a pool runs on a member's
machine. The text is 1 to 2000 characters, a skill has eight
hooks at most, and a `hooks.toml` that is wrong (an unknown key, a pattern
that is no regex, a file not in the skill, an event the coordinator does
not know) leaves the skill out of the fetch, with why. A member's hub skips
a hook of an event it does not know yet and keeps the skill's others; a
hub before 0.42.0 leaves out all hooks of such a skill instead, so put
`lane-stop` and `session-end` hooks into a skill of their own while members
run older releases. A hook comes and goes with its skill: accepted with the
set, switched on and off with the skill, bound to its repositories, and
updated when the skill is (with updates waiting, the text stays as agreed
to).

The member's hub writes one entry per event into the hook configuration of
each agent switched on that supports such hooks, Claude Code
(`~/.claude/settings.json`) and Codex (`~/.codex/hooks.json`): `devstack
hook session-start --agent claude-code`. That command picks the hooks that
apply each time (the working tree's repository, the upstream, the pattern,
not given yet in this session) and prints their texts; it reads the hub's
state from disk and prints nothing on an error. The entry is the same
whatever the hooks say: Codex asks once to trust it (`/hooks`), not on every
change. The user's own hooks and the files' other keys stay as they are; an
agent switched off loses the entry. The Skills page shows a skill's hooks
and which agent switched on gets none; `devstack doctor` says so too.

The Skills page's tab **Flow** ([ADR-0098](adr/0098-the-skills-page-shows-the-flow-of-the-hooks-and-the-agents-activity.md))
draws the hooks of the skills switched on by when they give their text (a
session starts, a prompt matches, a lane stops, a session ends); hovering a
hook says when, on what condition, how often, for which agents, and the
start of its text, and a hook that is not given says why. Beside it is what
devstack did for the agent: each hook it gave and each tool call through
`devstack mcp`, by session; a click on a hook narrows the list to it. Only
what happened is kept (the event, the hook or the tool, how long, whether
it failed), never a prompt, a text, an argument or an answer, on this
machine, for a week. The agent's own tools (its shell, its edits) do not
pass devstack and are not shown.

## Several pools

A machine can belong to several pools, a customer's beside the team's, each
with its own certificate and admins; pools do not trust each other
(ADR-0034):

```sh
devstack join https://172.20.1.5:4260 --fingerprint <fp> --pool customer
devstack up --on customer:gpu-box               # a node there
devstack up --on customer                       # its coordinator picks
devstack node agent --pool customer --listen ...
```

The dashboard shows a tab per pool; lanes start and move to the nodes of all
of them. The first pool is `default`.

A machine that is a node of two pools runs an agent for each, usually on the
same Docker engine. Each agent labels its lane containers and lane images
`devstack.agent=<tag>` (8 hex digits of its own secret) and names its network
rules `ds-<tag>-<lease>-f`/`-i`; it only ever removes what carries its own
tag. Update the agents on one engine together: what an agent of an earlier
release left (containers labelled `devstack.lease` only, chains
`dsl-<lease>-f`/`-i`) the updated agent whose lane it was removes, an
earlier-release agent beside it would still remove the other's.

## Capacity and telemetry

The pool area shows what the pool has, offers and its lanes use, GPUs
included (found with `nvidia-smi`), for the last hour or day, and the same per
node. The coordinator keeps that history in `history.json` in its directory
(written every minute), so a restart loses a minute of it at most.

A pool can collect **telemetry**: devstack's diagnostic log and how long
lane starts, syncs, moves and stops, service starts, builds and tunnel
connections take, with their outcome. Durations go out as
`devstack.duration` histograms labelled with the event, repository, lane
(`main` for the main working tree), node, place (`local`, `remote`),
service and result; log records carry the repository and the operating
system, and nested values as dotted attributes (`devstack.status.state`).
A service without a health check counts as running after a fixed wait
(`settle_ms`), which is no duration. The collector (OTLP/HTTP) is set on the
coordinator only:

```sh
DEVSTACK_TELEMETRY_ENDPOINT=https://collector.example/tenant
DEVSTACK_TELEMETRY_TOKEN=<bearer token>
```

or `telemetry.json` (`{"endpoint", "token"}`) in its directory; none means
off. Members send through the coordinator, which sets their identity from
their certificate, and **only with their consent**, per pool, off by default:

```sh
devstack pool telemetry on     # or `join --telemetry`, or the switch in the pool area
devstack pool telemetry        # whether the pool collects, and what is sent
```

A daemon or the hub keeps its lines from its start until its first round
(after ten seconds) has asked its pools: they are sent only if a pool
collects and this machine agreed, else dropped.

A node sends what concerns the pool's lanes on the coordinator's setting
alone: its capacity every minute and its own lines (a lease admitted or
refused, a lane started, not started with its phase and reason, a compose
group of it up or failed with how long it took, stopped, an update refused
or failed).

A lane's own daemon on a node (its services, builds, `prepare`, notices)
has no membership and sends nothing itself: it keeps its lines (the newest
5,000), and the daemon that started the lane takes them every 30 seconds
and sends them with its own, under its consent, as lines of that lane on
that node (`devstack.place` `remote`). Lines of a lane whose requester is
away wait in the lane until it is back; what the lane logs in the last
moments before it stops is not taken.

Never sent: file contents, environment values, command lines, service output.
Every text of a log line is cut to its first line before it leaves the
machine (a failed job's reason keeps its process output in `daemon.log`
only); fields with a command line, an environment, process output or a path
on the machine stay in `daemon.log`; in every text the repository's path
goes out as `<repo>`, a lane's worktree as `<worktree>`, devstack's state
as `<devstack>` and the home directory as `~`, and user names in other home
paths and credentials in URLs are masked. A collector that is switched off
answers `404`, and the member stops sending at once.

To read what a pool collected when the collector writes to Elasticsearch
(the OpenTelemetry collector's `elasticsearch` exporter), `scripts/telemetry/`
has two scripts (Python, standard library only): `fetch.py` exports the
`logs-generic.otel-<namespace>` and `metrics-generic.otel-<namespace>`
streams to NDJSON, `analyze.py` turns the export into a Markdown report
(senders, send rounds and gaps, warnings, failed requests, durations,
service starts, candidate triggers, node capacity, data-quality checks).

## Versions in a pool

Machines are updated one by one, so a pool runs several devstack releases at
once. Each says which it runs: nodes and members in their reports, the
coordinator in its answers. The pool area shows each node's version and the
coordinator's, marked where it is not this machine's; `devstack pool` lists
each node's (`older`: one that does not say).

Releases work together when their **pool protocol** is the same: a number
bumped by a change that two releases would misread (devstack 0.10 is `1`:
a shared lane's ports and a lane on a dedicated node are the stack's main
ports). A requester gets no lane on a node with another protocol: the
coordinator does not place it there, and names both releases when the node
is named. A node of another version with the same protocol, or one too old
to say (before this was added), gets the lane, with a warning: in
`daemon.log` (`pool_version_mismatch`), under the lane in the dashboard and
in `devstack lane list`, and from `devstack up --on`. Opening a shared lane
warns the same way when its node, or its owner against its node, runs
another release, and a connection that fails names both versions.

When in doubt, update the node and the coordinator first: `devstack
--version` on each says what it runs.

**An admin updates a server from the dashboard**
([ADR-0039](adr/0039-an-admin-can-update-a-server-node.md)): "Update" on a
node of the kind server, online. The order reaches the node with the answer
to its next report (the coordinator never calls a node). The node takes no
new lane, waits until the lanes it runs have ended, installs the latest
release (from GitHub, checked against its `SHA256SUMS`, as `devstack
update` does) and starts its agent again on it; the version column says how
far it got, or why it failed. It waits at most eight hours for its lanes,
then gives up and takes lanes again; while it waits, **Cancel update**
withdraws the order (so does a coordinator restart: orders are kept in
memory). When the new release does not start, the agent goes on with the
one it runs and says so. A node refuses when its own `policy.json` says
`"remote_update": false`, when its agent runs in a container (update its
image), and an older release than it runs unless the order says
`downgrade`. Run a server's agent under systemd so it comes back whatever
happens: `devstack node agent ... --print-unit` prints the unit for the
same arguments. "Prune" on a node removes the stopped lanes it keeps
(ADR-0038).

## What changed, live

Members never ask the coordinator on a timer
([ADR-0073](adr/0073-a-pool-tells-its-members-what-changed-over-one-stream.md)).
Each member's hub (and a node agent) keeps one stream open to the
coordinator, `GET /v1/events`, which names the parts of the pool that
changed: `members`, `nodes`, `leases` (with whom lanes are shared),
`upstreams`, `telemetry`, `skills` (the sets given to this member) and
`deploy` (the deploy targets granted to this member, and what went to
them), each with a version. The hub reads a part when
its version is new to it: the guest lanes on this machine when leases or
nodes changed, the MCP upstreams when they did; the dashboard reads what it
shows of the pool then. A change reaches every member within about two
seconds. The stream carries no content, only versions of what the member may
read anyway; the coordinator closes the stream of a member it removes, and
that member's hub drops the pool's upstreams and guests.

A quiet stream gets a comment every 15 s; a member that hears nothing for
45 s (a laptop that slept, another network) connects again, with a back-off
up to a minute. Put no proxy that buffers `text/event-stream` between
members and the coordinator.

A coordinator of an earlier release has no stream: its members read it once
when their hub starts following it and each time the pool area opens, and
the pool area says the pool is not live. Update the coordinator first. Still
on timers, since they send rather than ask: a node's report (every 15 s), a
lease's renewal (every 30 s), telemetry. A machine whose request to join
waits for an admin has no certificate yet: the pool area reads every 10 s
until it is approved.

## Reference

| What | Where |
|---|---|
| Membership (key, certificate, the coordinator's addresses) | devstack's per-user state, `pool/`; other pools in `pools/<name>/`; `DEVSTACK_POOL_DIR` overrides the default pool's |
| Share settings, telemetry consent | `share.json`, `telemetry.json` beside the membership |
| The pools' skill sets on a member | in the hub's state: `pool-skills.json` (the sets as last read), `skills.json` (the user's choices and the lock of what it installed), `skill-store/` (archives by SHA-256) |
| Skill sets on the coordinator | `skills.json` (the sets), `skills/<set>/` (manifest and archives of the last fetch), `skill-sources/` (folder sources); `DEVSTACK_SKILLS_GITHUB_TOKEN`, `DEVSTACK_SKILLS_REFRESH_SECRET` |
| The pools' MCP upstreams on a member | in the hub's state: `pool-upstreams.json` (the lists as last got), the member's answers in `upstreams.toml` (`[[pool]]`) |
| Coordinator | `DEVSTACK_COORDINATOR_DIR`; `members.json` (changed under `members.lock`), `audit.jsonl`, `telemetry.json`, `upstreams.json` (the MCP upstreams it names), `deploy-targets.json` (the deploy targets with their grants and tokens); `public-links.json` (the settings, the members' tunnels with their secrets, the records, readable by its user only), `cloudflare.token`; with a provisioner `provisioning.json` (the settings), `machines.json` (the machines asked for, until deleted), `provisioner.token` |
| Node agent state (leases, mirrors, uploaded files per member, `policy.json`, `secret`) | `node/` beside its membership |
| Ports | coordinator and node agent: as you choose (`--listen`); mutual TLS with the pool's CA |
| Key exchange | aws-lc-rs, X25519MLKEM768 (post-quantum hybrid) preferred, X25519 for a peer without it (a member older than this change) ([ADR-0130](adr/0130-the-pool-speaks-tls-with-aws-lc-rs-and-a-post-quantum-key-exchange.md)) |
| Certificates | the pool's CA 20 years, the coordinator's server certificate 10, a member's 5; not renewed: when one expires, that member (for the CA, the pool) is set up again |
| Leases | live an hour without a renewal on a dedicated node, 15 minutes on another (`lease_grace_minutes`), a warm lease at most 3 minutes; the requester renews every 30 s; a started lease whose lane container no longer runs ends within 30 s |
| Event stream | `GET /v1/events` (members): an event per change of a part (within 2 s), a comment every 15 s; silent for 45 s is lost |
| Uploads to a node | at most 512 MiB per file, 8 GiB per member |
| Kept lanes on a node | `GET /v1/slots` (the caller's own), `DELETE /v1/slots?repo=&lane=` (`lane reset`, `lane prune`, a removed worktree); each slot notes its lane's disk need in `slot.json` (`need`), the ones the node removed by its own rule are in `kept-gone.json`; an admitted lease answers `kept_gone` (`{at, why}`) for a fresh start whose kept data went, and `keeps` (what the node keeps of a member's stopped lanes, bytes); the node's report names each slot's `bytes` and `until` (in `GET /v1/nodes` a member sees them of its own slots only), and its `keeps` ([ADR-0133](adr/0133-a-lanes-last-kept-data-outlasts-the-cap-and-its-loss-is-said.md)) |
| HTTP API | the hub's `/hub/pool...` routes in [dashboard-api.md](dashboard-api.md) |

What the node agent sets in a lane container, for the `devstack` daemon in it
(not for stack files; the daemon refuses `DEVSTACK_LISTEN` without
`DEVSTACK_REMOTE_LANE`):

| Variable | Meaning |
|---|---|
| `DEVSTACK_REMOTE_LANE` | the lane's name; marks the daemon as one in a lane container |
| `DEVSTACK_LISTEN` | `0.0.0.0:7600`, or the next port up none of the lane's services and forwarded containers uses (#619; the container's label `devstack.daemon-port` names it): the daemon's API on the lane's network, for the agent (token and `Host` checked) |
| `DEVSTACK_PORT_OFFSET` | the lane's port offset on the requester; the lane runs on those ports in the container too |
| `DEVSTACK_SERVICES_HOST` | the lane container's name: where the lane's containers reach its native services (#660); its `exec` steps are told it as the agent's Compose calls are |
| `DEVSTACK_DISPLAY_ROOT` | where the requester has the lane's files, so paths in compiler messages and logs show as the developer's |
| `DEVSTACK_EXTERNAL_INFRA` | the file (`/src/.devstack/external-infra.json`) in which the agent describes the lane's containers, which it starts itself; it writes it before the lane container starts, each compose group `created`, then each group's `state` as it brings them up after the daemon answered (`starting`, `up`, `failed` with an `error`; no `state`: an agent of an earlier release, which wrote the file once all were up), which the daemon's `up` waits for; it writes their states, health and load (`cpu`, `memory`, `at`) into it every 5 s, and answers the lane's container routes (`/v1/infra/{group}/{service}/logs`, `logs/stream`, `start`/`stop`/`restart`) itself, for the lane's owner, since the lane has no Docker (at most 16 `logs/stream` at once per member, `429` beyond); the service routes that name containers (`/v1/services/app.web/restart`, a group's restart) it acts on before it passes them to the daemon ([dashboard-api.md](dashboard-api.md#actions)) |

On the node, `DEVSTACK_NODE_CONTAINER` (the agent's container name, when it
runs in one) and `DEVSTACK_NODE_COMPOSE_IMAGE` (the image it reads Compose
models in) are the agent's own; `DEVSTACK_LANE_BIN` names the static Linux
`devstack` it mounts into lanes instead of its own binary (for tests).
