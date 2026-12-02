//! A remote lane's containers, seen from its node (#101). The lane's daemon
//! has no Docker (ADR-0025 point 2): the agent answers what needs it, the
//! containers' output and their start, stop and restart, for the lane's
//! owner only, and keeps the file that describes them to the daemon current,
//! with what each uses, so its dashboard shows them as a local lane's.
//!
//! Containers are found by the Compose labels of the projects the agent
//! itself started for the lease (`infra.json` beside the mirror, which the
//! lane cannot write), and acted on by name: no Compose file of the mirror is
//! read here (ADR-0033, [`crate::confine`]). A restart of a container built
//! from a `build` section builds it again, from the lane's files checked
//! anew, in [`crate::lanerun::LaneRun::restart_container`] (#665).

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

/// What the agent keeps of a lane's infrastructure, beside its mirror.
pub const AGENT_FILE: &str = "infra.json";
/// The file the lane's daemon reads (`DEVSTACK_EXTERNAL_INFRA`), in the mirror.
pub const LANE_FILE: &str = ".devstack/external-infra.json";
/// How often the agent writes states and load into it.
pub const EVERY: Duration = Duration::from_secs(5);

/// A Compose group's `state` in both files (#164): the lane's daemon answers
/// before its containers run, and waits for each group as the agent brings
/// it up. A group without one (an older agent, which wrote the files once
/// everything was up) is up.
pub const CREATED: &str = "created";
/// Its containers are being started and waited for until healthy.
pub const STARTING: &str = "starting";
/// Running and healthy.
pub const UP: &str = "up";
/// Not up: its `error` says why.
pub const FAILED: &str = "failed";

/// Write the agent's own file whole, never half: the 5 s refresh reads it
/// while the containers come up.
pub(crate) fn write_agent_file(dir: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!("{AGENT_FILE}.tmp"));
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, dir.join(AGENT_FILE))
}

/// `infra` with group `group` in `state`, and `error` (removed for `None`).
fn with_group(infra: &mut serde_json::Value, group: &str, state: &str, error: Option<&str>) {
    let Some(g) = infra
        .get_mut("groups")
        .and_then(|g| g.get_mut(group))
        .and_then(|g| g.as_object_mut())
    else {
        return;
    };
    g.insert("state".into(), state.into());
    match error {
        Some(e) => g.insert("error".into(), e.into()),
        None => g.remove("error"),
    };
}

/// Group `group` of the lease under `dir` is in `state` now: written into
/// the agent's file, and at once into the lane's (`src` the mirror) with
/// its containers' states, so the daemon waiting for it sees both together.
pub fn set_group(
    dir: &Path,
    src: &Path,
    group: &str,
    state: &str,
    error: Option<&str>,
) -> Result<(), String> {
    edit_agent_file(dir, src, |infra| with_group(infra, group, state, error))
}

/// One change of an agent's file at a time: a group coming up and a restart
/// of another group's container (#665) both read and write it.
static EDITING: Mutex<()> = Mutex::new(());

/// Change the agent's own file with `f` and write it back whole, then the
/// lane's (`src` the mirror) from it.
fn edit_agent_file(
    dir: &Path,
    src: &Path,
    f: impl FnOnce(&mut serde_json::Value),
) -> Result<(), String> {
    {
        let _one = EDITING
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = std::fs::read(dir.join(AGENT_FILE)).map_err(|e| e.to_string())?;
        let mut infra: serde_json::Value =
            serde_json::from_slice(&text).map_err(|e| e.to_string())?;
        f(&mut infra);
        let json = serde_json::to_vec_pretty(&infra).expect("infra serialises");
        write_agent_file(dir, &json).map_err(|e| e.to_string())?;
    }
    refresh(dir, src, None)
}

/// The agent's own file of the lease under `dir`, read; `Null` without one.
fn agent_file(dir: &Path) -> serde_json::Value {
    std::fs::read(dir.join(AGENT_FILE))
        .ok()
        .and_then(|t| serde_json::from_slice(&t).ok())
        .unwrap_or_default()
}

/// Whether `infra` has `group.service` built from a `build` section (#665).
fn built_in(infra: &serde_json::Value, group: &str, service: &str) -> bool {
    infra["groups"][group]["services"][service]["built"]
        .as_bool()
        .unwrap_or(false)
}

/// Whether the agent's file says `group.service` of the lease under `dir`
/// is built from a `build` section: a restart builds it again (#665).
pub fn is_built(dir: &Path, group: &str, service: &str) -> bool {
    built_in(&agent_file(dir), group, service)
}

/// Whether group `group` of `infra` is still being brought up.
fn starting_in(infra: &serde_json::Value, group: &str) -> bool {
    matches!(
        infra["groups"][group]["state"].as_str(),
        Some(CREATED | STARTING)
    )
}

/// Whether group `group` of the lease under `dir` is still being brought up.
pub fn starting(dir: &Path, group: &str) -> bool {
    starting_in(&agent_file(dir), group)
}

/// Whether any group of the lease under `dir` is still being brought up.
pub fn any_starting(dir: &Path) -> bool {
    let infra = agent_file(dir);
    infra["groups"]
        .as_object()
        .is_some_and(|g| g.keys().any(|k| starting_in(&infra, k)))
}

/// `infra` with the services of `group` it lists built as `built` says.
fn with_built(infra: &mut serde_json::Value, group: &str, built: &BTreeSet<String>) {
    let Some(services) = infra["groups"][group]["services"].as_object_mut() else {
        return;
    };
    for (name, s) in services.iter_mut() {
        if let Some(o) = s.as_object_mut()
            && o.get("state")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|st| !st.is_empty())
        {
            o.insert("built".into(), built.contains(name).into());
        }
    }
}

/// Which services of `group` are built, as the agent read the lane's files
/// again for a restart (#665): into its file and the lane's.
pub fn set_built(dir: &Path, group: &str, built: &BTreeSet<String>) -> Result<(), String> {
    edit_agent_file(dir, &dir.join("src"), |infra| {
        with_built(infra, group, built)
    })
}

/// `infra` with the outcome of a restart the lane asked for (`restart_on`,
/// #665) at `group.service`: when, whether an image was built, the error.
fn with_restart(
    infra: &mut serde_json::Value,
    group: &str,
    service: &str,
    outcome: &Result<bool, String>,
    at: u64,
) {
    let Some(s) = infra["groups"][group]["services"]
        .get_mut(service)
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    let mut r = serde_json::json!({ "at": at });
    match outcome {
        Ok(built) => r["built"] = (*built).into(),
        Err(e) => r["error"] = e.as_str().into(),
    }
    s.insert("restarted".into(), r);
}

/// Note the outcome of a restart the lane asked for in its files: its
/// daemon tells it, as a local daemon tells its own (#665).
pub fn record_restart(
    dir: &Path,
    group: &str,
    service: &str,
    outcome: &Result<bool, String>,
) -> Result<(), String> {
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    edit_agent_file(dir, &dir.join("src"), |infra| {
        with_restart(infra, group, service, outcome, at)
    })
}

/// One build at a time per lane (#665): the lock of the lease under `dir`.
pub fn build_lock(dir: &Path) -> Arc<Mutex<()>> {
    static LOCKS: LazyLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> =
        LazyLock::new(Default::default);
    LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(dir.to_path_buf())
        .or_default()
        .clone()
}

/// Where the lane's daemon asks its node to restart one of its containers
/// (`restart_on`, #665), in the mirror: one file a container, its name from
/// [`wish_name`], `{"group": …, "service": …}` in it. The agent takes them
/// every [`EVERY`] and acts on the lane's own containers only.
pub const WISHES: &str = ".devstack/node-restarts";

/// The file of a wish for `group.service`: the same for the same
/// container, so wishes made before the agent took them count once.
pub fn wish_name(group: &str, service: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(group.as_bytes());
    h.update(&[0]);
    h.update(service.as_bytes());
    format!("{}.json", &h.finalize().to_hex()[..16])
}

/// What one wish file says.
#[derive(Debug, Serialize, Deserialize)]
struct Wish {
    group: String,
    service: String,
}

/// Ask the node to restart `group.service` (the lane's daemon, `restart_on`
/// in a lane on a node): a file in `wishes` ([`WISHES`] in the mirror),
/// written whole.
pub fn write_wish(wishes: &Path, group: &str, service: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(wishes)?;
    let name = wish_name(group, service);
    let tmp = wishes.join(format!("{name}.tmp"));
    let text = serde_json::to_vec(&Wish {
        group: group.into(),
        service: service.into(),
    })
    .expect("a wish serialises");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, wishes.join(name))
}

/// The most wishes taken in one round, and the largest wish file read.
const MAX_WISHES: usize = 32;
const MAX_WISH: u64 = 4096;

/// Whether the lane under `src` (its mirror) has asked for anything.
pub fn has_wishes(src: &Path) -> bool {
    std::fs::read_dir(src.join(WISHES)).is_ok_and(|mut d| d.next().is_some())
}

/// The containers the lane under `src` (its mirror) asked to restart,
/// `(group, service)`, each once, their files removed. Read beneath the
/// mirror without following a link ([`crate::safefs`]); what does not read
/// as a wish is removed and left out.
pub fn take_wishes(src: &Path) -> Vec<(String, String)> {
    let Ok(dir) = crate::safefs::resolve_beneath(src, &src.join(WISHES)) else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json"))
        .take(MAX_WISHES)
        .collect();
    let mut out: Vec<(String, String)> = Vec::new();
    for n in names {
        let rel = Path::new(WISHES).join(&n);
        let wish = crate::safefs::read_beneath(src, &rel, MAX_WISH)
            .ok()
            .and_then(|t| serde_json::from_slice::<Wish>(&t).ok());
        let _ = crate::safefs::remove_beneath(src, &rel);
        if let Some(w) = wish {
            let pair = (w.group, w.service);
            if !out.contains(&pair) {
                out.push(pair);
            }
        }
    }
    out
}

/// The least time between two rounds of wishes of one lane that act
/// (security review before 0.57.0, finding 6): each round can build every
/// built container of the lane once; a wish made within it waits, its file
/// left where it is, for the first round after.
pub const WISH_INTERVAL: Duration = Duration::from_secs(30);

/// When each lane's wishes were last carried out.
static WISHES_DONE: LazyLock<Mutex<BTreeMap<PathBuf, std::time::Instant>>> =
    LazyLock::new(Default::default);

/// May the wishes of the lease under `dir` be carried out at `now`?
pub fn wishes_due(dir: &Path, now: std::time::Instant) -> bool {
    WISHES_DONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(dir)
        .is_none_or(|last| now.saturating_duration_since(*last) >= WISH_INTERVAL)
}

/// The wishes of the lease under `dir` were carried out at `now`.
pub fn wishes_done(dir: &Path, now: std::time::Instant) {
    WISHES_DONE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(dir.to_path_buf(), now);
}

/// Lanes whose wishes are being carried out now (one thread a lane).
static WISHING: LazyLock<Mutex<BTreeSet<PathBuf>>> = LazyLock::new(Default::default);

/// Carry out the wishes of the lease under `dir` on a thread of its own
/// with `carry`, unless one does already: a build does not hold up the
/// refresh of the other lanes. Not within [`WISH_INTERVAL`] of the lane's
/// last round that acted: the wishes wait. Whether a thread was started.
pub fn wishes_in_background(dir: &Path, carry: impl FnOnce() + Send + 'static) -> bool {
    if !has_wishes(&dir.join("src")) || !wishes_due(dir, std::time::Instant::now()) {
        return false;
    }
    /// The lane's place in [`WISHING`], given back however its thread ends.
    struct Held(PathBuf);
    impl Drop for Held {
        fn drop(&mut self) {
            WISHING
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.0);
        }
    }
    if !WISHING
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(dir.to_path_buf())
    {
        return false;
    }
    let held = Held(dir.to_path_buf());
    // Not spawned: `held` went with the closure and gave the place back.
    std::thread::Builder::new()
        .name("lane-restarts".into())
        .spawn(move || {
            let _held = held;
            carry();
        })
        .is_ok()
}

/// What the agent says of a group it was bringing up when it ended.
const INTERRUPTED: &str = "the node's agent restarted while it started this group's containers: restart the lane (`devstack lane stop`, then `devstack up --on`) or its containers";

/// `infra` with every group that was still being brought up failed.
fn interrupted_in(infra: &mut serde_json::Value) -> bool {
    let pending: Vec<String> = infra
        .get("groups")
        .and_then(|g| g.as_object())
        .map(|groups| {
            groups
                .iter()
                .filter(|(_, g)| matches!(g["state"].as_str(), Some(CREATED | STARTING)))
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    for g in &pending {
        with_group(infra, g, FAILED, Some(INTERRUPTED));
    }
    !pending.is_empty()
}

/// A lane found running by an agent that did not start it (it restarted):
/// the groups its predecessor was still bringing up never come up, and the
/// daemon waiting for them hears so instead of waiting out its time.
pub fn interrupted(dir: &Path, src: &Path) {
    let Ok(text) = std::fs::read(dir.join(AGENT_FILE)) else {
        return;
    };
    let Ok(mut infra) = serde_json::from_slice::<serde_json::Value>(&text) else {
        return;
    };
    if interrupted_in(&mut infra) {
        let json = serde_json::to_vec_pretty(&infra).expect("infra serialises");
        if write_agent_file(dir, &json).is_ok() {
            let _ = refresh(dir, src, None);
        }
    }
}

/// One container of a lane's Compose project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Container {
    pub service: String,
    pub name: String,
    pub state: String,
    pub health: String,
}

/// The Compose project of each group the agent started for a lease, from
/// its own file; `None` for a lease started by an older agent.
pub fn projects(dir: &Path) -> Option<BTreeMap<String, String>> {
    #[derive(Deserialize)]
    struct Infra {
        #[serde(default)]
        groups: BTreeMap<String, Group>,
    }
    #[derive(Deserialize)]
    struct Group {
        #[serde(default)]
        project: String,
    }
    let text = std::fs::read(dir.join(AGENT_FILE)).ok()?;
    let infra: Infra = serde_json::from_slice(&text).ok()?;
    Some(
        infra
            .groups
            .into_iter()
            .filter(|(_, g)| !g.project.is_empty())
            .map(|(name, g)| (name, g.project))
            .collect(),
    )
}

fn docker(args: &[&str], within: Duration) -> Result<std::process::Output, String> {
    let mut cmd = Command::new("docker");
    cmd.args(args);
    devstack_compose::output_within(cmd, within)
        .map_err(|e| format!("run docker: {e}"))?
        .ok_or_else(|| {
            format!(
                "docker {} did not finish within {} s",
                args.first().copied().unwrap_or(""),
                within.as_secs()
            )
        })
}

/// The health Docker puts into a container's status: `Up 3 minutes
/// (healthy)`, `(health: starting)`, `(unhealthy)`.
fn health_of(status: &str) -> String {
    if status.contains("(healthy)") {
        "healthy"
    } else if status.contains("(unhealthy)") {
        "unhealthy"
    } else if status.contains("health: starting") {
        "starting"
    } else {
        ""
    }
    .to_string()
}

/// Lines of `docker ps --format '{{.Label "…service"}}\t{{.Names}}\t{{.State}}\t{{.Status}}'`.
fn parse_ps(text: &str) -> Vec<Container> {
    text.lines()
        .filter_map(|l| {
            let mut f = l.split('\t');
            let (service, name, state) = (f.next()?, f.next()?, f.next()?);
            let status = f.next().unwrap_or("");
            (!service.is_empty() && !name.is_empty()).then(|| Container {
                service: service.to_string(),
                name: name.to_string(),
                state: state.to_string(),
                health: health_of(status),
            })
        })
        .collect()
}

/// Every container of Compose project `project`, running or not, by its labels.
pub fn containers(project: &str) -> Result<Vec<Container>, String> {
    let filter = format!("label=com.docker.compose.project={project}");
    let out = docker(
        &[
            "ps",
            "-a",
            "--filter",
            &filter,
            "--format",
            "{{.Label \"com.docker.compose.service\"}}\t{{.Names}}\t{{.State}}\t{{.Status}}",
        ],
        devstack_compose::budget::QUICK,
    )?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    // A label filter is exact; the project label is checked again all the
    // same, it is what keeps one lease from another's containers.
    Ok(parse_ps(&String::from_utf8_lossy(&out.stdout)))
}

/// The container of `service` in group `group` of the lease whose mirror is
/// under `dir`: `Err` with a message for the lane's owner otherwise.
pub fn find(dir: &Path, group: &str, service: &str) -> Result<Container, String> {
    let projects = projects(dir).ok_or(
        "this lane's containers are not known on its node: it has not started there, or an older devstack started it (stop and start the lane)",
    )?;
    let project = projects
        .get(group)
        .ok_or_else(|| format!("no compose group `{group}` in this lane"))?;
    containers(project)?
        .into_iter()
        .find(|c| c.service == service)
        .ok_or_else(|| format!("no container of `{group}.{service}` in this lane"))
}

/// The last `tail` lines of a container's output, timestamped, stdout and
/// stderr in one order (as the daemon's `docker compose logs`).
pub fn logs(name: &str, tail: usize, since: Option<&str>) -> Result<String, String> {
    let tail_s = tail.to_string();
    let mut args = vec!["logs", "--timestamps", "--tail", &tail_s];
    if let Some(s) = since {
        args.extend(["--since", s]);
    }
    args.extend(["--", name]);
    let out = docker(&args, devstack_compose::budget::QUICK)?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(devstack_compose::merge_by_time(
        &String::from_utf8_lossy(&out.stdout),
        &String::from_utf8_lossy(&out.stderr),
        tail,
    ))
}

/// Follow a container's output: the last `tail` lines, then every new one,
/// timestamped, on the child's stdout and stderr. The caller ends it.
pub fn follow(name: &str, tail: usize) -> Result<std::process::Child, String> {
    Command::new("docker")
        .args(["logs", "--follow", "--timestamps", "--tail"])
        .arg(tail.to_string())
        .args(["--", name])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("run docker: {e}"))
}

/// What the agent sets on a request it passes to the lane's daemon once it
/// started, stopped or restarted the containers the request names (#128):
/// the daemon, which has no Docker, leaves them out. The agent removes it
/// from every request that comes in.
pub const ACTED_HEADER: &str = "x-devstack-node-acted";

/// Which of the lane daemon's routes names containers by a name of the
/// stack file: `POST /v1/services/{name}/{action}` (a service, a group, a
/// Compose service) or `POST /v1/groups/{name}/{action}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Named {
    Services,
    Groups,
}

/// The containers a `named` route acts on with `action`, `(group,
/// service)`, as the lane's daemon reads the name (#128): none for one of
/// its services; a group's Compose members on `start`, `stop`, `restart`
/// and `rebuild`; one Compose service named `<group>.<service>`,
/// `compose.<group>.<service>` or, unambiguous, `<service>`, on each of
/// them too (`rebuild` since #665).
pub fn named(
    stack: &devstack_config::Stack,
    route: Named,
    name: &str,
    action: &str,
) -> Vec<(String, String)> {
    if !matches!(action, "start" | "stop" | "restart" | "rebuild") {
        return Vec::new();
    }
    if route == Named::Services && stack.services.contains_key(name) {
        return Vec::new();
    }
    if stack.groups.contains_key(name) {
        return stack.group_containers(name);
    }
    match route {
        Named::Services => stack.compose_service(name).into_iter().collect(),
        Named::Groups => Vec::new(),
    }
}

/// Whether the agent may `action` the lane's container of `group.service`:
/// one the lane's Compose group starts (its `services`, ADR-0033: what the
/// lane may start). One of its project the group does not start can be
/// stopped only, as on a developer's machine. On a node a group's `shared`
/// services are the lane's own as well (ADR-0025 point 3).
pub fn may_act(
    stack: &devstack_config::Stack,
    group: &str,
    service: &str,
    action: &str,
) -> Result<(), String> {
    let cfg = stack
        .compose
        .get(group)
        .ok_or_else(|| format!("no compose group `{group}` in this lane"))?;
    if action == "stop" || cfg.services.iter().any(|s| s == service) {
        return Ok(());
    }
    Err(format!(
        "`{group}.{service}` is not in compose group `{group}`'s `services`: the lane does not start it, so its node does not {action} it (it can stop it)"
    ))
}

/// `start`, `stop` or `restart` of one container, by its name, from the
/// image it has (a restart that builds is
/// [`crate::lanerun::LaneRun::restart_container`]).
pub fn act(name: &str, action: &str) -> Result<(), String> {
    let args: Vec<&str> = match action {
        "start" => vec!["start", "--", name],
        "stop" => vec!["stop", "--timeout", "10", "--", name],
        "restart" => vec!["restart", "--timeout", "10", "--", name],
        _ => return Err(format!("unknown action `{action}`: start, stop or restart")),
    };
    let out = docker(&args, devstack_compose::budget::STOP)?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// What one container uses now, by name.
#[derive(Debug, Clone, Copy, Serialize)]
struct Load {
    cpu: f64,
    memory: u64,
}

/// The daemon's file with the states, health and load of now written into
/// it: `base` is the agent's own copy (what it wrote at start), `found` what
/// `docker ps` sees per group, `load` what `docker stats` measured, `gpus`
/// what the lane's GPUs do (`None`: not measured this time, left out).
fn current(
    base: &serde_json::Value,
    found: &BTreeMap<String, Vec<Container>>,
    load: &BTreeMap<String, Load>,
    gpus: Option<&[crate::share::Gpu]>,
    at: u128,
) -> serde_json::Value {
    let mut out = base.clone();
    if let Some(groups) = out.get_mut("groups").and_then(|g| g.as_object_mut()) {
        for (group, g) in groups.iter_mut() {
            let Some(services) = g.get_mut("services").and_then(|s| s.as_object_mut()) else {
                continue;
            };
            for (service, s) in services.iter_mut() {
                let c = found
                    .get(group)
                    .and_then(|cs| cs.iter().find(|c| &c.service == service));
                // A service the agent did not start (parked, an environment
                // source only) stays as it was: its state is empty.
                if s["state"].as_str().is_some_and(str::is_empty) && c.is_none() {
                    continue;
                }
                // Gone (removed by hand): not shown, as a local lane's.
                s["state"] = c.map(|c| c.state.clone()).unwrap_or_default().into();
                s["health"] = c.map(|c| c.health.clone()).unwrap_or_default().into();
                match c.and_then(|c| load.get(&c.name)) {
                    Some(l) => {
                        s["cpu"] = l.cpu.into();
                        s["memory"] = l.memory.into();
                    }
                    None => {
                        if let Some(o) = s.as_object_mut() {
                            o.remove("cpu");
                            o.remove("memory");
                        }
                    }
                }
            }
        }
    }
    // Name, memory, what is used of it, load: the vendor's id stays here.
    if let Some(g) = gpus {
        out["gpus"] = serde_json::to_value(g).expect("gpus serialise");
    }
    out["at"] = serde_json::Value::from(at as u64);
    out
}

/// Write the states and load of the lease's containers into the daemon's
/// file (`src` the mirror, `dir` the lease's directory beside it), and the
/// GPUs it holds when `gpus` measured them.
pub fn refresh(dir: &Path, src: &Path, gpus: Option<&[crate::share::Gpu]>) -> Result<(), String> {
    // Not under `EDITING`: a refresh that read the file before a change
    // and writes after `docker stats` takes the change back for a round.
    // The lane's daemon tells only a restart later than the last it told
    // (#665), so that round says nothing twice.
    let Ok(text) = std::fs::read(dir.join(AGENT_FILE)) else {
        return Ok(()); // started by an older agent
    };
    let base: serde_json::Value = serde_json::from_slice(&text).map_err(|e| e.to_string())?;
    let projects = projects(dir).unwrap_or_default();
    let mut found = BTreeMap::new();
    for (group, project) in &projects {
        found.insert(group.clone(), containers(project)?);
    }
    let running: Vec<String> = found
        .values()
        .flatten()
        .filter(|c| c.state == "running")
        .map(|c| c.name.clone())
        .collect();
    // Without numbers the file still carries the states; the lane's daemon
    // keeps the last numbers for a few rounds. Said here, not swallowed.
    let load: BTreeMap<String, Load> = devstack_compose::Docker::default()
        .stats(&running)
        .unwrap_or_else(|e| {
            eprintln!("{}: docker stats: {e}", dir.display());
            Vec::new()
        })
        .into_iter()
        .map(|s| {
            (
                s.name,
                Load {
                    cpu: s.cpu,
                    memory: s.memory,
                },
            )
        })
        .collect();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let json = serde_json::to_vec_pretty(&current(&base, &found, &load, gpus, now))
        .expect("infra serialises");
    crate::safefs::write_beneath(src, Path::new(LANE_FILE), 0o644, |f| {
        std::io::Write::write_all(f, &json)
    })
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STACK: &str = r#"
version = 1
[stack]
name = "shop"
[compose.app]
project = "shop"
files = ["compose.yml"]
services = ["db", "web", "mail"]
shared = ["mail"]
[services.api]
build = "dotnet build"
output = "bin"
run = "{artifact}/Api"
port = 5000
[groups.server]
members = ["compose.app.db", "compose.app.web", "api"]
"#;

    fn stack() -> devstack_config::Stack {
        devstack_config::from_str(STACK, Path::new("devstack.toml")).unwrap()
    }

    #[test]
    fn a_route_names_the_containers_the_daemon_would_act_on() {
        let s = stack();
        let pair = |g: &str, s: &str| (g.to_string(), s.to_string());
        for name in ["app.web", "compose.app.web", "web"] {
            assert_eq!(
                named(&s, Named::Services, name, "restart"),
                vec![pair("app", "web")],
                "{name}"
            );
        }
        assert_eq!(
            named(&s, Named::Services, "server", "restart"),
            vec![pair("app", "db"), pair("app", "web")]
        );
        assert_eq!(
            named(&s, Named::Groups, "server", "restart"),
            vec![pair("app", "db"), pair("app", "web")]
        );
        // A group's start, stop and rebuild take its containers along, as
        // locally.
        for action in ["start", "stop", "rebuild"] {
            assert_eq!(
                named(&s, Named::Groups, "server", action),
                vec![pair("app", "db"), pair("app", "web")],
                "{action}"
            );
        }
        // One container's rebuild is the node's to build (#665).
        assert_eq!(
            named(&s, Named::Services, "compose.app.web", "rebuild"),
            vec![pair("app", "web")]
        );
        // The daemon's own: a service, another action, an unknown name.
        assert!(named(&s, Named::Services, "api", "restart").is_empty());
        assert!(named(&s, Named::Services, "api", "rebuild").is_empty());
        assert!(named(&s, Named::Services, "web", "logs").is_empty());
        assert!(named(&s, Named::Services, "nope", "restart").is_empty());
        assert!(named(&s, Named::Groups, "app.web", "restart").is_empty());
    }

    #[test]
    fn the_node_acts_only_on_what_the_lanes_group_starts() {
        let s = stack();
        assert!(may_act(&s, "app", "web", "restart").is_ok());
        assert!(may_act(&s, "app", "db", "start").is_ok());
        // Not in the group's `services`: stopped, never started.
        let e = may_act(&s, "app", "cache", "restart").unwrap_err();
        assert!(e.contains("not in compose group `app`'s `services`"), "{e}");
        assert!(may_act(&s, "app", "cache", "start").is_err());
        assert!(may_act(&s, "app", "cache", "stop").is_ok());
        assert!(may_act(&s, "tools", "db", "stop").is_err(), "no such group");
        // On a node a lane shares nothing (ADR-0025 point 3): its `shared`
        // services run in its own project, and are its own to restart.
        assert!(may_act(&s, "app", "mail", "restart").is_ok());
    }

    #[test]
    fn containers_come_from_docker_ps_with_their_health() {
        let ps = "db\tshop-ab12-db-1\trunning\tUp 3 minutes (healthy)\n\
                  api\tshop-ab12-api-1\texited\tExited (1) 2 minutes ago\n\
                  \tstray\trunning\tUp\n\
                  cache\tshop-ab12-cache-1\trunning\tUp 4 seconds (health: starting)\n";
        let c = parse_ps(ps);
        assert_eq!(
            c.len(),
            3,
            "a container without a service label is none of the lane's"
        );
        assert_eq!(c[0].health, "healthy");
        assert_eq!((c[1].state.as_str(), c[1].health.as_str()), ("exited", ""));
        assert_eq!(c[2].health, "starting");
    }

    #[test]
    fn the_daemons_file_gets_states_and_load_of_now() {
        let base = serde_json::json!({ "groups": { "app": { "project": "shop-ab12", "services": {
            "db": { "environment": { "X": "1" }, "ports": { "5432": "db:5432" }, "state": "running", "health": "starting" },
            "api": { "state": "running", "health": "" },
            "seed": { "state": "", "health": "" },
        } } } });
        let found = BTreeMap::from([(
            "app".to_string(),
            vec![Container {
                service: "db".into(),
                name: "shop-ab12-db-1".into(),
                state: "running".into(),
                health: "healthy".into(),
            }],
        )]);
        let load = BTreeMap::from([(
            "shop-ab12-db-1".to_string(),
            Load {
                cpu: 12.5,
                memory: 1 << 20,
            },
        )]);
        let gpu = crate::share::Gpu {
            id: "GPU-5b7c".into(),
            name: "RTX".into(),
            memory: 8 << 30,
            memory_used: 2 << 30,
            load: 93.0,
            lane: Some("shop/x".into()),
            ..crate::share::Gpu::default()
        };
        let v = current(&base, &found, &load, Some(std::slice::from_ref(&gpu)), 42);
        assert_eq!(v["gpus"][0]["load"], 93.0);
        assert_eq!(v["gpus"][0]["memory_used"], 2u64 << 30);
        assert!(
            v["gpus"][0].get("id").is_none(),
            "the vendor's id stays on the node"
        );
        assert!(
            current(&base, &found, &load, None, 42)
                .get("gpus")
                .is_none()
        );
        let s = &v["groups"]["app"]["services"];
        assert_eq!(s["db"]["health"], "healthy");
        assert_eq!(s["db"]["cpu"], 12.5);
        assert_eq!(s["db"]["memory"], 1 << 20);
        assert_eq!(
            s["db"]["environment"]["X"], "1",
            "what the agent wrote at start stays"
        );
        assert_eq!(s["api"]["state"], "", "its container is gone");
        assert!(s["api"].get("cpu").is_none());
        assert_eq!(s["seed"]["state"], "", "a parked service stays parked");
        assert_eq!(v["at"], 42);
    }

    #[test]
    fn a_groups_state_goes_into_the_file_and_stays_with_the_refresh() {
        let mut infra = serde_json::json!({ "groups": {
            "app": { "project": "shop-ab12", "state": "created", "services": {} },
            "tools": { "project": "tools-ab12", "state": "created", "services": {} },
        } });
        with_group(&mut infra, "app", FAILED, Some("db is unhealthy"));
        assert_eq!(infra["groups"]["app"]["state"], FAILED);
        assert_eq!(infra["groups"]["app"]["error"], "db is unhealthy");
        with_group(&mut infra, "app", UP, None);
        assert!(infra["groups"]["app"].get("error").is_none(), "{infra}");
        with_group(&mut infra, "nope", UP, None);
        assert!(infra["groups"].get("nope").is_none(), "no group is made up");
        // The refresh writes what the agent's file says of each group.
        let v = current(&infra, &BTreeMap::new(), &BTreeMap::new(), None, 1);
        assert_eq!(v["groups"]["app"]["state"], UP);
        assert_eq!(v["groups"]["tools"]["state"], CREATED);
    }

    #[test]
    fn groups_an_agent_was_bringing_up_fail_when_it_restarted() {
        let mut infra = serde_json::json!({ "groups": {
            "app": { "state": "up" },
            "tools": { "state": "starting" },
            "mail": { "state": "created" },
            "old": {},
        } });
        assert!(interrupted_in(&mut infra));
        let g = &infra["groups"];
        assert_eq!(g["app"]["state"], UP);
        assert_eq!(g["tools"]["state"], FAILED);
        assert_eq!(g["mail"]["state"], FAILED);
        assert!(g["mail"]["error"].as_str().unwrap().contains("restarted"));
        assert!(
            g["old"].get("state").is_none(),
            "an older agent's group is up"
        );
        assert!(!interrupted_in(&mut infra), "nothing left to fail");
    }

    #[test]
    fn what_is_built_and_what_a_restart_did_go_into_the_file() {
        let mut infra = serde_json::json!({ "groups": { "app": { "state": "up", "services": {
            "web": { "state": "running", "built": true },
            "db": { "state": "running" },
            "seed": { "state": "" },
        } } } });
        assert!(built_in(&infra, "app", "web"));
        assert!(
            !built_in(&infra, "app", "db"),
            "an older agent's: not built"
        );
        assert!(!built_in(&infra, "app", "nope"));
        assert!(!built_in(&infra, "tools", "web"));
        // The lane's files read again: `db` has a `build` now, `web` none.
        with_built(&mut infra, "app", &BTreeSet::from(["db".to_string()]));
        assert!(!built_in(&infra, "app", "web"));
        assert!(built_in(&infra, "app", "db"));
        assert!(
            infra["groups"]["app"]["services"]["seed"]
                .get("built")
                .is_none(),
            "a parked service stays as it was"
        );
        with_restart(&mut infra, "app", "db", &Ok(true), 7);
        let r = &infra["groups"]["app"]["services"]["db"]["restarted"];
        assert_eq!(
            (r["at"].as_u64(), r["built"].as_bool()),
            (Some(7), Some(true))
        );
        assert!(r.get("error").is_none());
        with_restart(&mut infra, "app", "db", &Err("no space".into()), 8);
        let r = &infra["groups"]["app"]["services"]["db"]["restarted"];
        assert_eq!(r["error"], "no space");
        assert!(r.get("built").is_none(), "{r}");
        with_restart(&mut infra, "app", "nope", &Ok(false), 9);
        assert!(
            infra["groups"]["app"]["services"].get("nope").is_none(),
            "no service is made up"
        );
        // The refresh keeps both.
        let v = current(&infra, &BTreeMap::new(), &BTreeMap::new(), None, 1);
        assert_eq!(v["groups"]["app"]["services"]["db"]["built"], true);
        assert_eq!(
            v["groups"]["app"]["services"]["db"]["restarted"]["error"],
            "no space"
        );
    }

    #[test]
    fn a_group_that_is_starting_holds_its_restarts() {
        let infra = serde_json::json!({ "groups": {
            "app": { "state": "up" },
            "tools": { "state": "starting" },
            "old": {},
        } });
        assert!(!starting_in(&infra, "app"));
        assert!(starting_in(&infra, "tools"));
        assert!(!starting_in(&infra, "old"), "an older agent's group is up");
        let d = tempfile::tempdir().unwrap();
        write_agent_file(d.path(), infra.to_string().as_bytes()).unwrap();
        assert!(any_starting(d.path()));
        assert!(starting(d.path(), "tools"));
        assert!(!starting(d.path(), "app"));
    }

    #[test]
    fn the_lanes_wishes_are_taken_once_each() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        assert!(!has_wishes(&src));
        assert!(take_wishes(&src).is_empty());
        let wishes = src.join(WISHES);
        write_wish(&wishes, "app", "web").unwrap();
        write_wish(&wishes, "app", "web").unwrap();
        write_wish(&wishes, "app", "db").unwrap();
        assert_eq!(wish_name("app", "web"), wish_name("app", "web"));
        assert_ne!(wish_name("app", "web"), wish_name("ap", "pweb"));
        // Not a wish: removed, left out. Half written: left for later.
        std::fs::write(wishes.join("junk.json"), "nope").unwrap();
        std::fs::write(wishes.join("x.json.tmp"), "{}").unwrap();
        assert!(has_wishes(&src));
        let mut got = take_wishes(&src);
        got.sort();
        assert_eq!(
            got,
            vec![
                ("app".to_string(), "db".to_string()),
                ("app".to_string(), "web".to_string())
            ]
        );
        assert!(!wishes.join("junk.json").exists());
        assert!(wishes.join("x.json.tmp").exists());
        assert!(take_wishes(&src).is_empty(), "taken once");
    }

    /// Security review before 0.57.0, finding 6: the lane's code could ask
    /// for a build every 5 s round. Rounds that act are 30 s apart per
    /// lane; a wish within that waits, it is not dropped.
    #[test]
    fn a_lanes_wishes_wait_for_the_interval() {
        let d = tempfile::tempdir().unwrap();
        let (lane, other) = (d.path().join("a"), d.path().join("b"));
        let src = lane.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let t0 = std::time::Instant::now();
        assert!(wishes_due(&lane, t0), "the first round acts");
        wishes_done(&lane, t0);
        write_wish(&src.join(WISHES), "app", "web").unwrap();
        assert!(!wishes_due(&lane, t0 + Duration::from_secs(5)));
        assert!(!wishes_due(
            &lane,
            t0 + WISH_INTERVAL - Duration::from_millis(1)
        ));
        // Not carried out within the interval, and not dropped either.
        let s = src.clone();
        assert!(!wishes_in_background(&lane, move || {
            take_wishes(&s);
        }));
        assert!(has_wishes(&src));
        assert!(wishes_due(&lane, t0 + WISH_INTERVAL));
        // Another lane is not held by this one's.
        assert!(wishes_due(&other, t0 + Duration::from_secs(1)));
    }

    #[cfg(unix)]
    #[test]
    fn a_wish_behind_a_link_is_not_read() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        let outside = d.path().join("outside");
        std::fs::create_dir_all(src.join(".devstack")).unwrap();
        write_wish(&outside, "app", "web").unwrap();
        std::os::unix::fs::symlink(&outside, src.join(WISHES)).unwrap();
        assert!(take_wishes(&src).is_empty());
        assert!(
            outside.join(wish_name("app", "web")).exists(),
            "nothing outside the mirror is removed"
        );
    }

    #[test]
    fn one_build_at_a_time_per_lane() {
        let a = build_lock(Path::new("/lanes/a"));
        let _held = a.lock().unwrap();
        assert!(build_lock(Path::new("/lanes/a")).try_lock().is_err());
        assert!(build_lock(Path::new("/lanes/b")).try_lock().is_ok());
    }

    #[test]
    fn the_agents_file_is_written_whole() {
        let d = tempfile::tempdir().unwrap();
        write_agent_file(d.path(), b"{\"groups\":{}}").unwrap();
        write_agent_file(d.path(), b"{\"groups\":{\"app\":{}}}").unwrap();
        assert_eq!(
            std::fs::read_to_string(d.path().join(AGENT_FILE)).unwrap(),
            "{\"groups\":{\"app\":{}}}"
        );
        assert!(!d.path().join(format!("{AGENT_FILE}.tmp")).exists());
    }
}
