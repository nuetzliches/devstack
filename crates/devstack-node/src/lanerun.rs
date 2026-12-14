//! A lane running on the node (ADR-0025 point 2, ADR-0028): the lane's
//! infrastructure as Compose projects of its own on the node's Docker
//! engine, and one lane container from the stack's lane image, in which the
//! node's own static Linux `devstack` runs the lane's daemon from the mirror.
//! The daemon there has no Docker: the agent describes the infrastructure to
//! it in a file (`DEVSTACK_EXTERNAL_INFRA`, spike M0). The daemon starts
//! first; the agent starts the containers under it once it answered (#164).
//!
//! The mirror is the requester's, and the lane's own code writes into it:
//! everything the agent reads or writes there goes through [`crate::safefs`]
//! (no symlink is followed), and what the Compose files ask of the node is
//! checked first ([`crate::confine`]). Compose on the node then runs the
//! model the agent checked, from `compose/` beside the mirror, never the
//! lane's files: nothing the lane changes after the check reaches it.
//!
//! Everything here calls the Docker CLI and blocks, with only what Docker
//! needs of the agent's environment ([`devstack_compose::clean_env`]).

use crate::policy::Network;
use crate::safefs;
use devstack_compose::{Docker, Group, Model, budget};
use devstack_config::model::AnnouncedPort;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Remove a lane's directory (#621). What its containers wrote there as
/// another user (Docker makes a missing bind mount's folder as root) the
/// agent cannot remove: `as_root` removes it, then the rest goes. What is
/// left even so loses its `slot.json`, so the slot is no longer counted
/// as kept nor removed again at every sweep; the error says what is left.
fn remove_slot_dir(dir: &Path, as_root: impl Fn(&Path) -> bool) -> std::result::Result<(), String> {
    let first = match std::fs::remove_dir_all(dir) {
        Ok(()) => return Ok(()),
        Err(_) if !dir.exists() => return Ok(()),
        Err(e) => e,
    };
    if as_root(dir) && std::fs::remove_dir_all(dir).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(dir.join("slot.json"));
    let left: Vec<String> = walk_left(dir, dir);
    // Out of the way under a name no sweep takes up again, and that the
    // lane's next slot of the same name does not start in (code review
    // before 0.53.0, findings 3 and 11).
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
    let moved = name
        .map(|n| dir.with_file_name(format!("{LEFT_PREFIX}{n}")))
        .filter(|to| std::fs::rename(dir, to).is_ok());
    Err(format!(
        "{} left in {} ({first}): {}",
        left.len(),
        moved.as_deref().unwrap_or(dir).display(),
        left.join(", ")
    ))
}

/// The prefix of a folder [`remove_slot_dir`] could not remove: left for
/// someone with the rights to, never swept again.
pub(crate) const LEFT_PREFIX: &str = ".left-";

/// Remove a lane's or a slot's folder, as [`LaneRun::purge`] does.
pub(crate) fn remove_lane_dir(dir: &Path) -> std::result::Result<(), String> {
    remove_slot_dir(dir, remove_as_root)
}

/// What is still under `dir`, at most five, relative: the deepest folders
/// and the files (code review before 0.53.0, finding 4).
fn walk_left(root: &Path, dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        let rel = || p.strip_prefix(root).unwrap_or(&p).display().to_string();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            let below = walk_left(root, &p);
            if below.is_empty() {
                out.push(rel());
            } else {
                out.extend(below);
            }
        } else {
            out.push(rel());
        }
        if out.len() >= 5 {
            out.truncate(5);
            break;
        }
    }
    out
}

/// Remove `dir`'s content as root, in a container that sees `dir` only and
/// has no network: [`crate::confine::config_image`], already on the node.
fn remove_as_root(dir: &Path) -> bool {
    let mount = format!("{}:/purge", dir.display());
    let image = crate::confine::config_image();
    docker(&[
        "run",
        "--rm",
        "--network",
        "none",
        "--security-opt",
        "no-new-privileges",
        // Root, with no more than removing others' files takes (security
        // review before 0.53.0, finding 5); `docker` gives it a time limit.
        "--cap-drop",
        "ALL",
        "--cap-add",
        "DAC_OVERRIDE",
        "--cap-add",
        "FOWNER",
        "--read-only",
        "--pids-limit",
        "16",
        "--memory",
        "128m",
        "--user",
        "0",
        "-v",
        &mount,
        "--entrypoint",
        "find",
        &image,
        "/purge",
        "-mindepth",
        "1",
        "-delete",
    ])
    .is_ok()
}

/// The port the lane's daemon listens on inside its container, unless the
/// lane uses it itself (#619, [`daemon_port`]); a container started before
/// that has no [`PORT_LABEL`] and listens here.
pub const DAEMON_PORT: u16 = 7600;
/// The container's label with the port its daemon listens on.
const PORT_LABEL: &str = "devstack.daemon-port";

/// The ports the lane itself listens on in its container: its services'
/// (moved by its offset) and its containers' forwarded ones.
fn lane_ports(
    stack: &devstack_config::Stack,
    offset: u16,
    infra: &[u16],
    infra_udp: &[u16],
) -> BTreeSet<u16> {
    stack
        .services
        .values()
        .filter_map(|s| s.port?.checked_add(offset))
        .chain(infra.iter().chain(infra_udp).copied())
        .collect()
}

/// A port for the lane's daemon that `taken` does not hold: [`DAEMON_PORT`]
/// or the next one up, else from 1024 up.
fn daemon_port(taken: &BTreeSet<u16>) -> u16 {
    (DAEMON_PORT..=u16::MAX)
        .chain(1024..DAEMON_PORT)
        .find(|p| !taken.contains(p))
        .unwrap_or(DAEMON_PORT)
}

/// The daemon's port from the container's label; none: [`DAEMON_PORT`].
fn port_of_label(label: Option<&str>) -> u16 {
    label
        .and_then(|l| l.trim().parse().ok())
        .unwrap_or(DAEMON_PORT)
}
/// The most processes one container of a lane may run.
pub const PIDS_LIMIT: u32 = 4096;

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("{0}")]
    Compose(#[from] devstack_compose::ComposeError),
    #[error("{0}")]
    Config(String),
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}")]
    Docker(String),
}

pub type Result<T> = std::result::Result<T, RunError>;

/// One lane on this node.
pub struct LaneRun {
    /// The lease id: names its container, its own network, its egress rules.
    pub id: String,
    /// Its slot (ADR-0038): names its Compose projects, their networks and
    /// volumes, which the next lease of the same lane finds again. A lease
    /// from an older agent has its id here.
    pub slot: String,
    /// The requester's member id: the images built for it are its own.
    pub member: String,
    /// The lane's name, as its requester calls it.
    pub lane: String,
    /// `lanes/<id>` under the node's state.
    pub dir: PathBuf,
    /// The stack file, relative to the lane's root.
    pub stack_file: String,
    /// Where the requester has the lane's files (`DEVSTACK_DISPLAY_ROOT`).
    pub display_root: Option<String>,
    /// The lane's port offset on the requester's machine
    /// (`DEVSTACK_PORT_OFFSET`): it runs on those ports here too.
    pub port_offset: u16,
    /// The profile it runs with (ADR-0041, `DEVSTACK_PROFILE`).
    pub profile: Option<String>,
    /// Its requester relays UDP ports (ADR-0056): the lane's daemon is told,
    /// and the start answers with them.
    pub relay_udp: bool,
    /// Its background workers run (`DEVSTACK_LANE_WORKERS`, #314).
    pub workers: bool,
    /// The memory limit of each of its containers (ADR-0033), bytes.
    pub memory_limit: Option<u64>,
    /// Their CPU limit, cores.
    pub cpu_limit: Option<f64>,
    /// The GPUs its lease holds (vendor ids, ADR-0112): its container gets
    /// them, and so do its Compose services that ask for a GPU.
    pub gpus: Vec<String>,
    /// What its networks reach beyond the lane (ADR-0033 point 5).
    pub network: Network,
    /// A secret of this node, so names of images built here cannot be
    /// guessed by another lane (and used in its `FROM` or `image:`).
    pub secret: String,
    /// The member's store of what `prepare` makes for this repository
    /// (ADR-0062 point 3), mounted read-only at [`STORE_MOUNT`]; `None`:
    /// the lane gets none.
    pub store: Option<PathBuf>,
    /// A warm lease (ADR-0065 point 5): no infrastructure, and the lane's
    /// daemon runs only `prepare` (`DEVSTACK_WARM`).
    pub warm: bool,
}

/// Where a lane's container sees its member's store (read-only).
pub const STORE_MOUNT: &str = "/store";
/// Where a lane writes what it adds to the store, in its slot: its agent
/// takes it in ([`LaneRun::outbox`]).
const STORE_OUTBOX: &str = ".devstack/store-out";

/// `docker run --gpus` for exactly these GPUs (ADR-0112 point 1); `None`
/// for none. Docker reads the value as CSV: the quotes keep the ids' commas
/// inside the one `device` field.
fn gpus_arg(ids: &[String]) -> Option<String> {
    (!ids.is_empty()).then(|| format!("\"device={}\"", ids.join(",")))
}

/// What the NVIDIA runtime reads in the lane container: its GPUs, else none,
/// whatever its image's `ENV` says (a runtime set as Docker's default would
/// hand it every GPU otherwise).
fn visible_devices_env(ids: &[String]) -> String {
    format!(
        "NVIDIA_VISIBLE_DEVICES={}",
        if ids.is_empty() {
            "void".to_string()
        } else {
            ids.join(",")
        }
    )
}

/// Where the lane's daemon is reached, and its token.
#[derive(Debug, Clone, Serialize)]
pub struct DaemonAddr {
    /// `host:port` on the lane's network.
    pub addr: String,
    pub token: String,
    /// The ports its containers are published on at the requester's machine
    /// (the Compose files' host ports moved by the lane's offset): the
    /// requester forwards them like the services' (ADR-0029 point 4).
    pub infra_ports: Vec<u16>,
    /// Those published as UDP, when the requester relays them (ADR-0056).
    pub infra_udp_ports: Vec<u16>,
}

impl DaemonAddr {
    /// The `Host` the daemon accepts (ADR-0019): loopback at its own port.
    pub fn host(&self) -> String {
        let port = self
            .addr
            .rsplit_once(':')
            .and_then(|(_, p)| p.parse().ok())
            .unwrap_or(DAEMON_PORT);
        format!("127.0.0.1:{port}")
    }
}

/// A lane whose daemon answers: where it is, and what is left of its start.
pub struct Started {
    pub addr: DaemonAddr,
    pub infra: InfraUp,
}

/// What a start leaves for after the lane's daemon answered (#164): its
/// Compose groups' containers, created and checked, started and waited for
/// in `after` order (groups no `after` orders side by side), as a local
/// lane's daemon does. The daemon waits for them.
pub struct InfraUp {
    groups: Vec<(String, Group)>,
    /// Each group's groups it comes after.
    after: std::collections::BTreeMap<String, Vec<String>>,
}

/// How long a group's containers may take to be healthy once started.
pub const HEALTHY_WITHIN: Duration = Duration::from_secs(300);

impl InfraUp {
    /// The groups, in the order they start.
    pub fn groups(&self) -> Vec<String> {
        self.groups.iter().map(|(n, _)| n.clone()).collect()
    }

    /// Start each group and wait until it is healthy, in order, its state
    /// written into the lane's files as it goes (`laneinfra`). A group that
    /// fails is written as failed with its error, the groups after it as
    /// not started, and returned. `stop`: the lane stops or starts afresh
    /// (Compose ends at once, nothing more is written); `done` hears each
    /// group's outcome and how long it took.
    pub fn run(
        &self,
        lane: &LaneRun,
        stop: &(dyn Fn() -> bool + Sync),
        done: &(dyn Fn(&str, Duration, Option<&str>) + Sync),
    ) -> std::result::Result<(), String> {
        let dc = Docker::clean();
        let src = lane.src();
        // The state file is written by one group at a time.
        let writing = std::sync::Mutex::new(());
        let set = |group: &str, state: &str, error: Option<&str>| {
            let _one = writing.lock().unwrap();
            if let Err(e) = crate::laneinfra::set_group(&lane.dir, &src, group, state, error) {
                eprintln!("lane {}: compose group `{group}`: {e}", lane.id);
            }
        };
        let up = |name: &str, g: &Group| -> std::result::Result<(), String> {
            let t = std::time::Instant::now();
            set(name, crate::laneinfra::STARTING, None);
            // Nothing is built here: the lane runs by now, and its build
            // contexts are its to change (ADR-0033 point 11).
            let started = dc.start_created(g, Some(HEALTHY_WITHIN), stop);
            if stop() {
                return Ok(());
            }
            match started {
                Ok(()) => {
                    set(name, crate::laneinfra::UP, None);
                    done(name, t.elapsed(), None);
                    Ok(())
                }
                Err(e) => {
                    let e = e.to_string();
                    set(name, crate::laneinfra::FAILED, Some(&e));
                    done(name, t.elapsed(), Some(&e));
                    Err(format!("compose group `{name}`: {e}"))
                }
            }
        };
        let mut left: Vec<&(String, Group)> = self.groups.iter().collect();
        let mut finished: BTreeSet<String> = BTreeSet::new();
        while !left.is_empty() {
            if stop() {
                return Ok(());
            }
            // Those whose groups `after` are up start now, side by side.
            let (now, later): (Vec<_>, Vec<_>) = left.into_iter().partition(|(n, _)| {
                self.after
                    .get(n)
                    .into_iter()
                    .flatten()
                    .all(|d| finished.contains(d) || !self.groups.iter().any(|(o, _)| o == d))
            });
            // A cycle (the stack file check refuses one): one at a time.
            let (now, later) = if now.is_empty() {
                let mut l = later;
                let first = l.remove(0);
                (vec![first], l)
            } else {
                (now, later)
            };
            let results: Vec<std::result::Result<(), String>> = std::thread::scope(|s| {
                let running: Vec<_> = now.iter().map(|(n, g)| s.spawn(|| up(n, g))).collect();
                running
                    .into_iter()
                    .map(|h| {
                        h.join()
                            .unwrap_or_else(|_| Err("a group's start failed".into()))
                    })
                    .collect()
            });
            if let Some((i, e)) = results
                .iter()
                .enumerate()
                .find_map(|(i, r)| r.as_ref().err().map(|e| (i, e)))
            {
                let why = format!("not started: compose group `{}` failed", now[i].0);
                for (rest, _) in &later {
                    set(rest, crate::laneinfra::FAILED, Some(&why));
                }
                return Err(e.clone());
            }
            finished.extend(now.iter().map(|(n, _)| n.clone()));
            left = later;
        }
        Ok(())
    }
}

/// What the lane's daemon reads of its infrastructure before anything of it
/// runs (#164): each group `created`, each service's environment and the
/// addresses of its ports as the stack file's Compose files have them
/// (`model`, read before the overlay that publishes nothing): the lane
/// container reaches every target port by the service's name, an
/// `announced` one (ADR-0057) at the number the lane's offset moved it to
/// inside the container, keyed by the files' number all the same. And the
/// ports the requester forwards, TCP and (`relay_udp`, ADR-0056) UDP:
/// where a local lane would publish them.
fn initial_infra(
    groups: &[(String, Group, Model)],
    announced: &BTreeMap<String, Vec<AnnouncedPort>>,
    port_offset: u16,
    relay_udp: bool,
) -> (serde_json::Value, Vec<u16>, Vec<u16>) {
    let mut infra = BTreeMap::new();
    let mut infra_ports = Vec::new();
    let mut udp_ports = Vec::new();
    for (name, g, model) in groups {
        let services: BTreeMap<String, serde_json::Value> = model
            .services
            .iter()
            .map(|(svc, m)| {
                // What the group starts; the rest is parked (an environment
                // source only), without a state.
                let starts = g.services.is_empty() || g.services.contains(svc);
                let mine = announced.get(name).map_or(&[][..], |a| &a[..]);
                let ports: BTreeMap<String, String> = m
                    .ports
                    .iter()
                    .map(|p| {
                        let inside = if devstack_compose::is_announced(mine, svc, p) {
                            p.target.saturating_add(port_offset)
                        } else {
                            p.target
                        };
                        (port_key(p), format!("{svc}:{inside}"))
                    })
                    .collect();
                // Where a local lane would publish each port: the host port
                // of the Compose files, moved by the lane's offset.
                let published: BTreeMap<String, u16> = m
                    .ports
                    .iter()
                    .filter_map(|p| {
                        let host: u16 = p.published.as_deref()?.trim().parse().ok()?;
                        Some((port_key(p), host.checked_add(port_offset)?))
                    })
                    .collect();
                // TCP is forwarded, UDP relayed when the requester asked
                // (ADR-0056); every port stays listed, for the daemon to
                // say which are not forwarded (#192).
                if starts {
                    for (key, host) in &published {
                        match key.split_once('/') {
                            None => infra_ports.push(*host),
                            Some((_, "udp")) if relay_udp => udp_ports.push(*host),
                            Some(_) => {}
                        }
                    }
                }
                (
                    svc.clone(),
                    serde_json::json!({
                        "environment": m.environment,
                        "ports": ports,
                        "published": published,
                        "state": if starts { "created" } else { "" },
                        "health": "",
                        // Built from a `build` section: its restart builds
                        // it again on the node (#665).
                        "built": starts && m.build.is_some(),
                    }),
                )
            })
            .collect();
        infra.insert(
            name.clone(),
            serde_json::json!({
                "project": g.project,
                "state": crate::laneinfra::CREATED,
                "services": services,
            }),
        );
    }
    infra_ports.sort_unstable();
    infra_ports.dedup();
    udp_ports.sort_unstable();
    udp_ports.dedup();
    let mut file = serde_json::json!({ "groups": infra });
    if relay_udp {
        file["udp"] = true.into();
    }
    (file, infra_ports, udp_ports)
}

/// A Compose port without a protocol, or `tcp`, is TCP.
fn is_tcp(p: &devstack_compose::PortModel) -> bool {
    p.protocol
        .as_deref()
        .is_none_or(|x| x.is_empty() || x.eq_ignore_ascii_case("tcp"))
}

/// How the lane's daemon's file keys a container port: `5432` for TCP, as
/// every agent wrote it, `53/udp` for another protocol, so a service's
/// `53/tcp` and `53/udp` stay two (#192).
fn port_key(p: &devstack_compose::PortModel) -> String {
    match (is_tcp(p), p.protocol.as_deref()) {
        (false, Some(proto)) => format!("{}/{}", p.target, proto.to_ascii_lowercase()),
        _ => p.target.to_string(),
    }
}

fn docker_for(args: &[&str], within: Duration) -> Result<String> {
    let mut cmd = Command::new("docker");
    cmd.args(args);
    devstack_compose::clean_env(&mut cmd);
    let out = devstack_compose::output_within(cmd, within)
        .map_err(|e| RunError::Docker(format!("run docker: {e}")))?
        .ok_or_else(|| {
            RunError::Docker(format!(
                "docker {} did not finish within {} s",
                args.first().copied().unwrap_or(""),
                within.as_secs()
            ))
        })?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(RunError::Docker(format!(
            "docker {}: {}",
            args.first().copied().unwrap_or(""),
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

fn docker(args: &[&str]) -> Result<String> {
    docker_for(args, budget::QUICK)
}

/// Pull `image` unless the node has it.
fn ensure_image(image: &str) -> Result<()> {
    if docker(&["image", "inspect", "--format", "{{.Id}}", image]).is_err() {
        docker_for(&["pull", image], budget::PULL)?;
    }
    Ok(())
}

/// A name for something built for `member` that only this node can tell.
pub(crate) fn secret_name(secret: &str, parts: &[&str]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(secret.as_bytes());
    for p in parts {
        h.update(&[0]);
        h.update(p.as_bytes());
    }
    h.finalize().to_hex()[..24].to_string()
}

/// A name the lane wrote (a wish's group or service), as the agent's log
/// shows it: at most 64 characters, quoted, line breaks and control
/// characters escaped, so it cannot forge a line of the agent's own
/// (security review before 0.57.0, finding 7).
fn logged(s: &str) -> String {
    let short: String = s.chars().take(64).collect();
    format!("{short:?}")
}

/// The image a service had before a build, when the build replaced it: its
/// id, for removal once nothing names it (security review before 0.57.0,
/// finding 6).
fn replaced<'a>(before: Option<&'a str>, after: Option<&str>) -> Option<&'a str> {
    match (before, after) {
        (Some(b), Some(a)) if a != b => Some(b),
        _ => None,
    }
}

/// The id of the image `name`, if the node has it.
fn image_id(name: &str) -> Option<String> {
    docker(&["image", "inspect", "--format", "{{.Id}}", name])
        .ok()
        .filter(|id| !id.is_empty())
}

/// Remove the image `id` a build of the lane just replaced, only when
/// nothing names it any more (another member's tag on the same image keeps
/// it) and no container uses it (`docker image rm` without `-f` refuses).
fn remove_replaced(id: &str) {
    let unnamed = docker(&["image", "inspect", "--format", "{{len .RepoTags}}", id])
        .is_ok_and(|n| n.trim() == "0");
    if unnamed {
        let _ = docker(&["image", "rm", id]);
    }
}

/// What tells this agent's lane containers, images and network rules from
/// another agent's on the same Docker engine (one agent per pool,
/// ADR-0034): 8 hex digits of its secret, the `devstack.agent` label.
pub(crate) fn owner_tag(secret: &str) -> String {
    secret_name(secret, &["agent"])[..8].to_string()
}

/// Groups in the order they start (`after`).
fn order(stack: &devstack_config::Stack) -> Vec<String> {
    fn visit(
        n: &str,
        stack: &devstack_config::Stack,
        seen: &mut BTreeSet<String>,
        out: &mut Vec<String>,
    ) {
        if !seen.insert(n.to_string()) {
            return;
        }
        for d in &stack.compose[n].after {
            if stack.compose.contains_key(d) {
                visit(d, stack, seen, out);
            }
        }
        out.push(n.to_string());
    }
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for n in stack.compose.keys() {
        visit(n, stack, &mut seen, &mut out);
    }
    out
}

/// What the lane's daemon writes and the agent reads back: its token.
const TOKEN: &str = ".devstack/xdg/devstack/token";

/// The Compose projects of a lane, in [`LaneRun::compose_dir`].
const PROJECTS: &str = "projects.json";

/// A Compose project of a lane: what the agent takes down at its end.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Project {
    project: String,
    /// The group's own fixed-name networks (`[compose.<group>] networks`).
    #[serde(default)]
    networks: Vec<String>,
}

/// Note `p` in the ledger `file` of a lane's Compose projects. One that
/// cannot be read is not written over: it names what the lane's end takes
/// down (#708).
fn record_project(file: &Path, p: &Project) -> Result<()> {
    let mut all: Vec<Project> = crate::kept::read(file).map_err(RunError::Config)?;
    if !all.contains(p) {
        all.push(p.clone());
        let text = serde_json::to_vec_pretty(&all).expect("projects serialise");
        std::fs::write(file, text).map_err(|e| RunError::Io(file.to_path_buf(), e))?;
    }
    Ok(())
}

/// A group checked and rendered ([`LaneRun::check_group`]).
struct Checked {
    /// The model as `config` read the lane's files, every service of it.
    model: Model,
    /// The model the node runs (`<group>.json`).
    rendered: String,
    /// Its overlay (`<group>.yml`).
    overlay: String,
    /// The services it runs that are built from a `build` section.
    built: BTreeSet<String>,
    /// The copy of their build contexts the model names: kept while
    /// Compose builds, removed when this goes.
    _copy: BuildCopy,
}

/// Where a lease keeps the copies of its build contexts while it builds
/// ([`crate::confine::copy_builds`]): beside the mirror, where the lane
/// does not write.
const BUILDS: &str = "build";

/// A copy of a group's build contexts, removed when it goes, whether the
/// build succeeded or not.
struct BuildCopy(PathBuf);

impl BuildCopy {
    /// A new, unused place under `dir` (the lease's [`BUILDS`]).
    fn new(dir: &Path) -> Self {
        let mut b = [0u8; 6];
        rand::fill(&mut b[..]);
        let tag: String = b.iter().map(|x| format!("{x:02x}")).collect();
        BuildCopy(dir.join(tag))
    }
}

impl Drop for BuildCopy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Checked {
    /// The model and its overlay into `dir`, as Compose on the node reads
    /// them for group `name`.
    fn write(&self, dir: &Path, name: &str) -> Result<()> {
        for (ext, text) in [("json", &self.rendered), ("yml", &self.overlay)] {
            let file = dir.join(format!("{name}.{ext}"));
            std::fs::write(&file, text).map_err(|e| RunError::Io(file.clone(), e))?;
        }
        Ok(())
    }
}

/// The ids of the containers of Compose project `project`, by Compose's
/// label: whatever files made them.
fn project_containers(project: &str) -> Vec<String> {
    by_label(&["ps", "-aq"], project)
}

/// `docker <ls> --filter label=com.docker.compose.project=<project>`, one
/// name or id a line.
fn by_label(ls: &[&str], project: &str) -> Vec<String> {
    let label = format!("label=com.docker.compose.project={project}");
    let mut args = ls.to_vec();
    args.extend(["--filter", &label]);
    docker(&args)
        .map(|t| {
            t.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Stop the containers of `p` (they stay, with their volumes).
fn stop_project(p: &Project) {
    let ids = project_containers(&p.project);
    if !ids.is_empty() {
        let mut a = vec!["stop", "--timeout", "10"];
        a.extend(ids.iter().map(String::as_str));
        let _ = docker_for(&a, budget::STOP);
    }
}

/// Remove `p`'s containers and networks, as `compose down` does, by
/// Compose's labels: what the lane started, whatever its files say now.
/// `volumes`: its volumes and its own fixed-name networks too.
fn remove_project(p: &Project, volumes: bool) {
    let ids = project_containers(&p.project);
    if !ids.is_empty() {
        stop_project(p);
        let mut a = vec!["rm", "-f"];
        if volumes {
            a.push("-v");
        }
        a.extend(ids.iter().map(String::as_str));
        let _ = docker_for(&a, budget::STOP);
    }
    for n in by_label(&["network", "ls", "-q"], &p.project) {
        let _ = docker(&["network", "rm", &n]);
    }
    if volumes {
        for v in by_label(&["volume", "ls", "-q"], &p.project) {
            let _ = docker(&["volume", "rm", "-f", &v]);
        }
        for n in &p.networks {
            let _ = docker(&["network", "rm", n]);
        }
    }
}

impl LaneRun {
    /// What the lane added to its member's store, waiting in its slot for
    /// the agent to take it in (ADR-0062 point 4).
    pub fn outbox(&self) -> PathBuf {
        self.src().join(STORE_OUTBOX)
    }

    pub fn src(&self) -> PathBuf {
        self.dir.join("src")
    }

    /// The node agent's own state (`node/`), two levels above the lane.
    fn state(&self) -> PathBuf {
        self.dir
            .parent()
            .and_then(Path::parent)
            .map_or_else(|| self.dir.clone(), Path::to_path_buf)
    }

    fn container(&self) -> String {
        format!("devstack-lane-{}", self.id)
    }

    /// The stack file, read without following a link the lane put there.
    pub(crate) fn stack(&self) -> Result<devstack_config::Stack> {
        let rel = Path::new(&self.stack_file);
        let text = safefs::read_beneath(&self.src(), rel, 1 << 20)
            .map_err(|e| RunError::Config(format!("the stack file `{}`: {e}", self.stack_file)))?;
        let text = String::from_utf8(text)
            .map_err(|_| RunError::Config(format!("`{}` is not UTF-8", self.stack_file)))?;
        devstack_config::from_str(&text, &self.src().join(rel))
            .map_err(|e| RunError::Config(e.to_string()))
    }

    /// Where the agent keeps what it runs of the lane's groups: beside the
    /// mirror, where the lane does not write.
    fn compose_dir(&self) -> PathBuf {
        self.dir.join("compose")
    }

    /// A group's project on this node, and its own fixed-name networks:
    /// nothing shared (ADR-0025 point 3).
    fn project(&self, stack: &devstack_config::Stack, name: &str) -> Project {
        let cfg = &stack.compose[name];
        Project {
            project: format!("{}-{}", cfg.project, self.slot),
            networks: cfg
                .networks
                .iter()
                .map(|n| format!("{n}-{}", self.slot))
                .collect(),
        }
    }

    /// A group as the lane's files have it: what `config` reads, in a
    /// container that sees the mirror only.
    fn mirror_group(&self, stack: &devstack_config::Stack, name: &str) -> Group {
        let p = self.project(stack, name);
        let mut g = Group::from_config(name, &stack.compose[name], &self.src());
        g.project = p.project;
        g.networks = p.networks;
        g.env = self.variables(stack, name);
        g.services = self.started(stack, name);
        g
    }

    /// The services of group `name` the lane starts: its `services` but
    /// those its profile leaves out (ADR-0058 point 5), which are neither
    /// checked nor created here.
    fn started(&self, stack: &devstack_config::Stack, name: &str) -> Vec<String> {
        let skip = self
            .profile
            .as_deref()
            .map(|p| stack.skipped_containers(p))
            .unwrap_or_default();
        stack.compose[name]
            .services
            .iter()
            .filter(|s| !skip.contains(&(name.to_string(), (*s).clone())))
            .cloned()
            .collect()
    }

    /// What every `docker compose` call of a group gets: the
    /// `DEVSTACK_PORT_*` of its announced ports (ADR-0057), the files'
    /// ports moved by the lane's offset, the numbers its requester forwards
    /// and relays (a `shared` service is the lane's own here); and
    /// `DEVSTACK_LANE` / `DEVSTACK_LANE_SUFFIX` of the lane as its requester
    /// calls it (ADR-0064); and where the lane's native services are
    /// (#660): `DEVSTACK_SERVICE_<NAME>_PORT` on the lane's ports, and
    /// `DEVSTACK_SERVICES_HOST`, the lane container's name, which every
    /// container on the lane's networks resolves.
    fn variables(&self, stack: &devstack_config::Stack, name: &str) -> BTreeMap<String, String> {
        let mut env = devstack_config::model::native_variables(
            &stack.services,
            self.port_offset,
            &self.container(),
        );
        env.extend(stack.compose[name].variables(&self.lane, self.port_offset, &[]));
        env
    }

    /// A group as the node runs it: the model the agent checked and its
    /// overlay, both in [`LaneRun::compose_dir`], nothing of the mirror.
    fn group(&self, stack: &devstack_config::Stack, name: &str) -> Group {
        let p = self.project(stack, name);
        let dir = self.compose_dir();
        Group {
            name: name.to_string(),
            project: p.project,
            files: vec![
                dir.join(format!("{name}.json")),
                dir.join(format!("{name}.yml")),
            ],
            env_files: Vec::new(),
            networks: p.networks,
            services: self.started(stack, name),
            dir,
            env: self.variables(stack, name),
        }
    }

    /// The Compose projects of this lane the agent knows of: each it ever
    /// started here (recorded in [`LaneRun::compose_dir`]: the lane's stack
    /// file may name others by now) and each `stack` names.
    fn projects(&self, stack: Option<&devstack_config::Stack>) -> Vec<Project> {
        let mut out: Vec<Project> = std::fs::read(self.compose_dir().join(PROJECTS))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Some(stack) = stack {
            for name in order(stack) {
                let p = self.project(stack, &name);
                if !out.iter().any(|o| o.project == p.project) {
                    out.push(p);
                }
            }
        }
        out
    }

    /// Note `p` among the projects of this lane, before anything of it is
    /// created.
    fn record(&self, p: &Project) -> Result<()> {
        record_project(&self.compose_dir().join(PROJECTS), p)
    }

    /// The group's model as `docker compose config` writes it in a
    /// container that sees the mirror only ([`crate::confine`]), without
    /// values left for the node's environment to fill in.
    fn config(&self, g: &Group) -> Result<serde_json::Value> {
        let image = crate::confine::config_image();
        ensure_image(&image)?;
        let args = crate::confine::config_args(g, &self.src(), &image, &[]);
        let mut cmd = Command::new("docker");
        cmd.args(&args);
        devstack_compose::clean_env(&mut cmd);
        let out = devstack_compose::output_within(cmd, budget::QUICK)
            .map_err(|e| RunError::Docker(format!("run docker: {e}")))?
            .ok_or_else(|| RunError::Docker("`compose config` did not finish".into()))?;
        if !out.status.success() {
            return Err(RunError::Config(format!(
                "compose group `{}`: {}",
                g.name,
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        let mut raw: serde_json::Value = serde_json::from_slice(&out.stdout)
            .map_err(|e| RunError::Config(format!("compose group `{}`: {e}", g.name)))?;
        crate::confine::strip_unset(&mut raw);
        Ok(raw)
    }

    /// The image the lane runs in: the stack's `[lanes] image`, pulled if the
    /// node lacks it, or one built from its `[lanes] dockerfile` and kept by
    /// the Dockerfile's content, for this member (ADR-0028). The build has
    /// no network unless the node's is `lan`.
    fn image(&self, stack: &devstack_config::Stack) -> Result<String> {
        if let Some(img) = &stack.lanes.image {
            ensure_image(img)?;
            return Ok(img.clone());
        }
        let Some(df) = &stack.lanes.dockerfile else {
            return Err(RunError::Config(
                devstack_config::model::NO_LANE_IMAGE.into(),
            ));
        };
        let base_rel = Path::new(&self.stack_file)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let text = safefs::read_beneath(&self.src(), &base_rel.join(df), 1 << 20)
            .map_err(|e| RunError::Config(format!("[lanes] dockerfile `{}`: {e}", df.display())))?;
        let base = safefs::resolve_beneath(&self.src(), &self.src().join(&base_rel))
            .map_err(RunError::Config)?;
        let content = blake3::hash(&text).to_hex().to_string();
        let tag = format!(
            "devstack-lane:{}",
            secret_name(&self.secret, &[&self.member, &content])
        );
        if docker(&["image", "inspect", "--format", "{{.Id}}", &tag]).is_err() {
            // Docker reads the Dockerfile from a copy the lane cannot change.
            let file = self.dir.join("lane.Dockerfile");
            std::fs::write(&file, &text).map_err(|e| RunError::Io(file.clone(), e))?;
            let file = file.to_string_lossy().into_owned();
            let base = base.to_string_lossy().into_owned();
            // This agent's and the member's: removed with the member, or
            // under pressure (`node::remove_lane_images`).
            let owner = format!("devstack.agent={}", owner_tag(&self.secret));
            let member = format!("devstack.member={}", self.member);
            let mut a = vec![
                "build", "-q", "-t", &tag, "--label", &owner, "--label", &member, "-f", &file,
            ];
            if self.network != Network::Lan {
                a.extend(["--network", "none"]);
            }
            a.push(&base);
            docker_for(&a, budget::PULL)?;
        }
        Ok(tag)
    }

    /// Create `name`, a network of the lane's own, as the node's policy
    /// wants it: internal for `none`, IPv4 only unless `lan`.
    fn own_network_create(&self, name: &str) -> Result<()> {
        let mut flags = vec!["--label", "devstack.lane=1"];
        if self.network == Network::None {
            flags.push("--internal");
        }
        if self.network != Network::Lan {
            flags.push("--ipv6=false");
        }
        Docker::clean()
            .ensure_network(&self.dir, name, &flags)
            .map_err(|e| {
                let text = e.to_string();
                // Docker's address pools are used up (#394): the node's
                // engine, not the lane, is the trouble.
                if text.contains("address pools") {
                    RunError::Docker(format!(
                        "this node's Docker has no network address left (its address pools are used up), so the lane cannot get a network; its admin can give Docker more (`default-address-pools`, see docs/pool.md): {text}"
                    ))
                } else {
                    RunError::from(e)
                }
            })
    }

    /// Group `name` as the lane's files have it now, checked (ADR-0033
    /// points 7, 11 and 12) and rendered: the model the node runs and its
    /// overlay, not written yet. At the lane's start, and again before a
    /// restart builds one of its containers (#665).
    fn check_group(&self, stack: &devstack_config::Stack, name: &str) -> Result<Checked> {
        let src = self.src();
        let compose_dir = self.compose_dir();
        let mirror = self.mirror_group(stack, name);
        crate::confine::check_group(&mirror, &src).map_err(RunError::Config)?;
        let own = &stack.compose[name].networks;
        let raw = self.config(&mirror)?;
        let model: Model = serde_json::from_value(raw.clone())
            .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        devstack_compose::check_announced(&model, &stack.compose[name].announced())
            .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        crate::confine::check(
            name,
            &raw,
            &model,
            &src,
            self.network,
            own,
            &mirror.services,
        )
        .map_err(RunError::Config)?;
        let mut raw = raw;
        crate::confine::pin_gpus(&mut raw, &model, &mirror.services, &self.gpus)
            .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        // What Docker builds: a copy of the contexts just checked, made
        // without following a link, where the lane cannot write (security
        // review before 0.57.0, finding 1). The running lane writes the
        // mirror; a context it swapped for a link after the check would
        // have been built as what the link names.
        let copy = BuildCopy::new(&self.dir.join(BUILDS));
        crate::confine::copy_builds(&mut raw, &model, &src, &mirror.services, &copy.0)
            .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        // What Compose runs from here on: the model just checked.
        let rendered = crate::confine::render(
            raw,
            &model,
            &src,
            &mirror.services,
            &compose_dir.join("files").join(name),
        )
        .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        // The overlay covers what the node runs, nothing more: an entry
        // for a service left out would be a service without an image.
        let ran = devstack_compose::parse_config(&rendered)
            .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        let built: BTreeSet<String> = ran
            .services
            .iter()
            .filter(|(_, s)| s.build.is_some())
            .map(|(svc, _)| svc.clone())
            .collect();
        let options = devstack_compose::NodeOptions {
            own_networks: own.clone(),
            isolated: self.network == Network::None,
            no_ipv6: self.network != Network::Lan,
            build_offline: self.network != Network::Lan,
            memory: self.memory_limit,
            cpus: self.cpu_limit,
            pids: Some(PIDS_LIMIT),
            build_images: built
                .iter()
                .map(|svc| (svc.clone(), self.build_image(&mirror.project, svc)))
                .collect(),
            // The lane's profile caps single containers (#666), checked
            // as on the developer's machine (a profile that does not
            // apply caps nothing); the node's limit above holds where it
            // is tighter.
            limits: self
                .profile
                .as_deref()
                .and_then(|p| stack.with_profile(p).ok())
                .map(|s| s.limits_of(name))
                .unwrap_or_default(),
        };
        let overlay = devstack_compose::node_overlay(&ran, &mirror.project, &self.slot, &options)
            .map_err(|e| RunError::Config(format!("compose group `{name}`: {e}")))?;
        Ok(Checked {
            model,
            rendered,
            overlay,
            built,
            _copy: copy,
        })
    }

    /// The name the image of `service` of the group's project (as the
    /// lane's files name it) is built as: the member's own, which only this
    /// node can tell (ADR-0033 point 9).
    fn build_image(&self, project: &str, service: &str) -> String {
        format!(
            "devstack-build-{}",
            secret_name(&self.secret, &[&self.member, project, service])
        )
    }

    /// Restart the lane's container of `service` in group `group` (#665):
    /// one built from a `build` section (as the agent's file says since the
    /// lane's start) is built again first, as at the lane's start, from the
    /// lane's files as they are now and checked again ([`Self::check_group`]),
    /// with Docker's build cache or (`rebuild`) without it, then created
    /// anew; a failed build leaves the running container as it is. Any other
    /// restarts in place. One build at a time per lane. `Ok(true)`: an image
    /// was built.
    pub fn restart_container(
        &self,
        group: &str,
        service: &str,
        rebuild: bool,
    ) -> std::result::Result<bool, String> {
        let lock = crate::laneinfra::build_lock(&self.dir);
        let _one = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.restart_locked(group, service, rebuild)
    }

    /// [`Self::restart_container`] with the lane's build lock held.
    fn restart_locked(
        &self,
        group: &str,
        service: &str,
        rebuild: bool,
    ) -> std::result::Result<bool, String> {
        let c = crate::laneinfra::find(&self.dir, group, service)?;
        if !crate::laneinfra::is_built(&self.dir, group, service) {
            return crate::laneinfra::act(&c.name, "restart").map(|()| false);
        }
        if crate::laneinfra::starting(&self.dir, group) {
            return Err(format!(
                "compose group `{group}` is still starting on the node: restart `{service}` once it is up"
            ));
        }
        let stack = self.stack().map_err(|e| e.to_string())?;
        if !stack.compose.contains_key(group) {
            return Err(format!("no compose group `{group}` in this lane"));
        }
        if !self.started(&stack, group).iter().any(|s| s == service) {
            return Err(format!(
                "the lane does not start `{group}.{service}` (not in its group's `services`, or left out by its profile)"
            ));
        }
        // The project and the networks the lane started with: a stack file
        // that names others since would make the node run what it never
        // recorded, or a network its rules do not hold.
        let project = self.project(&stack, group);
        let started_as = crate::laneinfra::projects(&self.dir)
            .and_then(|p| p.get(group).cloned())
            .unwrap_or_default();
        if project.project != started_as {
            return Err(format!(
                "the lane's stack file names another Compose project for group `{group}` than it started with: restart the lane"
            ));
        }
        let checked = self.check_group(&stack, group).map_err(|e| e.to_string())?;
        if !checked.built.contains(service) {
            return Err(format!(
                "`{group}.{service}` has no `build` section any more: restart the lane to run its image"
            ));
        }
        let compose_dir = self.compose_dir();
        checked
            .write(&compose_dir, group)
            .map_err(|e| e.to_string())?;
        crate::laneinfra::set_built(&self.dir, group, &checked.built)?;
        let g = self.group(&stack, group);
        let dc = Docker::clean();
        // Every network the container is on was there at the lane's start
        // and is held by its rules (ADR-0033 point 5): Compose would make a
        // new one without them.
        let model = dc.config(&g).map_err(|e| e.to_string())?;
        for (key, n) in &model.networks {
            let name = n
                .as_ref()
                .and_then(|n| n.name.clone())
                .unwrap_or_else(|| format!("{}_{key}", g.project));
            if docker(&["network", "inspect", "--format", "{{.Id}}", &name]).is_err() {
                return Err(format!(
                    "compose group `{group}` uses network `{name}`, which the lane did not start with: restart the lane"
                ));
            }
        }
        // Offline unless the node's network is `lan`, under the member's
        // image name, as at the start (the overlay says both), from the
        // copy of the contexts, which goes once built.
        let image = self.build_image(&project.project, service);
        let before = image_id(&image);
        let built = dc.build(&g, service, rebuild);
        drop(checked);
        built.map_err(|e| e.to_string())?;
        if !self.running() {
            return Err("the lane stopped while its image was built".into());
        }
        dc.recreate(&g, service).map_err(|e| e.to_string())?;
        // The image the container ran until now, if nothing names it any
        // more: every build would leave one behind.
        if let Some(old) = replaced(before.as_deref(), image_id(&image).as_deref()) {
            remove_replaced(old);
        }
        Ok(true)
    }

    /// Carry out what the lane's daemon asked of its node for `restart_on`
    /// (#665, [`crate::laneinfra::WISHES`]): each container named, of the
    /// lane's own groups and the services they start, restarted as
    /// [`Self::restart_container`] does, one after the other; a wish for
    /// anything else is dropped and logged. While a group of the lane is
    /// still starting, the wishes wait. Each outcome goes into the lane's
    /// file, for its daemon to tell.
    pub fn carry_out_wishes(&self) {
        let lock = crate::laneinfra::build_lock(&self.dir);
        let _one = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Within the interval since the last round that acted, the wishes
        // wait in their files (security review before 0.57.0, finding 6).
        if crate::laneinfra::any_starting(&self.dir)
            || !crate::laneinfra::wishes_due(&self.dir, std::time::Instant::now())
        {
            return;
        }
        let src = self.src();
        let wishes = crate::laneinfra::take_wishes(&src);
        if wishes.is_empty() {
            return;
        }
        let stack = match self.stack() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("lane {}: restarts it asked for: {e}", self.id);
                return;
            }
        };
        let projects = crate::laneinfra::projects(&self.dir).unwrap_or_default();
        let mut acted = false;
        for (group, service) in wishes {
            let mine = projects.contains_key(&group)
                && crate::laneinfra::may_act(&stack, &group, &service, "restart").is_ok()
                && self.started(&stack, &group).contains(&service);
            // The names are the lane's: quoted, short (finding 7).
            let (g, s) = (logged(&group), logged(&service));
            if !mine {
                eprintln!(
                    "lane {}: a restart of {g}.{s} asked for, not one of its containers: ignored",
                    self.id
                );
                continue;
            }
            acted = true;
            let r = self.restart_locked(&group, &service, false);
            if let Err(e) = &r {
                eprintln!("lane {}: restart of {g}.{s}: {e}", self.id);
            }
            if let Err(e) = crate::laneinfra::record_restart(&self.dir, &group, &service, &r) {
                eprintln!("lane {}: {e}", self.id);
            }
        }
        // The interval runs from the end of the round's builds.
        if acted {
            crate::laneinfra::wishes_done(&self.dir, std::time::Instant::now());
        }
        let _ = crate::laneinfra::refresh(&self.dir, &src, None);
    }

    /// Start the lane: its infrastructure checked, its images and containers
    /// made, their description for the daemon, the lane container; once its
    /// daemon answers, the containers are left to start ([`Started::infra`],
    /// #164). `bin` is a static Linux `devstack` the container mounts;
    /// `agent`, the agent's own container when it runs in one (it joins the
    /// lane's network to reach the daemon).
    /// `phase` hears what it does now ("image", "infrastructure: app", ...).
    pub fn start(&self, bin: &Path, agent: Option<&str>, phase: &dyn Fn(&str)) -> Result<Started> {
        // Nothing of the lane runs while the agent reads its files: not its
        // container, not the containers of an earlier start (one of them
        // could change the mirror between the check and the start).
        let _ = docker(&["rm", "-f", &self.container()]);
        let stack = self.stack()?;
        for p in self.projects(Some(&stack)) {
            stop_project(&p);
        }
        phase("lane image: pulled or built once, then kept");
        let image = self.image(&stack)?;
        let dc = Docker::clean();
        let src = self.src();
        let compose_dir = self.compose_dir();
        std::fs::create_dir_all(&compose_dir).map_err(|e| RunError::Io(compose_dir.clone(), e))?;
        // Copies of build contexts an agent that ended mid-build left.
        let _ = std::fs::remove_dir_all(self.dir.join(BUILDS));
        // A profile with `data = "fresh"` (ADR-0041): its slot's volumes go
        // before its containers are made (ADR-0038 keeps them otherwise).
        let fresh = self
            .profile
            .as_ref()
            .and_then(|p| stack.profiles.get(p))
            .is_some_and(|p| p.data == Some(devstack_config::model::DataMode::Fresh));

        // Every group checked, the model the node runs and its overlay
        // written, its containers created; nothing runs yet, so the network
        // rules go in first.
        let mut groups: Vec<(String, Group, Model)> = Vec::new();
        // A warm lease runs `prepare` only: no group is made.
        let names = if self.warm { Vec::new() } else { order(&stack) };
        for name in names {
            if self.started(&stack, &name).is_empty() {
                // Its profile leaves every container out: nothing is made.
                phase(&format!("infrastructure: {name}: left out by the profile"));
                continue;
            }
            phase(&format!("infrastructure: {name}: checking"));
            for f in [format!("{name}.json"), format!("{name}.yml")] {
                let _ = std::fs::remove_file(compose_dir.join(f));
            }
            let checked = self.check_group(&stack, &name)?;
            let model = checked.model.clone();
            checked.write(&compose_dir, &name)?;
            let project = self.project(&stack, &name);
            self.record(&project)?;
            if fresh {
                phase(&format!(
                    "infrastructure: {name}: its data goes (a fresh start)"
                ));
                remove_project(&project, true);
            }
            let g = self.group(&stack, &name);
            for n in &g.networks {
                self.own_network_create(n)?;
            }
            // Pulls and builds what is missing: the slow part of a first
            // start, timed apart from starting and waiting.
            phase(&format!(
                "infrastructure: {name}: images (pull, build) and containers"
            ));
            dc.create(&g)?;
            groups.push((name, g, model));
        }
        let mut networks = Vec::new();
        for (_, g, _) in &groups {
            for n in project_networks(&g.project, &g.networks) {
                if !networks.contains(&n) {
                    networks.push(n);
                }
            }
        }
        // A lane without infrastructure gets a network of its own: never
        // Docker's default one, where the node's policy could not hold it.
        if networks.is_empty() {
            let own = self.own_network();
            self.own_network_create(&own)?;
            networks.push(own);
        }
        if self.network != Network::Lan {
            crate::egress::apply(
                &self.state(),
                &owner_tag(&self.secret),
                &self.id,
                &bridges(&networks),
                self.network,
            )
            .map_err(RunError::Docker)?;
        }

        // The lane's daemon starts before its containers do (#164): it
        // reads them as created, and waits for each group as the agent
        // brings it up after answering ([`InfraUp::run`]).
        let announced: BTreeMap<String, Vec<AnnouncedPort>> = stack
            .compose
            .iter()
            .map(|(n, g)| (n.clone(), g.announced()))
            .collect();
        let (infra, infra_ports, infra_udp_ports) =
            initial_infra(&groups, &announced, self.port_offset, self.relay_udp);
        let io = |p: &str| {
            let p = src.join(p);
            move |e| RunError::Io(p, e)
        };
        let infra_json = serde_json::to_vec_pretty(&infra).expect("infra serialises");
        safefs::write_beneath(&src, Path::new(crate::laneinfra::LANE_FILE), 0o644, |f| {
            std::io::Write::write_all(f, &infra_json)
        })
        .map_err(io(crate::laneinfra::LANE_FILE))?;
        // The agent's own copy, beside the mirror where the lane cannot
        // write: the projects it started, their groups' states, and what it
        // refreshes the daemon's file from (`laneinfra`).
        crate::laneinfra::write_agent_file(&self.dir, &infra_json)
            .map_err(|e| RunError::Io(self.dir.join(crate::laneinfra::AGENT_FILE), e))?;
        // The daemon's state directory, and no token of an earlier start.
        safefs::write_beneath(&src, Path::new(".devstack/xdg/.keep"), 0o644, |_| Ok(()))
            .map_err(io(".devstack/xdg"))?;
        let _ = safefs::remove_beneath(&src, Path::new(TOKEN));

        let name = self.container();
        phase("lane container");
        let src_s = src.to_string_lossy().into_owned();
        let mount_src = format!("{src_s}:/src");
        let mount_bin = format!("{}:/opt/devstack/devstack:ro", bin.display());
        let stack_in = format!("/src/{}", self.stack_file);
        // A port none of the lane's own: its services listen here too (#619).
        let port = daemon_port(&lane_ports(
            &stack,
            self.port_offset,
            &infra_ports,
            &infra_udp_ports,
        ));
        let listen = format!("DEVSTACK_LISTEN=0.0.0.0:{port}");
        let port_label = format!("{PORT_LABEL}={port}");
        let lane_env = format!("DEVSTACK_REMOTE_LANE={}", self.lane);
        let offset = format!("DEVSTACK_PORT_OFFSET={}", self.port_offset);
        // Where the lane's containers reach its native services (#660):
        // this container, by its name on the lane's networks; its `exec`
        // steps are told it as the agent's Compose calls are.
        let services_host = format!("{}={name}", devstack_config::model::SERVICES_HOST_VARIABLE);
        let display = format!(
            "DEVSTACK_DISPLAY_ROOT={}",
            self.display_root.as_deref().unwrap_or("")
        );
        let label = format!("devstack.lease={}", self.id);
        let owner = format!("devstack.agent={}", owner_tag(&self.secret));
        // The lane runs as the agent's own user: what it writes into the
        // mirror (its state, its token, build output) stays the agent's to
        // read and to clean up. Its home (toolchain caches) is the lane's too.
        let home = self.dir.join("home");
        std::fs::create_dir_all(&home).map_err(|e| RunError::Io(home.clone(), e))?;
        let mount_home = format!("{}:/home/lane", home.display());
        let user = own_user();
        let memory = self.memory_limit.map(|m| format!("{m}b"));
        let cpus = self.cpu_limit.map(|c| format!("{c:.2}"));
        let gpus = gpus_arg(&self.gpus);
        let visible = visible_devices_env(&self.gpus);
        let pids = PIDS_LIMIT.to_string();
        let mut args: Vec<&str> = vec![
            "run",
            "-d",
            "--name",
            &name,
            "--label",
            &label,
            "--label",
            &owner,
            "--label",
            &port_label,
            // No privilege it could gain (ADR-0027 point 5).
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--pids-limit",
            &pids,
            "-v",
            &mount_home,
            "-e",
            "HOME=/home/lane",
            "--restart",
            "unless-stopped",
            "-w",
            "/src",
            "-v",
            &mount_src,
            "-v",
            &mount_bin,
            "-e",
            "DEVSTACK_EXTERNAL_INFRA=/src/.devstack/external-infra.json",
            "-e",
            &lane_env,
            "-e",
            &listen,
            "-e",
            "DEVSTACK_NO_HUB=1",
            "-e",
            "DEVSTACK_NO_UPDATE_CHECK=1",
            "-e",
            "XDG_STATE_HOME=/src/.devstack/xdg",
            "-e",
            &display,
            "-e",
            &offset,
            "-e",
            &services_host,
        ];
        let profile_env = self
            .profile
            .as_ref()
            .map(|p| format!("DEVSTACK_PROFILE={p}"));
        if let Some(p) = &profile_env {
            args.extend(["-e", p.as_str()]);
        }
        // The member's store, read-only, and the outbox in its slot for
        // what the lane adds; the image's id keys the entries (ADR-0062).
        let store_args = self.store.as_ref().map(|dir| {
            let image_id = docker(&["image", "inspect", "--format", "{{.Id}}", &image])
                .map(|s| s.trim().to_string())
                .unwrap_or_else(|_| image.clone());
            [
                format!("{}:{STORE_MOUNT}:ro", dir.display()),
                format!("DEVSTACK_STORE={STORE_MOUNT}"),
                format!("DEVSTACK_STORE_OUT=/src/{STORE_OUTBOX}"),
                format!("DEVSTACK_LANE_IMAGE={image_id}"),
            ]
        });
        if let Some([mount, store, out, image]) = &store_args {
            args.extend(["-v", mount.as_str(), "-e", store.as_str()]);
            args.extend(["-e", out.as_str(), "-e", image.as_str()]);
        }
        if self.warm {
            args.extend(["-e", "DEVSTACK_WARM=1"]);
        }
        if self.workers {
            args.extend(["-e", "DEVSTACK_LANE_WORKERS=1"]);
        }
        if let Some(n) = networks.first() {
            args.extend(["--network", n.as_str()]);
        }
        if let Some(u) = &user {
            args.extend(["--user", u.as_str()]);
        }
        if let Some(m) = &memory {
            args.extend(["--memory", m.as_str()]);
        }
        if let Some(c) = &cpus {
            args.extend(["--cpus", c.as_str()]);
        }
        if let Some(g) = &gpus {
            args.extend(["--gpus", g.as_str()]);
        }
        args.extend(["-e", visible.as_str()]);
        args.extend([
            image.as_str(),
            "/opt/devstack/devstack",
            "daemon",
            "-f",
            &stack_in,
        ]);
        docker(&args)?;
        for n in networks.iter().skip(1) {
            docker(&["network", "connect", n, &name])?;
        }
        let addr = self.address(&networks, agent)?;
        phase("the lane's daemon");
        let token = self.wait_token(Duration::from_secs(60))?;
        Ok(Started {
            addr: DaemonAddr {
                addr,
                token,
                infra_ports,
                infra_udp_ports,
            },
            infra: InfraUp {
                after: groups
                    .iter()
                    .map(|(n, _, _)| (n.clone(), stack.compose[n].after.clone()))
                    .collect(),
                groups: groups.into_iter().map(|(n, g, _)| (n, g)).collect(),
            },
        })
    }

    /// The networks the lane container is on.
    fn networks(&self) -> Result<Vec<String>> {
        let text = docker(&[
            "inspect",
            "--format",
            "{{range $k, $v := .NetworkSettings.Networks}}{{$k}} {{end}}",
            &self.container(),
        ])?;
        Ok(text.split_whitespace().map(str::to_string).collect())
    }

    /// Where the agent reaches the lane's daemon: by the container's name on
    /// the lane's network when the agent runs in a container (it joins that
    /// network), else at the container's address.
    fn address(&self, networks: &[String], agent: Option<&str>) -> Result<String> {
        let name = self.container();
        // The port it was started with (#619); a container from before
        // has no label and listens on the old one.
        let label = docker(&[
            "inspect",
            "--format",
            &format!("{{{{index .Config.Labels \"{PORT_LABEL}\"}}}}"),
            &name,
        ])?;
        let port = port_of_label(Some(label.as_str()));
        match agent {
            Some(me) => {
                for n in networks {
                    if let Err(e) = docker(&["network", "connect", n, me])
                        && !e.to_string().contains("already exists")
                    {
                        return Err(e);
                    }
                }
                Ok(format!("{name}:{port}"))
            }
            None => {
                let ip = docker(&[
                    "inspect",
                    "--format",
                    "{{range .NetworkSettings.Networks}}{{.IPAddress}} {{end}}",
                    &name,
                ])?;
                let ip = ip.split_whitespace().next().unwrap_or("").to_string();
                if ip.is_empty() {
                    return Err(RunError::Docker(format!("{name} has no address")));
                }
                Ok(format!("{ip}:{port}"))
            }
        }
    }

    /// A lane that runs already (the agent restarted): where its daemon is.
    pub fn attach(&self, agent: Option<&str>) -> Result<DaemonAddr> {
        if !self.running() {
            return Err(RunError::Docker("the lane is not running".into()));
        }
        let networks = self.networks()?;
        Ok(DaemonAddr {
            addr: self.address(&networks, agent)?,
            token: self.wait_token(Duration::from_secs(5))?,
            infra_ports: Vec::new(),
            infra_udp_ports: Vec::new(),
        })
    }

    /// The token the lane's daemon created at its first start: read without
    /// following a link (the agent sends it to the lane: a link to one of
    /// the agent's own files would hand that file to the lane).
    fn wait_token(&self, within: Duration) -> Result<String> {
        let until = std::time::Instant::now() + within;
        loop {
            if let Ok(t) = safefs::read_beneath(&self.src(), Path::new(TOKEN), 512) {
                let t = String::from_utf8_lossy(&t).trim().to_string();
                if !t.is_empty() {
                    if !valid_token(&t) {
                        return Err(RunError::Docker(
                            "the lane's daemon wrote a token that is none".into(),
                        ));
                    }
                    return Ok(t);
                }
            }
            if std::time::Instant::now() > until {
                let logs = docker(&["logs", "--tail", "20", &self.container()]).unwrap_or_default();
                return Err(RunError::Docker(format!(
                    "the lane's daemon did not start within {} s: {logs}",
                    within.as_secs()
                )));
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    /// Whether the lane container runs.
    pub fn running(&self) -> bool {
        docker(&[
            "inspect",
            "--format",
            "{{.State.Running}}",
            &self.container(),
        ])
        .is_ok_and(|s| s == "true")
    }

    /// The network of a lane without infrastructure.
    fn own_network(&self) -> String {
        format!("devstack-lane-{}", self.id)
    }

    /// Stop the lane: its container and its Compose projects' containers.
    /// Their volumes and the mirror stay for the next start (ADR-0038).
    pub fn stop(&self, agent: Option<&str>) {
        self.take_down(agent, false);
    }

    /// Stop the lane and remove what it keeps: its Compose projects'
    /// volumes and its directory (the mirror, its builds, its caches).
    pub fn purge(&self, agent: Option<&str>) -> std::result::Result<(), String> {
        self.take_down(agent, true);
        remove_slot_dir(&self.dir, remove_as_root)
    }

    /// Whether its stack file asks to keep its data (`[lanes] keep_data`);
    /// a file that does not read keeps it.
    pub fn keeps_data(&self) -> bool {
        self.stack().map_or(true, |s| s.lanes.keep_data)
    }

    /// Its container, then every Compose project it started here (by
    /// Compose's labels, not by its files: a stack file the lane changed or
    /// broke takes nothing along), the newest first.
    fn take_down(&self, agent: Option<&str>, volumes: bool) {
        let _ = docker(&["rm", "-f", &self.container()]);
        let own = self.own_network();
        if let Some(me) = agent {
            let _ = docker(&["network", "disconnect", "-f", &own, me]);
        }
        let _ = docker(&["network", "rm", &own]);
        crate::egress::remove(&self.state(), &owner_tag(&self.secret), &self.id);
        let stack = self.stack().ok();
        for p in self.projects(stack.as_ref()).iter().rev() {
            // The agent leaves the lane's networks first: Docker does not
            // remove a network something is still on.
            if let Some(me) = agent {
                for n in project_networks(&p.project, &p.networks) {
                    let _ = docker(&["network", "disconnect", "-f", &n, me]);
                }
            }
            remove_project(p, volumes);
        }
    }
}

/// A daemon's token is hex (ADR-0019); anything else is not one.
fn valid_token(t: &str) -> bool {
    t.len() <= 256
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Each network's IPv4 subnets with the bridge interface they are on.
fn bridges(networks: &[String]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for n in networks {
        let text = docker(&[
            "network",
            "inspect",
            "-f",
            "{{.Id}}|{{index .Options \"com.docker.network.bridge.name\"}}|{{range .IPAM.Config}}{{.Subnet}} {{end}}",
            n,
        ])
        .unwrap_or_default();
        out.extend(parse_bridges(&text));
    }
    out.sort();
    out.dedup();
    out
}

/// `<id>|<bridge name or empty>|<subnets>` as [`bridges`] asks for it:
/// IPv4 subnets (the rules are iptables') and the bridge (Docker names one
/// `br-<12 digits of the id>` unless the network names it).
fn parse_bridges(text: &str) -> Vec<(String, String)> {
    let mut parts = text.trim().splitn(3, '|');
    let (Some(id), Some(name), Some(subnets)) = (parts.next(), parts.next(), parts.next()) else {
        return Vec::new();
    };
    let bridge = match name.trim() {
        "" | "<no value>" => format!("br-{}", id.get(..12).unwrap_or(id)),
        n => n.to_string(),
    };
    subnets
        .split_whitespace()
        .filter(|s| s.contains('.'))
        .map(|s| (s.to_string(), bridge.clone()))
        .collect()
}

/// `uid:gid` of this process (Linux), for the lane container to run as.
fn own_user() -> Option<String> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.split_whitespace().next())
            .map(str::to_string)
    };
    Some(format!("{}:{}", field("Uid:")?, field("Gid:")?))
}

/// Take down Compose project `project` of a lane whose slot is gone (#394):
/// its containers and networks, as `compose down` does; its volumes stay,
/// as a kept lane's data does (ADR-0038). `agent`: the agent's own
/// container, which leaves the project's networks first.
pub(crate) fn remove_orphan_project(project: &str, agent: Option<&str>) {
    if let Some(me) = agent {
        for n in project_networks(project, &[]) {
            let _ = docker(&["network", "disconnect", "-f", &n, me]);
        }
    }
    let p = Project {
        project: project.to_string(),
        networks: Vec::new(),
    };
    remove_project(&p, false);
}

/// Remove the networks a lane of slot `slot` made with a fixed name of its
/// group's, renamed `<name>-<slot>` (ADR-0030 point 2, `devstack.lane=1`),
/// once its projects are gone: nothing else is on them.
pub(crate) fn remove_slot_networks(slot: &str, agent: Option<&str>) {
    let suffix = format!("-{slot}");
    let names = docker(&[
        "network",
        "ls",
        "--filter",
        "label=devstack.lane=1",
        "--format",
        "{{.Name}}",
    ])
    .unwrap_or_default();
    for n in names
        .lines()
        .map(str::trim)
        .filter(|n| n.ends_with(&suffix))
    {
        if let Some(me) = agent {
            let _ = docker(&["network", "disconnect", "-f", n, me]);
        }
        let _ = docker(&["network", "rm", n]);
    }
}

/// The networks of a group's Compose project (by Compose's project label),
/// and the group's own fixed-name networks: what a lane container joins.
fn project_networks(project: &str, own: &[String]) -> Vec<String> {
    let mut out = by_label(&["network", "ls", "--format", "{{.Name}}"], project);
    for n in own {
        if !out.contains(n) {
            out.push(n.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #708: the ledger of a lane's Compose projects, unreadable, was taken
    /// for none and written over with the one project being started: what
    /// the lane's end takes down forgot every other.
    #[test]
    fn a_projects_ledger_that_cannot_be_read_is_never_written_over() {
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join(PROJECTS);
        let p = |n: &str| Project {
            project: n.into(),
            networks: Vec::new(),
        };
        record_project(&file, &p("web-a")).unwrap();
        record_project(&file, &p("db-a")).unwrap();
        let text = std::fs::read(&file).unwrap();
        let broken = &text[..text.len() / 2];
        std::fs::write(&file, broken).unwrap();
        let why = record_project(&file, &p("cache-a"))
            .expect_err("a project noted over a ledger that cannot be read")
            .to_string();
        assert!(why.contains(PROJECTS), "{why}");
        assert_eq!(std::fs::read(&file).unwrap(), broken);
    }

    /// #621: a slot whose containers wrote a folder as root (a bind mount's
    /// source Docker made) was "removed" at every sweep and never left the
    /// disk: `remove_dir_all` failed and `slot.json` stayed.
    #[cfg(unix)]
    #[test]
    fn a_slot_with_what_the_agent_cannot_remove_goes_once() {
        use std::os::unix::fs::PermissionsExt;
        // As root nothing is out of reach, and there is nothing to show.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let slot = |d: &Path| {
            let locked = d.join("src/data/maps");
            std::fs::create_dir_all(&locked).unwrap();
            std::fs::write(locked.join("tile"), "x").unwrap();
            std::fs::write(d.join("slot.json"), "{}").unwrap();
            // Another owner's folder, as far as the agent is concerned.
            std::fs::set_permissions(d.join("src/data"), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        };
        let unlock = |d: &Path| {
            let data = d.join("src/data");
            let _ = std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755));
            std::fs::remove_dir_all(data).is_ok()
        };
        // Root removes what the agent cannot: the slot goes whole.
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("slot");
        slot(&d);
        assert_eq!(remove_slot_dir(&d, |p| unlock(p)), Ok(()));
        assert!(!d.exists());
        // Root cannot either: what is left is no longer a kept slot.
        let d = t.path().join("slot2");
        slot(&d);
        let e = remove_slot_dir(&d, |_| false).unwrap_err();
        assert!(e.contains("src/data"), "{e}");
        // Moved aside, without its `slot.json`: no sweep takes it up again,
        // and the lane's next slot of that name starts fresh (code review
        // before 0.53.0, findings 3 and 11).
        assert!(!d.exists());
        let aside = t.path().join(format!("{LEFT_PREFIX}slot2"));
        assert!(aside.is_dir(), "{e}");
        assert!(!aside.join("slot.json").exists());
        assert!(e.contains(&*aside.to_string_lossy()), "{e}");
        unlock(&aside);
        // Only a file left: it is named (finding 4).
        let d = t.path().join("slot3");
        std::fs::create_dir_all(d.join("src")).unwrap();
        std::fs::write(d.join("src/held"), "x").unwrap();
        std::fs::set_permissions(d.join("src"), std::fs::Permissions::from_mode(0o555)).unwrap();
        let e = remove_slot_dir(&d, |_| false).unwrap_err();
        assert!(e.starts_with("1 left in"), "{e}");
        assert!(e.contains("src/held"), "{e}");
        let aside = t.path().join(format!("{LEFT_PREFIX}slot3"));
        std::fs::set_permissions(aside.join("src"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }

    /// #619: the lane's daemon listened on 7600 in its container whatever
    /// the lane's own ports were; a service on 7600 (4200 at offset 3400)
    /// then found its port taken. The daemon's port is one the lane does
    /// not use, 7600 while it is free.
    #[test]
    fn the_daemons_port_is_none_of_the_lanes_own() {
        let stack = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[services.web]\nkind = \"devserver\"\nrun = \"x\"\nport = 4200\n[services.api]\nrun = \"x\"\nport = 4201\n[services.worker]\nrun = \"x\"\n",
            Path::new("t.toml"),
        )
        .unwrap();
        assert_eq!(daemon_port(&lane_ports(&stack, 100, &[], &[])), DAEMON_PORT);
        let taken = lane_ports(&stack, 3400, &[], &[]);
        assert_eq!(taken, [7600, 7601].into());
        assert_eq!(daemon_port(&taken), 7602);
        // A container's forwarded port counts the same.
        let taken = lane_ports(&stack, 100, &[7600], &[7602]);
        assert_eq!(daemon_port(&taken), 7601);
        // Every port from 7600 up taken: one below.
        let all: BTreeSet<u16> = (DAEMON_PORT..=u16::MAX).collect();
        assert_eq!(daemon_port(&all), 1024);
    }

    /// The agent reaches the daemon at the port its container was started
    /// with, and names it in `Host` (ADR-0019); a container started before
    /// the port was chosen has none and runs on 7600.
    #[test]
    fn the_daemon_is_asked_at_its_own_port() {
        assert_eq!(port_of_label(Some("7602")), 7602);
        assert_eq!(port_of_label(Some("")), DAEMON_PORT);
        assert_eq!(port_of_label(None), DAEMON_PORT);
        let d = DaemonAddr {
            addr: "devstack-lane-l1:7602".into(),
            token: "t".into(),
            infra_ports: Vec::new(),
            infra_udp_ports: Vec::new(),
        };
        assert_eq!(d.host(), "127.0.0.1:7602");
        let old = DaemonAddr {
            addr: "10.0.0.2:7600".into(),
            ..d
        };
        assert_eq!(old.host(), "127.0.0.1:7600");
    }

    /// Security review before 0.57.0, finding 7: a wish's group and service
    /// come from a file the lane wrote, and went into the agent's log as
    /// they were (a line break forged a line of the agent's own).
    #[test]
    fn a_name_the_lane_wrote_is_logged_quoted_and_short() {
        let forged = "web\nnode: lease l2 purged\u{1b}[2K";
        let shown = logged(forged);
        assert!(
            !shown.contains('\n') && !shown.contains('\u{1b}'),
            "{shown}"
        );
        assert!(shown.starts_with('"') && shown.ends_with('"'), "{shown}");
        assert_eq!(logged("web"), "\"web\"");
        assert!(logged(&"x".repeat(10_000)).len() < 100);
    }

    /// Security review before 0.57.0, finding 6: every build on a wish
    /// left the image before it behind, without a name.
    #[test]
    fn the_image_a_build_replaced_is_the_one_to_remove() {
        assert_eq!(
            replaced(Some("sha256:a"), Some("sha256:b")),
            Some("sha256:a")
        );
        // The build cache made the same image: nothing was replaced.
        assert_eq!(replaced(Some("sha256:a"), Some("sha256:a")), None);
        // None before (a first build), or none after (it failed).
        assert_eq!(replaced(None, Some("sha256:b")), None);
        assert_eq!(replaced(Some("sha256:a"), None), None);
    }

    #[test]
    fn a_lane_container_gets_exactly_its_gpus() {
        assert_eq!(gpus_arg(&[]), None);
        assert_eq!(
            gpus_arg(&["GPU-a".into()]).as_deref(),
            Some("\"device=GPU-a\"")
        );
        assert_eq!(
            gpus_arg(&["GPU-a".into(), "GPU-b".into()]).as_deref(),
            Some("\"device=GPU-a,GPU-b\"")
        );
        // Whatever its image's ENV says.
        assert_eq!(visible_devices_env(&[]), "NVIDIA_VISIBLE_DEVICES=void");
        assert_eq!(
            visible_devices_env(&["GPU-a".into()]),
            "NVIDIA_VISIBLE_DEVICES=GPU-a"
        );
    }

    #[test]
    fn a_network_is_known_by_its_bridge() {
        let id = "0123456789abcdef0123";
        assert_eq!(
            parse_bridges(&format!("{id}||172.30.0.0/16 fd00::/64 ")),
            [("172.30.0.0/16".to_string(), "br-0123456789ab".to_string())]
        );
        assert_eq!(
            parse_bridges(&format!("{id}|lane0|10.9.0.0/24")),
            [("10.9.0.0/24".to_string(), "lane0".to_string())]
        );
        assert!(parse_bridges("").is_empty());
    }

    #[test]
    fn the_daemon_reads_its_infrastructure_as_created_before_it_runs() {
        let model = devstack_compose::parse_config(
            r#"{"name":"shop","services":{
                "db":{"image":"postgres","environment":{"POSTGRES_DB":"app"},
                      "ports":[{"target":5432,"published":"15432"}]},
                "cache":{"image":"redis","ports":[{"target":6379}]},
                "web":{"build":{"context":"/src/web"}},
                "seed":{"image":"busybox","build":{"context":"/src/seed"},
                        "ports":[{"target":80,"published":"8080"}]}}}"#,
        )
        .unwrap();
        let g = Group {
            name: "app".into(),
            project: "shop-ab12".into(),
            files: Vec::new(),
            env_files: Vec::new(),
            networks: Vec::new(),
            services: vec!["db".into(), "cache".into(), "web".into()],
            dir: PathBuf::from("/compose"),
            env: BTreeMap::new(),
        };
        let (infra, ports, udp) =
            initial_infra(&[("app".into(), g, model)], &BTreeMap::new(), 100, true);
        assert!(udp.is_empty());
        let app = &infra["groups"]["app"];
        assert_eq!(app["state"], crate::laneinfra::CREATED);
        assert_eq!(app["project"], "shop-ab12");
        let db = &app["services"]["db"];
        assert_eq!(db["state"], "created");
        assert_eq!(db["environment"]["POSTGRES_DB"], "app");
        assert_eq!(db["ports"]["5432"], "db:5432");
        assert_eq!(db["published"]["5432"], 15532, "moved by the lane's offset");
        assert_eq!(app["services"]["cache"]["ports"]["6379"], "cache:6379");
        // Parked: an environment source only, without a state, its port not
        // forwarded.
        assert_eq!(app["services"]["seed"]["state"], "");
        assert_eq!(ports, [15532], "only what the group starts is forwarded");
        // What its restart builds again (#665): a started service with a
        // `build` section, not one the group parks.
        assert_eq!(app["services"]["web"]["built"], true);
        assert_eq!(db["built"], false);
        assert_eq!(app["services"]["seed"]["built"], false);
    }

    #[test]
    fn a_udp_port_is_listed_with_its_protocol_and_not_forwarded() {
        let model = devstack_compose::parse_config(
            r#"{"name":"shop","services":{
                "dns":{"image":"dnsmasq","ports":[
                    {"target":53,"published":"5353","protocol":"tcp"},
                    {"target":53,"published":"5353","protocol":"udp"},
                    {"target":8080,"published":"8080"}]},
                "voice":{"image":"sip","ports":[{"target":5060,"published":"5060","protocol":"udp"}]}}}"#,
        )
        .unwrap();
        let g = Group {
            name: "app".into(),
            project: "shop-ab12".into(),
            files: Vec::new(),
            env_files: Vec::new(),
            networks: Vec::new(),
            services: Vec::new(),
            dir: PathBuf::from("/compose"),
            env: BTreeMap::new(),
        };
        let groups = [("app".to_string(), g, model)];
        let (infra, ports, udp) = initial_infra(&groups, &BTreeMap::new(), 100, false);
        assert!(udp.is_empty(), "an older requester did not ask");
        assert!(infra.get("udp").is_none());
        let dns = &infra["groups"]["app"]["services"]["dns"];
        assert_eq!(dns["ports"]["53"], "dns:53");
        assert_eq!(dns["ports"]["53/udp"], "dns:53", "not folded into 53/tcp");
        assert_eq!(dns["published"]["53"], 5453);
        assert_eq!(dns["published"]["53/udp"], 5453);
        assert_eq!(dns["published"]["8080"], 8180);
        let voice = &infra["groups"]["app"]["services"]["voice"];
        assert_eq!(voice["published"]["5060/udp"], 5160);
        assert_eq!(ports, [5453, 8180], "TCP only, each once");
        // Asked for (ADR-0056): the UDP ones beside, and the daemon told.
        let (infra, ports, udp) = initial_infra(&groups, &BTreeMap::new(), 100, true);
        assert_eq!(ports, [5453, 8180]);
        assert_eq!(udp, [5160, 5453]);
        assert_eq!(infra["udp"], true);
    }

    #[test]
    fn an_announced_port_is_reached_where_the_lane_moved_it() {
        let model = devstack_compose::parse_config(
            r#"{"name":"rtc","services":{
                "media":{"image":"sfu","ports":[
                    {"target":7880,"published":"7880"},
                    {"target":7881,"published":"7881"},
                    {"target":7882,"published":"7882","protocol":"udp"}]}}}"#,
        )
        .unwrap();
        let stack = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.app]\nproject = \"rtc\"\nfiles = [\"c.yml\"]\nservices = [\"media\"]\nannounced_ports = [\"media:7881\", \"media:7882/udp\"]\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let g = Group::from_config("app", &stack.compose["app"], Path::new("/src"));
        let announced: BTreeMap<String, Vec<AnnouncedPort>> =
            [("app".to_string(), stack.compose["app"].announced())].into();
        let groups = [("app".to_string(), g, model)];
        let (infra, ports, udp) = initial_infra(&groups, &announced, 100, true);
        let media = &infra["groups"]["app"]["services"]["media"];
        // Keyed by the files' number, reached inside at the moved one.
        assert_eq!(media["ports"]["7880"], "media:7880");
        assert_eq!(media["ports"]["7881"], "media:7981");
        assert_eq!(media["ports"]["7882/udp"], "media:7982");
        // Forwarded and relayed on that same number.
        assert_eq!(media["published"]["7881"], 7981);
        assert_eq!(ports, [7980, 7981]);
        assert_eq!(udp, [7982]);
        // The model is read with the lane's numbers.
        let lane = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.app]\nproject = \"rtc\"\nfiles = [\"c.yml\"]\nservices = [\"media\"]\nannounced_ports = [\"media:7881\"]\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let run = LaneRun {
            id: "l1".into(),
            slot: "l1".into(),
            member: "m".into(),
            lane: "feat-x".into(),
            dir: PathBuf::from("/var/lib/node/lanes/l1"),
            stack_file: "devstack.toml".into(),
            display_root: None,
            port_offset: 100,
            profile: None,
            relay_udp: false,
            workers: false,
            memory_limit: None,
            cpu_limit: None,
            gpus: Vec::new(),
            network: Network::Lan,
            secret: "s".into(),
            store: None,
            warm: false,
        };
        let g = run.mirror_group(&lane, "app");
        // Every call of the group gets them: the node's own (`group`) too.
        assert_eq!(run.group(&lane, "app").env, g.env);
        let args: Vec<String> = crate::confine::config_args(&g, Path::new("/src"), "img", &[])
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        // The lane's name as its requester calls it (ADR-0064).
        for want in [
            "DEVSTACK_PORT_MEDIA_7881=7981",
            "DEVSTACK_LANE=feat-x",
            "DEVSTACK_LANE_SUFFIX=_feat-x",
        ] {
            let at = args
                .iter()
                .position(|a| a == want)
                .unwrap_or_else(|| panic!("{want}: {args:?}"));
            assert_eq!(args[at - 1], "-e");
            assert!(
                at < args.iter().position(|a| a == "img").unwrap(),
                "{args:?}"
            );
        }
    }

    /// #660: the lane's containers reach its native services at the lane
    /// container's name, on the lane's ports.
    #[test]
    fn a_lanes_containers_are_told_where_its_native_services_are() {
        let lane = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.app]\nproject = \"rtc\"\nfiles = [\"c.yml\"]\nservices = [\"media\"]\n[services.model-mock]\nrun = \"mock --urls http://{bind}:{port}\"\nport = 5211\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let run = LaneRun {
            id: "l1".into(),
            slot: "l1".into(),
            member: "m".into(),
            lane: "feat-x".into(),
            dir: PathBuf::from("/var/lib/node/lanes/l1"),
            stack_file: "devstack.toml".into(),
            display_root: None,
            port_offset: 100,
            profile: None,
            relay_udp: false,
            workers: false,
            memory_limit: None,
            cpu_limit: None,
            gpus: Vec::new(),
            network: Network::Lan,
            secret: "s".into(),
            store: None,
            warm: false,
        };
        for g in [run.group(&lane, "app"), run.mirror_group(&lane, "app")] {
            assert_eq!(g.env["DEVSTACK_SERVICE_MODEL_MOCK_PORT"], "5311");
            assert_eq!(g.env["DEVSTACK_SERVICES_HOST"], "devstack-lane-l1");
            assert_eq!(g.env["DEVSTACK_SERVICES_HOST"], run.container());
            assert_eq!(g.env["DEVSTACK_LANE"], "feat-x");
        }
    }

    #[test]
    fn names_built_for_a_member_are_its_own() {
        let a = secret_name("s1", &["m1", "shop-ab", "api"]);
        assert_eq!(a.len(), 24);
        assert_ne!(a, secret_name("s1", &["m2", "shop-ab", "api"]));
        assert_ne!(a, secret_name("s2", &["m1", "shop-ab", "api"]));
        assert!(valid_token("0123abcdef") && !valid_token("-----BEGIN PRIVATE KEY-----\nx"));
    }
}
