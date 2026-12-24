//! The devstack daemon (phase 1): one per stack, owning the stack's processes
//! (ADR-0009), restarting cleanly (ADR-0016), controlled through one HTTP API
//! (ADR-0007, ADR-0019).

pub mod ansi;
pub mod api;
pub mod bind;
pub mod commands;
pub mod diag;
pub mod external;
pub mod health;
pub mod idle;
pub mod journal;
pub mod keptlogs;
pub mod keychain;
pub mod laneprojects;
pub mod lanes;
pub mod leftover;
pub mod logfiles;
pub(crate) mod loopback;
pub mod namedtunnel;
pub mod ports;
pub mod proxy;
pub mod rebuild;
pub mod registry;
pub mod remote;
pub mod reserved;
pub mod secrets;
pub mod state;
pub mod staticsrv;
pub mod supervisor;
pub mod tcpfwd;
pub mod telemetry;
pub mod timeline;
pub mod token;
pub mod udprelay;
pub mod usage;
pub(crate) mod warm;
pub mod watch;

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A lane on a node that holds the main slot of its requester (ADR-0025
/// point 4): its workers run there. Set by the requester (`POST
/// /v1/main-slot`), told again with every renewal.
pub static REMOTE_MAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether this daemon runs a lane on another machine of the pool, in a
/// node's lane container (`DEVSTACK_REMOTE_LANE`, set by the node agent,
/// ADR-0025): it holds the main slot only when its requester gives it.
pub fn remote_lane() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DEVSTACK_REMOTE_LANE").is_some_and(|v| !v.is_empty()))
}

/// The name of the lane on a node as its requester calls it
/// (`DEVSTACK_REMOTE_LANE`): what its Compose calls, `{lane}`,
/// `{lane_suffix}` and its processes' `DEVSTACK_LANE` are told, while the
/// daemon there runs as a main tree (ADR-0064, addendum 2026-10-26).
pub fn remote_lane_name() -> Option<&'static str> {
    static NAME: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        std::env::var("DEVSTACK_REMOTE_LANE")
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
    .as_deref()
}

/// Where the files of a lane on a node are for the developer
/// (`DEVSTACK_DISPLAY_ROOT`, the worktree the node mirrors): compiler paths
/// in logs point there instead of into the mirror (ADR-0029 point 5).
pub fn display_root() -> Option<&'static str> {
    static ROOT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        std::env::var("DEVSTACK_DISPLAY_ROOT")
            .ok()
            .filter(|v| !v.trim().is_empty())
    })
    .as_deref()
}

/// Where the API listens: `DEVSTACK_LISTEN` (`address:port`) in a node's lane
/// container, where the node agent proxies to it from the lane's network;
/// else a free loopback port. The API still requires its token and a
/// loopback `Host` (ADR-0019); the agent sends both. Anywhere but in a lane
/// container (`DEVSTACK_REMOTE_LANE`) the variable is refused: on a
/// developer's machine the API is on loopback only.
fn listen_addr() -> Result<Option<std::net::SocketAddr>, String> {
    listen_addr_from(
        std::env::var("DEVSTACK_LISTEN").ok().as_deref(),
        remote_lane(),
    )
}

fn listen_addr_from(
    value: Option<&str>,
    in_lane_container: bool,
) -> Result<Option<std::net::SocketAddr>, String> {
    let Some(v) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if !in_lane_container {
        return Err(format!(
            "DEVSTACK_LISTEN={v} is for a lane container on a node only (where DEVSTACK_REMOTE_LANE is set); \
             on this machine the API listens on loopback only (ADR-0019): unset it"
        ));
    }
    v.parse()
        .map(Some)
        .map_err(|e| format!("DEVSTACK_LISTEN={v}: {e}"))
}

/// Written to `<state>/daemon.json` while the daemon runs: how clients find it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub port: u16,
    pub started: u128,
    #[serde(default)]
    pub version: String,
    /// It was told to stop and stops its services now; the file goes when
    /// it is done. A daemon starting meanwhile waits for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopping: bool,
    /// A restart carries its lanes over to the next daemon (ADR-0052);
    /// absent from a daemon before that, which stops them.
    #[serde(default)]
    pub carries_lanes: bool,
}

pub fn info_path(state_dir: &Path) -> PathBuf {
    state_dir.join("daemon.json")
}

pub fn read_info(state_dir: &Path) -> Option<DaemonInfo> {
    serde_json::from_slice(&std::fs::read(info_path(state_dir)).ok()?).ok()
}

/// The `.gitignore` devstack writes into a repository's state folder: it
/// ignores the folder, itself included, so `git status` never lists it and
/// the repository's own `.gitignore` needs no line for it (as for the skill
/// folders, ADR-0079). `/*`, not `*`: git ignores what is right in the
/// folder and so all beneath it, while a file deeper down does not match.
/// A lane runs from a copy beneath it, and a tool that walks the copy and
/// reads the `.gitignore` files above it (Tailwind's scanner) would see none
/// of the copy's files under `*` (#613).
pub const STATE_GITIGNORE: &str =
    "# Written by devstack: its state for this working tree, not the repository's.\n/*\n";

/// What [`STATE_GITIGNORE`] was from #578 on: written again at the next start.
const OLD_STATE_GITIGNORE: &str =
    "# Written by devstack: its state for this working tree, not the repository's.\n*\n";

/// Create the state folder `.devstack/` of a working tree, with a
/// `.gitignore` that ignores it. Every place that may be the first to
/// create the folder goes through here: the daemon's start, the CLI before
/// it starts one, `devstack build`. A lane keeps its state under the main
/// tree's folder (ADR-0024), so a worktree gets none of its own. A
/// `.gitignore` already there is left as it is (written only when missing,
/// and with `create_new`, so a daemon and a CLI starting at the same moment
/// do not write over each other), unless it is the one an earlier devstack
/// wrote.
pub fn ensure_state_dir(state_dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(state_dir.join(".gitignore"))
    {
        Ok(mut f) => {
            use std::io::Write as _;
            f.write_all(STATE_GITIGNORE.as_bytes())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            let path = state_dir.join(".gitignore");
            if std::fs::read_to_string(&path).is_ok_and(|t| t == OLD_STATE_GITIGNORE) {
                std::fs::write(&path, STATE_GITIGNORE)?;
            }
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Linux: a per-stack cgroup under the daemon's own one, when it is writable
/// (cgroup delegation); otherwise process groups only (ADR-0009).
fn cgroup_root(stack: &str) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let own = std::fs::read_to_string("/proc/self/cgroup").ok()?;
    let path = own
        .lines()
        .find_map(|l| l.strip_prefix("0::"))?
        .trim()
        .trim_start_matches('/')
        .to_string();
    let root = PathBuf::from("/sys/fs/cgroup")
        .join(path)
        .join(format!("devstack-{stack}"));
    std::fs::create_dir_all(&root).ok().map(|_| root)
}

/// How long a stopping daemon waits for open requests before it stops anyway.
const SHUTDOWN_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// How long an exiting daemon waits to send its last telemetry (ADR-0037).
const TELEMETRY_FLUSH: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a stopping daemon waits for its services to stop. What still
/// runs then dies with the daemon (ADR-0009); a second Ctrl-C ends the wait.
const SHUTDOWN_STOP: std::time::Duration = std::time::Duration::from_secs(90);

/// How long a stopping daemon waits, after that, for a lane's forget (its
/// containers and data going) to end.
const FORGET_STOP: std::time::Duration = std::time::Duration::from_secs(600);

/// How long a starting daemon waits for the state lock of an instance that
/// is on its way out.
const STATE_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The state lock: one daemon per stack (ADR-0016).
///
/// An instance that is stopping (`devstack down` + `up`; its `daemon.json`
/// says `stopping`), or that just died and is still being torn down (a
/// process killed hard), holds the lock a moment longer: wait for it, at
/// most `wait`. But not for one that serves: when `daemon.json` names a live
/// process other than `own_pid` that is not stopping, this one lost a race
/// (two `devstack up` at once) and ends at once, also when that shows only
/// during the wait. Otherwise it would take the lock over should the other
/// stop within the wait, and run although nobody asked for it.
fn acquire_state_lock(
    state_dir: &Path,
    wait: std::time::Duration,
    own_pid: u32,
    alive: impl Fn(u32) -> bool,
) -> Result<devstack_proc::StateLock, String> {
    let t0 = std::time::Instant::now();
    loop {
        match devstack_proc::StateLock::acquire(state_dir) {
            Ok(l) => return Ok(l),
            Err(devstack_proc::LockError::Held(path)) => {
                if let Some(info) = read_info(state_dir)
                    && info.pid != own_pid
                    && !info.stopping
                    && alive(info.pid)
                {
                    return Err(format!(
                        "a daemon for this stack runs already (pid {}, port {})",
                        info.pid, info.port
                    ));
                }
                if t0.elapsed() >= wait {
                    return Err(devstack_proc::LockError::Held(path).to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Run the daemon in the foreground until it is told to shut down. Services
/// are stopped on the way out; infrastructure stays up (ADR-0004).
pub fn serve(stack_file: &Path) -> Result<(), String> {
    // Before any thread: the `env` provider's secrets leave the environment
    // every child would inherit (ADR-0121).
    secrets::take_env_secrets();
    let abs = std::path::absolute(stack_file).map_err(|e| e.to_string())?;
    let abs_file = devstack_proc::long_path(&abs);
    let repo = abs.parent().map(Path::to_path_buf).unwrap_or(abs);
    // One spelling of the repository everywhere (compiler messages use the long one).
    let repo = devstack_proc::long_path(&repo);
    let state_dir = repo.join(".devstack");
    // Not fatal: the lock below reports a folder it cannot create.
    let _ = ensure_state_dir(&state_dir);
    let _lock = acquire_state_lock(
        &state_dir,
        STATE_LOCK_WAIT,
        std::process::id(),
        devstack_proc::pid_alive,
    )?;
    // Only the lock holder writes the diagnostic log (plan §11).
    diag::init(state_dir.join("daemon.log"));
    // Who changed what at runtime (ADR-0067), across restarts.
    journal::init(&state_dir);
    // Its path stays on this machine (ADR-0037 point 4).
    diag::add_root(&repo, "<repo>");
    // Read after the log is open: a stack file this devstack cannot run (one
    // that needs a newer devstack) says so in `devstack logs --daemon` (#11).
    let stack = match devstack_config::load(stack_file) {
        Ok(s) => s,
        Err(e) => {
            diag::warn(
                "daemon_start_failed",
                serde_json::json!({ "error": e.to_string() }),
            );
            return Err(e.to_string());
        }
    };
    // The stack file's stack as it is: a start of the main tree with a
    // profile makes its stack from it (ADR-0041 point 2).
    let unprofiled = stack.clone();
    // The profile a lane on a node runs with, set by the node's agent. On
    // this machine the daemon carries none: the main tree's comes with its
    // start (`POST /v1/up`).
    let stack = match std::env::var("DEVSTACK_PROFILE")
        .ok()
        .filter(|p| !p.trim().is_empty())
    {
        Some(p) => match stack.with_profile(p.trim()) {
            Ok(s) => s,
            Err(issues) => {
                let e = issues
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; ");
                diag::warn("daemon_start_failed", serde_json::json!({ "error": e }));
                return Err(e);
            }
        },
        None => stack,
    };
    // A lane on a node runs on the ports it has on its developer's machine
    // (`DEVSTACK_PORT_OFFSET`): links, `{service.x.port}` and the forwarded
    // ports there are the same (ADR-0029 point 4).
    let node_offset = std::env::var("DEVSTACK_PORT_OFFSET")
        .ok()
        .and_then(|v| v.trim().parse::<u16>().ok())
        .filter(|o| *o > 0);
    // The main tree on this machine runs moved by the shift its registry
    // entry holds (`devstack up --shift`, ADR-0082), the same way.
    let id = registry::id_for(&abs_file);
    let shift = match node_offset {
        None if !remote_lane() => registry::read(&id).map_or(0, |e| e.shift),
        _ => 0,
    };
    let stack = match node_offset.or((shift > 0).then_some(shift)) {
        Some(offset) => match lanes::lane_stack(&stack, offset) {
            Ok(s) => s,
            Err(e) => {
                let e =
                    format!("the shift {offset}: {e}; `devstack up --shift none` or another one");
                diag::warn("daemon_start_failed", serde_json::json!({ "error": e }));
                return Err(e);
            }
        },
        None => stack,
    };
    telemetry::set_repository(&stack.stack.name);
    devstack_proc::ensure_console().map_err(|e| e.to_string())?;
    let token = token::load_or_create().map_err(|e| format!("token: {e}"))?;
    // Known to the hub from now on (ADR-0021); a failure costs only the listing.
    let entry = registry::Entry {
        id: id.clone(),
        name: stack.stack.name.clone(),
        file: abs_file.clone(),
        repo: repo.clone(),
        shift,
        ..registry::Entry::default()
    };
    let _ = registry::register(&entry);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let proc_opts = devstack_proc::Options {
        cgroup_root: cgroup_root(&stack.stack.name),
        shim: vec![exe.to_string_lossy().into_owned(), "shim".into()],
    };
    let rt = tokio::runtime::Runtime::new().map_err(|e| e.to_string())?;
    let sup = supervisor::Supervisor::new(
        stack,
        abs_file.clone(),
        repo,
        state_dir.clone(),
        proc_opts.clone(),
        rt.handle().clone(),
    )?;
    sup.set_shift(shift);
    if !remote_lane() {
        sup.set_unprofiled(unprofiled);
    }
    if shift > 0 {
        diag::info("stack_shifted", serde_json::json!({ "shift": shift }));
    }
    sup.refresh_infra();
    // A lane on a node runs its background workers as its requester asked
    // (`--workers`, `DEVSTACK_LANE_WORKERS`), or as its profile says, as a
    // lane here does (#314).
    if remote_lane() {
        sup.ask_lane_workers(std::env::var_os("DEVSTACK_LANE_WORKERS").is_some_and(|v| v == "1"));
    }
    let usage = usage::Sampler::start(sup.clone());
    // Kept for the daemon's lifetime; changes become candidates (ADR-0003).
    let _watcher = watch::start(sup.clone());
    // A dev server's rebuilds, from its output (ADR-0042).
    sup.follow_rebuilds();
    // A service's own link, from its output (ADR-0101).
    sup.follow_links();
    // A warm lease on a node runs `prepare` only (ADR-0065 point 5).
    if warm::warm_lease() {
        warm::run_lane(sup.clone());
    }

    let served = rt.block_on(async move {
        let listener = match listen_addr()? {
            Some(addr) => tokio::net::TcpListener::bind(addr).await,
            None => tokio::net::TcpListener::bind(("127.0.0.1", 0)).await,
        }
        .map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let info = DaemonInfo {
            pid: std::process::id(),
            port,
            started: state::now_ms(),
            version: devstack_config::VERSION.into(),
            stopping: false,
            carries_lanes: true,
        };
        std::fs::write(
            info_path(&state_dir),
            serde_json::to_vec_pretty(&info).unwrap(),
        )
        .map_err(|e| e.to_string())?;
        diag::info(
            "daemon_start",
            serde_json::json!({
                "version": devstack_config::VERSION,
                "pid": info.pid,
                "port": port,
                "stack": sup.stack().stack.name,
                // What it may hold open (unix; raised to the hard limit).
                "open_files_limit": devstack_proc::raise_open_files(),
            }),
        );
        let shutdown = Arc::new(tokio::sync::Notify::new());
        let token = Arc::new(token);
        let lanes = lanes::Lanes::load(
            state_dir.clone(),
            sup.clone(),
            proc_opts.clone(),
            tokio::runtime::Handle::current(),
            token.clone(),
            port,
        );
        // What it claims on this machine (ADR-0082 point 5), now and
        // whenever that changes.
        if !remote_lane() {
            lanes.follow_claims(entry.clone());
        }
        // What the pool's collector gets every minute, if this machine
        // agreed (ADR-0037): lanes and services running.
        {
            let (sup, lanes) = (sup.clone(), lanes.clone());
            telemetry::set_gauges(move || {
                use devstack_node::telemetry::Gauge;
                let v = sup.view();
                let running = v.services.iter().filter(|s| s.status.is_active()).count();
                let failed = v
                    .services
                    .iter()
                    .filter(|s| matches!(s.status, state::Status::Failed { .. }))
                    .count();
                let ls = lanes.views();
                let started = |remote: bool| {
                    ls.iter()
                        .filter(|l| l.active && l.node.is_some() == remote)
                        .count() as f64
                };
                let stack = vec![("devstack.repository".to_string(), v.name.clone())];
                let g = |name: &str, value: f64, extra: Option<(&str, &str)>| {
                    let mut labels = stack.clone();
                    if let Some((k, x)) = extra {
                        labels.push((k.into(), x.into()));
                    }
                    Gauge {
                        name: name.into(),
                        unit: "1".into(),
                        value,
                        labels,
                    }
                };
                vec![
                    g("devstack.services", running as f64, Some(("devstack.state", "running"))),
                    g("devstack.services", failed as f64, Some(("devstack.state", "failed"))),
                    g("devstack.lanes", started(false), Some(("devstack.place", "local"))),
                    g("devstack.lanes", started(true), Some(("devstack.place", "remote"))),
                ]
            });
        }
        let runs = Arc::new(commands::Runs::default());
        // On a node the daemon runs one lane for its requester, whose agent
        // ends it; here it ends with the last tree it runs (ADR-0095).
        let idle = (!remote_lane()).then(|| Arc::new(idle::Idle::default()));
        let app = api::router(api::AppState {
            sup: sup.clone(),
            runs: runs.clone(),
            usage,
            token,
            port,
            shutdown: shutdown.clone(),
            lanes: Some(lanes.clone()),
            idle: idle.clone(),
        });
        if let Some(idle) = idle {
            let (sup, lanes, shutdown) = (sup.clone(), lanes.clone(), shutdown.clone());
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(idle::TICK);
                loop {
                    tick.tick().await;
                    // A restart hands what runs to the next daemon (ADR-0052).
                    if lanes.restarting() {
                        continue;
                    }
                    let runs = sup.runs_anything() || lanes.any_running() || runs.any_running();
                    if idle.settle(runs, idle::GRACE) {
                        diag::info(
                            "daemon_idle_end",
                            serde_json::json!({ "why": "nothing runs in it any more" }),
                        );
                        shutdown.notify_one();
                        break;
                    }
                }
            });
        }
        // What a daemon before this one left running for a restart
        // (ADR-0052), taken up beside the main tree's start.
        {
            let lanes = lanes.clone();
            // Read here, before a start through the API can note its own.
            let left = lanes.unlaunched_left();
            let _ = std::thread::Builder::new()
                .name("lanes-take-up".into())
                .spawn(move || lanes.take_up(left));
        }
        let (stopping_tx, stopping_rx) = tokio::sync::oneshot::channel::<()>();
        let stopping_info = (info_path(&state_dir), info.clone());
        let stopping_lanes = lanes.clone();
        let stop = async move {
            let why = tokio::select! {
                _ = shutdown.notified() => "shutdown requested",
                _ = tokio::signal::ctrl_c() => "ctrl-c",
            };
            // A restart carries the lanes over (ADR-0052): how many, by place.
            let restart = stopping_lanes.restarting();
            let (local, remote) = stopping_lanes.running_by_place();
            diag::info(
                "daemon_stopping",
                serde_json::json!({ "reason": why, "restart": restart,
                    "lanes_local": local, "lanes_remote": remote }),
            );
            // A daemon started now (`down` + `up`) waits for this one instead
            // of taking it for one that serves (`acquire_state_lock`).
            let (path, mut info) = stopping_info;
            info.stopping = true;
            let _ = std::fs::write(&path, serde_json::to_vec_pretty(&info).unwrap_or_default());
            let _ = stopping_tx.send(());
        };
        // Small writes go out at once: a tunnel to a lane's port is this API
        // too (ADR-0029 point 4), and its turns would wait for delayed ACKs.
        use axum::serve::ListenerExt;
        let listener = listener.tap_io(|tcp| {
            let _ = tcp.set_nodelay(true);
        });
        let serve = axum::serve(listener, app).with_graceful_shutdown(stop);
        // A graceful shutdown waits for every open request, and event and log
        // streams (dashboard, `logs --follow`) never end on their own: give them
        // a moment, then stop anyway. Dropping the runtime closes them.
        let served = tokio::select! {
            r = serve => r.map_err(|e| e.to_string()),
            _ = async {
                let _ = stopping_rx.await;
                tokio::time::sleep(SHUTDOWN_GRACE).await;
            } => {
                diag::info("daemon_streams_cut", serde_json::json!({ "after_s": SHUTDOWN_GRACE.as_secs() }));
                Ok(())
            }
        };
        let (s, l) = (sup.clone(), lanes.clone());
        let down = tokio::task::spawn_blocking(move || {
            l.down_all();
            s.down(false)
        });
        tokio::select! {
            r = tokio::time::timeout(SHUTDOWN_STOP, down) => {
                if r.is_err() {
                    diag::warn(
                        "daemon_stop_timeout",
                        serde_json::json!({ "after_s": SHUTDOWN_STOP.as_secs(), "why": "services did not stop in time; they end with the daemon" }),
                    );
                }
            }
            _ = tokio::signal::ctrl_c() => {
                diag::warn("daemon_stop_forced", serde_json::json!({ "reason": "ctrl-c again" }));
            }
        }
        // A lane being forgotten ends its forget first (minutes with Docker
        // Desktop), with a budget of its own: the services' stop above did
        // not wait for it (code review before 0.51.0, finding 3).
        let l = lanes.clone();
        tokio::select! {
            r = tokio::time::timeout(FORGET_STOP, tokio::task::spawn_blocking(move || l.wait_forgotten())) => {
                if r.is_err() {
                    diag::warn(
                        "daemon_forget_timeout",
                        serde_json::json!({ "after_s": FORGET_STOP.as_secs(), "why": "a lane's forget did not end in time; what is left of it goes at the next forget" }),
                    );
                }
            }
            _ = tokio::signal::ctrl_c() => {
                diag::warn("daemon_stop_forced", serde_json::json!({ "reason": "ctrl-c again" }));
            }
        }
        // A restart leaves the lanes on nodes to the next daemon last
        // (ADR-0052): their leases were renewed while everything else stopped.
        let _ = tokio::task::spawn_blocking(move || lanes.leave_all()).await;
        let _ = std::fs::remove_file(info_path(&state_dir));
        diag::info("daemon_stop", serde_json::json!({}));
        telemetry::flush(TELEMETRY_FLUSH);
        served
    });
    // A stop still under way must not keep the process (dropping the
    // runtime would wait for it).
    rt.shutdown_timeout(std::time::Duration::from_secs(1));
    served
}

#[cfg(test)]
mod tests {
    /// The state folder is ignored by git on its own: after the first start
    /// `git status` of a fresh repository does not list it, and the
    /// repository's `.gitignore` is not touched. A `.gitignore` already in
    /// the folder (the user's own) is left as it is.
    #[test]
    fn the_state_folder_ignores_itself() {
        let repo = tempfile::tempdir().unwrap();
        let git = |args: &[&str]| {
            let o = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .output()
                .expect("git runs");
            assert!(o.status.success(), "git {args:?}: {o:?}");
            String::from_utf8_lossy(&o.stdout).into_owned()
        };
        git(&["init", "-q"]);
        let state = repo.path().join(".devstack");
        super::ensure_state_dir(&state).unwrap();
        std::fs::write(state.join("daemon.log"), "{}\n").unwrap();
        std::fs::create_dir_all(state.join("logs").join("api")).unwrap();
        std::fs::write(state.join("logs").join("api").join("run.log"), "x").unwrap();
        assert_eq!(
            std::fs::read_to_string(state.join(".gitignore")).unwrap(),
            super::STATE_GITIGNORE
        );
        assert_eq!(git(&["status", "--porcelain", "--untracked-files=all"]), "");
        assert!(!repo.path().join(".gitignore").exists());

        // Called again (the next start), and with a file of the user's own.
        super::ensure_state_dir(&state).unwrap();
        assert_eq!(
            std::fs::read_to_string(state.join(".gitignore")).unwrap(),
            super::STATE_GITIGNORE
        );
        std::fs::write(state.join(".gitignore"), "daemon.log\n").unwrap();
        super::ensure_state_dir(&state).unwrap();
        assert_eq!(
            std::fs::read_to_string(state.join(".gitignore")).unwrap(),
            "daemon.log\n"
        );
    }

    /// #613: a lane runs from a copy beneath the state folder (on a node
    /// `/src/.devstack/lanes/main/src`). A tool that walks the copy and reads
    /// the `.gitignore` files above it (Tailwind's scanner, the `ignore`
    /// crate) must still see its files, while git ignores the whole folder.
    #[test]
    fn a_copy_beneath_the_state_folder_is_not_ignored_from_within() {
        let repo = tempfile::tempdir().unwrap();
        let o = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .output()
            .expect("git runs");
        assert!(o.status.success());
        let state = repo.path().join(".devstack");
        super::ensure_state_dir(&state).unwrap();
        let web = state.join("lane-x/lanes/main/src/web");
        std::fs::create_dir_all(web.join("src")).unwrap();
        std::fs::write(web.join("index.html"), "<div class=\"max-w-3xl\">").unwrap();
        std::fs::write(web.join("src/App.vue"), "<template/>").unwrap();
        for require_git in [true, false] {
            let mut found: Vec<String> = ignore::WalkBuilder::new(&web)
                .require_git(require_git)
                .build()
                .filter_map(Result::ok)
                .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            found.sort();
            assert_eq!(
                found,
                ["App.vue", "index.html"],
                "require_git {require_git}"
            );
        }
        let status = std::process::Command::new("git")
            .args(["status", "--porcelain", "--untracked-files=all"])
            .current_dir(repo.path())
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&status.stdout), "");
    }

    /// The file an earlier devstack wrote (`*`, #578) is written again with
    /// the current rule at the next start; a changed one stays the user's.
    #[test]
    fn the_old_state_gitignore_is_replaced() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join(".devstack");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(state.join(".gitignore"), super::OLD_STATE_GITIGNORE).unwrap();
        super::ensure_state_dir(&state).unwrap();
        assert_eq!(
            std::fs::read_to_string(state.join(".gitignore")).unwrap(),
            super::STATE_GITIGNORE
        );
        let own = format!("{}daemon.log\n", super::OLD_STATE_GITIGNORE);
        std::fs::write(state.join(".gitignore"), &own).unwrap();
        super::ensure_state_dir(&state).unwrap();
        assert_eq!(
            std::fs::read_to_string(state.join(".gitignore")).unwrap(),
            own
        );
    }

    #[test]
    fn devstack_listen_is_for_a_lane_container_only() {
        assert_eq!(super::listen_addr_from(None, false), Ok(None));
        assert_eq!(super::listen_addr_from(Some(" "), false), Ok(None));
        let refused = super::listen_addr_from(Some("0.0.0.0:7600"), false).unwrap_err();
        assert!(refused.contains("DEVSTACK_REMOTE_LANE"), "{refused}");
        assert_eq!(
            super::listen_addr_from(Some("0.0.0.0:7600"), true),
            Ok(Some("0.0.0.0:7600".parse().unwrap()))
        );
        assert!(super::listen_addr_from(Some("nope"), true).is_err());
    }

    fn write_info(dir: &std::path::Path, pid: u32) {
        write_info_as(dir, pid, false);
    }

    fn write_info_as(dir: &std::path::Path, pid: u32, stopping: bool) {
        let info = super::DaemonInfo {
            pid,
            port: 7000,
            started: 0,
            version: String::new(),
            stopping,
            carries_lanes: false,
        };
        std::fs::write(super::info_path(dir), serde_json::to_vec(&info).unwrap()).unwrap();
    }

    #[test]
    fn a_daemon_that_lost_the_race_does_not_wait_to_take_over() {
        use std::time::{Duration, Instant};
        let d = tempfile::tempdir().unwrap();
        let wait = Duration::from_secs(3);
        let first = devstack_proc::StateLock::acquire(d.path()).unwrap();
        // The other one serves: give up at once, even though it may stop
        // within the wait.
        write_info(d.path(), 4242);
        let t0 = Instant::now();
        let e = super::acquire_state_lock(d.path(), wait, 1, |p| p == 4242).unwrap_err();
        assert!(e.contains("runs already"), "{e}");
        assert!(t0.elapsed() < wait);
        // A `daemon.json` of a dead process says nothing: wait, then give up.
        let t0 = Instant::now();
        let e = super::acquire_state_lock(d.path(), Duration::from_millis(300), 1, |_| false)
            .unwrap_err();
        assert!(!e.contains("runs already"), "{e}");
        assert!(t0.elapsed() >= Duration::from_millis(300));
        // One on its way out (`daemon.json` says so, then goes): wait for it.
        write_info_as(d.path(), 4242, true);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        super::acquire_state_lock(d.path(), wait, 1, |_| true).unwrap();
        t.join().unwrap();
    }

    #[test]
    fn a_daemon_that_shows_up_during_the_wait_ends_it() {
        use std::time::{Duration, Instant};
        let d = tempfile::tempdir().unwrap();
        let wait = Duration::from_secs(5);
        let first = devstack_proc::StateLock::acquire(d.path()).unwrap();
        // The holder is still starting; it serves after a moment.
        let dir = d.path().to_path_buf();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            write_info(&dir, 4242);
        });
        let t0 = Instant::now();
        let e = super::acquire_state_lock(d.path(), wait, 1, |p| p == 4242).unwrap_err();
        assert!(e.contains("runs already"), "{e}");
        assert!(t0.elapsed() < wait);
        t.join().unwrap();
        drop(first);
    }
}
