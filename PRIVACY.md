# devstack privacy policy

Effective 2026-12-22. Changes to this policy are made in this file; its
history in the repository shows every earlier version.

This policy covers the devstack software: the `devstack` command line, its
daemon, its hub and dashboard, its MCP server, the node agent and the pool
coordinator, however installed (Windows Package Manager, the install
scripts, a release archive, a container image or a build from source).

It does not cover the publisher's website or other services; those have
their own privacy policy at <https://www.nuetzliche-it.de/de/datenschutz>.

## Who publishes devstack

devstack is published by nützliche.IT, Lörrach, Germany (imprint:
<https://www.nuetzliche-it.de/de/impressum>). Questions about this policy:
<ihre@nuetzliche.it>, or an issue at
<https://github.com/nuetzliches/devstack/issues>.

## In short

- **devstack sends nothing to its publisher.** It has no account, no
  analytics, no advertising and no telemetry that reaches nützliche.IT.
- devstack runs on your machines. What it learns about your repositories,
  services and machine stays there, in files you can read and delete.
- It talks to the network for these purposes only: looking for a newer
  release on GitHub, and features you or your team switch on (a pool of
  machines, its telemetry, public links, and services an administrator of
  your pool names). Each is listed below, with what goes where and how to
  switch it off.
- Wherever devstack sends data to someone else, that is a recipient you or
  your team chose and operate, or a provider you chose (Cloudflare, GitHub).

## What devstack keeps on your machine

devstack keeps its state in your user profile (on Windows under
`%LOCALAPPDATA%`, elsewhere under `$XDG_STATE_HOME` or `~/.local/state`) and
in a `.devstack` folder in each repository it runs: the stacks it knows,
their logs and service output, build records, settings, tokens for the
local dashboard, and, if you join a pool, your membership key and
certificate. Your services' own data lives where your stack file puts it,
mostly in Docker volumes.

None of this leaves the machine except as described below. `devstack self
uninstall` removes devstack and its per-user state, pool memberships
included; a repository's `.devstack` folder and your Docker volumes go when
you delete them.

## Network connections

### Looking for a newer release (on by default)

The hub asks GitHub's public API for devstack's latest release at start,
every 12 hours and when a dashboard opens (at most once an hour then):
`GET https://api.github.com/repos/nuetzliches/devstack/releases/latest`,
with `devstack/<version>` as its user agent. GitHub receives the request and
your IP address, as with any web request; nothing about your repositories or
machine is sent. GitHub's privacy statement applies:
<https://docs.github.com/site-policy/privacy-policies/github-general-privacy-statement>.

Switch it off with the environment variable `DEVSTACK_NO_UPDATE_CHECK=1`.
`devstack update` and the install scripts download releases from GitHub, or
through the Windows Package Manager, when you run them.

### The project page asking for a local hub

devstack's project page (`https://nuetzliches.github.io/devstack/`) may ask
the hub on your own machine whether it runs, so that it can offer to open the
dashboard. That request goes from your browser to your own machine; the
answer stays in your browser and is not sent anywhere.

### A pool (only when you join one)

A pool lets a team run lanes (a repository's stack from a git worktree) on
each other's machines or on servers. You join with `devstack join` or the
dashboard's pool area, and an administrator of the pool approves you. The
pool's **coordinator** runs on a machine your team chooses; nützliche.IT
does not run a coordinator for you.

When you are a member, your machine sends to the coordinator:

- your member identity: the machine's name (its host name, or the one given
  with `--name`), a key and certificate created for this pool, and the
  tags and role an administrator gives you;
- what the machine offers and runs: CPU, memory, GPUs, load, disk need, the
  devstack version, and the repositories, lanes and services (their names)
  you run in the pool;
- requests to start, stop, share or move lanes.

When you **run a lane on another machine** (`devstack up --on <node>`), the
contents of that worktree (the files of the repository's working tree,
including uncommitted changes), the stack file and the files your stack
file names for the lane are copied to that node, together with what the
lane needs to start. The node is a machine of your pool, run by a member or
by your team. It keeps a stopped lane's data for a limited time (by default
a day, or a week on a dedicated node, within a size cap) and removes it at
once when the member leaves the pool. Keep a lane local if its files or
secrets must not leave your machine.

When you **offer your machine** to the pool (the share switch or a node
agent), other members' lanes, with their files, run on it in containers.

A lane you **share** is visible to the members you share it with, and its
services are forwarded to them when they connect.

The coordinator keeps the members, their roles and tags, an audit log of
administrative actions, and a day of capacity history in its directory.
Its administrator decides how long; removing a member
(`devstack node members remove <id>`) removes them from the pool.

### Pool telemetry (off by default, only with your consent)

A pool's administrator can set a telemetry **collector** (an
OpenTelemetry endpoint the team runs or chooses). Your machine sends to it
only if you agree, per pool: `devstack pool telemetry on`,
`devstack join --telemetry`, or the switch in the dashboard's pool area.
`devstack pool telemetry` shows whether the pool collects and what is sent;
`devstack pool telemetry off` withdraws your consent and sending stops.
Your telemetry goes through the coordinator, which adds your member
identity.

What is sent: devstack's own diagnostic log lines, and how long lane
starts, syncs, moves and stops, service starts, builds and tunnel
connections took, with their outcome, labelled with the repository, lane,
node, service and operating system.

What is never sent: file contents, environment values, command lines and
service output. Each log line is cut to its first line; paths on your
machine are replaced by placeholders (`<repo>`, `<worktree>`, `~`), and
user names in other paths and credentials in URLs are masked.

A pool's node agents send their capacity and their own log lines (a lane
admitted, started, stopped, refused) to the collector on the administrator's
setting. How long the collector keeps the data is decided by whoever runs
it.

### Public links (only when you open one)

You can give a service a public link (`devstack tunnel` or the dashboard).
devstack then runs Cloudflare's `cloudflared` on your machine; the service
is reachable from the internet by anyone with the address until you close
the link, and its traffic passes through Cloudflare. Cloudflare's privacy
policy applies: <https://www.cloudflare.com/privacypolicy/>. A pool can
offer links under its own domain; then the pool's coordinator manages them
with the pool's Cloudflare account.

### Services an administrator of your pool names

An administrator of your pool can name, for its members:

- **MCP servers** that devstack's MCP server passes through to your coding
  agent; your agent's requests to them go to those servers;
- **skill sets** for coding agents, which the coordinator fetches from a
  git host (such as GitHub) and your machine downloads from the
  coordinator. A skill of such a set can carry **hooks**. A hook gives text
  to the agent, or it calls a tool of one of the MCP servers above by
  itself, without the agent deciding (see below);
- **deploy targets**, to which `devstack deploy` sends a pushed commit;
- a **provisioner**, through which the coordinator asks for more machines.

Each of these is used only when the administrator set it up, and the data
goes to the service the administrator named, under that service's terms.

**What a hook that calls a tool sends.** When a session of your coding agent
starts or ends, when you send a prompt, when an answer ends and when a
sub-agent starts or ends, the hook's MCP server gets: which of these it was,
the session's id, the agent (such as Claude Code), the repository's `origin`
address (without credentials; nothing for a path on your machine), the model
and its effort setting; for a sub-agent its id and type; at the end of an
answer, a session or a sub-agent the number of tokens used, by model.
devstack reads these numbers from the agent's transcript on your machine;
the transcript, your prompts and local paths are not sent. It happens only
while you have accepted both the skill set and the MCP server in the
dashboard. Switch the skill off there, or choose "Stop using" for the
server, and it ends. The dashboard's Skills page shows each such hook and
what it sends.

## Who is responsible for what

For data devstack keeps on your machine, nobody but you is involved. For a
pool, its telemetry and the services named in it, the organisation that runs
the coordinator, the nodes and the collector decides about the data and is
the one to ask about access, correction or deletion. nützliche.IT is
responsible only for a pool it runs itself, for its own team.

## Your rights

Under the GDPR you have the right to access, correct, delete and restrict
the processing of your personal data, to data portability, to object, and
to complain to a data protection authority. As devstack sends nothing to
nützliche.IT, nützliche.IT holds no data from your use of devstack; for
pool data, ask your pool's operator. Questions about devstack itself go to
<ihre@nuetzliche.it>.

## Children

devstack is a tool for software developers and is not directed at
children.
