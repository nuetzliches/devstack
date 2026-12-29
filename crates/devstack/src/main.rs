//! `devstack`: one binary for daemon, CLI and MCP server (ADR-0005, ADR-0007).
//! Phase 1 starts with the commands that need no daemon.

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

// First: its macros replace the standard ones in the modules below.
#[macro_use]
mod out;

mod buildcmd;
mod client;
mod deploycmd;
mod dispatch;
mod doctor;
mod envcmd;
mod hubcmd;
mod init;
mod integration;
mod lanedone;
mod mcp;
mod poolcmd;
mod selfcmd;
mod shift;
mod tray;
mod upstream;
use devstack_skills as skills;
mod topcmd;
mod update;

#[derive(Parser)]
#[command(version, about = "Local development orchestrator")]
struct Cli {
    /// Stack file [default: devstack.toml in this directory or the nearest
    /// one above it, up to the repository root].
    #[arg(long, short = 'f', global = true)]
    file: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Validate the stack file and report every problem at once.
    Check {
        /// Also validate every Compose group on its own (`docker compose config -q`, ADR-0015).
        #[arg(long)]
        compose: bool,
    },
    /// Sync the main working tree's snapshot and build a service into an
    /// artifact (ADR-0002). A lane builds in its daemon (`devstack restart
    /// <service>` in its worktree).
    Build { service: String },
    /// Start the stack: daemon (if needed), infrastructure, services in order.
    /// In a worktree: its lane, with its own infrastructure (ADR-0030).
    Up {
        /// In a worktree: the lane's services run their background workers.
        #[arg(long)]
        workers: bool,
        /// In a worktree: start the lane although its memory check says it
        /// does not fit.
        #[arg(long)]
        force: bool,
        /// In a worktree: run its lane on this node of the pool (its name or
        /// member id, see `devstack pool`), or `pool` to let the coordinator
        /// choose, instead of on this machine (ADR-0025). Everything of the
        /// lane runs there; the worktree stays.
        #[arg(long, value_name = "NODE")]
        on: Option<String>,
        /// With `--on`: GPUs the lane needs beyond its stack file, `N` or
        /// `N:MEMORY` each (`1`, `1:12G`); the pool places it only where so
        /// many are free (ADR-0114).
        #[arg(long, value_name = "N[:MEMORY]", requires = "on", value_parser = parse_gpus)]
        gpus: Option<devstack_node::share::GpuNeed>,
        /// Run it with this profile of the stack file (ADR-0041): how it runs
        /// for a purpose (an acceptance run). Shown by `status`.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
        /// With `--profile`: once ready, run the profile's `command` and end
        /// with its result.
        #[arg(long, requires = "profile")]
        run: bool,
        /// Confirm what the profile asks (`data = "fresh"` in the main tree
        /// throws its data away) and what its command asks.
        #[arg(long)]
        yes: bool,
        /// In the main working tree: run the stack on this machine with its
        /// ports moved by a shift (ADR-0082): `auto` (the lowest free
        /// multiple of 1000), a multiple of 1000, or `none` (the stack
        /// file's ports). It sticks to the stack on this machine.
        #[arg(long, value_name = "auto|N|none")]
        shift: Option<String>,
    },
    /// Stop the services, remove the containers (volumes stay) and end the
    /// daemon. In the main working tree, lanes that still run keep the daemon,
    /// what serves them and the `shared` containers they use.
    Down {
        /// Deprecated (ADR-0095): leave the containers running. A stop
        /// takes them too, as a lane's does.
        #[arg(long)]
        keep_infra: bool,
        /// What `down` does anyway since 0.25.0 (ADR-0068); kept for scripts.
        #[arg(long, hide = true, conflicts_with = "keep_infra")]
        infra: bool,
        /// The lanes too: every tree stops and the daemon with them. A daemon
        /// that refuses this CLI or hangs is ended by its pid.
        #[arg(long)]
        all: bool,
    },
    /// State of services and infrastructure.
    Status {
        /// Wait until every started service is ready (healthy, running, a
        /// job completed with 0), no change is still on its way and the
        /// prepared links are made; also while the stack or lane is still
        /// starting. Exit code 0 ready, 1 a service failed, 2 timed out.
        #[arg(long)]
        wait: bool,
        /// How long `--wait` waits: `90s`, `10m`.
        #[arg(long, requires = "wait", default_value = "10m",
              value_parser = devstack_config::model::parse_duration)]
        timeout: std::time::Duration,
    },
    /// What changed the stack at runtime, and through which client: the
    /// dashboard, the CLI, an agent's MCP server, the tray, or devstack
    /// itself (ADR-0067). Look here before taking a state for a fault.
    Journal {
        /// The last N changes.
        #[arg(short = 'n', long, default_value_t = 30)]
        lines: usize,
    },
    /// Start a service, every service of a group, or one Compose container.
    Start {
        /// A service or a group of the stack file, or a Compose service
        /// (`app.web`, `compose.app.web`, or `web` if one group starts it).
        service: String,
    },
    /// Stop a service, every service of a group, or one Compose container.
    Stop {
        /// A service or a group of the stack file, or a Compose service
        /// (`app.web`, `compose.app.web`, or `web` if one group starts it).
        service: String,
    },
    /// Rebuild and restart a service; for a group every service (built at the same time) and its containers; restart one Compose container (its image built first where it has a `build` section).
    Restart {
        /// A service or a group of the stack file, or a Compose service
        /// (`app.web`, `compose.app.web`, or `web` if one group starts it).
        service: String,
        /// Build again even if an artifact for the same inputs exists (an
        /// input devstack does not see changed: the SDK, a file outside the
        /// repository). The build gets the id `<inputs>-<n>`, and every input
        /// file of the service is newer than what earlier builds wrote, so an
        /// incremental build tool compiles all of it again (nothing is
        /// removed). A Compose container's image is built without Docker's
        /// build cache.
        #[arg(long)]
        rebuild: bool,
    },
    /// Run a built service with its toolchain's watcher from the source tree
    /// (`hot_reload` in the stack file), or back to builds (plan §3.4a).
    #[command(name = "hot-reload")]
    HotReload {
        service: String,
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Open a public link to a service: reachable from the internet by
    /// anyone with the link, until it is closed, the service stopped or the
    /// stack (ADR-0090). A Cloudflare Quick Tunnel, or with `--setup` once,
    /// a stable address below your own domain. Needs `cloudflared`. Without
    /// a service: the named tunnel's state and the links it carries.
    Tunnel {
        service: Option<String>,
        /// Close the link instead (with `--all`: every link of this tree).
        #[arg(long)]
        stop: bool,
        /// Every service of this tree (the lane) that may have a link.
        #[arg(long, conflicts_with = "service")]
        all: bool,
        /// Set up your named tunnel: the credentials file `cloudflared
        /// tunnel create <name>` wrote (`~/.cloudflared/<id>.json`), with
        /// `--domain`. It goes into the hub's keychain.
        #[arg(long, value_name = "FILE", requires = "domain", conflicts_with_all = ["service", "all", "stop"])]
        setup: Option<PathBuf>,
        /// The domain whose wildcard routes to the tunnel (`dev-example.com`
        /// for `cloudflared tunnel route dns <name> "*.dev-example.com"`).
        #[arg(long, requires = "setup")]
        domain: Option<String>,
        /// Forget the named tunnel (its credentials too); links are Quick
        /// Tunnels again.
        #[arg(long, conflicts_with_all = ["service", "all", "stop", "setup"])]
        remove_setup: bool,
        /// Use the tunnel this pool offers (ADR-0092): links answer below
        /// the pool's domain, `devstack tunnel` lists what each pool offers.
        #[arg(long, value_name = "POOL", conflicts_with_all = ["service", "all", "stop", "setup", "remove_setup"])]
        pool: Option<String>,
    },
    /// Take over a candidate that waits for promotion (a schema change, ADR-0013).
    Promote {
        /// The service whose held candidate takes over.
        #[arg(required_unless_present = "lane", conflicts_with = "lane")]
        service: Option<String>,
        /// Instead: this lane's services answer on the main ports (`main`
        /// gives them back to the main working tree), plan §3.5.
        #[arg(long)]
        lane: Option<String>,
    },
    /// Lanes: the repository's other working trees (`git worktree`), running
    /// beside the main one on their own ports with their own containers
    /// (plan §3.5, ADR-0030), here or on a node of the pool (ADR-0025). Every
    /// worktree is a lane (`git worktree add` makes one); `devstack up` in
    /// it starts it, `devstack up --on <node>` there.
    Lane {
        #[command(subcommand)]
        action: LaneAction,
    },
    /// Go back to the build that ran before the last replacement (no build, no jobs).
    Rollback { service: String },
    /// Console output of a service.
    Logs {
        /// The service, or a Compose container by its service name; not with
        /// --daemon / --hub.
        service: Option<String>,
        #[arg(long, short = 'n', default_value_t = 200)]
        tail: usize,
        #[arg(long)]
        follow: bool,
        /// devstack's own log for this stack: every decision with its reason (JSON lines).
        #[arg(long, conflicts_with_all = ["service", "hub"])]
        daemon: bool,
        /// The dashboard hub's log.
        #[arg(long, conflicts_with = "service")]
        hub: bool,
        /// Only lines containing this (case-insensitive). Without a service:
        /// every service's current log, each line prefixed with its service.
        #[arg(long)]
        grep: Option<String>,
        /// The logs of this build: its build log and every instance that ran
        /// it (a prefix of the id is enough).
        #[arg(long, conflicts_with_all = ["follow", "daemon", "hub"])]
        build: Option<String>,
        /// Every instance's log written to within this time (`30m`, `2h`),
        /// not only the current one. Lines carry no time of their own.
        #[arg(long, conflicts_with_all = ["follow", "daemon", "hub"])]
        since: Option<String>,
        /// The service's kept logs (instances and builds), newest first.
        #[arg(long, requires = "service", conflicts_with_all = ["follow", "grep", "build", "since", "log"])]
        list: bool,
        /// One kept log by its file name (see --list).
        #[arg(long, requires = "service", conflicts_with_all = ["follow", "build", "since"])]
        log: Option<String>,
        /// With --daemon / --hub: the raw JSON lines instead of readable ones.
        #[arg(long)]
        json: bool,
    },
    /// Serve a directory as a static site (what a `kind = "static"` service
    /// runs; started by the daemon).
    #[command(name = "serve-static", hide = true)]
    ServeStatic {
        dir: PathBuf,
        #[arg(long)]
        port: u16,
        /// Without the single-page-app fallback to index.html.
        #[arg(long)]
        no_spa: bool,
        /// `PREFIX=http://host:port`: requests below the prefix go there
        /// (a `forward` of the service); repeatable.
        #[arg(long, value_name = "PREFIX=URL")]
        forward: Vec<String>,
    },
    /// The builds of a service, newest first: which went live, failed, were
    /// replaced by a newer change or wait for promote.
    Builds {
        service: String,
        #[arg(long, short = 'n', default_value_t = 20)]
        limit: usize,
    },
    /// CPU, memory and disk per service, container, group and lane (plan §12).
    Top {
        /// Refresh every two seconds.
        #[arg(long, short = 'w')]
        watch: bool,
    },
    /// Run a command from the stack file (e.g. a database reset).
    Run {
        command: String,
        /// Confirm without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Internal: the daemon in the foreground (`devstack up` starts it in the background).
    #[command(hide = true)]
    Daemon,
    /// Show the environment a service gets, with the origin of every variable
    /// (ADR-0014), or export it as a dotenv file for use without devstack (ADR-0015).
    Env {
        service: String,
        #[arg(long, value_enum)]
        export: Option<ExportFormat>,
        /// Write the export to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// The secrets a stack's `env` refers to (ADR-0121): kept in this
    /// machine's keychain, never in a file of the repository.
    Secret {
        #[command(subcommand)]
        action: SecretAction,
    },
    /// MCP server on stdio for coding agents; a client of the daemon like the CLI.
    Mcp,
    /// The tray icon: the stacks' state, the dashboard, start and stop
    /// (ADR-0060). The hub starts it; `devstack hub tray off` keeps it off.
    Tray,
    /// Open the dashboard: starts the hub if needed and pairs the browser
    /// (ADR-0021). In a repository it opens on this stack, in a worktree on
    /// its lane.
    Ui {
        /// Open on this lane of the stack (default: the worktree's own).
        #[arg(long, value_name = "LANE")]
        lane: Option<String>,
        /// Print the lasting links to this stack (or lane) instead: the page,
        /// for a browser paired before, and the `devstack://open` link, which
        /// pairs the browser first.
        #[arg(long, conflicts_with = "print")]
        link: bool,
        /// Print the one-time pairing link instead of opening a browser.
        #[arg(long)]
        print: bool,
        /// The browser to pair: `chrome`, `edge`, `firefox`, `brave`, or the
        /// path of a browser executable. Default: `DEVSTACK_BROWSER`, then
        /// `BROWSER`, then the dashboard's installed app, then the system's
        /// default browser.
        #[arg(long, value_name = "NAME|PATH")]
        browser: Option<String>,
    },
    /// The hub that serves the dashboard for every stack; without an action it
    /// runs in the foreground (normally started by `devstack up` / `devstack ui`).
    Hub {
        #[command(subcommand)]
        action: Option<HubAction>,
    },
    /// The coordinator of a pool of machines that run lanes (ADR-0031), on an
    /// always-on host.
    Node {
        #[command(subcommand)]
        action: NodeAction,
    },
    /// Ask a pool's coordinator to admit this machine, and wait for the
    /// approval (ADR-0031). Asking again is the same request.
    Join {
        /// The coordinator, `https://host:port`.
        coordinator: String,
        /// The SHA-256 of the coordinator's CA (`devstack node fingerprint` on it).
        #[arg(long)]
        fingerprint: String,
        /// How the machine shows in the pool; default its host name.
        #[arg(long)]
        name: Option<String>,
        /// Ask and return; `devstack join` again picks up the approval.
        #[arg(long)]
        no_wait: bool,
        /// The name this machine gives the pool (ADR-0034): a machine may
        /// belong to several, e.g. a customer's beside its team's.
        #[arg(long, default_value = "default")]
        pool: String,
        /// Agree to send the pool's collector telemetry, if it has one
        /// (ADR-0037); `devstack pool telemetry off` takes it back.
        #[arg(long)]
        telemetry: bool,
        /// Enrol as a machine the pool's provisioner made (ADR-0051), with
        /// the token of its request: approved and granted as a node at once.
        #[arg(long, value_name = "TOKEN")]
        enrol: Option<String>,
    },
    /// The pools this machine belongs to: their members, online or not, and
    /// what each shares.
    Pool {
        /// Only this pool.
        #[arg(long)]
        pool: Option<String>,
        #[command(subcommand)]
        action: Option<PoolAction>,
    },
    /// Deploy this tree's pushed HEAD to an environment of the stack file,
    /// through a deploy target a pool grants you; its deployments, logs,
    /// confirmation and rollback.
    Deploy {
        /// Only this pool's targets.
        #[arg(long)]
        pool: Option<String>,
        #[command(subcommand)]
        action: DeployAction,
    },
    /// Print the JSON Schema of the stack file (for editors).
    Schema,
    /// Is this machine ready for the stack? Docker, Compose, the tools the stack
    /// file runs, ports, the hub, PATH. Read-only; exits 1 when something fails.
    Doctor,
    /// Write a first devstack.toml from what the repository shows (Compose files,
    /// .NET, Node, Go, Python and Spring Boot apps); every guess is a TODO.
    Init {
        /// The repository; default the current directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Print the draft instead of writing it.
        #[arg(long)]
        print: bool,
        /// A summary as JSON (for the hub).
        #[arg(long)]
        json: bool,
    },
    /// Install the latest release (or `--version`) with the official installer
    /// and move the hub onto it. Running stacks switch at their next restart.
    Update {
        /// Only say whether a newer release exists.
        #[arg(long)]
        check: bool,
        /// A specific release, e.g. 0.4.0.
        #[arg(long)]
        version: Option<String>,
    },
    /// devstack itself on this machine.
    #[command(name = "self")]
    Myself {
        #[command(subcommand)]
        action: SelfAction,
    },
    /// Agent skills for this repository, generated from the stack file.
    Skills {
        #[command(subcommand)]
        action: SkillsAction,
    },
    /// Internal: what the system runs for a `devstack://` link (only `devstack://hub/start`).
    #[command(hide = true)]
    OpenUrl { url: String },
    /// Open a service of a lane someone in the pool shares with you
    /// (ADR-0035): a forward on this machine, then the browser.
    Open {
        /// The lane's name (or its lease, see `devstack pool shared`).
        lane: String,
        /// The service; may be left out when the lane shares one.
        service: Option<String>,
        /// The pool (ADR-0034); default the default one.
        #[arg(long)]
        pool: Option<String>,
    },
    /// Internal: what a coding agent's hook runs (ADR-0094): the texts of
    /// the pools' skills' hooks that apply, on stdout. Never fails.
    #[command(hide = true)]
    Hook {
        /// `session-start`, `prompt-submit`, `stop`, `session-end`,
        /// `subagent-start` or `subagent-stop`.
        event: String,
        /// The agent (its id in the agent table).
        #[arg(long)]
        agent: String,
    },
    /// Internal (Linux): the shim between daemon and service (ADR-0009).
    #[command(hide = true)]
    Shim {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum PoolUpstreamsAction {
    /// The pool's list (the default).
    List,
    /// Add an upstream to the pool's list, or change the one of its name.
    Add {
        /// `[a-z0-9-]`, 1 to 32.
        name: String,
        /// Its MCP endpoint (Streamable HTTP), `https://` only.
        url: String,
        /// What its tools are prefixed with; the name with `_` for `-` by default.
        #[arg(long)]
        prefix: Option<String>,
        /// The tools offered, comma-separated; all by default.
        #[arg(long, value_delimiter = ',')]
        allow: Vec<String>,
        /// How it logs in: `oauth` (each member's hub, in the browser),
        /// `token` (each member gives their hub one) or `none`.
        #[arg(long, default_value = "oauth")]
        login: String,
        /// The OAuth client id, where the server registers no clients itself.
        #[arg(long)]
        client_id: Option<String>,
        /// The client secret of that app, where the server wants one even
        /// with PKCE (GitHub); members get it with the list. Left out on a
        /// change: the one set stays; `""`: none.
        #[arg(long)]
        client_secret: Option<String>,
        /// The OAuth scopes the login asks for, comma-separated.
        #[arg(long = "scope", value_delimiter = ',')]
        scopes: Vec<String>,
        /// The pool reaches this service only through devstack: the agent
        /// is told to use its tools and no other MCP server's or
        /// connector's for it, and a local duplicate is a warning. Left out
        /// on a change: off.
        #[arg(long)]
        exclusive: bool,
    },
    /// Take an upstream off the pool's list.
    Remove { name: String },
}

#[derive(Subcommand)]
enum PoolSkillsAction {
    /// The pool's skill sets (the default): with their state for an
    /// admin, else the ones given to this machine.
    List,
    /// Add a skill set, or change the one of its name (admins). The
    /// coordinator fetches it at once.
    Add {
        /// `[a-z0-9-]`, 1 to 32.
        name: String,
        /// A GitHub repository, `owner/name` (private ones need
        /// `DEVSTACK_SKILLS_GITHUB_TOKEN` on the coordinator).
        #[arg(long, conflicts_with = "folder", required_unless_present = "folder")]
        github: Option<String>,
        /// The branch, tag or commit of `--github`.
        #[arg(long = "ref", default_value = "main")]
        reference: String,
        /// The folder of the skills in the source; the top by default.
        /// Several (ADR-0079): each its own folder of the set, below the
        /// top, with the `--to` (and `--repos`) of the same place.
        #[arg(long)]
        path: Vec<String>,
        /// A folder below `skill-sources/` in the coordinator's directory.
        #[arg(long)]
        folder: Option<String>,
        /// Whom it is given to, comma-separated: `*`, member ids, tags.
        /// With several `--path`, one per path, in their order.
        #[arg(long)]
        to: Vec<String>,
        /// The repositories its skills without `metadata.repos` are bound
        /// to, comma-separated `owner/name` (ADR-0079). With several
        /// `--path`, none or one per path (`-`: none).
        #[arg(long)]
        repos: Vec<String>,
    },
    /// Stop handing a set out (admins): members' hubs remove its skills.
    Remove { name: String },
    /// Have the coordinator fetch the sets (or one) again now (admins).
    Refresh { set: Option<String> },
    /// This machine: its agents, the sets offered and accepted, what is
    /// installed, and conflicts (from the hub).
    Status,
    /// Bring this machine's agents' folders to the accepted sets again.
    Sync,
}

#[derive(Subcommand)]
enum PoolAction {
    /// Whether this machine's lanes may run on nodes the pool's provisioner
    /// made (ADR-0051): `on`, `off`, or nothing to show it.
    Provisioned { state: Option<String> },
    /// Whether this machine sends the pool's collector telemetry (ADR-0037):
    /// `on`, `off`, or nothing to show it and what is sent.
    Telemetry { state: Option<String> },
    /// The MCP upstreams the pool names for its members (ADR-0069): each
    /// member's hub offers them in the dashboard, and uses one once its user
    /// accepted it. Only an admin adds or removes one.
    Upstreams {
        #[command(subcommand)]
        action: Option<PoolUpstreamsAction>,
    },
    /// The skill sets the pool hands out (ADR-0074): each member's hub
    /// installs the ones its user accepted into the agents' user skill
    /// folders. Only an admin adds or removes one.
    Skills {
        #[command(subcommand)]
        action: Option<PoolSkillsAction>,
    },
    /// Where this machine reaches the pool's coordinator: shows it, or sets
    /// it. Several addresses, the preferred one first, where it is reached
    /// in more than one network (the office's and a VPN's): the first that
    /// answers is used. They replace the ones there are; the membership and
    /// its approval stay.
    Address {
        /// `https://<host>:<port>`, one or more.
        addresses: Vec<String>,
    },
    /// The lanes others share with this machine (ADR-0035).
    Shared,
    /// Connect to a lane someone shares with this machine (ADR-0053): each
    /// of its services forwarded here, on its owner's port if free.
    Connect {
        /// The lane's name (or its lease, see `devstack pool shared`).
        lane: String,
    },
    /// Disconnect from a shared lane: its forwards close, its ports here are
    /// free again.
    Disconnect {
        /// The lane's name (or its lease).
        lane: String,
    },
    /// Where this machine's lanes start without `--on` (ADR-0025): `local`
    /// (the default), `pool`, a pool's name, a node or `<pool>:<node>`;
    /// nothing to show it. Setting it is consent to send a worktree there
    /// without being asked.
    DefaultOn { on: Option<String> },
    /// Where a lane could start: this machine, and each node of the pools
    /// with its load, its lanes and the coordinator's order and reason.
    Placement {
        /// The lane (its name, see `devstack lane list`).
        lane: String,
        /// As it would start with this profile of the stack file (its
        /// `need`, GPUs included); without it, the profile the lane runs
        /// with.
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
    },
    /// The pool's deploy targets and who may deploy what through them.
    /// Only an admin adds, changes or removes one.
    Targets {
        #[command(subcommand)]
        action: Option<PoolTargetsAction>,
    },
}

#[derive(Subcommand)]
enum PoolTargetsAction {
    /// The pool's targets with their grants (the default).
    List,
    /// Add a target, or change the one of its name, from a JSON file:
    /// `name`, `url`, `token`, `repository`, `environments`, `grants`. A
    /// change without `token` keeps the one set.
    Set { file: PathBuf },
    /// Take a target off the pool.
    Remove { name: String },
}

#[derive(Subcommand)]
enum DeployAction {
    /// Deploy this tree's HEAD to ENVIRONMENT. The remote must have it (only
    /// a pushed commit is deployed); follows the log until it is live,
    /// failed or held, and asks to confirm a held one on a terminal.
    To {
        environment: String,
        /// The deploy target, when several serve this repository.
        #[arg(long)]
        target: Option<String>,
        /// Return once the target took it.
        #[arg(long)]
        no_wait: bool,
    },
    /// The environments you may deploy this repository to, and their last
    /// deployments.
    Status {
        environment: Option<String>,
        #[arg(long)]
        target: Option<String>,
    },
    /// A deployment's log.
    Logs {
        id: String,
        #[arg(long)]
        target: Option<String>,
        /// Keep printing until it is done.
        #[arg(long)]
        follow: bool,
    },
    /// Let a held deployment go on. Asks on a terminal, and only there: a
    /// confirmation is a person's, never a script's or an agent's.
    Confirm {
        id: String,
        #[arg(long)]
        target: Option<String>,
    },
    /// Put an earlier deployment of ENVIRONMENT back: the one before the
    /// live one, or `--to` an id.
    Rollback {
        environment: String,
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        target: Option<String>,
    },
}

#[derive(Subcommand)]
enum LaneAction {
    /// The lanes (the repository's worktrees), their branches and ports.
    List,
    /// Start a lane (its name or branch, see `lane list`) from anywhere in
    /// the repository, as `devstack up` in its worktree does: its own ports
    /// and containers, beside the main tree. Without a name: the lane of
    /// the worktree it runs in.
    Start {
        name: Option<String>,
        /// Run it on this node of the pool (its name or member id), or
        /// `pool` to let the coordinator choose (ADR-0025).
        #[arg(long, value_name = "NODE")]
        on: Option<String>,
        /// With `--on`: GPUs the lane needs beyond its stack file, `N` or
        /// `N:MEMORY` (ADR-0114).
        #[arg(long, value_name = "N[:MEMORY]", requires = "on", value_parser = parse_gpus)]
        gpus: Option<devstack_node::share::GpuNeed>,
        /// Run it with this profile of the stack file (ADR-0041).
        #[arg(long, value_name = "NAME")]
        profile: Option<String>,
        /// With `--profile`: once ready, run the profile's `command` in the
        /// lane and end with its result.
        #[arg(long, requires = "profile")]
        run: bool,
    },
    /// Stop a lane: its services stop and it is no longer started (its
    /// builds stay). The worktree is git's: devstack never creates or removes
    /// one. Without a name: the lane of the worktree it runs in.
    Stop { name: Option<String> },
    /// Throw a stopped lane's data away (ADR-0038): its containers and
    /// volumes here and on the nodes it ran on. Its next start is a fresh
    /// one, seeded again; its worktree and builds stay. Without a name: the
    /// lane of the worktree it runs in.
    Reset { name: Option<String> },
    /// Remove what this repository's lanes leave behind: on this machine
    /// the containers and volumes of lanes whose worktree is gone, on the
    /// pool's nodes this machine's kept lanes of this repository that are
    /// gone, or not used for `--older-than` (ADR-0038); with
    /// `--older-than`, also what `prepare` made in this machine's store and
    /// no copy used for as long (ADR-0062).
    Prune {
        /// Also kept lanes on nodes, and entries of the store, not used for
        /// this long (`7d`, `36h`).
        #[arg(long, value_name = "AGE")]
        older_than: Option<String>,
        /// Only say what would go.
        #[arg(long)]
        dry_run: bool,
    },
    /// Move a started lane to another node of the pool, or back to this
    /// machine (ADR-0025): a cold start there (its data comes from the seed
    /// jobs again), which takes over once it is ready.
    Move {
        name: String,
        /// A node (its name or member id, see `devstack pool`), or `local`.
        #[arg(long)]
        to: String,
    },
    /// Share a lane on a node with others in its pool (ADR-0035): they see
    /// it in their dashboard, open its services and view its state, logs,
    /// events and usage, read only (ADR-0040). Logs show what the services
    /// print: ask before. Without `--with`: with nobody again.
    Share {
        name: String,
        /// A member id or a tag (`team:qa`), or `*` for every member; repeat.
        #[arg(long)]
        with: Vec<String>,
    },
}

#[derive(Subcommand)]
enum NodeAction {
    /// Create the coordinator: its certificate authority and a server
    /// certificate for the addresses members reach it at.
    Init {
        /// An IP address or host name members reach the coordinator at (repeat
        /// for more).
        #[arg(long = "address", required = true)]
        addresses: Vec<String>,
        /// Its directory; default `DEVSTACK_COORDINATOR_DIR`, else devstack's
        /// per-user state.
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Run the coordinator in the foreground.
    Serve {
        /// Address and port to listen on, e.g. the host's address in the
        /// pool's private network.
        #[arg(long)]
        listen: String,
        #[arg(long)]
        dir: Option<PathBuf>,
        /// The provisioner that makes machines for lanes no node can take
        /// (ADR-0051), `http(s)://host:port`; its token from
        /// `DEVSTACK_PROVISIONER_TOKEN` or `provisioner.token` in the
        /// directory. Whoever runs it can read the lanes on its machines.
        #[arg(long, value_name = "URL")]
        provisioner: Option<String>,
    },
    /// The pool's settings for provisioned nodes (ADR-0051), changed by the
    /// options given, and the machines the coordinator asked for.
    Provisioning(ProvisioningArgs),
    /// Confirm a provisioned node, where the pool asks for it (`devstack
    /// node provisioning --confirm admin`): compare its machine and address
    /// with the provider's first.
    Confirm {
        node: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// Give a provisioned node back: its membership is revoked and its
    /// machine deleted, its lanes with it.
    GiveBack {
        node: String,
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// A provisioner without a cloud, to try provisioning on one machine:
    /// each machine it makes runs `--exec` with the enrolment in its
    /// environment, or prints how to enrol it.
    #[command(hide = true)]
    MockProvisioner(MockProvisionerArgs),
    /// A deploy target in front of a deploy pipeline you have: per
    /// environment it runs your command (a script that pulls the image built
    /// for the commit, a workflow trigger) and reports its output and end,
    /// for a pool's members to deploy a pushed commit (`devstack deploy`).
    /// Its file names the repository, the environments, their commands and
    /// whether each waits for a confirmation (docs/pool.md, "Deploy
    /// targets").
    DeployTarget {
        /// Its TOML file.
        #[arg(long)]
        config: PathBuf,
    },
    /// A deploy target without hosting, for trying `devstack deploy` on
    /// one machine: it "deploys" by recording and prints each call.
    #[command(hide = true)]
    MockTarget {
        #[arg(long, default_value = "127.0.0.1:4280")]
        listen: String,
        /// The bearer token it expects.
        #[arg(long)]
        token: Option<String>,
        /// Environments whose deployments wait for a confirmation.
        #[arg(long, value_delimiter = ',')]
        hold: Vec<String>,
    },
    /// Try a lane on a node without the daemon: lease, sync this repository,
    /// start it there, show its services until they are up (M2b; `devstack
    /// up --on` replaces it).
    #[command(hide = true)]
    RunLane {
        /// The node: its name or member id.
        #[arg(long)]
        on: String,
        #[arg(long, default_value = "try")]
        lane: String,
        /// Leave it running (renew the lease yourself); default: release it.
        #[arg(long)]
        keep: bool,
    },
    /// Run other members' lanes on this machine (ADR-0025): admit leases,
    /// keep their source mirrors, report to the coordinator. The machine
    /// must have joined the pool (`devstack join`).
    Agent {
        /// Address and port to listen on.
        #[arg(long)]
        listen: String,
        /// Where requesters reach this node: `https://host:port`; default
        /// from `--listen`. Several (`--api` again) where it is reached in
        /// more than one network, a VPN's beside the office's: the
        /// preferred one first; `--listen` must cover them all.
        #[arg(long)]
        api: Vec<String>,
        /// The most CPU cores it offers (default: half of what is free).
        #[arg(long)]
        max_cpus: Option<f64>,
        /// The most memory it offers, in GiB.
        #[arg(long)]
        max_memory_gib: Option<f64>,
        /// The most GPUs its lanes hold together (default: every one; 0:
        /// none).
        #[arg(long)]
        max_gpus: Option<u32>,
        /// A server its owner never reclaims (ADR-0026): the pool shows it as
        /// one; a developer's machine leaves it out.
        #[arg(long)]
        dedicated: bool,
        /// The pool it runs lanes for (ADR-0034); one agent per pool.
        #[arg(long, default_value = "default")]
        pool: String,
        /// The membership's directory, instead of this machine's for
        /// `--pool`: the hub on Windows runs the agent in a WSL distribution
        /// with a copy of the machine's membership there (ADR-0113).
        #[arg(long)]
        membership: Option<PathBuf>,
        /// Take no new lanes; those that run keep running (ADR-0113 point 5:
        /// the share switch turned off while guest lanes run).
        #[arg(long)]
        no_new_lanes: bool,
        /// Print a systemd unit that runs this agent with these arguments
        /// and starts it again whenever it ends (an update an admin ordered
        /// included, ADR-0039), instead of running it.
        #[arg(long)]
        print_unit: bool,
    },
    /// The CA's fingerprint, which a member passes to `devstack join`.
    Fingerprint {
        #[arg(long)]
        dir: Option<PathBuf>,
    },
    /// The members: who asked, who is approved.
    Members {
        #[command(subcommand)]
        action: Option<MembersAction>,
        #[arg(long, global = true)]
        dir: Option<PathBuf>,
    },
}

/// `devstack node provisioning`.
#[derive(clap::Args)]
struct ProvisioningArgs {
    /// `pool` (a provisioned node runs every member's lanes) or `repo`
    /// (the lanes of the repository it was made for).
    #[arg(long)]
    per: Option<String>,
    /// `admin`: each provisioned node takes lanes only once an admin
    /// confirmed it; `none`: once enrolled.
    #[arg(long)]
    confirm: Option<String>,
    /// Minutes a provisioned node without a lease is kept.
    #[arg(long)]
    idle_minutes: Option<u64>,
    /// Provisioned nodes at once.
    #[arg(long)]
    max_nodes: Option<u32>,
    /// CPU cores of all provisioned nodes together; 0 lifts it.
    #[arg(long)]
    max_cpus: Option<f64>,
    /// Memory of all provisioned nodes together, GiB; 0 lifts it.
    #[arg(long)]
    max_memory_gib: Option<f64>,
    #[arg(long)]
    dir: Option<PathBuf>,
}

/// `devstack node mock-provisioner`.
#[derive(clap::Args)]
struct MockProvisionerArgs {
    #[arg(long, default_value = "127.0.0.1:4270")]
    listen: String,
    /// The address it names for each machine (where it enrols from).
    #[arg(long, default_value = "127.0.0.1")]
    address: String,
    #[arg(long, default_value_t = 8.0)]
    cpus: f64,
    #[arg(long, default_value_t = 16.0)]
    memory_gib: f64,
    /// Seconds it estimates a machine takes.
    #[arg(long, default_value_t = 120)]
    estimate: u64,
    /// Refuse every request with this reason.
    #[arg(long)]
    refuse: Option<String>,
    /// Fail this many deletions first.
    #[arg(long, default_value_t = 0)]
    fail_deletes: u32,
    /// The bearer token it expects.
    #[arg(long)]
    token: Option<String>,
    /// What "makes" a machine: a shell command, with
    /// `DEVSTACK_ENROL_COMMAND` (and its parts) and `DEVSTACK_MACHINE`.
    #[arg(long)]
    exec: Option<String>,
}

#[derive(Subcommand)]
enum MembersAction {
    /// Every member and its state (the default).
    List,
    /// Admit a member (by id, a unique prefix of it, or its name).
    Approve {
        member: String,
        /// As an admin, who manages the pool from the dashboard (ADR-0032).
        #[arg(long)]
        admin: bool,
    },
    /// Remove a member, or reject its request: its certificate is refused
    /// from now on.
    Remove { member: String },
    /// Change an approved member's role: `member` or `admin` (the last admin
    /// stays one).
    Role { member: String, role: String },
    /// Grant a member to run the pool's lanes (`on`), or take it back
    /// (`off`): only a granted node is placed on (ADR-0032, addendum).
    Node { member: String, state: String },
    /// Allow a member to cause provisioning (`on`): a lane of it that no
    /// node can take makes a machine, which costs money (ADR-0051).
    Provision { member: String, state: String },
    /// Set a member's tags (ADR-0033), replacing its tags: `team:backend`,
    /// `customer:acme`; none clears them.
    Tags { member: String, tags: Vec<String> },
    /// What a node lets run on it (ADR-0033); without options it shows it.
    Policy {
        node: String,
        /// Who may start lanes there: a member id or a tag; repeat. None: all.
        #[arg(long)]
        allow: Vec<String>,
        /// A repository (`[stack] name`) it runs; repeat. None: any.
        #[arg(long)]
        repo: Vec<String>,
        /// A lane's memory limit as its expected need times this.
        #[arg(long)]
        memory_headroom: Option<f64>,
        /// The most CPU cores one lane may use.
        #[arg(long)]
        max_cpus: Option<f64>,
        /// What of its free CPU and memory the node offers the pool, percent
        /// (default 50).
        #[arg(long, value_parser = clap::value_parser!(u8).range(1..=100))]
        share_percent: Option<u8>,
        /// `lan` (the internet and the local network), `internet` (not the
        /// local network) or `none` (only the lane's own containers).
        #[arg(long)]
        network: Option<String>,
        /// Lift the node's policy.
        #[arg(long)]
        clear: bool,
    },
}

#[derive(Subcommand)]
enum SecretAction {
    /// Keep a secret in this machine's keychain; its value is read from
    /// stdin (one line, or all of a pipe), never from the command line. It
    /// is bound to the repository of the current directory (its origin;
    /// every worktree of it), and to the projects `--for` names; setting
    /// it again replaces the binding.
    Set {
        path: String,
        /// Another project that may use it: an origin
        /// (`https://github.com/owner/name`, `git@github.com:owner/name`)
        /// or a repository's directory. Repeatable.
        #[arg(long = "for", value_name = "ORIGIN|DIR")]
        projects: Vec<String>,
        /// Every project may use it.
        #[arg(long, conflicts_with = "projects")]
        any: bool,
    },
    /// Forget a secret of this machine's keychain.
    Rm { path: String },
    /// The secret references of this stack: where each is, and whether it
    /// resolves here. Never a value.
    List,
}

#[derive(Subcommand)]
enum HubAction {
    /// Is the hub running, and where.
    Status,
    /// Stop the hub (stacks keep running).
    Stop,
    /// Start the hub in the background unless it runs.
    Start,
    /// Start the hub at logon and let the dashboard start it (`devstack://` link).
    /// `devstack up` does this once by itself.
    Install {
        /// Register the link only, no start at logon.
        #[arg(long)]
        no_autostart: bool,
    },
    /// Remove both again; `devstack up` then leaves them alone.
    Uninstall,
    /// Desktop notifications from the hub (ADR-0045); without an action, what
    /// notifies and whether the desktop shows it.
    Notify {
        #[command(subcommand)]
        action: Option<NotifyAction>,
    },
    /// The tray icon the hub starts (ADR-0060); without an action, whether
    /// it runs.
    Tray {
        #[command(subcommand)]
        action: Option<TrayAction>,
    },
}

#[derive(Subcommand)]
enum TrayAction {
    /// Start the tray now and with the hub from now on.
    On,
    /// End the tray, and do not start it with the hub.
    Off,
}

#[derive(Subcommand)]
enum NotifyAction {
    /// Switch kinds on: build_failed, held, service_failed, lane_failed,
    /// main_ports, live, or all.
    On {
        #[arg(required = true, value_name = "KIND")]
        kinds: Vec<String>,
    },
    /// Switch kinds off (as `on`).
    Off {
        #[arg(required = true, value_name = "KIND")]
        kinds: Vec<String>,
    },
    /// Show a test notification.
    Test,
}

#[derive(Subcommand)]
enum SelfAction {
    /// Remove devstack for this user: hub, its start at logon and link, the
    /// per-user state, the PATH entry and the installed binary. Repositories keep
    /// their .devstack/ directories. Refuses while a stack or another devstack
    /// process (a node agent, a coordinator, an MCP server) runs.
    Uninstall {
        /// Do not ask.
        #[arg(long)]
        yes: bool,
        /// Remove the pool coordinator kept in the per-user state too (its CA:
        /// every member's certificate becomes worthless). Without it,
        /// uninstalling refuses while there is one.
        #[arg(long)]
        with_coordinator: bool,
    },
}

#[derive(Subcommand)]
enum SkillsAction {
    /// Write the skills `devstack` (run the stack) and `devstack-config` (edit the
    /// stack file), filled in from this stack file. Again to refresh them.
    Install {
        /// Target directory; default the folders `[agents] skills` names (`.claude/skills`).
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Also replace a file of the same name the project wrote itself.
        #[arg(long)]
        force: bool,
    },
    /// Does git still track a generated skill? The hub keeps the others
    /// current; such a copy it leaves. Exits 1 when there is one.
    Check,
}

#[derive(Clone, Copy, ValueEnum)]
enum ExportFormat {
    Dotenv,
}

fn load(file: &Path) -> devstack_config::Stack {
    match devstack_config::load(file) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

/// The repository root: the directory of the stack file.
fn repo_of(file: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(file)?;
    Ok(abs.parent().map(Path::to_path_buf).unwrap_or(abs))
}

const STACK_FILE: &str = "devstack.toml";

/// `--gpus N[:MEMORY]` (ADR-0114): how many GPUs, each with at least that
/// much memory (`12G`, as in the stack file).
pub(crate) fn parse_gpus(s: &str) -> Result<devstack_node::share::GpuNeed, String> {
    let (n, mem) = s.split_once(':').map_or((s, None), |(n, m)| (n, Some(m)));
    let count: u32 = n.trim().parse().ok().filter(|c| *c > 0).ok_or_else(|| {
        format!("`{s}`: a number of GPUs above 0, optionally `:MEMORY` (`1:12G`)")
    })?;
    let memory = match mem {
        Some(m) => {
            devstack_config::model::parse_size(m.trim()).map_err(|e| format!("`{s}`: {e}"))?
        }
        None => 0,
    };
    Ok(devstack_node::share::GpuNeed { count, memory })
}

/// The stack file without `-f`: in `dir`, else in the nearest directory
/// above it, like git finds `.git`, so that a command run from an app's
/// folder means the stack around it (#467). The search ends at the
/// repository root (the first directory holding `.git`, a folder in the
/// main tree, a file in a worktree): a repository nested in another
/// never reaches the outer one's stack. Found in `dir` itself, the path
/// stays relative, as it was before the search.
fn find_stack_file(dir: &Path) -> Option<PathBuf> {
    if dir.join(STACK_FILE).is_file() {
        return Some(PathBuf::from(STACK_FILE));
    }
    let mut at = dir;
    while !at.join(".git").exists() {
        at = at.parent()?;
        let file = at.join(STACK_FILE);
        if file.is_file() {
            return Some(file);
        }
    }
    None
}

/// The commands that cannot do without the stack file: without one they
/// say where devstack looked, not "no daemon is running" (#467). `init`
/// writes one; `doctor` and `mcp` report its absence themselves; `down`
/// still clears what a stack left behind; `tunnel` sets up the machine's
/// tunnel too; the rest belong to the machine.
fn needs_stack_file(cmd: &Cmd) -> bool {
    matches!(
        cmd,
        Cmd::Check { .. }
            | Cmd::Build { .. }
            | Cmd::Up { .. }
            | Cmd::Status { .. }
            | Cmd::Journal { .. }
            | Cmd::Env { .. }
            | Cmd::Start { .. }
            | Cmd::Stop { .. }
            | Cmd::Restart { .. }
            | Cmd::HotReload { .. }
            | Cmd::Promote { .. }
            | Cmd::Rollback { .. }
            | Cmd::Logs { .. }
            | Cmd::Builds { .. }
            | Cmd::Top { .. }
            | Cmd::Run { .. }
            | Cmd::Lane { .. }
            | Cmd::Deploy { .. }
    )
}

/// Every command goes to the area that handles it ([`dispatch`]).
/// `devstack hook`: the agent's input on stdin, the texts on stdout;
/// nothing on any error, so that a prompt is never held up.
fn hook(event: &str, agent: &str) {
    use std::io::{Read as _, Write as _};
    let Some(event) = devstack_node::hooks::Event::parse(event) else {
        return;
    };
    let mut input = String::new();
    let _ = std::io::stdin().take(1 << 20).read_to_string(&mut input);
    let out = devstack_hub::agenthooks::run_here(event, agent, &input);
    if !out.is_empty() {
        let _ = writeln!(std::io::stdout(), "{out}");
    }
}

fn main() -> Result<()> {
    out::run(command)
}

fn command() -> Result<()> {
    // Daemons, agents and the hub hold many connections (unix: the soft
    // limit up to the hard one).
    let _ = devstack_proc::raise_open_files();
    let Cli { file, cmd } = Cli::parse();
    let file = match file {
        Some(f) => {
            if needs_stack_file(&cmd) && !f.is_file() {
                anyhow::bail!("the stack file {} does not exist", f.display());
            }
            f
        }
        None => match std::env::current_dir()
            .ok()
            .and_then(|d| find_stack_file(&d))
        {
            Some(found) => found,
            None => {
                if needs_stack_file(&cmd) {
                    anyhow::bail!(
                        "no {STACK_FILE} in {} or above it up to the repository root (run it from the stack or pass -f)",
                        std::env::current_dir()?.display()
                    );
                }
                PathBuf::from(STACK_FILE)
            }
        },
    };
    match cmd {
        cmd @ (Cmd::Check { .. }
        | Cmd::Build { .. }
        | Cmd::Up { .. }
        | Cmd::Down { .. }
        | Cmd::Status { .. }
        | Cmd::Journal { .. }
        | Cmd::Env { .. }
        | Cmd::Schema
        | Cmd::Doctor
        | Cmd::Init { .. }
        | Cmd::Secret { .. }
        | Cmd::Mcp) => dispatch::stack::run(&file, cmd),
        cmd @ (Cmd::Start { .. }
        | Cmd::Stop { .. }
        | Cmd::Restart { .. }
        | Cmd::HotReload { .. }
        | Cmd::Tunnel { .. }
        | Cmd::Promote { .. }
        | Cmd::Rollback { .. }
        | Cmd::Logs { .. }
        | Cmd::Builds { .. }
        | Cmd::Top { .. }
        | Cmd::Run { .. }) => dispatch::services::run(&file, cmd),
        Cmd::Lane { action } => dispatch::lane::run(&file, action),
        Cmd::Deploy { pool, action } => deploycmd::cli(&file, pool.as_deref(), action),
        cmd @ (Cmd::Node { .. } | Cmd::Join { .. } | Cmd::Pool { .. } | Cmd::Open { .. }) => {
            dispatch::pool::run(&file, cmd)
        }
        cmd @ (Cmd::Ui { .. } | Cmd::Hub { .. } | Cmd::OpenUrl { .. } | Cmd::Tray) => {
            dispatch::hub::run(&file, cmd)
        }
        cmd @ (Cmd::Update { .. } | Cmd::Myself { .. }) => dispatch::myself::run(cmd),
        Cmd::Skills { action } => dispatch::skills::run(&file, action),
        Cmd::Hook { event, agent } => {
            hook(&event, &agent);
            Ok(())
        }
        cmd @ (Cmd::Daemon | Cmd::ServeStatic { .. } | Cmd::Shim { .. }) => {
            dispatch::internal::run(&file, cmd)
        }
    }
}

#[cfg(test)]
mod tests {
    //! The command line's surface, pinned: these parse as they did before,
    //! and what clap refuses stays refused.

    use super::*;
    use clap::CommandFactory;
    use clap::error::ErrorKind;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("devstack").chain(args.iter().copied()))
            .unwrap_or_else(|e| panic!("{args:?}: {e}"))
    }

    fn refused(args: &[&str]) -> ErrorKind {
        match Cli::try_parse_from(std::iter::once("devstack").chain(args.iter().copied())) {
            Ok(_) => panic!("{args:?} parsed"),
            Err(e) => e.kind(),
        }
    }

    #[test]
    fn gpus_are_a_count_and_a_memory_each() {
        use devstack_node::share::GpuNeed;
        assert_eq!(
            super::parse_gpus("1"),
            Ok(GpuNeed {
                count: 1,
                memory: 0
            })
        );
        assert_eq!(
            super::parse_gpus("2:12G"),
            Ok(GpuNeed {
                count: 2,
                memory: 12 << 30
            })
        );
        for bad in ["0", "x", "-1", "1:lots", ""] {
            assert!(super::parse_gpus(bad).is_err(), "{bad}");
        }
        assert_eq!(
            refused(&["up", "--gpus", "1"]),
            ErrorKind::MissingRequiredArgument,
            "--gpus without --on"
        );
        assert!(matches!(
            parse(&["lane", "start", "x", "--on", "pool", "--gpus", "1:8G"]).cmd,
            Cmd::Lane {
                action: LaneAction::Start {
                    gpus: Some(GpuNeed { count: 1, .. }),
                    ..
                }
            }
        ));
    }

    #[test]
    fn the_definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_stack_file_defaults_and_is_global() {
        assert_eq!(parse(&["status"]).file, None, "found by the search");
        let cli = parse(&["restart", "api", "-f", "other.toml", "--rebuild"]);
        assert_eq!(cli.file, Some(PathBuf::from("other.toml")));
        assert!(matches!(
            cli.cmd,
            Cmd::Restart { service, rebuild: true } if service == "api"
        ));
    }

    /// From a folder below the stack, the stack around it (#467); never
    /// past the repository root, never past a nested repository's.
    #[test]
    fn the_stack_file_is_found_above_up_to_the_repository_root() {
        let root = tempfile::tempdir().unwrap();
        let outer = root.path().join("outer");
        let app = outer.join("apps").join("web").join("src");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir_all(outer.join(".git")).unwrap();
        std::fs::write(outer.join(STACK_FILE), "").unwrap();
        // Found in the folder itself: as before, relative.
        assert_eq!(find_stack_file(&outer), Some(PathBuf::from(STACK_FILE)));
        assert_eq!(find_stack_file(&app), Some(outer.join(STACK_FILE)));

        // A worktree marks its root with a `.git` file.
        let nested = app.join("vendor");
        std::fs::create_dir_all(nested.join("pkg")).unwrap();
        std::fs::write(nested.join(".git"), "gitdir: elsewhere").unwrap();
        assert_eq!(find_stack_file(&nested.join("pkg")), None);

        // Outside any repository the search ends at the filesystem's root.
        let loose = root.path().join("loose").join("deep");
        std::fs::create_dir_all(&loose).unwrap();
        assert_eq!(find_stack_file(&loose), None);
    }

    #[test]
    fn up_takes_its_lane_options() {
        let Cmd::Up {
            workers, force, on, ..
        } = parse(&["up", "--workers", "--on", "pool"]).cmd
        else {
            panic!("not up");
        };
        assert!(workers && !force);
        assert_eq!(on.as_deref(), Some("pool"));
        let Cmd::Up { shift, .. } = parse(&["up", "--shift", "auto"]).cmd else {
            panic!("not up");
        };
        assert_eq!(shift.as_deref(), Some("auto"));
    }

    #[test]
    fn ui_opens_on_a_lane_or_prints_its_links() {
        assert!(matches!(
            parse(&["ui", "--lane", "feat-x", "--link"]).cmd,
            Cmd::Ui { lane: Some(l), link: true, print: false, .. } if l == "feat-x"
        ));
        assert!(matches!(
            parse(&["ui"]).cmd,
            Cmd::Ui {
                lane: None,
                link: false,
                print: false,
                ..
            }
        ));
        assert_eq!(
            refused(&["ui", "--link", "--print"]),
            ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn promote_takes_a_service_or_a_lane() {
        assert!(matches!(
            parse(&["promote", "api"]).cmd,
            Cmd::Promote { service: Some(s), lane: None } if s == "api"
        ));
        assert!(matches!(
            parse(&["promote", "--lane", "main"]).cmd,
            Cmd::Promote { service: None, lane: Some(l) } if l == "main"
        ));
        assert_eq!(refused(&["promote"]), ErrorKind::MissingRequiredArgument);
        assert_eq!(
            refused(&["promote", "api", "--lane", "x"]),
            ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn tunnel_opens_or_stops() {
        assert!(matches!(
            parse(&["tunnel", "web"]).cmd,
            Cmd::Tunnel { service: Some(s), stop: false, .. } if s == "web"
        ));
        assert!(matches!(
            parse(&["tunnel", "web", "--stop"]).cmd,
            Cmd::Tunnel { service: Some(s), stop: true, .. } if s == "web"
        ));
        assert!(matches!(
            parse(&["tunnel", "--all"]).cmd,
            Cmd::Tunnel {
                service: None,
                all: true,
                ..
            }
        ));
        assert!(matches!(
            parse(&["tunnel", "--setup", "t.json", "--domain", "dev.io"]).cmd,
            Cmd::Tunnel { setup: Some(_), domain: Some(d), .. } if d == "dev.io"
        ));
        refused(&["tunnel", "--setup", "t.json"]);
        refused(&["tunnel", "web", "--all"]);
        assert!(matches!(
            parse(&["tunnel", "--pool", "team"]).cmd,
            Cmd::Tunnel { pool: Some(p), .. } if p == "team"
        ));
    }

    #[test]
    fn hot_reload_is_on_or_off() {
        assert!(matches!(
            parse(&["hot-reload", "web", "on"]).cmd,
            Cmd::HotReload { service, state } if service == "web" && state == "on"
        ));
        assert_eq!(
            refused(&["hot-reload", "web", "maybe"]),
            ErrorKind::InvalidValue
        );
    }

    #[test]
    fn logs_options_and_their_conflicts() {
        let Cmd::Logs {
            service,
            tail,
            follow,
            grep,
            ..
        } = parse(&["logs", "api", "-n", "50", "--follow", "--grep", "error"]).cmd
        else {
            panic!("not logs");
        };
        assert_eq!(service.as_deref(), Some("api"));
        assert_eq!(tail, 50);
        assert!(follow);
        assert_eq!(grep.as_deref(), Some("error"));
        assert!(matches!(parse(&["logs"]).cmd, Cmd::Logs { tail: 200, .. }));
        assert_eq!(
            refused(&["logs", "--list"]),
            ErrorKind::MissingRequiredArgument
        );
        assert_eq!(
            refused(&["logs", "--daemon", "--hub"]),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(
            refused(&["logs", "api", "--build", "abc", "--follow"]),
            ErrorKind::ArgumentConflict
        );
    }

    #[test]
    fn lane_pool_and_node_subcommands() {
        // In a lane's worktree the name may be left out (#476).
        for action in ["start", "stop", "reset"] {
            let cli = parse(&["lane", action]);
            assert!(
                matches!(
                    cli.cmd,
                    Cmd::Lane {
                        action: LaneAction::Start { name: None, .. }
                            | LaneAction::Stop { name: None }
                            | LaneAction::Reset { name: None }
                    }
                ),
                "{action}"
            );
        }
        assert!(matches!(
            parse(&["lane", "stop", "feature"]).cmd,
            Cmd::Lane { action: LaneAction::Stop { name: Some(n) } } if n == "feature"
        ));
        assert!(matches!(
            parse(&["lane", "move", "feature", "--to", "local"]).cmd,
            Cmd::Lane { action: LaneAction::Move { name, to } } if name == "feature" && to == "local"
        ));
        assert!(matches!(
            parse(&["lane", "share", "feature", "--with", "team:qa", "--with", "*"]).cmd,
            Cmd::Lane { action: LaneAction::Share { with, .. } } if with == ["team:qa", "*"]
        ));
        assert!(matches!(
            parse(&["pool", "--pool", "team", "telemetry", "on"]).cmd,
            Cmd::Pool { pool: Some(p), action: Some(PoolAction::Telemetry { state: Some(s) }) }
                if p == "team" && s == "on"
        ));
        assert!(matches!(
            parse(&["pool", "upstreams", "add", "wiki", "https://wiki.example.com/mcp", "--allow", "search,get"]).cmd,
            Cmd::Pool { action: Some(PoolAction::Upstreams { action: Some(PoolUpstreamsAction::Add { name, allow, login, .. }) }), .. }
                if name == "wiki" && allow == ["search", "get"] && login == "oauth"
        ));
        assert!(matches!(
            parse(&[
                "pool",
                "upstreams",
                "add",
                "wiki",
                "https://wiki.example.com/mcp"
            ])
            .cmd,
            Cmd::Pool {
                action: Some(PoolAction::Upstreams {
                    action: Some(PoolUpstreamsAction::Add {
                        exclusive: false,
                        ..
                    })
                }),
                ..
            }
        ));
        assert!(matches!(
            parse(&[
                "pool",
                "upstreams",
                "add",
                "wiki",
                "https://wiki.example.com/mcp",
                "--exclusive"
            ])
            .cmd,
            Cmd::Pool {
                action: Some(PoolAction::Upstreams {
                    action: Some(PoolUpstreamsAction::Add {
                        exclusive: true,
                        ..
                    })
                }),
                ..
            }
        ));
        assert!(matches!(
            parse(&["pool", "upstreams", "add", "gh", "https://gh.example.com/mcp", "--client-id", "app", "--client-secret", "s", "--scope", "repo,read:org"]).cmd,
            Cmd::Pool { action: Some(PoolAction::Upstreams { action: Some(PoolUpstreamsAction::Add { client_id: Some(c), client_secret: Some(s), scopes, .. }) }), .. }
                if c == "app" && s == "s" && scopes == ["repo", "read:org"]
        ));
        assert!(matches!(
            parse(&["pool", "skills", "add", "core", "--github", "org/skills", "--path", "skills", "--to", "team,*"]).cmd,
            Cmd::Pool { action: Some(PoolAction::Skills { action: Some(PoolSkillsAction::Add { name, github: Some(repo), reference, path, to, .. }) }), .. }
                if name == "core" && repo == "org/skills" && reference == "main" && path == ["skills"] && to == ["team,*"]
        ));
        assert!(matches!(
            parse(&["pool", "skills", "add", "team", "--github", "org/skills", "--path", "skills", "--to", "*", "--path", "projects/shop/skills", "--to", "tag:shop", "--repos", "-", "--repos", "acme/shop"]).cmd,
            Cmd::Pool { action: Some(PoolAction::Skills { action: Some(PoolSkillsAction::Add { path, to, repos, .. }) }), .. }
                if path == ["skills", "projects/shop/skills"] && to == ["*", "tag:shop"] && repos == ["-", "acme/shop"]
        ));
        assert!(matches!(
            parse(&["pool", "upstreams"]).cmd,
            Cmd::Pool {
                action: Some(PoolAction::Upstreams { action: None }),
                ..
            }
        ));
        assert!(matches!(
            parse(&["pool", "default-on", "pool"]).cmd,
            Cmd::Pool { action: Some(PoolAction::DefaultOn { on: Some(o) }), .. } if o == "pool"
        ));
        assert!(matches!(
            parse(&["pool", "default-on"]).cmd,
            Cmd::Pool {
                action: Some(PoolAction::DefaultOn { on: None }),
                ..
            }
        ));
        assert!(matches!(
            parse(&["pool", "placement", "feature"]).cmd,
            Cmd::Pool { action: Some(PoolAction::Placement { lane, profile: None }), .. } if lane == "feature"
        ));
        assert!(matches!(
            parse(&["pool", "placement", "feature", "--profile", "face"]).cmd,
            Cmd::Pool { action: Some(PoolAction::Placement { profile: Some(p), .. }), .. } if p == "face"
        ));
        // `--dir` of `node members` is global to its actions.
        assert!(matches!(
            parse(&["node", "members", "approve", "m1", "--admin", "--dir", "coord"]).cmd,
            Cmd::Node { action: NodeAction::Members {
                action: Some(MembersAction::Approve { member, admin: true }),
                dir: Some(d),
            } } if member == "m1" && d == Path::new("coord")
        ));
        assert_eq!(
            refused(&["node", "init"]),
            ErrorKind::MissingRequiredArgument
        );
        let Cmd::Join { pool, no_wait, .. } =
            parse(&["join", "https://coord:7443", "--fingerprint", "ab"]).cmd
        else {
            panic!("not join");
        };
        assert_eq!(pool, "default");
        assert!(!no_wait);
    }

    #[test]
    fn hub_self_skills_and_env() {
        assert!(matches!(parse(&["hub"]).cmd, Cmd::Hub { action: None }));
        assert!(matches!(
            parse(&["hub", "notify", "off", "live", "held"]).cmd,
            Cmd::Hub {
                action: Some(HubAction::Notify {
                    action: Some(NotifyAction::Off { ref kinds })
                })
            } if kinds == &["live", "held"]
        ));
        assert!(matches!(
            parse(&["hub", "install", "--no-autostart"]).cmd,
            Cmd::Hub {
                action: Some(HubAction::Install { no_autostart: true })
            }
        ));
        assert!(matches!(
            parse(&["self", "uninstall", "--yes"]).cmd,
            Cmd::Myself {
                action: SelfAction::Uninstall {
                    yes: true,
                    with_coordinator: false
                }
            }
        ));
        assert!(matches!(
            parse(&["skills", "check"]).cmd,
            Cmd::Skills {
                action: SkillsAction::Check
            }
        ));
        assert!(matches!(
            parse(&["env", "api", "--export", "dotenv", "--out", "api.env"]).cmd,
            Cmd::Env {
                export: Some(ExportFormat::Dotenv),
                out: Some(_),
                ..
            }
        ));
        assert_eq!(refused(&["nosuch"]), ErrorKind::InvalidSubcommand);
    }

    #[test]
    fn hidden_commands_still_parse() {
        assert!(matches!(
            parse(&["serve-static", "dist", "--port", "8080", "--no-spa"]).cmd,
            Cmd::ServeStatic {
                port: 8080,
                no_spa: true,
                ..
            }
        ));
        assert!(matches!(
            parse(&[
                "serve-static", "dist", "--port", "8080",
                "--forward", "/api=http://127.0.0.1:5000",
                "--forward", "/file=http://127.0.0.1:5000",
            ])
            .cmd,
            Cmd::ServeStatic { forward, .. } if forward.len() == 2
        ));
        assert!(matches!(
            parse(&["shim", "run", "--flag", "-x"]).cmd,
            Cmd::Shim { args } if args == ["run", "--flag", "-x"]
        ));
        assert!(matches!(parse(&["daemon"]).cmd, Cmd::Daemon));
        assert!(matches!(
            parse(&["hook", "session-start", "--agent", "codex"]).cmd,
            Cmd::Hook { event, agent } if event == "session-start" && agent == "codex"
        ));
        assert!(matches!(
            parse(&["open-url", "devstack://hub/start"]).cmd,
            Cmd::OpenUrl { .. }
        ));
    }
}
