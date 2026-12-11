//! The infra plane: Compose groups and their containers.

use super::{InfraCache, Supervisor, topo};
use crate::state::{ContainerView, EventBody, InfraView};
use devstack_compose::{Container, Group};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// In a lane on a node, its agent answers for the containers (#101); one
/// that passes such a request on to the lane is older than that.
const NODE_TOO_OLD: &str = "the node runs this lane's containers, and its devstack is too old to show their output: update devstack on the node";
/// The same for starting, stopping and restarting them (#128): the agent
/// does it and says so ([`devstack_node::laneinfra::ACTED_HEADER`]); a
/// request without that word reached the daemon past an older agent, or
/// one that could not read the lane's stack file.
pub(crate) const NODE_DID_NOT_ACT: &str = "the node runs this lane's containers and did not start, stop, restart or rebuild them: its devstack is too old (update devstack on the node), or it could not read the lane's stack file";

/// How long a held port keeps a new connection waiting while its container
/// is created or restarts (ADR-0048).
const HELD_WAIT: Duration = Duration::from_secs(60);

/// The held ports by container `(group, service)`.
pub(crate) type HeldByContainer = BTreeMap<(String, String), crate::ports::HeldPorts>;

/// A fixed port of a `main_ports` container that devstack holds (ADR-0048).
pub(crate) struct HeldFront {
    fixed: u16,
    host_ip: Option<String>,
    front: crate::tcpfwd::Front,
}

impl Supervisor {
    /// The published address of every Compose port, `(group, service,
    /// container port) -> host:port`, as last seen (`{compose.…}`). A held
    /// port (ADR-0048) is its container's own: the main tree's services
    /// reach the main tree's container, whichever lane serves the main ports.
    pub(crate) fn published_ports(&self) -> BTreeMap<(String, String, u16), String> {
        self.infra.lock().unwrap().published.clone()
    }

    /// Each group's Compose project as this tree runs it
    /// (`{compose.<group>.project}`): the stack file's in the main tree, the
    /// lane's own in a lane (`<project>-<lane>`), the one its node runs for
    /// a lane on a node. What `docker compose -p` in a command step needs to
    /// reach this tree's containers, not the main tree's.
    pub(crate) fn compose_projects(&self) -> BTreeMap<String, String> {
        let known = self.infra.lock().unwrap().projects.clone();
        self.stack()
            .compose
            .keys()
            .map(|g| {
                let p = known
                    .get(g)
                    .cloned()
                    .unwrap_or_else(|| self.compose_group(g).project);
                (g.clone(), p)
            })
            .collect()
    }

    /// As [`Self::published_ports`], but a held port as the fixed one the
    /// Compose files name: what a lane moves by its offset (ADR-0030), and
    /// what its range must not meet.
    pub(crate) fn published_fixed(&self) -> BTreeMap<(String, String, u16), String> {
        let mut p = self.published_ports();
        for (k, h) in self.held_ports.lock().unwrap().iter() {
            p.insert(k.clone(), format!("127.0.0.1:{}", h.fixed));
        }
        p
    }

    fn main_overlay_file(&self, group: &str) -> PathBuf {
        self.state_dir
            .join("compose")
            .join(format!("{group}.main.yml"))
    }

    /// The main tree's overlay for `group`'s `main_ports` (ADR-0048) and
    /// its shift on this machine (ADR-0082), written from its Compose files
    /// as they stand now: the ports it holds, every host port moved by the
    /// shift. Its announced ports (ADR-0057) are checked on the same model.
    fn write_main_overlay(&self, group: &str) -> Result<Vec<devstack_compose::HeldPort>, String> {
        let file = self.main_overlay_file(group);
        let _ = std::fs::remove_file(&file);
        let cfg = &self.stack().compose[group];
        let names = &cfg.main_ports;
        let announced = cfg.announced();
        let shift = self.shift();
        if names.is_empty() && announced.is_empty() && shift == 0 {
            return Ok(Vec::new());
        }
        let g = self.compose_group(group);
        let model = self.docker.config(&g).map_err(|e| e.to_string())?;
        devstack_compose::check_announced(&model, &announced)
            .map_err(|e| format!("compose group `{group}`: {e}"))?;
        if names.is_empty() && shift == 0 {
            return Ok(Vec::new());
        }
        // The main slot moves TCP only (ADR-0048 point 6; a lane on a node
        // relays UDP, ADR-0056): a UDP port stays Docker's.
        for name in names {
            for p in model.services.get(name).map_or(&[][..], |s| &s.ports[..]) {
                let proto = p.protocol.as_deref().unwrap_or("tcp");
                if let (Some(published), false) = (&p.published, proto == "tcp") {
                    self.emit(EventBody::Infra {
                        group: group.to_string(),
                        message: format!(
                            "{name}: {published}/{proto} stays Docker's and does not move with the main ports (TCP only, #192)"
                        ),
                    });
                }
            }
        }
        let Some((text, held)) = devstack_compose::main_overlay(&model, names, &announced, shift)
            .map_err(|e| format!("compose group `{group}`: {e}"))?
        else {
            return Ok(Vec::new());
        };
        std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&file, text).map_err(|e| e.to_string())?;
        Ok(held)
    }

    /// Hold `group`'s fixed ports (ADR-0048) once its containers let them
    /// go: a front on each, kept across restarts of the stack; one the stack
    /// file no longer names is let go. What could not be bound is said.
    fn hold_ports(&self, group: &str, held: &[devstack_compose::HeldPort]) {
        let mut failed = Vec::new();
        {
            let mut fronts = self.held_ports.lock().unwrap();
            let gone: Vec<_> = fronts
                .keys()
                .filter(|(g, s, t)| {
                    g == group && !held.iter().any(|h| &h.service == s && h.target == *t)
                })
                .cloned()
                .collect();
            for k in gone {
                if let Some(h) = fronts.remove(&k) {
                    h.front.close();
                }
            }
            for h in held {
                let key = (group.to_string(), h.service.clone(), h.target);
                if fronts
                    .get(&key)
                    .is_some_and(|f| f.fixed == h.fixed && f.host_ip == h.host_ip)
                {
                    continue;
                }
                if let Some(old) = fronts.remove(&key) {
                    old.front.close();
                }
                match crate::tcpfwd::Front::bind_at(h.host_ip.as_deref(), h.fixed, &self.rt) {
                    Ok(front) => {
                        fronts.insert(
                            key,
                            HeldFront {
                                fixed: h.fixed,
                                host_ip: h.host_ip.clone(),
                                front,
                            },
                        );
                    }
                    Err(e) => failed.push(format!("{}: port {} not held: {e}", h.service, h.fixed)),
                }
            }
        }
        for message in failed {
            self.emit(EventBody::Infra {
                group: group.to_string(),
                message,
            });
        }
    }

    /// The fixed ports devstack holds (ADR-0048) by container `(group,
    /// service)`, each with where it forwards now.
    pub(crate) fn held_now(&self) -> HeldByContainer {
        let mut out = HeldByContainer::new();
        for ((g, s, _), h) in self.held_ports.lock().unwrap().iter() {
            let to = match h.front.state() {
                crate::tcpfwd::FrontState::To(p) => Some(p),
                _ => None,
            };
            out.entry((g.clone(), s.clone()))
                .or_default()
                .push((h.fixed, to));
        }
        out
    }

    /// The held ports forward to the lane `offset` names (`promote --lane`),
    /// or to the main tree's containers again (`None`).
    pub(crate) fn hold_for_lane(&self, offset: Option<u16>) {
        *self.held_to_lane.lock().unwrap() = offset;
        self.sync_held();
    }

    /// Point every held port where it goes now (ADR-0048): a lane's port
    /// (the fixed one plus its offset) while it serves the main ports, else
    /// the container's instance port while it runs; new connections wait
    /// while it is created or restarts, and are refused while it is down.
    pub(crate) fn sync_held(&self) {
        if !self.lane.is_empty() {
            return;
        }
        let to_lane = *self.held_to_lane.lock().unwrap();
        let (published, states) = {
            let c = self.infra.lock().unwrap();
            let states: BTreeMap<(String, String), String> = c
                .views
                .iter()
                .flat_map(|v| {
                    v.containers
                        .iter()
                        .map(|c| ((v.group.clone(), c.service.clone()), c.state.clone()))
                })
                .collect();
            (c.published.clone(), states)
        };
        use crate::tcpfwd::FrontState;
        let fronts = self.held_ports.lock().unwrap();
        for ((g, s, t), h) in fronts.iter() {
            let next = match to_lane {
                Some(off) => h
                    .fixed
                    .checked_add(off)
                    .map_or(FrontState::Refuse, FrontState::To),
                None => match states.get(&(g.clone(), s.clone())).map(String::as_str) {
                    Some("running") => published
                        .get(&(g.clone(), s.clone(), *t))
                        .and_then(|a| a.rsplit(':').next()?.parse().ok())
                        .map_or(FrontState::Hold(HELD_WAIT), FrontState::To),
                    Some("created" | "restarting") => FrontState::Hold(HELD_WAIT),
                    _ => FrontState::Refuse,
                },
            };
            if h.front.state() != next {
                h.front.set(next);
            }
        }
    }

    /// A Compose group as this supervisor runs it. In a lane (ADR-0030): its
    /// own project `<project>-<lane>`, its own external networks
    /// `<name>-<lane>`, the overlay written by [`Self::write_lane_overlay`]
    /// last, and without the `shared` services, which the main tree runs.
    pub(super) fn compose_group(&self, name: &str) -> Group {
        let cfg = &self.stack().compose[name];
        let mut g = Group::from_config(name, cfg, &self.repo);
        g.env = self.group_variables(name);
        // The profile's limits come last: they win over every file (#666).
        // A file that cannot be written leaves the limits out here; the
        // group's start reports it (`group_up`).
        let limits = self.limits_overlay(name).ok().flatten();
        if self.lane.is_empty() {
            let overlay = self.main_overlay_file(name);
            if (!cfg.main_ports.is_empty() || self.shift() > 0) && overlay.is_file() {
                g.files.push(overlay);
            }
            g.files.extend(self.hosts_overlay(name));
            g.files.extend(limits);
            return g;
        }
        g.project = devstack_env::lane_project(&cfg.project, &self.lane);
        g.networks = cfg
            .networks
            .iter()
            .map(|n| format!("{n}-{}", self.lane))
            .collect();
        g.services.retain(|s| !cfg.shared.contains(s));
        let overlay = self.lane_overlay_file(name);
        if overlay.is_file() {
            g.files.push(overlay);
        }
        g.files.extend(self.hosts_overlay(name));
        g.files.extend(limits);
        g
    }

    fn hosts_overlay_file(&self, group: &str) -> PathBuf {
        self.state_dir
            .join("compose")
            .join(format!("{group}.hosts.yml"))
    }

    /// The overlay [`Self::write_hosts_overlay`] wrote at the group's last
    /// start, if it did.
    fn hosts_overlay(&self, group: &str) -> Option<PathBuf> {
        let file = self.hosts_overlay_file(group);
        (self.external_infra().is_none() && file.is_file()).then_some(file)
    }

    /// The tree wants `host.docker.internal` mapped for its containers
    /// (#660): it has a native service with a port, which is what
    /// `DEVSTACK_SERVICE_<SVC>_PORT` names; and it does not run on a node,
    /// where the containers reach the lane container by its name. A stack
    /// without one keeps its Compose files as they are.
    fn wants_hosts_overlay(&self) -> bool {
        self.external_infra().is_none() && self.stack().services.values().any(|s| s.port.is_some())
    }

    /// Write the overlay that maps `host.docker.internal` to the host's
    /// gateway for every container of `group` that can take it (#660), on
    /// Linux only ([`devstack_compose::hosts_overlay`]), from the group's
    /// model as Compose reads it now: a container Compose starts for
    /// another (`depends_on`) needs the name as much. Removed first, so the
    /// model is read without the last one.
    fn write_hosts_overlay(&self, group: &str) -> Result<(), String> {
        let _ = std::fs::remove_file(self.hosts_overlay_file(group));
        if !cfg!(target_os = "linux") || !self.wants_hosts_overlay() {
            return Ok(());
        }
        let model = self
            .docker
            .config(&self.compose_group(group))
            .map_err(|e| e.to_string())?;
        self.write_hosts_overlay_of(group, devstack_compose::hosts_overlay(&model))
    }

    /// Note who may call this tree's `{bind}` services on the gateway
    /// (#660, security review before 0.57.0): the subnets of the networks
    /// `group`'s containers are on as they run now. After the group
    /// started (a lane's networks exist from then on) and after it went
    /// down. On Linux only, where the tree's address is the bridge's
    /// gateway; not on a node, where `0.0.0.0` in the lane container is
    /// behind the lane's own networks. Docker is asked without a lock
    /// held. A failed read keeps what was known.
    pub(super) fn note_senders(&self, group: &str) {
        if !cfg!(target_os = "linux")
            || self.external_infra().is_some()
            || !self.stack().services.values().any(|s| s.takes_bind())
        {
            return;
        }
        let project = self.compose_group(group).project;
        match self.docker.project_subnets(&project) {
            Ok(subnets) => self.senders.set(group, subnets),
            Err(e) => crate::diag::warn(
                "bind_senders_unknown",
                serde_json::json!({ "lane": self.lane, "group": group,
                    "error": e.to_string() }),
            ),
        }
    }

    /// Write `text` as `group`'s hosts overlay; `None` leaves none.
    fn write_hosts_overlay_of(&self, group: &str, text: Option<String>) -> Result<(), String> {
        let file = self.hosts_overlay_file(group);
        let Some(text) = text else {
            let _ = std::fs::remove_file(&file);
            return Ok(());
        };
        std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&file, text).map_err(|e| e.to_string())
    }

    /// What every `docker compose` call of `group` gets in this tree: the
    /// `DEVSTACK_PORT_*` of its announced ports (ADR-0057), the files'
    /// ports in the main tree, moved by the lane's offset in a lane, except
    /// a `shared` service's, which the main tree runs (on a node there is
    /// no main tree: every one moves); and `DEVSTACK_LANE` /
    /// `DEVSTACK_LANE_SUFFIX` of the tree ([`Self::presented_lane`]).
    fn group_variables(&self, group: &str) -> BTreeMap<String, String> {
        let cfg = &self.stack().compose[group];
        let lane = self.presented_lane();
        let mut env = self.native_variables();
        if self.external_infra().is_some() {
            // A lane on a node runs as a main tree on its developer's
            // ports: the offset its agent gave it.
            let offset = std::env::var("DEVSTACK_PORT_OFFSET")
                .ok()
                .and_then(|v| v.trim().parse::<u16>().ok())
                .unwrap_or(0);
            env.extend(cfg.variables(&lane, offset, &[]));
            return env;
        }
        let fixed: &[String] = if self.lane.is_empty() {
            &[]
        } else {
            &cfg.shared
        };
        env.extend(cfg.variables(&lane, self.files_offset(), fixed));
        // A lane's `shared` containers are the main tree's: on its shifted
        // ports when it runs shifted (ADR-0082).
        if !fixed.is_empty() && self.shift() > 0 {
            let announced = cfg.announced();
            for (k, v) in cfg.port_variables(self.shift(), &[]) {
                if announced
                    .iter()
                    .any(|a| a.variable() == k && fixed.contains(&a.service))
                {
                    env.insert(k, v);
                }
            }
        }
        env
    }

    /// What every `docker compose` call and `exec` step of this tree gets
    /// for its native services (#660): `DEVSTACK_SERVICE_<NAME>_PORT` with
    /// the port each runs on in this tree (the stack it runs is moved by
    /// the lane's offset, on a node too), and `DEVSTACK_SERVICES_HOST`:
    /// `host.docker.internal` here, on a node the lane container's name,
    /// which its agent gives it.
    pub(crate) fn native_variables(&self) -> BTreeMap<String, String> {
        let on_node = std::env::var(devstack_config::model::SERVICES_HOST_VARIABLE)
            .ok()
            .filter(|h| self.external_infra().is_some() && !h.trim().is_empty());
        let host = on_node
            .as_deref()
            .unwrap_or(devstack_config::model::LOCAL_SERVICES_HOST);
        devstack_config::model::native_variables(&self.stack().services, 0, host.trim())
    }

    /// What the `docker compose` calls of every group get as this tree
    /// runs them: what an `exec` step of a command gets, so `docker
    /// compose` there keeps the moved ports (ADR-0057) and is told the
    /// lane (ADR-0064), also in a stack without a group.
    pub(crate) fn compose_variables(&self) -> BTreeMap<String, String> {
        let mut env = devstack_config::model::lane_variables(&self.presented_lane());
        env.extend(self.native_variables());
        env.extend(
            self.stack()
                .compose
                .keys()
                .flat_map(|g| self.group_variables(g)),
        );
        env
    }

    /// The port the Compose files give `service` of `group` for container
    /// port `target`, as devstack keys it (ADR-0057 point 6): in a lane an
    /// announced port is moved inside the container too, and is known by
    /// the files' number all the same. `None`: `target` is the files' own.
    fn files_port(&self, group: &str, service: &str, target: u16) -> Option<u16> {
        let offset = self.files_offset();
        if offset == 0 {
            return None;
        }
        let stack = self.stack();
        let cfg = stack.compose.get(group)?;
        if !self.lane.is_empty() && cfg.shared.iter().any(|s| s == service) {
            return None;
        }
        cfg.announced()
            .into_iter()
            .find(|a| a.service == service && a.port.checked_add(offset) == Some(target))
            .map(|a| a.port)
    }

    /// Note container port `target` of `service` at `addr`: keyed by the
    /// files' port ([`Self::files_port`]); a moved one by its own number as
    /// well, for an environment that names it as the files tell it
    /// (`media:${DEVSTACK_PORT_MEDIA_7881:-7881}` is `media:7981` in a lane,
    /// rewritten as ADR-0014 says).
    fn publish(
        &self,
        published: &mut BTreeMap<(String, String, u16), String>,
        group: &str,
        service: &str,
        target: u16,
        addr: String,
    ) {
        let key = |port| (group.to_string(), service.to_string(), port);
        if let Some(port) = self.files_port(group, service, target) {
            published.insert(key(port), addr.clone());
        }
        published.insert(key(target), addr);
    }

    fn lane_overlay_file(&self, group: &str) -> PathBuf {
        self.state_dir.join("compose").join(format!("{group}.yml"))
    }

    fn limits_overlay_file(&self, group: &str) -> PathBuf {
        self.state_dir
            .join("compose")
            .join(format!("{group}.limits.yml"))
    }

    /// The overlay with the hard limits the profile the tree runs with now
    /// gives `group`'s containers (#666), or none. Made from the profile at
    /// each use, not left from the group's last start: a restart under
    /// another profile (or none) must not bring back the old caps. Written
    /// only when its text changed.
    fn limits_overlay(&self, group: &str) -> Result<Option<PathBuf>, String> {
        let file = self.limits_overlay_file(group);
        let Some(text) = devstack_compose::limits_overlay(&self.stack().limits_of(group)) else {
            let _ = std::fs::remove_file(&file);
            return Ok(None);
        };
        if std::fs::read_to_string(&file).ok().as_deref() != Some(text.as_str()) {
            std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(&file, text).map_err(|e| e.to_string())?;
        }
        Ok(Some(file))
    }

    /// The overlay that gives a lane's copy of `group` its own ports, names,
    /// networks and volumes, written from the group's configuration as it
    /// stands now (the lane's branch may have changed its Compose files).
    fn write_lane_overlay(&self, group: &str) -> Result<(), String> {
        let file = self.lane_overlay_file(group);
        let _ = std::fs::remove_file(&file);
        let g = self.compose_group(group);
        let model = self.docker.config(&g).map_err(|e| e.to_string())?;
        let cfg = &self.stack().compose[group];
        let announced = cfg.announced();
        let text = devstack_compose::check_announced(&model, &announced)
            .and_then(|()| {
                devstack_compose::lane_overlay(
                    &model,
                    &g.project,
                    &self.lane,
                    self.port_offset,
                    &cfg.shared,
                    &cfg.networks,
                    &announced,
                )
            })
            .map_err(|e| format!("compose group `{group}`: {e}"))?;
        std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&file, text).map_err(|e| e.to_string())
    }

    /// The host ports the main tree's containers publish: a lane's range
    /// must not meet them either.
    pub fn infra_host_ports(&self) -> Vec<u16> {
        self.published_fixed()
            .values()
            .filter_map(|a| a.rsplit(':').next()?.parse().ok())
            .collect()
    }

    /// The tree's profile leaves every container of `group` out (ADR-0058).
    fn left_out(&self, group: &str) -> bool {
        self.stack().compose.get(group).is_some_and(|g| {
            !g.services.is_empty() && g.services.iter().all(|s| self.stack().skips(group, s))
        })
    }

    /// Compose groups in `after` order.
    pub(super) fn group_order(&self) -> Vec<String> {
        topo(
            self.stack()
                .compose
                .iter()
                .map(|(k, g)| (k.clone(), g.after.clone()))
                .collect(),
        )
    }

    pub fn infra_up(&self) -> Result<(), String> {
        if let Some(file) = self.external_infra() {
            // The node's agent starts it, after this daemon (ADR-0025, #164).
            return self.node_infra_up(&file);
        }
        // Groups no `after` orders start side by side.
        let deps: BTreeMap<String, Vec<String>> = self
            .stack()
            .compose
            .iter()
            .map(|(k, g)| (k.clone(), g.after.clone()))
            .collect();
        for level in super::levels(&deps) {
            let results: Vec<Result<(), String>> = std::thread::scope(|s| {
                let running: Vec<_> = level
                    .iter()
                    .map(|g| s.spawn(move || self.group_up(g)))
                    .collect();
                running
                    .into_iter()
                    .map(|h| {
                        h.join().unwrap_or_else(|_| {
                            Err("a compose group's start failed inside devstack".into())
                        })
                    })
                    .collect()
            });
            if let Some(e) = results.into_iter().find_map(Result::err) {
                return Err(e);
            }
        }
        self.refresh_infra();
        Ok(())
    }

    /// Start compose group `g` and wait until it is ready.
    fn group_up(&self, g: &str) -> Result<(), String> {
        let g = g.to_string();
        {
            self.emit(EventBody::Infra {
                group: g.clone(),
                message: "starting".into(),
            });
            // The other overlays read the model without the last start's
            // hosts overlay: it may name a service the files no longer have.
            let _ = std::fs::remove_file(self.hosts_overlay_file(&g));
            if !self.lane.is_empty()
                && let Err(e) = self.write_lane_overlay(&g)
            {
                self.emit(EventBody::Infra {
                    group: g.clone(),
                    message: format!("failed: {e}"),
                });
                return Err(e);
            }
            let held = if self.lane.is_empty() {
                match self.write_main_overlay(&g) {
                    Ok(h) => h,
                    Err(e) => {
                        self.emit(EventBody::Infra {
                            group: g.clone(),
                            message: format!("failed: {e}"),
                        });
                        return Err(e);
                    }
                }
            } else {
                Vec::new()
            };
            if let Err(e) = self
                .limits_overlay(&g)
                .and_then(|_| self.write_hosts_overlay(&g))
            {
                self.emit(EventBody::Infra {
                    group: g.clone(),
                    message: format!("failed: {e}"),
                });
                return Err(e);
            }
            let mut group = self.compose_group(&g);
            // What the tree's profile leaves out (ADR-0058) does not start,
            // and one an earlier start left running is stopped.
            let skipped: Vec<String> = group
                .services
                .iter()
                .filter(|s| self.stack().skips(&g, s))
                .cloned()
                .collect();
            if !skipped.is_empty() {
                let mut off = group.clone();
                off.services = skipped.clone();
                let message = match self.docker.stop_selected(&off) {
                    Ok(()) => format!("{}: left out by the profile", skipped.join(", ")),
                    Err(e) => format!(
                        "{}: left out by the profile, but could not be stopped: {e}",
                        skipped.join(", ")
                    ),
                };
                self.emit(EventBody::Infra {
                    group: g.clone(),
                    message,
                });
                group.services.retain(|s| !skipped.contains(s));
            }
            if !skipped.is_empty() && group.services.is_empty() {
                if self.lane.is_empty() {
                    self.hold_ports(&g, &held);
                }
                return Ok(());
            }
            // A lane's project goes into the ledger of the main tree's state
            // (`<root>/lane-<lane>` is this lane's) before Compose makes
            // anything of it, so a gone lane's volumes are found again.
            if !self.lane.is_empty()
                && let Some(root) = self.state_dir.parent()
                && self.state_dir.file_name() == Some(format!("lane-{}", self.lane).as_ref())
            {
                crate::laneprojects::note(
                    root,
                    [crate::laneprojects::Entry {
                        lane: self.lane.clone(),
                        group: g.clone(),
                        project: group.project.clone(),
                        networks: group.networks.clone(),
                    }],
                );
            }
            if let Err(e) = self.docker.up(&group, Duration::from_secs(300)) {
                let msg = e.to_string();
                self.emit(EventBody::Infra {
                    group: g.clone(),
                    message: format!("failed: {msg}"),
                });
                self.refresh_infra();
                return Err(format!("compose group `{g}`: {msg}"));
            }
            // Its containers let the fixed ports go: devstack holds them now.
            if self.lane.is_empty() {
                self.hold_ports(&g, &held);
            }
            self.note_senders(&g);
            self.emit(EventBody::Infra {
                group: g.clone(),
                message: "ready".into(),
            });
        }
        Ok(())
    }

    /// In a lane on a node: wait until its agent says every group is up, or
    /// one failed, as it brings them up after this daemon answered (#164),
    /// with the events a local start has. A node that says nothing new for
    /// [`NODE_GROUP_WAIT`] counts as failed. A file of an older agent,
    /// written once everything was up, says so at once.
    fn node_infra_up(&self, file: &Path) -> Result<(), String> {
        // A group the profile leaves out completely is not made there
        // (ADR-0058 point 5): nothing to wait for.
        let order: Vec<String> = self
            .group_order()
            .into_iter()
            .filter(|g| !self.left_out(g))
            .collect();
        let mut follow = NodeBringUp::default();
        let mut moved = Instant::now();
        loop {
            self.refresh_external(file);
            // A file being written, or not there yet: read again.
            if let Ok(ext) = crate::external::read(file) {
                let (events, done) = follow.step(&order, &ext);
                if !events.is_empty() {
                    moved = Instant::now();
                }
                for (group, message) in events {
                    self.emit(EventBody::Infra { group, message });
                }
                if let Some(done) = done {
                    return done;
                }
            }
            if moved.elapsed() > NODE_GROUP_WAIT {
                let g = follow
                    .pending(&order)
                    .unwrap_or_else(|| order.first().cloned().unwrap_or_default());
                let msg = format!(
                    "its node said nothing of it for {} s (is the node's agent running?)",
                    NODE_GROUP_WAIT.as_secs()
                );
                self.emit(EventBody::Infra {
                    group: g.clone(),
                    message: format!("failed: {msg}"),
                });
                return Err(format!("compose group `{g}`: {msg}"));
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// Where the dashboard links a container to: the group's `urls` entry for
    /// it (`""` for none), otherwise `http://localhost:<port>` per published
    /// port, as Docker Desktop does.
    fn container_urls(&self, group: &str, service: &str, ports: &[String]) -> Vec<String> {
        match self
            .stack()
            .compose
            .get(group)
            .and_then(|g| g.urls.get(service))
        {
            Some(u) if u.is_empty() => Vec::new(),
            Some(u) => vec![u.clone()],
            None => ports
                .iter()
                .filter_map(|p| p.rsplit(':').next())
                .map(|port| format!("http://localhost:{port}"))
                .collect(),
        }
    }

    /// A container as `compose ps` reports it, as the view shows it (nothing
    /// marked unreachable); its published addresses go into `published`.
    fn container_view(
        &self,
        group: &str,
        c: Container,
        published: &mut BTreeMap<(String, String, u16), String>,
    ) -> ContainerView {
        let fronts = self.held_ports.lock().unwrap();
        let mut ports = Vec::new();
        for p in &c.publishers {
            if let Some(addr) = c.published(p.target_port) {
                // An announced port a lane moved is shown by the files' number.
                let port = self
                    .files_port(group, &c.service, p.target_port)
                    .unwrap_or(p.target_port);
                let key = (group.to_string(), c.service.clone(), port);
                // A held port shows as the fixed one: that is its address.
                let shown = match fronts.get(&key) {
                    Some(h) => format!("{}:{}", h.host_ip.as_deref().unwrap_or("0.0.0.0"), h.fixed),
                    None => addr.clone(),
                };
                self.publish(published, group, &c.service, p.target_port, addr);
                let s = format!("{port}->{shown}");
                if !ports.contains(&s) {
                    ports.push(s);
                }
            }
        }
        let held = fronts
            .iter()
            .filter(|((g, s, _), _)| g == group && *s == c.service)
            .map(|(_, h)| h.front.view())
            .collect();
        drop(fronts);
        let bound = crate::ports::bound(&c.publishers);
        ContainerView {
            managed: self.starts(group, &c.service),
            service: c.service.clone(),
            name: c.name,
            exit_code: c.exit_code,
            state: c.state,
            health: c.health,
            urls: self.container_urls(group, &c.service, &ports),
            ports,
            unreachable: Vec::new(),
            not_forwarded: Vec::new(),
            held,
            bound,
            // From the group's `config`, set by the caller.
            built: false,
        }
    }

    /// Re-read only the containers' states (`compose ps`, no `config`): cheap
    /// enough to run every few seconds, so a container that stopped or turned
    /// unhealthy shows as such. Every change is an event.
    pub fn refresh_containers(&self) {
        if let Some(f) = self.external_infra() {
            return self.refresh_external(&f);
        }
        for g in self.group_order() {
            let group = self.compose_group(&g);
            let Ok(containers) = self.docker.ps(&group) else {
                continue; // Docker unreachable: keep what is known, the sampler reports it
            };
            let mut changes = Vec::new();
            {
                let mut cache = self.infra.lock().unwrap();
                let cache = &mut *cache;
                let Some(view) = cache.views.iter_mut().find(|v| v.group == g) else {
                    continue;
                };
                let mut next = Vec::new();
                for c in containers {
                    let mut c = self.container_view(&g, c, &mut cache.published);
                    c.built = cache.built.contains(&(g.clone(), c.service.clone()));
                    let state = |s: &str, h: &str| {
                        if h.is_empty() {
                            s.to_string()
                        } else {
                            format!("{s} ({h})")
                        }
                    };
                    let before = view
                        .containers
                        .iter()
                        .find(|o| o.service == c.service)
                        .map(|o| state(&o.state, &o.health));
                    let now = state(&c.state, &c.health);
                    let changed = before.as_deref() != Some(now.as_str());
                    if changed {
                        changes.push(format!("{}: {now}", c.service));
                    }
                    self.forward_checks
                        .lock()
                        .unwrap()
                        .entry((g.clone(), c.service.clone()))
                        .or_default()
                        .observe(is_ready(&c), changed, Instant::now());
                    // The last verdict on its forwards stays while its state
                    // does; `recheck_forwards` looks again (#98).
                    if !changed && c.state == "running" {
                        c.unreachable = view
                            .containers
                            .iter()
                            .find(|o| o.service == c.service)
                            .map(|o| o.unreachable.clone())
                            .unwrap_or_default();
                    }
                    next.push(c);
                }
                for gone in view
                    .containers
                    .iter()
                    .filter(|o| !next.iter().any(|n| n.service == o.service))
                {
                    changes.push(format!("{}: removed", gone.service));
                }
                view.containers = next;
            }
            for message in changes {
                self.emit(EventBody::Infra {
                    group: g.clone(),
                    message,
                });
            }
        }
        self.sync_held();
    }

    /// Re-read Compose: environments of every service (also parked ones) and
    /// published addresses of running containers.
    pub fn refresh_infra(&self) {
        if let Some(f) = self.external_infra() {
            return self.refresh_external(&f);
        }
        let mut cache = InfraCache::default();
        for g in self.group_order() {
            let group = self.compose_group(&g);
            cache.projects.insert(g.clone(), group.project.clone());
            let mut view = InfraView {
                group: g.clone(),
                project: group.project.clone(),
                containers: Vec::new(),
                error: None,
            };
            match self.docker.config(&group) {
                Ok(model) => {
                    for (svc, m) in model.services {
                        // A service the group never starts publishes nothing
                        // of the tree's, nor will it (#641).
                        let starts = group.starts(&svc) && !self.stack().skips(&g, &svc);
                        for p in m.ports.iter().filter(|_| starts) {
                            match &p.published {
                                Some(pubd) => self.publish(
                                    &mut cache.published,
                                    &g,
                                    &svc,
                                    p.target,
                                    format!("127.0.0.1:{pubd}"),
                                ),
                                None => {
                                    cache.pending.insert((g.clone(), svc.clone(), p.target));
                                }
                            }
                        }
                        if m.build.is_some() {
                            cache.built.insert((g.clone(), svc.clone()));
                        }
                        cache.envs.insert((g.clone(), svc), m.environment);
                    }
                }
                Err(e) => view.error = Some(e.to_string()),
            }
            match self.docker.ps(&group) {
                Ok(containers) => {
                    for c in containers {
                        let mut c = self.container_view(&g, c, &mut cache.published);
                        c.built = cache.built.contains(&(g.clone(), c.service.clone()));
                        view.containers.push(c);
                    }
                }
                Err(e) => view.error = Some(e.to_string()),
            }
            // A lane's `shared` services run in the main tree's project: their
            // addresses come from there, also when Docker assigned the port.
            let shared = &self.stack().compose[&g].shared;
            if !self.lane.is_empty() && !shared.is_empty() {
                let main = Group::from_config(&g, &self.stack().compose[&g], &self.repo);
                for c in self.docker.ps(&main).unwrap_or_default() {
                    if !shared.contains(&c.service) {
                        continue;
                    }
                    for p in &c.publishers {
                        if let Some(addr) = c.published(p.target_port) {
                            let key = (g.clone(), c.service.clone(), p.target_port);
                            cache.pending.remove(&key);
                            cache.published.insert(key, addr);
                        }
                    }
                }
            }
            cache.views.push(view);
        }
        *self.infra.lock().unwrap() = cache;
        self.sync_held();
    }

    /// Follow one container's output (`docker compose logs --follow`); in a
    /// lane its own container, the main tree's for a `shared` one.
    pub fn follow_container_logs(
        &self,
        group: &str,
        service: &str,
        tail: usize,
    ) -> Result<std::process::Child, String> {
        if self.external_infra().is_some() {
            return Err(NODE_TOO_OLD.into());
        }
        let g = if self.is_shared(group, service) {
            Group::from_config(group, &self.stack().compose[group], &self.repo)
        } else {
            self.compose_group(group)
        };
        self.docker
            .follow_logs(&g, service, tail)
            .map_err(|e| e.to_string())
    }

    /// A container's output (`docker compose logs`, timestamped).
    pub fn container_logs(
        &self,
        group: &str,
        service: &str,
        tail: usize,
        since: Option<&str>,
    ) -> Result<String, String> {
        if self.external_infra().is_some() {
            return Err(NODE_TOO_OLD.into());
        }
        self.docker
            .logs(&self.compose_group(group), service, tail, since)
            .map_err(|e| e.to_string())
    }

    /// The group of the Compose service called `name`, if exactly one group
    /// starts one by that name.
    pub fn container_group(&self, name: &str) -> Option<String> {
        let stack = self.stack();
        let mut groups = stack
            .compose
            .iter()
            .filter(|(_, g)| g.services.iter().any(|s| s == name))
            .map(|(k, _)| k.clone());
        let first = groups.next()?;
        groups.next().is_none().then_some(first)
    }

    /// The Compose group `group` starts `service` (it is in its `services`).
    pub fn starts(&self, group: &str, service: &str) -> bool {
        self.stack()
            .compose
            .get(group)
            .is_some_and(|g| g.services.iter().any(|s| s == service))
    }

    /// What `/v1/infra/{group}/{service}/…` names: `None` without such a
    /// group. The routes accept what the view shows, and the view shows every
    /// container `compose ps` reports for the group's project, also one of a
    /// service the group does not start.
    pub fn container_target(&self, group: &str, service: &str) -> Option<ContainerTarget> {
        let stack = self.stack();
        let cfg = stack.compose.get(group)?;
        let infra = self.infra.lock().unwrap();
        let shown = infra
            .views
            .iter()
            .filter(|v| v.group == group)
            .flat_map(|v| v.containers.iter());
        Some(container_target(&cfg.services, shown, service))
    }

    /// Stop a container of the group's project the group does not start
    /// (`docker stop` by its name: Compose may not know its service, an
    /// orphan or one of an inactive profile).
    pub fn stop_unmanaged(
        &self,
        group: &str,
        service: &str,
        name: &str,
        node_acted: bool,
    ) -> Result<(), String> {
        if self.external_infra().is_some() {
            return self.acted_on_node(group, service, "stop", node_acted);
        }
        let result = self.docker.stop_container(&self.repo, name);
        let message = match &result {
            Ok(()) => format!("{service}: stop done"),
            Err(e) => format!("{service}: stop failed: {e}"),
        };
        self.emit(EventBody::Infra {
            group: group.into(),
            message,
        });
        self.refresh_containers();
        result.map_err(|e| e.to_string())
    }

    /// In a lane on a node: its agent started, stopped or restarted the
    /// container (`node_acted`), and the view shows it at once; or it did
    /// not, and this daemon cannot (it has no Docker, ADR-0025).
    fn acted_on_node(
        &self,
        group: &str,
        service: &str,
        action: &str,
        node_acted: bool,
    ) -> Result<(), String> {
        if !node_acted {
            return Err(NODE_DID_NOT_ACT.into());
        }
        self.emit(EventBody::Infra {
            group: group.into(),
            message: format!("{service}: {action} done (by its node)"),
        });
        self.refresh_containers();
        Ok(())
    }

    /// `start`, `stop`, `restart` or `rebuild` of one container from the
    /// dashboard or the CLI. A lane acts on its own containers only
    /// (ADR-0030); a lane on a node has its node's agent act on them
    /// (`node_acted`, #128), which builds a built one again as here (#665).
    pub fn container_action(
        &self,
        group: &str,
        service: &str,
        action: &str,
        node_acted: bool,
    ) -> Result<(), String> {
        if self.external_infra().is_some() {
            return self.acted_on_node(group, service, action, node_acted);
        }
        if self.is_shared(group, service) {
            return Err(format!(
                "`{service}` is shared: the main working tree runs it (`shared` in the stack file)"
            ));
        }
        let mut g = self.compose_group(group);
        let result = match action {
            "start" => {
                g.services = vec![service.to_string()];
                self.docker.up(&g, Duration::from_secs(300)).map(|()| false)
            }
            "stop" => self.docker.stop(&g, service).map(|()| false),
            "restart" => self.restart_one(&g, service, false),
            "rebuild" => self.restart_one(&g, service, true),
            _ => return Err(format!("unknown action `{action}`")),
        };
        self.forwards_afresh(group, service);
        let message = match &result {
            Ok(true) => format!("{service}: {action} done (image built)"),
            Ok(false) => format!("{service}: {action} done"),
            Err(e) => format!("{service}: {action} failed: {e}"),
        };
        self.emit(EventBody::Infra {
            group: group.into(),
            message,
        });
        self.refresh_containers();
        result.map(|_| ()).map_err(|e| e.to_string())
    }

    /// Restart one container as ADR-0072 says (#662): one with a `build`
    /// section is built first, with Docker's build cache (the build for the
    /// same inputs) or, `rebuild`, without it, and then replaced by a
    /// container from the new image; a failed build leaves the running
    /// container as it is. One without `build` restarts in place. `true`:
    /// an image was built.
    pub(super) fn restart_one(
        &self,
        g: &Group,
        service: &str,
        rebuild: bool,
    ) -> devstack_compose::Result<bool> {
        if !self.rebuilds_container(&g.name, service) {
            return self.docker.restart(g, service).map(|()| false);
        }
        // Recreated, the container is gone for a moment: in a stack of
        // containers only, the daemon would end there (ADR-0095), as it did
        // between a service's stop and start (#481).
        let _switching = self.switching(&format!("compose.{}.{service}", g.name));
        self.docker.build(g, service, rebuild)?;
        self.docker.recreate(g, service).map(|()| true)
    }

    /// Whether a restart of `service` of `group` builds it and recreates the
    /// container: it has a `build` section (as `config` said last) and its
    /// container is there. One a profile skips or `down` removed is not
    /// brought up by a restart (a plain `restart` of it does nothing either),
    /// and a restart reads no `config` of its own.
    pub(super) fn rebuilds_container(&self, group: &str, service: &str) -> bool {
        let infra = self.infra.lock().unwrap();
        infra
            .built
            .contains(&(group.to_string(), service.to_string()))
            && infra
                .views
                .iter()
                .filter(|v| v.group == group)
                .any(|v| v.containers.iter().any(|c| c.service == service))
    }

    /// `restart_on` of a Compose service: restart the container, built
    /// again first when it has a `build` section (#662). In a lane on a
    /// node, its agent does (#665): asked through a file in the lane's
    /// `.devstack`, which it reads with its next refresh; it tells how it
    /// went in the lane's file ([`Self::refresh_external`]).
    pub(crate) fn restart_container(&self, group: &str, service: &str) {
        if self.is_shared(group, service) {
            return; // the main tree's container (ADR-0030)
        }
        if let Some(file) = self.external_infra() {
            let wishes = file.parent().unwrap_or(Path::new(".")).join(
                Path::new(devstack_node::laneinfra::WISHES)
                    .file_name()
                    .unwrap_or_default(),
            );
            let message = match devstack_node::laneinfra::write_wish(&wishes, group, service) {
                Ok(()) => format!("{service}: a change, its node restarts it"),
                Err(e) => format!("{service}: restart after a change not asked of its node: {e}"),
            };
            self.emit(EventBody::Infra {
                group: group.into(),
                message,
            });
            return;
        }
        let restarted = self.restart_one(&self.compose_group(group), service, false);
        self.forwards_afresh(group, service);
        let message = match restarted {
            Ok(true) => format!("{service}: built and restarted after a change"),
            Ok(false) => format!("{service}: restarted after a change"),
            Err(e) => format!("{service}: restart after a change failed: {e}"),
        };
        self.emit(EventBody::Infra {
            group: group.into(),
            message,
        });
        self.refresh_containers();
    }

    /// The published ports of a Compose service, as this machine reaches them.
    fn container_ports(&self, group: &str, service: &str) -> Vec<String> {
        self.infra
            .lock()
            .unwrap()
            .published
            .iter()
            .filter(|((g, s, t), _)| {
                // A moved announced port once, by the files' number.
                g == group && s == service && self.files_port(g, s, *t).is_none()
            })
            .map(|((_, _, t), addr)| format!("{t}->{addr}"))
            .collect()
    }

    /// Probe the published ports of every ready container from this machine
    /// and record lost port forwards in the view (on demand: a probe is a
    /// connection the server sees, so it does not run with every refresh).
    /// `settled`: only containers ready for [`FORWARD_GRACE`]; one that just
    /// started is judged by [`Self::recheck_forwards`] once it is.
    pub fn check_forwards(&self, settled: bool) -> Vec<(String, String, Vec<String>)> {
        if self.external_infra().is_some() {
            return Vec::new(); // addresses on a Compose network, not host forwards
        }
        let now = Instant::now();
        let targets: Vec<(String, String, Vec<String>)> = {
            let infra = self.infra.lock().unwrap();
            let checks = self.forward_checks.lock().unwrap();
            infra
                .views
                .iter()
                .flat_map(|v| {
                    v.containers
                        .iter()
                        .filter(|c| is_ready(c) && !c.ports.is_empty())
                        .filter(|c| {
                            !settled
                                || checks
                                    .get(&(v.group.clone(), c.service.clone()))
                                    .is_some_and(|f| f.settled(now))
                        })
                        .map(|c| (v.group.clone(), c.service.clone(), c.ports.clone()))
                        .collect::<Vec<_>>()
                })
                .collect()
        };
        let mut out = Vec::new();
        for (g, svc, ports) in targets {
            let lost = lost_forwards(&ports, FORWARD_TRIES);
            self.judged(&g, &svc);
            self.set_unreachable(&g, &svc, lost.clone());
            if !lost.is_empty() {
                out.push((g, svc, lost));
            }
        }
        out
    }

    /// From the sampler: judge a container's forwards once it has been ready
    /// for [`FORWARD_GRACE`], and look again at those found lost, so a
    /// verdict neither comes from a server still starting inside nor
    /// outlives the repair (#98).
    pub fn recheck_forwards(&self) {
        if self.external_infra().is_some() {
            return;
        }
        let now = Instant::now();
        let targets: Vec<(String, String, Vec<String>, bool)> = {
            let infra = self.infra.lock().unwrap();
            let mut checks = self.forward_checks.lock().unwrap();
            let mut t = Vec::new();
            for v in &infra.views {
                for c in v
                    .containers
                    .iter()
                    .filter(|c| is_ready(c) && !c.ports.is_empty())
                {
                    let f = checks
                        .entry((v.group.clone(), c.service.clone()))
                        .or_default();
                    let flagged = !c.unreachable.is_empty();
                    if flagged || (!f.checked && f.settled(now)) {
                        t.push((v.group.clone(), c.service.clone(), c.ports.clone(), flagged));
                    }
                }
            }
            t
        };
        for (g, svc, ports, flagged) in targets {
            // One probe that answers clears a verdict; a new one is confirmed.
            let lost = lost_forwards(&ports, if flagged { 1 } else { FORWARD_TRIES });
            self.judged(&g, &svc);
            self.set_unreachable(&g, &svc, lost.clone());
            let message = match (flagged, lost.is_empty()) {
                (false, false) => format!(
                    "{svc}: {} closes connections from this machine at once (Docker lost the port forward, or nothing listens inside)",
                    lost.join(", ")
                ),
                (true, true) => format!("{svc}: reachable from this machine again"),
                _ => continue,
            };
            self.emit(EventBody::Infra { group: g, message });
        }
    }

    /// The forwards of `service` were judged since it became ready.
    fn judged(&self, group: &str, service: &str) {
        self.forward_checks
            .lock()
            .unwrap()
            .entry((group.to_string(), service.to_string()))
            .or_default()
            .checked = true;
    }

    /// `service` (re)started from here: no verdict on its forwards until it
    /// is ready again, for a while.
    fn forwards_afresh(&self, group: &str, service: &str) {
        self.forward_checks
            .lock()
            .unwrap()
            .entry((group.to_string(), service.to_string()))
            .or_default()
            .afresh();
        self.set_unreachable(group, service, Vec::new());
    }

    /// How long `service` is ready (running, healthy if it has a check);
    /// `None` while it is not.
    fn ready_for(&self, group: &str, service: &str) -> Option<Duration> {
        let ready = self.infra.lock().unwrap().views.iter().any(|v| {
            v.group == group
                && v.containers
                    .iter()
                    .any(|c| c.service == service && is_ready(c))
        });
        if !ready {
            return None;
        }
        let now = Instant::now();
        let mut checks = self.forward_checks.lock().unwrap();
        let f = checks
            .entry((group.to_string(), service.to_string()))
            .or_default();
        Some(now.duration_since(*f.ready_since.get_or_insert(now)))
    }

    fn set_unreachable(&self, group: &str, service: &str, lost: Vec<String>) {
        let mut cache = self.infra.lock().unwrap();
        if let Some(c) = cache
            .views
            .iter_mut()
            .filter(|v| v.group == group)
            .flat_map(|v| v.containers.iter_mut())
            .find(|c| c.service == service)
        {
            c.unreachable = lost;
        }
    }

    /// A Compose service a native one needs must be reachable from here, not
    /// only healthy inside Docker: a lost port forward (Docker Desktop after a
    /// restart) is repaired by restarting the container once. Never fails the
    /// start: a port with nothing listening inside looks the same.
    pub(super) fn ensure_reachable(&self, group: &str, service: &str) -> Result<(), String> {
        if self.is_shared(group, service) || self.external_infra().is_some() {
            return Ok(()); // the main tree's container; it repairs its own
        }
        let ports = self.container_ports(group, service);
        let mut lost = lost_forwards(&ports, FORWARD_TRIES);
        self.set_unreachable(group, service, lost.clone());
        if lost.is_empty() {
            return Ok(());
        }
        // Only a container ready for a while is judged: until the server
        // inside listens, Docker Desktop's proxy closes a connection just as
        // for a lost forward (#98). One that is not ready is not repaired by
        // a restart either.
        match self.ready_for(group, service) {
            None => return Ok(()),
            Some(d) if d < FORWARD_GRACE => {
                std::thread::sleep(FORWARD_GRACE - d);
                lost = lost_forwards(&ports, FORWARD_TRIES);
                self.set_unreachable(group, service, lost.clone());
                if lost.is_empty() {
                    return Ok(());
                }
            }
            Some(_) => {}
        }
        let may = self
            .forward_checks
            .lock()
            .unwrap()
            .entry((group.to_string(), service.to_string()))
            .or_default()
            .restart_now(Instant::now());
        if !may {
            self.emit(EventBody::Infra {
                group: group.into(),
                message: format!(
                    "{service}: {} closes connections from this machine at once again; restarted lately, so not again (if a service cannot reach it, restart Docker Desktop)",
                    lost.join(", ")
                ),
            });
            return Ok(());
        }
        self.emit(EventBody::Infra {
            group: group.into(),
            message: format!(
                "{service}: {} accepted but closed at once from this machine (lost port forward); restarting the container",
                lost.join(", ")
            ),
        });
        let restarted = self.docker.restart(&self.compose_group(group), service);
        self.forwards_afresh(group, service);
        restarted.map_err(|e| format!("restart `{service}`: {e}"))?;
        let t0 = Instant::now();
        loop {
            self.refresh_containers();
            let still = lost_forwards(&self.container_ports(group, service), 1);
            let up = self.infra.lock().unwrap().views.iter().any(|v| {
                v.group == group
                    && v.containers.iter().any(|c| {
                        c.service == service
                            && c.state == "running"
                            && (c.health.is_empty() || c.health == "healthy")
                    })
            });
            if up && still.is_empty() {
                self.set_unreachable(group, service, Vec::new());
                return Ok(());
            }
            if t0.elapsed() > Duration::from_secs(60) {
                // Not a lost forward after all (nothing listens on that port
                // inside), or Docker Desktop itself is stuck: say so, but do not
                // keep the service from starting.
                self.emit(EventBody::Infra {
                    group: group.into(),
                    message: format!(
                        "{service}: {} still closes connections from this machine after a restart of the container; if a service cannot reach it, restart Docker Desktop",
                        still.join(", ")
                    ),
                });
                return Ok(());
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    /// A Compose service a lane uses from the main tree (`shared`, ADR-0030).
    pub(super) fn is_shared(&self, group: &str, service: &str) -> bool {
        !self.lane.is_empty()
            && self
                .stack()
                .compose
                .get(group)
                .is_some_and(|g| g.shared.iter().any(|s| s == service))
    }

    /// A loopback forward on `host` to `addr`, started once; whether it runs.
    fn loopback_forward(&self, host: u16, addr: &str) -> bool {
        let mut fw = self.loopback.lock().unwrap();
        if fw.contains_key(&host) {
            return true;
        }
        match crate::tcpfwd::start_to(host, addr.to_string(), &self.rt) {
            Ok(f) => {
                fw.insert(host, f);
                true
            }
            Err(e) => {
                crate::diag::warn(
                    "loopback_forward_failed",
                    serde_json::json!({ "port": host, "to": addr, "error": e.to_string() }),
                );
                false
            }
        }
    }

    /// In a lane on a node: the container address a tunnel on `port` goes
    /// to, when `port` is where a container of the lane is published for its
    /// developer (ADR-0029 point 4). A tunnel carries TCP (#192).
    pub fn infra_tunnel(&self, port: u16) -> Option<String> {
        self.infra_target(port, "tcp")
    }

    /// [`Self::infra_tunnel`] for a UDP port: where a UDP session on `port`
    /// sends its datagrams (ADR-0056).
    pub fn infra_udp(&self, port: u16) -> Option<String> {
        self.infra_target(port, "udp")
    }

    fn infra_target(&self, port: u16, protocol: &str) -> Option<String> {
        let ext = crate::external::read(&self.external_infra()?).ok()?;
        ext.groups
            .values()
            .flat_map(|g| g.services.values())
            .find_map(|s| {
                s.published
                    .iter()
                    .find(|(k, h)| k.protocol == protocol && **h == port)
                    .and_then(|(target, _)| s.ports.get(target).cloned())
            })
    }

    /// The infrastructure is run by a node's agent (ADR-0025): its file, if so.
    pub fn external_infra(&self) -> Option<std::path::PathBuf> {
        crate::external::path()
    }

    /// The cache from the agent's file: environments, addresses on the
    /// lane's Compose network, states.
    fn refresh_external(&self, file: &Path) {
        let mut cache = InfraCache::default();
        let ext = crate::external::read(file);
        for g in self.group_order() {
            let mut view = InfraView {
                group: g.clone(),
                project: String::new(),
                containers: Vec::new(),
                error: None,
            };
            match &ext {
                Ok(ext) => {
                    let eg = ext.groups.get(&g).cloned().unwrap_or_default();
                    view.project = eg.project.clone();
                    if !eg.project.is_empty() {
                        cache.projects.insert(g.clone(), eg.project.clone());
                    }
                    // Its node could not bring it up (#164): shown as a
                    // local group that failed, its containers beside.
                    if let crate::external::GroupPhase::Failed(e) = eg.phase() {
                        view.error = Some(e);
                    }
                    for (svc, s) in eg.services {
                        for (key, addr) in &s.ports {
                            // A published container is reached on loopback,
                            // as on the developer's machine: the same
                            // addresses for the services (`rewrite_hosts`),
                            // and loopback where they insist on it. A
                            // forward carries TCP; a UDP port is reached at
                            // its container (#192).
                            let at = match s.published.get(key) {
                                Some(host)
                                    if key.is_tcp() && self.loopback_forward(*host, addr) =>
                                {
                                    format!("127.0.0.1:{host}")
                                }
                                _ => addr.clone(),
                            };
                            // An announced port the node moved inside the
                            // container (ADR-0057) is reached by the moved
                            // number too, as [`Self::publish`] has it.
                            if let Some(inside) = addr
                                .rsplit(':')
                                .next()
                                .and_then(|p| p.parse::<u16>().ok())
                                .filter(|p| *p != key.port)
                            {
                                cache
                                    .published
                                    .entry((g.clone(), svc.clone(), inside))
                                    .or_insert(at.clone());
                            }
                            // A port's TCP entry comes first, and stays.
                            cache
                                .published
                                .entry((g.clone(), svc.clone(), key.port))
                                .or_insert(at);
                        }
                        cache
                            .envs
                            .insert((g.clone(), svc.clone()), s.environment.clone());
                        if s.built {
                            cache.built.insert((g.clone(), svc.clone()));
                        }
                        if let Some(r) = &s.restarted {
                            cache
                                .node_restarts
                                .insert((g.clone(), svc.clone()), r.clone());
                        }
                        if !s.state.is_empty() {
                            // Shown, and linked, as the developer reaches it.
                            let ports = s.shown_ports();
                            let here: Vec<String> = s
                                .forwarded()
                                .map(|(_, h)| format!("localhost:{h}"))
                                .collect();
                            view.containers.push(ContainerView {
                                service: svc.clone(),
                                name: format!("{}-{svc}", eg.project),
                                exit_code: 0,
                                state: s.state.clone(),
                                health: s.health.clone(),
                                urls: self.container_urls(&g, &svc, &here),
                                ports,
                                unreachable: Vec::new(),
                                not_forwarded: s.not_forwarded(ext.udp),
                                held: Vec::new(),
                                bound: Vec::new(),
                                managed: true,
                                // Its node builds it again on a restart
                                // (#665), as its file says.
                                built: s.built,
                            });
                        }
                    }
                }
                Err(e) => view.error = Some(e.clone()),
            }
            cache.views.push(view);
        }
        // What changed since the last read, as `refresh_containers` tells it
        // (the agent writes the file anew every few seconds).
        let changes: Vec<(String, String)> = {
            let before = self.infra.lock().unwrap();
            let shown = |c: &ContainerView| {
                if c.health.is_empty() {
                    c.state.clone()
                } else {
                    format!("{} ({})", c.state, c.health)
                }
            };
            let mut out = Vec::new();
            for v in &cache.views {
                let old = before.views.iter().find(|o| o.group == v.group);
                let Some(old) = old else { continue }; // the first read
                for c in &v.containers {
                    let was = old.containers.iter().find(|o| o.service == c.service);
                    if was.map(shown) != Some(shown(c)) {
                        out.push((v.group.clone(), format!("{}: {}", c.service, shown(c))));
                    }
                }
                for gone in old
                    .containers
                    .iter()
                    .filter(|o| !v.containers.iter().any(|c| c.service == o.service))
                {
                    out.push((v.group.clone(), format!("{}: removed", gone.service)));
                }
            }
            // The restarts this daemon asked of its node (#665), each told
            // once it is done, as a local one is.
            if !before.views.is_empty() {
                out.extend(node_restarts_told(
                    &before.node_restarts,
                    &cache.node_restarts,
                ));
            }
            // What was told stays known: a file that comes back older, or
            // without the restart for a moment, does not bring it back.
            for (k, r) in &before.node_restarts {
                let now = cache.node_restarts.entry(k.clone()).or_insert(r.clone());
                if r.at > now.at {
                    *now = r.clone();
                }
            }
            out
        };
        *self.infra.lock().unwrap() = cache;
        for (group, message) in changes {
            self.emit(EventBody::Infra { group, message });
        }
    }
}

/// The restarts a lane's node carried out for its `restart_on` since the
/// last one told (`before`, the latest per container; `now` what its file
/// says now), as `(group, message)` in the words of a local one (#665).
/// Only a later one: the file can come back older than a read before.
fn node_restarts_told(
    before: &BTreeMap<(String, String), crate::external::NodeRestart>,
    now: &BTreeMap<(String, String), crate::external::NodeRestart>,
) -> Vec<GroupEvent> {
    now.iter()
        .filter(|(k, r)| before.get(*k).is_none_or(|b| r.at > b.at))
        .map(|((g, s), r)| {
            let message = match (&r.error, r.built) {
                (Some(e), _) => format!("{s}: restart after a change failed: {e}"),
                (None, true) => format!("{s}: built and restarted after a change"),
                (None, false) => format!("{s}: restarted after a change"),
            };
            (g.clone(), message)
        })
        .collect()
}

/// How long a lane on a node waits for its agent to say anything new of
/// its groups: the agent gives a group's containers 300 s to be healthy
/// once started (`lanerun::HEALTHY_WITHIN`, as a local start does), and
/// starting them takes a while on top.
const NODE_GROUP_WAIT: Duration = Duration::from_secs(300 + 120);

/// An `Infra` event: the group, the message.
type GroupEvent = (String, String);

/// What a lane on a node was told of its groups so far, as its agent
/// brings them up (#164).
#[derive(Debug, Default)]
struct NodeBringUp {
    /// Each group said to start, and whether it was said ready.
    told: BTreeMap<String, bool>,
}

impl NodeBringUp {
    /// The events of what the agent's file says now, as a local start has
    /// them (`starting`, `ready`, `failed: …`), each once; and the outcome
    /// once every group is up (`Ok`) or one failed (the first in `order`).
    fn step(
        &mut self,
        order: &[String],
        ext: &crate::external::ExternalInfra,
    ) -> (Vec<GroupEvent>, Option<Result<(), String>>) {
        use crate::external::GroupPhase;
        let mut events = Vec::new();
        let mut failed = None;
        let mut all_up = true;
        for g in order {
            // A group the agent did not write (the stack file changed since
            // it started the lane) has nothing to wait for.
            let phase = ext.groups.get(g).map_or(GroupPhase::Up, |eg| eg.phase());
            if phase == GroupPhase::Created {
                all_up = false;
                continue;
            }
            if !self.told.contains_key(g) {
                self.told.insert(g.clone(), false);
                events.push((g.clone(), "starting".to_string()));
            }
            match phase {
                GroupPhase::Up => {
                    if !self.told[g] {
                        self.told.insert(g.clone(), true);
                        events.push((g.clone(), "ready".to_string()));
                    }
                }
                GroupPhase::Failed(e) => {
                    all_up = false;
                    if failed.is_none() {
                        events.push((g.clone(), format!("failed: {e}")));
                        failed = Some(Err(format!("compose group `{g}`: {e}")));
                    }
                }
                _ => all_up = false,
            }
        }
        let done = failed.or_else(|| all_up.then_some(Ok(())));
        (events, done)
    }

    /// The first group of `order` not said ready yet.
    fn pending(&self, order: &[String]) -> Option<String> {
        order
            .iter()
            .find(|g| self.told.get(*g) != Some(&true))
            .cloned()
    }
}

/// What a container route names (see [`Supervisor::container_target`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContainerTarget {
    /// In the group's `services`: started, stopped and restarted by devstack.
    Managed,
    /// A container of the group's project the group does not start (`name`:
    /// its container name, which an explicit `container_name:` sets).
    Unmanaged { name: String },
    /// Neither started by the group nor a container of its project.
    Unknown,
}

/// The routes key a container by its Compose service name, as `compose ps`
/// reports it (`Service`), never by its container name.
fn container_target<'a>(
    services: &[String],
    shown: impl IntoIterator<Item = &'a ContainerView>,
    service: &str,
) -> ContainerTarget {
    if services.iter().any(|s| s == service) {
        return ContainerTarget::Managed;
    }
    match shown.into_iter().find(|c| c.service == service) {
        Some(c) => ContainerTarget::Unmanaged {
            name: c.name.clone(),
        },
        None => ContainerTarget::Unknown,
    }
}

/// How long a container is ready before its published ports are judged:
/// Docker calls one without a health check ready once it runs, and until the
/// server inside listens, Docker Desktop's proxy accepts a connection and
/// closes it, just as for a lost forward (#98).
pub(crate) const FORWARD_GRACE: Duration = Duration::from_secs(20);
/// Probes that must all find a forward closed at once, [`FORWARD_GAP`] apart.
const FORWARD_TRIES: usize = 3;
const FORWARD_GAP: Duration = Duration::from_secs(1);
/// At most one restart of a container for a lost forward this often.
const FORWARD_RESTART_EVERY: Duration = Duration::from_secs(600);

/// Running, and healthy if it has a health check.
fn is_ready(c: &ContainerView) -> bool {
    c.state == "running" && (c.health.is_empty() || c.health == "healthy")
}

/// What is known of one Compose service's port forwards (#98).
#[derive(Debug, Default, Clone)]
pub(crate) struct ForwardCheck {
    /// Since when it is ready.
    ready_since: Option<Instant>,
    /// Its forwards were judged since it became ready.
    checked: bool,
    /// When it was last restarted for a lost forward.
    restarted: Option<Instant>,
}

impl ForwardCheck {
    /// `compose ps` saw it `ready` or not; `changed`: its state or health is
    /// not what it was.
    fn observe(&mut self, ready: bool, changed: bool, now: Instant) {
        if !ready {
            self.afresh();
        } else if changed || self.ready_since.is_none() {
            self.ready_since = Some(now);
            self.checked = false;
        }
    }

    /// It starts again: judged once it is ready again, for a while.
    fn afresh(&mut self) {
        self.ready_since = None;
        self.checked = false;
    }

    /// Ready long enough for a verdict on its forwards.
    fn settled(&self, now: Instant) -> bool {
        self.ready_since
            .is_some_and(|t| now.duration_since(t) >= FORWARD_GRACE)
    }

    /// A restart for a lost forward, unless there was one lately.
    fn restart_now(&mut self, now: Instant) -> bool {
        if self
            .restarted
            .is_some_and(|t| now.duration_since(t) < FORWARD_RESTART_EVERY)
        {
            return false;
        }
        self.restarted = Some(now);
        true
    }
}

/// The published ports (`5432->127.0.0.1:5432`) whose forward is lost: each
/// of `tries` probes found it accepted and closed at once. One that answers
/// once, or waits for the client, is not lost (#98).
fn lost_forwards(ports: &[String], tries: usize) -> Vec<String> {
    let mut lost: Vec<String> = ports.to_vec();
    for i in 0..tries.max(1) {
        if i > 0 {
            if lost.is_empty() {
                break;
            }
            std::thread::sleep(FORWARD_GAP);
        }
        lost.retain(|p| {
            p.split_once("->").is_some_and(|(_, addr)| {
                devstack_compose::probe(addr) == devstack_compose::Reach::ClosedAtOnce
            })
        });
    }
    lost
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_forward_is_lost_only_when_every_probe_says_so() {
        use std::net::TcpListener;
        // Closes the first connection at once, then holds them: a server
        // that came up between two probes (#98).
        let late = TcpListener::bind("127.0.0.1:0").unwrap();
        let late_port = late.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut held = Vec::new();
            for (i, c) in late.incoming().enumerate() {
                if i > 0 {
                    held.push(c);
                }
            }
        });
        // Closes every connection at once: a lost forward.
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead.local_addr().unwrap().port();
        std::thread::spawn(move || for _c in dead.incoming() {});
        let ports = vec![
            format!("80->127.0.0.1:{late_port}"),
            format!("81->127.0.0.1:{dead_port}"),
        ];
        assert_eq!(lost_forwards(&ports, 3), vec![ports[1].clone()]);
    }

    #[test]
    fn a_forward_is_judged_once_the_container_is_ready_for_a_while() {
        let t0 = Instant::now();
        let mut f = ForwardCheck::default();
        f.observe(false, true, t0);
        assert!(!f.settled(t0 + FORWARD_GRACE), "not ready: no verdict");
        f.observe(true, true, t0);
        assert!(!f.settled(t0 + FORWARD_GRACE / 2), "just ready: wait");
        assert!(f.settled(t0 + FORWARD_GRACE));
        // Its health changed (a restart Docker reported): from the start.
        f.observe(true, true, t0 + FORWARD_GRACE);
        assert!(!f.settled(t0 + FORWARD_GRACE + FORWARD_GRACE / 2));
        // A restart from here clears it until the next `ps`.
        f.afresh();
        assert!(!f.settled(t0 + FORWARD_GRACE * 10));
    }

    #[test]
    fn a_container_is_restarted_for_a_lost_forward_once_in_a_while() {
        let t0 = Instant::now();
        let mut f = ForwardCheck::default();
        assert!(f.restart_now(t0));
        assert!(!f.restart_now(t0 + Duration::from_secs(60)));
        assert!(f.restart_now(t0 + FORWARD_RESTART_EVERY));
    }

    fn ext(json: &str) -> crate::external::ExternalInfra {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn a_lane_on_a_node_waits_for_its_groups_as_the_node_brings_them_up() {
        let order = ["db".to_string(), "app".to_string()];
        let mut f = NodeBringUp::default();
        let s = |f: &mut NodeBringUp, db: &str, app: &str| {
            f.step(
                &order,
                &ext(&format!(
                    r#"{{"groups":{{"db":{{"state":"{db}"}},"app":{{"state":"{app}"}}}}}}"#
                )),
            )
        };
        let ev = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        // Created: nothing to say, nothing done.
        assert_eq!(s(&mut f, "created", "created"), (Vec::new(), None));
        assert_eq!(
            s(&mut f, "starting", "created"),
            (ev(&[("db", "starting")]), None)
        );
        assert_eq!(s(&mut f, "starting", "created"), (Vec::new(), None), "once");
        assert_eq!(f.pending(&order).as_deref(), Some("db"));
        // `app` went from created to up between two reads: both said.
        assert_eq!(
            s(&mut f, "up", "up"),
            (
                ev(&[("db", "ready"), ("app", "starting"), ("app", "ready")]),
                Some(Ok(()))
            )
        );
        assert_eq!(f.pending(&order), None);
    }

    #[test]
    fn a_group_its_node_could_not_bring_up_fails_the_start() {
        let order = ["db".to_string(), "app".to_string()];
        let mut f = NodeBringUp::default();
        let (events, done) = f.step(
            &order,
            &ext(
                r#"{"groups":{"db":{"state":"failed","error":"container shop-db-1 is unhealthy"},
                    "app":{"state":"failed","error":"not started: compose group `db` failed"}}}"#,
            ),
        );
        assert_eq!(events[0], ("db".into(), "starting".into()));
        assert_eq!(
            events[1],
            (
                "db".into(),
                "failed: container shop-db-1 is unhealthy".into()
            )
        );
        assert!(
            !events.iter().any(|(_, m)| m.contains("not started")),
            "only the first failure is said: {events:?}"
        );
        assert_eq!(
            done,
            Some(Err(
                "compose group `db`: container shop-db-1 is unhealthy".into()
            ))
        );
    }

    #[test]
    fn an_older_nodes_file_is_up_at_once() {
        // Written after `up`, without a group's state (before #164).
        let order = ["db".to_string(), "tools".to_string()];
        let (events, done) = NodeBringUp::default().step(
            &order,
            &ext(r#"{"groups":{"db":{"project":"shop-ab12","services":{}}}}"#),
        );
        assert_eq!(done, Some(Ok(())));
        assert_eq!(events.len(), 4, "starting and ready, for each: {events:?}");
    }

    /// A container as `compose ps` reports it, through the parser.
    fn shown(line: &str, managed: bool) -> ContainerView {
        let c = devstack_compose::parse_ps(line).unwrap().remove(0);
        ContainerView {
            service: c.service,
            name: c.name,
            state: c.state,
            health: c.health,
            exit_code: c.exit_code,
            ports: Vec::new(),
            urls: Vec::new(),
            unreachable: Vec::new(),
            not_forwarded: Vec::new(),
            held: Vec::new(),
            bound: Vec::new(),
            managed,
            built: false,
        }
    }

    const BLOBS: &str = r#"{"Service":"blobs","Name":"shop-blobs","State":"running","Health":"","ExitCode":0,"Publishers":[]}"#;

    /// A supervisor of `lane` (the main tree: empty) of a stack whose
    /// `media` announces 7881 and whose `shared` `mail` 1025.
    fn rtc(
        lane: &str,
        rt: &tokio::runtime::Runtime,
    ) -> (tempfile::TempDir, std::sync::Arc<Supervisor>) {
        let stack = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.app]\nproject = \"rtc\"\nfiles = [\"c.yml\"]\nservices = [\"media\", \"mail\"]\nshared = [\"mail\"]\nannounced_ports = [\"media:7881\", \"mail:1025\"]\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("devstack.toml");
        let state = d.path().join(".devstack");
        let sup = if lane.is_empty() {
            Supervisor::new(
                stack,
                file,
                d.path().to_path_buf(),
                state,
                devstack_proc::Options::default(),
                rt.handle().clone(),
            )
        } else {
            Supervisor::new_lane(
                stack,
                file,
                d.path().to_path_buf(),
                state.join(format!("lane-{lane}")),
                devstack_proc::Options::default(),
                rt.handle().clone(),
                lane.into(),
                100,
                std::sync::Arc::new(std::sync::Mutex::new(None)),
                None,
            )
        }
        .unwrap();
        (d, sup)
    }

    /// A restart builds and recreates only a container with a `build`
    /// section that is there: one a profile skips or `down` removed is not
    /// brought up by a `restart_on` change, and `config` is not read again
    /// for it (#662).
    #[test]
    fn a_restart_rebuilds_only_a_built_container_that_is_there() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (_d, sup) = rtc("", &rt);
        assert!(!sup.rebuilds_container("app", "media"), "nothing known yet");
        sup.infra
            .lock()
            .unwrap()
            .built
            .insert(("app".into(), "media".into()));
        assert!(
            !sup.rebuilds_container("app", "media"),
            "built, but no container"
        );
        sup.infra.lock().unwrap().views = vec![InfraView {
            group: "app".into(),
            project: "rtc".into(),
            containers: vec![shown(
                r#"{"Service":"media","Name":"rtc-media-1","State":"running","Health":"","ExitCode":0,"Publishers":[]}"#,
                true,
            )],
            error: None,
        }];
        assert!(sup.rebuilds_container("app", "media"));
        assert!(!sup.rebuilds_container("app", "mail"), "not built");
    }

    /// A lane on a node knows its built containers from its agent's file
    /// (#665), and tells each restart its node carried out for it once.
    #[test]
    fn a_lane_on_a_node_knows_its_built_containers_and_their_restarts() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (d, sup) = rtc("x", &rt);
        let file = d.path().join("external-infra.json");
        let write = |restarted: &str| {
            std::fs::write(
                &file,
                format!(
                    r#"{{"groups":{{"app":{{"project":"rtc-x","state":"up","services":{{
                        "media":{{"state":"running","built":true{restarted}}},
                        "mail":{{"state":"running"}}}}}}}}}}"#
                ),
            )
            .unwrap();
        };
        write("");
        sup.refresh_external(&file);
        let built = |svc: &str| {
            sup.infra.lock().unwrap().views[0]
                .containers
                .iter()
                .find(|c| c.service == svc)
                .map(|c| c.built)
        };
        assert_eq!(built("media"), Some(true));
        assert_eq!(built("mail"), Some(false), "an older agent's: not built");
        assert!(
            sup.infra
                .lock()
                .unwrap()
                .built
                .contains(&("app".into(), "media".into()))
        );
        write(r#","restarted":{"at":3,"built":true}"#);
        sup.refresh_external(&file);
        assert_eq!(
            sup.infra.lock().unwrap().node_restarts[&("app".into(), "media".into())].at,
            3
        );

        let restart = |at, built, error: Option<&str>| crate::external::NodeRestart {
            at,
            built,
            error: error.map(str::to_string),
        };
        let key = ("app".to_string(), "media".to_string());
        let before = BTreeMap::from([(key.clone(), restart(3, true, None))]);
        assert!(
            node_restarts_told(&before, &before.clone()).is_empty(),
            "told once"
        );
        let now = BTreeMap::from([(key.clone(), restart(4, false, Some("no space left")))]);
        assert_eq!(
            node_restarts_told(&before, &now),
            vec![(
                "app".to_string(),
                "media: restart after a change failed: no space left".to_string()
            )]
        );
        let now = BTreeMap::from([(key, restart(5, true, None))]);
        assert_eq!(
            node_restarts_told(&BTreeMap::new(), &now)[0].1,
            "media: built and restarted after a change"
        );
    }

    /// #665: the agent's file may come back older than a read before (a
    /// write of the lane's file that started before the restart's ended
    /// after it), or without the restart for a moment: a restart is told
    /// once, a later one again.
    #[test]
    fn a_node_restart_is_told_once_whatever_order_the_file_comes_in() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (d, sup) = rtc("x", &rt);
        let mut events = sup.events.subscribe();
        let file = d.path().join("external-infra.json");
        let read = |at: Option<u64>| {
            let restarted = at.map_or(String::new(), |at| {
                format!(r#","restarted":{{"at":{at},"built":true}}"#)
            });
            std::fs::write(
                &file,
                format!(
                    r#"{{"groups":{{"app":{{"project":"rtc-x","state":"up","services":{{
                        "media":{{"state":"running","built":true{restarted}}}}}}}}}}}"#
                ),
            )
            .unwrap();
            sup.refresh_external(&file);
        };
        let mut told = || {
            let mut n = 0;
            while let Ok(e) = events.try_recv() {
                if let EventBody::Infra { message, .. } = e.body
                    && message.contains("restarted after a change")
                {
                    n += 1;
                }
            }
            n
        };
        read(None);
        read(Some(4));
        assert_eq!(told(), 1, "the restart");
        read(Some(3));
        read(Some(4));
        assert_eq!(told(), 0, "an older file and the newer again: nothing new");
        read(None);
        read(Some(4));
        assert_eq!(told(), 0, "a file without it for a moment: nothing new");
        read(Some(5));
        assert_eq!(told(), 1, "the next restart");
    }

    /// The limits overlay comes from the profile the tree runs with now: one
    /// a start under another profile left behind is not used, so a restart
    /// does not bring its caps back (#666).
    #[test]
    fn a_left_limits_overlay_is_not_used_without_the_profile() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (_d, sup) = rtc("", &rt);
        let file = sup.limits_overlay_file("app");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "services:\n  media:\n    cpus: 1\n").unwrap();
        let g = sup.compose_group("app");
        assert!(!g.files.contains(&file), "{:?}", g.files);
        assert!(!file.exists(), "removed");
    }

    /// #660: every Compose call and `exec` step is told the port each
    /// native service runs on in this tree, and the host the containers
    /// reach it at; on Linux the containers get that name.
    #[test]
    fn compose_is_told_where_the_trees_native_services_are() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let stack = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.app]\nproject = \"rtc\"\nfiles = [\"c.yml\"]\nservices = [\"media\"]\n[services.model-mock]\nrun = \"mock --urls http://{bind}:{port}\"\nport = 5211\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let d = tempfile::tempdir().unwrap();
        let tree = |lane: &str| {
            let file = d.path().join("devstack.toml");
            let state = d.path().join(format!(".devstack-{lane}"));
            if lane.is_empty() {
                Supervisor::new(
                    stack.clone(),
                    file,
                    d.path().to_path_buf(),
                    state,
                    devstack_proc::Options::default(),
                    rt.handle().clone(),
                )
            } else {
                Supervisor::new_lane(
                    crate::lanes::lane_stack(&stack, 100).unwrap(),
                    file,
                    d.path().to_path_buf(),
                    state,
                    devstack_proc::Options::default(),
                    rt.handle().clone(),
                    lane.into(),
                    100,
                    std::sync::Arc::new(std::sync::Mutex::new(None)),
                    None,
                )
            }
            .unwrap()
        };
        let main = tree("");
        let g = main.compose_group("app");
        assert_eq!(g.env["DEVSTACK_SERVICE_MODEL_MOCK_PORT"], "5211");
        assert_eq!(g.env["DEVSTACK_SERVICES_HOST"], "host.docker.internal");
        let hosts = |g: &devstack_compose::Group| {
            g.files
                .iter()
                .any(|f| f.to_string_lossy().ends_with("app.hosts.yml"))
        };
        // The overlay is written at the group's start from its model (on
        // Linux), for every container of it; the group's calls add it then.
        assert!(main.wants_hosts_overlay());
        assert!(!hosts(&g), "not before the group's start: {:?}", g.files);
        // A stack without a native service with a port keeps its files.
        let (_d2, plain) = rtc("", &rt);
        assert!(!plain.wants_hosts_overlay());
        let model = devstack_compose::parse_config(r#"{"services":{"media":{},"db":{}}}"#).unwrap();
        main.write_hosts_overlay_of("app", devstack_compose::host_gateway_overlay(&model))
            .unwrap();
        let g = main.compose_group("app");
        assert!(hosts(&g), "{:?}", g.files);
        let text = std::fs::read_to_string(main.hosts_overlay_file("app")).unwrap();
        assert!(text.contains("\"db\":"), "{text}");
        main.write_hosts_overlay_of("app", None).unwrap();
        assert!(!hosts(&main.compose_group("app")));

        let lane = tree("feat-x");
        let g = lane.compose_group("app");
        assert_eq!(g.env["DEVSTACK_SERVICE_MODEL_MOCK_PORT"], "5311");
        lane.write_hosts_overlay_of("app", devstack_compose::host_gateway_overlay(&model))
            .unwrap();
        assert!(hosts(&lane.compose_group("app")));
        // An `exec` step: the same, with the lane.
        let exec = lane.compose_variables();
        assert_eq!(exec["DEVSTACK_SERVICE_MODEL_MOCK_PORT"], "5311");
        assert_eq!(exec["DEVSTACK_SERVICES_HOST"], "host.docker.internal");
        assert_eq!(exec["DEVSTACK_LANE"], "feat-x");
    }

    #[test]
    fn a_moved_announced_port_is_known_by_the_files_number() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_d, sup) = rtc("feat-x", &rt);
        let g = sup.compose_group("app");
        assert_eq!(g.env["DEVSTACK_PORT_MEDIA_7881"], "7981");
        assert_eq!(g.env["DEVSTACK_PORT_MAIL_1025"], "1025", "the main tree's");
        // The lane, as `{lane}` and `{lane_suffix}` have it (ADR-0064).
        assert_eq!(g.env["DEVSTACK_LANE"], "feat-x");
        assert_eq!(g.env["DEVSTACK_LANE_SUFFIX"], "_feat-x");
        // `compose ps` of the lane: 7881 is 7981 inside and out, 7880 moved
        // on the host only.
        let c = devstack_compose::parse_ps(
            r#"{"Service":"media","Name":"rtc-feat-x-media-1","State":"running","Publishers":[
                {"URL":"127.0.0.1","TargetPort":7981,"PublishedPort":7981},
                {"URL":"127.0.0.1","TargetPort":7880,"PublishedPort":7980}]}"#
                .replace('\n', "")
                .as_str(),
        )
        .unwrap()
        .remove(0);
        let mut published = BTreeMap::new();
        let view = sup.container_view("app", c, &mut published);
        assert_eq!(
            view.ports,
            ["7881->127.0.0.1:7981", "7880->127.0.0.1:7980"],
            "the dashboard: by the files' number"
        );
        let at = |p: u16| published.get(&("app".to_string(), "media".to_string(), p));
        // `{compose.app.media.7881.port}` is 7981; `media:7981`, as an
        // environment from the variable has it, is rewritten as well.
        assert_eq!(at(7881).map(String::as_str), Some("127.0.0.1:7981"));
        assert_eq!(at(7981).map(String::as_str), Some("127.0.0.1:7981"));
        assert_eq!(at(7880).map(String::as_str), Some("127.0.0.1:7980"));
        // A shared service's port is the main tree's: not moved.
        assert_eq!(sup.files_port("app", "mail", 1125), None);
        // The main tree moves nothing.
        let (_m, main) = rtc("", &rt);
        assert_eq!(main.files_port("app", "media", 7981), None);
        let g = main.compose_group("app");
        assert_eq!(g.env["DEVSTACK_PORT_MEDIA_7881"], "7881");
        assert_eq!(g.env["DEVSTACK_LANE"], "main");
        assert_eq!(g.env["DEVSTACK_LANE_SUFFIX"], "");
    }

    #[test]
    fn a_lanes_ports_are_its_own_containers_by_their_moved_host_ports() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (_d, sup) = rtc("feat-x", &rt);
        let c = devstack_compose::parse_ps(
            r#"{"Service":"media","Name":"rtc-feat-x-media-1","State":"running","Publishers":[{"URL":"127.0.0.1","TargetPort":7981,"PublishedPort":7981,"Protocol":"tcp"},{"URL":"0.0.0.0","TargetPort":7882,"PublishedPort":7982,"Protocol":"udp"}]}"#,
        )
        .unwrap()
        .remove(0);
        let mut published = BTreeMap::new();
        let view = sup.container_view("app", c, &mut published);
        sup.infra.lock().unwrap().views = vec![InfraView {
            group: "app".into(),
            project: "rtc-feat-x".into(),
            containers: vec![view],
            error: None,
        }];
        let e = crate::ports::tree_entries(&sup.port_facts());
        type Row<'a> = (u16, &'a str, &'a str, &'a str, Option<u16>, bool);
        let got: Vec<Row> = e
            .iter()
            .map(|x| {
                (
                    x.port,
                    x.proto.as_str(),
                    x.lane.as_str(),
                    x.holder.as_deref().unwrap_or(""),
                    x.target,
                    x.listening,
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (7981, "tcp", "feat-x", "app.media", Some(7981), true),
                (7982, "udp", "feat-x", "app.media", Some(7882), true),
            ]
        );
        assert!(e.iter().all(|x| x.kind == crate::ports::PUBLISHED));
    }

    #[test]
    fn an_explicit_container_name_is_addressed_by_its_service() {
        // `container_name: shop-blobs` on service `blobs`: the view keys it
        // by the service, and so does the route.
        let view = [shown(BLOBS, true)];
        assert_eq!(view[0].service, "blobs");
        let services = ["db".to_string(), "blobs".to_string()];
        assert_eq!(
            container_target(&services, &view, "blobs"),
            ContainerTarget::Managed
        );
        assert_eq!(
            container_target(&services, &view, "shop-blobs"),
            ContainerTarget::Unknown
        );
    }

    #[test]
    fn a_container_the_group_does_not_start_is_known_but_unmanaged() {
        // The finding: the project runs `blobs` (started by hand, a profile,
        // an earlier stack file), the group's `services` do not list it. The
        // view shows it; the route used to answer a bare 404.
        let view = [shown(BLOBS, false)];
        let services = ["db".to_string()];
        assert_eq!(
            container_target(&services, &view, "blobs"),
            ContainerTarget::Unmanaged {
                name: "shop-blobs".into()
            }
        );
        assert_eq!(
            container_target(&services, &view, "db"),
            ContainerTarget::Managed
        );
        assert_eq!(
            container_target(&services, &view, "cache"),
            ContainerTarget::Unknown
        );
    }
}
