# ADR-0125: A native service is reachable from the containers of its tree

- **Status:** Accepted (card in the pull request); built
- **Date:** 2026-12-02
- **Deciders:** project owner
- **Related:** [ADR-0057](0057-a-port-a-container-announces-moves-inside-it-too.md) (`DEVSTACK_PORT_*`), [ADR-0064](0064-every-compose-call-is-told-the-lane-it-runs-for.md) (`DEVSTACK_LANE*`), [ADR-0025](0025-a-lane-can-run-on-another-node.md) (a lane on a node), [ADR-0010](0010-promotion-mechanism.md) (the proxy), [ADR-0043](0043-a-dev-servers-fixed-port-is-devstacks.md) (a dev server's front), [ADR-0070](0070-a-review-card-comes-before-the-code-an-adr-records-what-was-built.md); issue #660

## Context

A container that calls a native service of the same stack (a containerized
API and a native mock, `port = 5211`) had it wired as
`http://host.docker.internal:5211`. That worked in the main tree and broke
in every lane: the lane moves the native service's port, the Compose file
does not. On a pool node it broke twice: the native service runs in the
lane container, `host.docker.internal` is not that container, and the
service listened on `localhost`, which no other container reaches. On a
Linux developer machine Docker does not know `host.docker.internal` at all.

The other direction was covered (`{compose.<group>.<service>.<port>}` for a
native service, `DEVSTACK_PORT_*` for a container's own announced ports);
there was nothing for "native service X, as a container of this tree sees
it". The workaround a downstream stack chose, moving the native service into
Compose, costs it `watch` and candidate builds.

## Decision

The owner approved the review card in the conversation on 2026-12-02, all
four points:

| # | Category | Point | Beats | Reversing costs |
|---|---|---|---|---|
| 1 | contract | Every `docker compose` call and every `exec` step gets, for each native service with a port, `DEVSTACK_SERVICE_<SVC>_PORT` holding this tree's port (in a lane the moved one). The naming rules of `DEVSTACK_PORT_*` (upper-case, anything else `_`); names that would collide are refused by validation. On a pool node too: the node agent runs Compose (`LaneRun::variables`). | A placeholder inside Compose files, which Compose cannot expand | Medium: Compose files read the variables |
| 2 | contract | `DEVSTACK_SERVICES_HOST`: the host under which this tree's containers reach its native services. Locally `host.docker.internal`; on Linux devstack's overlay adds `extra_hosts: ["host.docker.internal:host-gateway"]` to the services of its groups. On a pool node the lane container's name on the lane's networks. | A fixed name bent per node through `extra_hosts` | Medium |
| 3 | term | A placeholder `{bind}`: the address a native service must listen on so the containers of its tree reach it. Windows and macOS `127.0.0.1`; Linux the gateway of Docker's bridge (what `host-gateway` resolves to), else `127.0.0.1` with a warning; a pool node `0.0.0.0` in the lane container. `BIND_SINCE = "0.57.0"`, a warning when `requires` is older. | A per-service `bind` key; documenting `0.0.0.0` | Low |
| 4 | trust | On a node a service with `{bind}` listens on every interface of the lane container: every container on that lane's networks reaches it, no other lane (own networks, nothing published). Documented. | – | – |

Decided by the implementer (the owner saw it):

- `devstack check` (the repository warnings it always prints, so with
  `--compose` too) warns about a literal `host.docker.internal:<port>` in a
  group's Compose files or env files whose port is a native service's `port`,
  naming the variables to use; and, as for `DEVSTACK_PORT_*`, about a
  `DEVSTACK_SERVICE_*` no service with a port defines and about either
  variable read without a default.

## As built

- **The variables** (`crates/devstack-config/src/model.rs`):
  `service_variable`, `native_variables(services, offset, host)`,
  `SERVICE_VARIABLE_PREFIX`, `SERVICES_HOST_VARIABLE`,
  `LOCAL_SERVICES_HOST`; `AnnouncedPort::variable` and the new name share
  `variable_part`. The daemon adds them in `Supervisor::native_variables`
  (`crates/devstack-daemon/src/supervisor/infra.rs`) to `group_variables`
  (every Compose call of a group) and `compose_variables` (every `exec`
  step, also in a stack without a group), from the stack this tree runs,
  which a lane's offset has moved already. The node agent adds them in
  `LaneRun::variables` (`crates/devstack-node/src/lanerun.rs`) with the
  lane's offset and the lane container's name, and passes
  `DEVSTACK_SERVICES_HOST=<container>` to the lane container, so the
  daemon there tells its `exec` steps the same.
- **The host on Linux** (`crates/devstack-compose/src/lib.rs`):
  `hosts_overlay(model)` is `Some` on Linux only. The daemon writes it at a
  group's start (`Supervisor::write_hosts_overlay`) to
  `<state>/compose/<group>.hosts.yml`, from the group's model as `docker
  compose config` reads it then, for every service of it (main tree and
  lane, not on a node), and `compose_group` adds the file to every later
  call. Not written in a stack without a native service with a port.
- **`{bind}`** (`crates/devstack-config/src/interpolate.rs`,
  `crates/devstack-env/src/lib.rs` `Context.bind`,
  `crates/devstack-daemon/src/bind.rs`): `bind::choose` decides from the
  platform, whether the daemon runs a lane on a node, the bridge's gateway
  (`docker network inspect bridge`, `Docker::bridge_gateway`) and whether
  the machine can listen on it; `bind::address` caches an answer and asks
  Docker again 30 s after a failure. `devstack env --export` uses it too.
- **The proxy and the front.** A native service behind devstack's proxy
  (ADR-0010) or a dev server's front (ADR-0043) is not reached on its
  instance's port but on the fixed one, which devstack holds on the
  loopback. For a service whose `run`, `stop`, `env` or worker switches
  take `{bind}` (`Service::takes_bind`) the proxy and the front listen on
  the tree's address as well (`Proxy::bind_on`, `Front::bind_on`;
  `0.0.0.0` replaces the IPv4 loopback). Both are bound once per daemon;
  when the tree's address fell back to the loopback at the first start and
  is known at a later one, that start adds the listener there
  (`Proxy::listen_also`, `Front::listen_also`). The address is asked before
  the supervisor's locks are taken: on Linux it may ask Docker. On the
  tree's specific address (the gateway on Linux) the proxy and the front
  take a connection only from the subnets of the networks the tree's
  containers are on, or from the gateway itself (a process of the machine);
  any other is closed at once and named in the daemon's log
  (`bind_refused`, once a while per sender). The subnets
  (`bind::Senders`, per group) come from `Docker::project_subnets` (the
  networks of the project's running containers, `docker network
  inspect`), read after each group's start and after it goes down
  (`Supervisor::note_senders`), with no lock held. The loopback listeners
  and a node's `0.0.0.0` are not filtered. The instance behind them gets
  `127.0.0.1` for `{bind}` where the tree's address is a specific one (the
  gateway on Linux): the proxy's upstream, the front and the health check
  go to the loopback, and a gateway-only instance would be cut off from
  them. On a node it gets `0.0.0.0`, which the loopback reaches as well. A
  service without proxy or front listens on the tree's address itself; its
  health check tries that address after the loopback
  (`bind::health_address`, `Checker::check`).
- **Validation** (`crates/devstack-config/src/validate.rs`): `{bind}` has a
  value in a service's strings, not in a build (every lane shares the
  artifact) and not in a command. A name collision of point 1 cannot happen:
  a service's name has lowercase letters, digits and `-` only, so `-` to
  `_` keeps every name's variable its own (`model_mock` is refused as a
  name). `validate::warnings` names each `{bind}` when `requires` is older
  than `BIND_SINCE`; `validate::native_warnings` holds the Compose files'
  text against the native services.

## Decided while building

- The proxied instance keeps the loopback on Linux (above). Without that,
  `{bind}` as "the address the service listens on" would have broken every
  proxied service on Linux; with it, what the containers reach is the fixed
  port on the gateway, which is what `DEVSTACK_SERVICE_<SVC>_PORT` names.
- Only a service that takes `{bind}` gets its fixed port on the tree's
  address: what a container is not meant to call stays on the loopback.
- A gateway the machine cannot listen on (an engine in a VM, Docker
  Desktop on Linux) counts as unknown: `127.0.0.1`, with the reason in the
  daemon's log (`bind_fallback`).
- The lane container is named by its container name, not a network alias:
  every network the agent connects it to resolves the name already.
- The hosts overlay (point 2) covers every service of the group's Compose
  model, not the group's `services`: a container Compose starts for another
  (`depends_on`) calls native services as well, and a group without
  `services` starts all of them. It leaves out a service with
  `network_mode: host`, `service:…` or `container:…`: Docker refuses
  `extra_hosts` there, and such a stack would no longer start. It is written
  only in a stack with a native service with a port, the services
  `DEVSTACK_SERVICE_<SVC>_PORT` names: a stack without one keeps its
  Compose files as before, at no `docker compose config` per start. Found
  in the code review after #678.
- The gateway is not private (security review before 0.57.0, finding 3,
  the owner's choice "document + the proxy filters senders"): every
  container on the machine reaches it (a packet to a host address goes
  through `INPUT`, not Docker's isolation between networks), and Linux
  answers on it from any interface, so a device on the same segment that
  routes Docker's subnets to the machine reaches it too, unless a firewall
  drops it. The first wording of point 3 in the stack file and in
  `bind.rs` ("the containers reach it, the LAN does not") held only with
  such a firewall; it is corrected there.
  The proxy and the front filter by sender, by the subnets of the networks
  the tree's containers actually run on: not the networks the Compose
  files name (an external network, `network_mode: bridge`), and not the
  default bridge unless a container of the tree is on it. A container
  calls `host.docker.internal` (the gateway) from its own network's
  address, which is what the filter sees. Nothing known yet (no group
  started) takes nobody but the machine itself. A `proxy = false` service
  listens on the gateway itself; devstack cannot filter for it.

## Alternatives considered

- **A placeholder inside Compose files** (`{service.mock.port}` in YAML):
  Compose expands `${…}` only; devstack would have to rewrite the files or
  their model, and `docker compose` run by hand would see the braces.
- **A fixed name bent per node through `extra_hosts`** (`host.docker.internal`
  pointed at the lane container on a node): one name everywhere, but on a
  node it lies about what it names, needs an address that changes with each
  start, and overrides what Docker Desktop sets.
- **A per-service `bind` key**: a second place for what the service's own
  `run`/`env` already says; the placeholder puts the address where the
  service reads it.
- **Documenting `0.0.0.0`**: works everywhere, but puts a developer's mock
  on the LAN of every café they work in.

## Consequences

- Compose files say `${DEVSTACK_SERVICES_HOST:-host.docker.internal}` and
  `${DEVSTACK_SERVICE_<SVC>_PORT:-<port>}`; a devstack before 0.57.0 does
  not set them, and the defaults give the main tree's values.
- On Linux, in a stack with a native service with a port, the overlay adds
  `extra_hosts` to every container of a group that can take it, whether it
  calls a native service or not; harmless, and the name means the same as
  on Docker Desktop. A container in another's network namespace gets the
  name only if that one has it.
- On Linux a `{bind}` service is reached on the gateway: a firewall that
  drops traffic from Docker's networks to the host (some distributions'
  defaults) has to let it through; devstack does not change firewall rules.
- Who reaches the gateway on Linux: every container on the machine (other
  stacks, other lanes, other users' containers), and a device on the same
  network segment that routes Docker's subnets to the machine, where no
  host firewall drops it. Behind the proxy or the front only the tree's
  containers (and the machine) get through; a neighbour reaches the
  address and is refused. A `proxy = false` service with `{bind}` takes
  every one of them. A host firewall that drops traffic to Docker's
  subnets from outside the machine is recommended.
- A `proxy = false` service with `{bind}` on Linux listens on the gateway
  only: `{service.<name>.url}` (`127.0.0.1`) does not reach it there.
- On a node every container on the lane's networks reaches a `{bind}`
  service on its fixed port (point 4); other lanes do not.

## Enforced by

- `crates/devstack-config/tests/stack_files.rs`:
  `every_compose_call_is_told_the_native_services_ports_and_their_host`,
  `native_services_whose_variables_would_collide_are_refused`,
  `bind_is_a_services_placeholder_and_wants_requires_at_its_first_devstack`,
  `the_files_text_is_held_against_the_native_services`.
- `crates/devstack-config/src/interpolate.rs`:
  `bind_is_a_placeholder_of_its_own`.
- `crates/devstack-env/src/lib.rs`:
  `bind_is_the_trees_address_for_its_containers_or_the_loopback`.
- `crates/devstack-compose/src/lib.rs`:
  `on_linux_the_containers_get_host_docker_internal_from_the_gateway`,
  `the_hosts_overlay_covers_every_container_that_can_take_extra_hosts`,
  `a_projects_networks_and_their_subnets_are_read_from_docker`,
  `the_bridges_gateway_is_its_first_ipv4_address`.
- `crates/devstack-daemon/src/bind.rs` (the address per platform, the
  proxy's split, `only_the_trees_containers_and_the_machine_may_call_the_gateway`,
  `the_gateway_listeners_take_only_the_trees_containers`), `crates/devstack-daemon/src/supervisor/infra.rs`
  (`compose_is_told_where_the_trees_native_services_are`),
  `crates/devstack-daemon/src/supervisor/lifecycle.rs`
  (`a_fixed_port_listens_on_the_trees_address_once_it_is_known`).
- `crates/devstack-node/src/lanerun.rs`:
  `a_lanes_containers_are_told_where_its_native_services_are`.
- `docs/stack-file.md` ("A container calls a native service", the
  placeholders), `skills/devstack-config/SKILL.md`.

## What this ADR does not say

- That a native service reaches a container differently: that stays
  `{compose.<group>.<service>.<port>}`.
- Anything about native services of another tree: the variables name this
  tree's only.
