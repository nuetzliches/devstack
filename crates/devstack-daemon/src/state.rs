//! What the daemon knows and shows (API, events) and what it persists
//! (ADR-0016: which artifact is in the main slot, what to clean up).

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// An exit code as a person reads it: on Windows a negative one is an
/// exception or NTSTATUS code and goes with its hex form
/// (`-532462766 (0xE0434352)`, an unhandled .NET exception).
pub fn exit_code_text(code: i32) -> String {
    if cfg!(windows) && code < 0 {
        format!("{code} (0x{:08X})", code as u32)
    } else {
        code.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum Status {
    Stopped,
    /// Syncing the snapshot or building.
    Building {
        build_id: Option<String>,
    },
    /// Process started, waiting for health.
    Starting,
    /// Running without a health check (tools, services without `health`),
    /// or a job running until it ends (#544; ready for its dependants only
    /// once `Completed`).
    Running,
    Healthy,
    Unhealthy {
        reason: String,
    },
    /// A job that finished.
    Completed {
        exit_code: i32,
    },
    /// A long-running process that ended by itself.
    Exited {
        exit_code: i32,
    },
    Failed {
        reason: String,
    },
}

impl Status {
    /// Up and usable by dependants.
    pub fn is_ready(&self) -> bool {
        matches!(
            self,
            Status::Running | Status::Healthy | Status::Completed { exit_code: 0 }
        )
    }
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Status::Building { .. }
                | Status::Starting
                | Status::Running
                | Status::Healthy
                | Status::Unhealthy { .. }
        )
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ServiceView {
    pub name: String,
    pub kind: String,
    pub groups: Vec<String>,
    pub port: Option<u16>,
    /// Where a browser opens the service (`https://localhost:4200`), if it has a port.
    pub url: Option<String>,
    pub autostart: bool,
    pub status: Status,
    pub build_id: Option<String>,
    pub pid: Option<u32>,
    /// Unix ms.
    pub since: u128,
    pub log: Option<PathBuf>,
    /// Port the running instance listens on; behind the proxy an internal one.
    pub instance_port: Option<u16>,
    /// The proxy on the fixed port (ADR-0010).
    pub proxy: Option<crate::proxy::ProxyView>,
    /// A newer build on its way into the main slot, or why it did not arrive.
    pub candidate: Option<Candidate>,
    /// A dev server's last rebuild, read from its output (ADR-0042): under
    /// way, done (for a minute) or failed (until the next).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuild: Option<crate::rebuild::RebuildView>,
    /// Runs in hot-reload mode: the toolchain's watcher from the source tree
    /// instead of a build (plan §3.4a).
    pub hot_reload: bool,
    /// The stack file gives it a hot-reload mode.
    pub hot_reload_available: bool,
    /// It runs once per machine, in the main working tree only (`singleton
    /// = true`, or the deprecated `lanes = false`, ADR-0080): the stack
    /// page lists it as the stack's, not a lane's. Older daemons omit it.
    pub singleton: bool,
    /// The main tree's stop keeps it while lanes run: a `singleton`, or a
    /// service one comes `after` (`supervisor::kept_for_lanes`).
    pub kept_for_lanes: bool,
    /// Where its last `prepare` outputs came from (ADR-0062): the store or
    /// a run. Since this daemon started; none before its first `prepare`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepare: Option<PrepareView>,
    /// The last action a client took on it, and which (ADR-0067): from the
    /// journal, so also from before this daemon started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_action: Option<crate::journal::Change>,
    /// Its public link, while one is open or failed to open: a Cloudflare
    /// Quick Tunnel to its fixed port, opened by hand.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_link: Option<PublicLinkView>,
    /// A public link may be opened to it: it has a `port`, and the stack
    /// file does not say `tunnel = false`. Older daemons omit it.
    pub public_link_available: bool,
    /// The running instance's own link, read from its output (`link =
    /// { from_log }`, ADR-0101): it may hold a token, so it has a field of its
    /// own, apart from `url`, which the public links and the pool read. It
    /// is served to this machine's clients only, never to the diagnostic
    /// log. `None` until the instance printed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    /// The stack file says `shortcut = true`: the dashboard shows it as a
    /// shortcut card of its own (several may). Older daemons omit it.
    pub shortcut: bool,
    /// While it waits to start for a service it comes `after`: which, and
    /// why that one is not ready (#635). Older daemons omit it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiting_for: Option<WaitingFor>,
}

/// What a service waits for before it starts (#635).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitingFor {
    pub service: String,
    /// `its first build failed`, `starting`, …
    pub reason: String,
}

/// A service's public link (`POST /v1/services/{name}/public-link`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PublicLinkView {
    pub state: PublicLinkState,
    /// `https://<words>.trycloudflare.com`, once `cloudflared` named it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Unix ms: when it was asked for.
    pub since: u128,
    /// Why it failed, or ended on its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicLinkState {
    /// `cloudflared` runs, its tunnel is not registered yet.
    Starting,
    /// Reachable from the internet at `url`.
    Open,
    /// It did not come up, or `cloudflared` ended; nothing runs.
    Failed,
}

/// Where a service's last `prepare` outputs came from (ADR-0062).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrepareView {
    /// `store`: copied out of the store; `run`: `prepare` ran.
    pub source: &'static str,
    /// Unix ms when it was done.
    pub at: u128,
    /// How long it took: the copy out of the store, or the run.
    pub ms: u64,
    /// The store's key: of the entry copied, or of the one the run made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Of a copy: how long the `prepare` that made the entry took.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prepare_ms: Option<u64>,
    /// Of a run: why the store gave nothing (no entry for these inputs, the
    /// copy is slower, `version` failed, an output tracked by git). None: the
    /// `prepare` names no `outputs`, it does not use the store.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub miss: Option<String>,
    /// Of a run: what it made went into the store.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stored: bool,
}

/// A replacement for the main instance in progress (ADR-0003).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    /// `building`, `starting`, `switching`, `held`, `failed`.
    pub state: String,
    pub build_id: Option<String>,
    /// Unix ms.
    pub since: u128,
    pub reason: Option<String>,
}

impl Candidate {
    pub fn new(state: &str, build_id: Option<String>, reason: Option<String>) -> Self {
        Self {
            state: state.into(),
            build_id,
            since: now_ms(),
            reason,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ContainerView {
    pub service: String,
    /// Container name, as `docker stats` knows it.
    pub name: String,
    pub state: String,
    pub health: String,
    /// Exit code of a container that is not running: 0, 130, 137 or 143 is
    /// a stop (by devstack, Docker or a signal), anything else a failure.
    pub exit_code: i64,
    pub ports: Vec<String>,
    /// Links for the dashboard: the stack file's `urls` entry, or
    /// `http://localhost:<port>` per published port.
    pub urls: Vec<String>,
    /// Published ports that accept a connection from this machine and close
    /// it at once (`5432->127.0.0.1:5432`): a lost port forward, the
    /// container may look healthy. A restart of the container fixes it.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub unreachable: Vec<String>,
    /// Of a lane on a node, its published ports the developer's machine
    /// does not reach (`5353/udp`): another protocol than TCP (#192), UDP
    /// too unless the requester relays it (ADR-0056).
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub not_forwarded: Vec<String>,
    /// Its fixed ports devstack holds (`main_ports`, ADR-0048): `port` the
    /// fixed one, `upstream` where it forwards now (the container's
    /// instance port, or a lane's port while that serves the main ports).
    /// `ports` then names the fixed port.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub held: Vec<crate::proxy::ProxyView>,
    /// Its published host ports with their protocol, as `compose ps`
    /// reports them: what `GET /v1/ports` lists (ADR-0082). Not in the view.
    #[serde(skip)]
    pub bound: Vec<crate::ports::Published>,
    /// The Compose group starts it (its service is in the group's
    /// `services`). `false` for any other container of the project that
    /// `compose ps` reports (started by hand, a service of a profile, an
    /// orphan of an earlier stack file): shown, and it can be stopped, but
    /// devstack neither starts nor restarts it.
    pub managed: bool,
    /// Built from a `build` section of its Compose file: a restart builds
    /// its image first, a rebuild without Docker's build cache (#662).
    /// On a lane on a node, as its agent's file says: the agent builds it
    /// again (#665).
    #[serde(skip_serializing_if = "std::ops::Not::not", default)]
    pub built: bool,
}

/// Of the containers devstack starts in `infra`, those that run, and all.
pub fn containers_running(infra: &[InfraView]) -> (usize, usize) {
    let managed = || {
        infra
            .iter()
            .flat_map(|g| &g.containers)
            .filter(|c| c.managed)
    };
    (
        managed().filter(|c| c.state == "running").count(),
        managed().count(),
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct InfraView {
    pub group: String,
    pub project: String,
    pub containers: Vec<ContainerView>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupView {
    pub name: String,
    pub label: String,
    pub order: Option<i32>,
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommandView {
    pub name: String,
    pub description: String,
    /// Text to confirm before the command runs; `None` runs without asking.
    pub confirm: Option<String>,
    /// Services that must be healthy for the command to be enabled.
    pub requires: Vec<String>,
}

/// A condition the user should know of that no request reports, while it
/// holds (ADR-0050).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Notice {
    /// What it is about, the same while it holds (`copy`,
    /// `prepare.web.node_modules`).
    pub id: String,
    pub level: NoticeLevel,
    /// What is wrong and what follows from it, for a person.
    pub text: String,
    /// When it began, unix ms.
    pub since: u128,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NoticeLevel {
    Warn,
    Error,
}

fn is_zero(n: &u16) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize)]
pub struct StackView {
    pub name: String,
    /// The domain of the user's named tunnel (ADR-0090), when it is set up:
    /// public links then answer below it, at stable addresses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub public_link_domain: Option<String>,
    /// What the main tree's ports are moved by on this machine (ADR-0082);
    /// 0: the stack file's ports.
    #[serde(skip_serializing_if = "is_zero")]
    pub shift: u16,
    pub repo: PathBuf,
    /// Version of the daemon.
    pub version: String,
    pub services: Vec<ServiceView>,
    pub infra: Vec<InfraView>,
    pub groups: Vec<GroupView>,
    pub commands: Vec<CommandView>,
    /// The stack file differs from what this daemon read at start; it takes
    /// effect with the next start (`down`, `up`).
    pub config_changed: bool,
    /// The lane: absent for the main working tree.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<String>,
    /// The branch checked out in this working tree (`None`: detached, or
    /// not known yet).
    pub branch: Option<String>,
    /// The lane whose services answer on the main ports (`promote --lane`);
    /// absent while the main working tree serves them itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_served_by: Option<String>,
    /// Who gave that lane the main ports, and when (ADR-0067): `via` the
    /// client, `auto` devstack itself, `unknown` when the journal does not
    /// say. Absent with `main_served_by`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub main_served: Option<MainServed>,
    /// Nothing of this stack moves with the main slot: no service on a port,
    /// none with workers (Compose containers only, #184). Serving the main
    /// ports is refused; the dashboard does not offer it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub no_main_ports: bool,
    /// Why the file watcher does not work (it could not be set up, or the
    /// OS dropped its events): edits then make no candidates until it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watcher_error: Option<String>,
    /// What the user should know of this tree and no request reports
    /// (ADR-0050), while it holds.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
    /// The profile this tree runs with (ADR-0041).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The stack file's profiles, for a start with one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ProfileView>,
}

/// The lane on the main ports, and who put it there (ADR-0067).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MainServed {
    pub lane: String,
    pub via: String,
    /// Unix ms; absent when the journal does not say.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<u64>,
}

/// A profile of the stack file (ADR-0041).
#[derive(Debug, Clone, Serialize)]
pub struct ProfileView {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// It throws the tree's data away at start.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub fresh: bool,
    /// A command it is for (`up --profile <name> --run`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    pub seq: u64,
    /// Unix ms.
    pub at: u128,
    #[serde(flatten)]
    pub body: EventBody,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum EventBody {
    /// The whole state; the first event of every stream (ADR-0021: no polling).
    Snapshot {
        stack: Box<StackView>,
    },
    Service {
        service: String,
        status: Status,
        build_id: Option<String>,
    },
    Infra {
        group: String,
        message: String,
    },
    Command {
        command: String,
        run: u64,
        status: String,
    },
    /// A candidate appeared, changed state or is gone (`None`: promoted or dropped).
    Candidate {
        service: String,
        candidate: Option<Candidate>,
    },
    /// A dev server's rebuild started, ended or is gone from its view
    /// (ADR-0042); its diagnostic line, once over, has `ms` and `result`.
    DevserverRebuild {
        service: String,
        rebuild: Option<crate::rebuild::RebuildView>,
    },
    /// A service waits to start for one it comes `after`, for a reason that
    /// changed, or no longer waits (`None`, #635).
    Waiting {
        service: String,
        waiting_for: Option<WaitingFor>,
    },
    /// The running instance's link from its output is known, or gone
    /// (`None`: another instance runs, or none). Never recorded: it may hold
    /// a token (ADR-0101).
    ServiceLink {
        service: String,
        link: Option<String>,
    },
    /// The stack file changed since the daemon started (`true`), or was changed back.
    Config {
        changed: bool,
    },
    /// This tree's notices changed (ADR-0050): all of them, as they are now.
    Notices {
        notices: Vec<Notice>,
    },
    /// Something happened once that no request reports (ADR-0050 point 3):
    /// the dashboard shows it as a toast.
    Notice {
        level: NoticeLevel,
        text: String,
    },
    /// The file watcher failed or lost events (`error`), or works again
    /// (`None`): the same as the stack's `watcher_error`.
    Watcher {
        error: Option<String>,
    },
    /// Current load, every native sample (plan §12); history via `/v1/usage`.
    Usage(Box<crate::usage::UsageReport>),
    /// The lanes changed: a worktree added or removed, a branch checked out, a
    /// lane started or stopped, the main slot moved (ADR-0024).
    Lanes {
        lanes: Vec<crate::lanes::LaneView>,
    },
    /// A service's public link opened, changed state or closed (`None`).
    PublicLink {
        service: String,
        link: Option<PublicLinkView>,
    },
    /// A change recorded in the journal (ADR-0067): the main tree's stream
    /// carries every entry, a lane's those of its lane.
    Journal {
        entry: Box<crate::journal::Entry>,
    },
}

/// Persisted in `<state>/state.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Persisted {
    /// Service -> artifact id in the main slot (ADR-0016: restored without building).
    #[serde(default)]
    pub main: BTreeMap<String, String>,
    /// Service -> the build id of the tree its main slot was chosen for: that
    /// of the promoted build, or, after a `rollback`, that of the tree the
    /// user went back from. A restore whose tree has another one has a change
    /// to follow. Missing in a state an earlier release wrote.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settled: BTreeMap<String, String>,
    /// Process trees to clean up after a crash (Linux; ADR-0016).
    #[serde(default)]
    pub records: Vec<devstack_proc::Record>,
    /// The `stop` command of every running instance that has one
    /// (ADR-0059), expanded: what the next start runs after a crash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<StopRecord>,
    /// Service -> the candidate a promotion gate holds (ADR-0013), so the
    /// gate outlives a daemon restart.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub held: BTreeMap<String, HeldRecord>,
}

/// An instance's expanded `stop` command (ADR-0059) as `state.json` keeps
/// it, without the instance's environment (it can hold secrets).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct StopRecord {
    /// The instance's cleanup record (`<service>@<port>`).
    pub record: String,
    pub command: String,
    pub cwd: PathBuf,
    /// The instance's log, which its output goes to.
    pub log: PathBuf,
}

/// A held candidate as `state.json` keeps it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HeldRecord {
    /// Empty while the newest build failed (the gate stays).
    pub build_id: String,
    pub reason: String,
}

impl Persisted {
    pub fn load(state: &Path) -> Self {
        std::fs::read(state.join("state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }
    pub fn save(&self, state: &Path) {
        let tmp = state.join("state.json.tmp");
        if std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).expect("state serialises"),
        )
        .is_ok()
        {
            let _ = std::fs::rename(&tmp, state.join("state.json"));
        }
    }
}

pub fn now_ms() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_windows_exception_code_reads_in_hex() {
        let text = super::exit_code_text(-532462766);
        if cfg!(windows) {
            assert_eq!(text, "-532462766 (0xE0434352)");
        } else {
            assert_eq!(text, "-532462766");
        }
        assert_eq!(super::exit_code_text(3), "3");
    }
}
