//! The stack file model, schema version 1 (ADR-0017, plan §4).
//!
//! Every table rejects unknown keys: a typo is an error, never a silently
//! ignored setting. Services, commands and Compose groups are keyed tables (no
//! anonymous list entries), so a later version can layer stack files by key.

use schemars::JsonSchema;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Stack {
    /// Schema version of this file; `1`.
    pub version: u32,
    pub stack: StackMeta,
    /// Compose projects of the infra plane, keyed by group name (ADR-0004).
    #[serde(default)]
    pub compose: BTreeMap<String, ComposeGroup>,
    /// Native processes managed by devstack, keyed by service name.
    #[serde(default)]
    pub services: BTreeMap<String, Service>,
    /// Operations users and agents can run, keyed by command name.
    #[serde(default)]
    pub commands: BTreeMap<String, Command>,
    /// Views over services, Compose services and commands (plan §4.4a). Labels,
    /// not parents: no member depends on another, a member may be in several.
    #[serde(default)]
    pub groups: BTreeMap<String, Group>,
    /// Other working trees run as lanes (plan §3.5).
    #[serde(default)]
    pub lanes: Lanes,
    /// How a tree runs for a purpose (an acceptance run, ADR-0041), chosen
    /// when it starts: `devstack up --profile <name>`.
    #[serde(default)]
    pub profiles: BTreeMap<String, Profile>,
    /// What devstack writes for the coding agents that work in the
    /// repository.
    #[serde(default)]
    pub agents: Agents,
    /// `[prepare]`: the store of what `prepare` makes, beyond one service
    /// (ADR-0065).
    #[serde(default)]
    pub prepare: PrepareSettings,
    /// Environments a pushed commit can be deployed to (`staging`,
    /// `production`), keyed by name (#701). The file says what an environment
    /// is; which target serves it and who may deploy there are the pool's,
    /// never the file's, so a public repository can carry it.
    #[serde(default)]
    pub environments: BTreeMap<String, Environment>,
    /// The profile this stack runs with, once applied ([`Stack::with_profile`]).
    #[serde(skip)]
    #[schemars(skip)]
    pub profile: Option<Active>,
}

/// `[environments.<name>]`: what runs when a commit is deployed there (#701).
/// Names and paths only: no host, no secret, no grant.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Environment {
    /// Compose project on the target. Default: the stack's name and the
    /// environment's, made a Compose project name ([`Environment::project`]).
    pub project: Option<String>,
    /// The deployment Compose files, relative to the repository, without the
    /// dev overlay: what runs is what the files describe.
    pub files: Vec<String>,
    /// Services started; empty: every service of the files.
    #[serde(default)]
    pub services: Vec<String>,
    /// Services that stay across deploys (a database, a broker): started
    /// once, never run twice. A deploy replaces every other service.
    #[serde(default)]
    pub keep: Vec<String>,
    /// `service:port`: the container port the target's reverse proxy sends
    /// the environment's address to, switched to a new deployment once it is
    /// healthy. Without it, a new deployment replaces the running containers
    /// once it is built (a short gap).
    pub entry: Option<String>,
    /// What the switch waits for, on `entry`'s port. Without it the Compose
    /// files' health checks decide.
    pub health: Option<Health>,
    /// Every deploy waits for a person's confirmation in the CLI or the
    /// dashboard; an agent cannot give it.
    #[serde(default)]
    pub confirm: bool,
    /// Globs relative to the repository: a commit that differs from the
    /// running one in a matching file (a migration) waits for a person's
    /// confirmation (as ADR-0013 holds a candidate).
    #[serde(default)]
    pub hold_if_changed: Vec<String>,
}

impl Environment {
    /// The Compose project on the target: `project`, or `<stack>-<name>` in
    /// lowercase letters, digits, `_` and `-`.
    pub fn project(&self, stack: &str, name: &str) -> String {
        if let Some(p) = &self.project {
            return p.clone();
        }
        let raw = format!("{stack}-{name}").to_ascii_lowercase();
        let p: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        p.trim_start_matches(['-', '_']).to_string()
    }

    /// `entry` as service and port; `None` when unset or malformed
    /// (validation reports that).
    pub fn entry(&self) -> Option<(&str, u16)> {
        let (svc, port) = self.entry.as_deref()?.split_once(':')?;
        Some((svc, port.parse().ok().filter(|p| *p > 0)?))
    }
}

/// `[prepare]`: the store of what `prepare` makes (ADR-0062), beyond one
/// service.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PrepareSettings {
    /// Refs whose `prepare` outputs are made ahead into the store, here and
    /// on the nodes this repository's lanes use, e.g. `["origin/main"]`
    /// (ADR-0065): devstack watches them, it never fetches.
    #[serde(default)]
    pub warm: Vec<String>,
}

/// `[agents]`: what devstack writes for the coding agents that work in the
/// repository.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Agents {
    /// The folders `devstack skills install` writes the generated skills to,
    /// relative to the stack file: `.claude/skills` (Claude Code),
    /// `.agents/skills` (Codex, Gemini CLI and most others), or both. Agents
    /// that read both find a skill twice. Not set: `.claude/skills`.
    #[serde(default)]
    pub skills: Option<Vec<String>>,
}

impl Agents {
    /// Where the generated skills are written when `skills` is not set.
    pub const DEFAULT_SKILLS: &str = ".claude/skills";

    /// The skill folders, `skills` or the default.
    pub fn skill_dirs(&self) -> Vec<String> {
        self.skills
            .clone()
            .unwrap_or_else(|| vec![Self::DEFAULT_SKILLS.to_string()])
    }
}

/// `[profiles.<name>]` (ADR-0041): an overlay that changes how the stack
/// runs, never what it is.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    /// The profiles this one builds on (#661), one name or a list, applied
    /// left to right, this profile's own keys last. Resolved when the file
    /// loads: the other keys then hold what the chain makes.
    #[serde(default, deserialize_with = "one_or_many")]
    #[schemars(with = "OneOrMany")]
    pub extends: Vec<String>,
    /// What it takes back of the `skip` it inherits: entries of a base's
    /// `skip` that start with this profile after all (#661).
    #[serde(default)]
    pub unskip: Vec<String>,
    /// What it is for, shown where profiles are offered.
    #[serde(default)]
    pub description: Option<String>,
    /// Background workers in a lane (as `--workers`); in the main tree they
    /// run anyway.
    #[serde(default)]
    pub workers: Option<bool>,
    /// `fresh`: the tree's own Compose volumes go before its containers
    /// start, so its seed jobs fill a new database.
    #[serde(default)]
    pub data: Option<DataMode>,
    /// Variables for every service and command of the tree; the usual
    /// placeholders (`{service.web.url}`, `{compose.app.db.5432}`).
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The services that start, instead of each service's own `autostart`.
    #[serde(default)]
    pub autostart: Option<Vec<String>>,
    /// What does not start with this profile (ADR-0058): a container
    /// (`compose.<group>.<service>`), every container of a group
    /// (`compose.<group>`), or a service. Still started on demand.
    #[serde(default)]
    pub skip: Vec<String>,
    /// How single services run with this profile.
    #[serde(default)]
    pub services: BTreeMap<String, ServiceProfile>,
    /// A `[commands]` entry that is the profile's purpose (the suite):
    /// `devstack up --profile <name> --run` runs it once the tree is ready.
    #[serde(default)]
    pub command: Option<String>,
    /// What a lane with this profile needs at least, over `[lanes.need]`
    /// (ADR-0049 point 5).
    #[serde(default)]
    pub need: Need,
    /// Hard limits of containers with this profile (#666), by
    /// `compose.<group>.<service>`: what a comparison under equal conditions
    /// gives each, where `need` is only a floor for placement.
    #[serde(default)]
    pub limits: BTreeMap<String, Limit>,
}

/// The least memory Docker takes as a container's limit.
const MIN_LIMIT_MEMORY: u64 = 6 << 20;

/// `[profiles.<name>.limits]` of one container (#666): Compose's
/// `deploy.resources.limits`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    /// CPU cores, above 0 (`1.5`).
    #[serde(default)]
    pub cpus: Option<f64>,
    /// Memory (`"8G"`, `"512M"`).
    #[serde(default, deserialize_with = "opt_size")]
    #[schemars(with = "Option<String>")]
    pub memory: Option<u64>,
}

/// `fresh` or `keep` (the default).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum DataMode {
    #[default]
    Keep,
    Fresh,
}

/// What a profile changes of one service: the fields that say how it runs.
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ServiceProfile {
    pub kind: Option<Kind>,
    pub build: Option<String>,
    pub output: Option<String>,
    pub run: Option<String>,
    /// What ends what `run` started outside its process tree (ADR-0059).
    pub stop: Option<String>,
    pub spa: Option<bool>,
    /// Added to the service's `forward` (ADR-0110).
    #[serde(default)]
    pub forward: BTreeMap<String, String>,
    pub cwd: Option<String>,
    pub health: Option<Health>,
    /// Added to the service's `env`, over the profile's; may hold secret
    /// references (ADR-0121).
    #[serde(default, deserialize_with = "crate::secret::env_with_secrets")]
    #[schemars(with = "BTreeMap<String, crate::secret::EnvValue>")]
    pub env: BTreeMap<String, String>,
}

/// The profile a stack runs with, applied.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Active {
    pub name: String,
    pub workers: Option<bool>,
    pub data: DataMode,
    pub env: BTreeMap<String, String>,
    pub command: Option<String>,
    /// The containers it leaves out, `(group, service)`, a skipped group's
    /// every one (ADR-0058).
    pub skip: BTreeSet<(String, String)>,
    /// Its hard limits by container, `(group, service)` (#666).
    pub limits: BTreeMap<(String, String), Limit>,
}

impl Stack {
    /// The hard limits the profile the tree runs with gives the containers
    /// of `group`, by service (#666).
    pub fn limits_of(&self, group: &str) -> BTreeMap<String, Limit> {
        self.profile
            .as_ref()
            .map(|p| {
                p.limits
                    .iter()
                    .filter(|((g, _), _)| g == group)
                    .map(|((_, s), l)| (s.clone(), *l))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The tree's start leaves container `service` of `group` out: the
    /// profile it runs with skips it (ADR-0058).
    pub fn skips(&self, group: &str, service: &str) -> bool {
        self.profile
            .as_ref()
            .is_some_and(|p| p.skip.contains(&(group.to_string(), service.to_string())))
    }

    /// The containers profile `name` leaves out, `(group, service)`: what
    /// [`Active::skip`] holds once it is applied. Entries that name nothing
    /// are left out of it ([`Self::with_profile`] reports them).
    pub fn skipped_containers(&self, name: &str) -> BTreeSet<(String, String)> {
        let mut out = BTreeSet::new();
        let Some(p) = self.profiles.get(name) else {
            return out;
        };
        for e in &p.skip {
            let Some(rest) = e.strip_prefix("compose.") else {
                continue;
            };
            let (group, one) = match rest.split_once('.') {
                Some((g, s)) => (g, Some(s)),
                None => (rest, None),
            };
            let Some(g) = self.compose.get(group) else {
                continue;
            };
            for s in &g.services {
                if one.is_none_or(|o| o == s) {
                    out.insert((group.to_string(), s.clone()));
                }
            }
        }
        out
    }

    /// The stack as profile `name` runs it (ADR-0041), checked like a stack
    /// file; the issues name the profile's keys.
    /// What a lane needs at least with `profile` (ADR-0049 point 5):
    /// `[lanes.need]`, raised by the profile's.
    pub fn lane_need(&self, profile: Option<&str>) -> Need {
        match profile.and_then(|p| self.profiles.get(p)) {
            Some(p) => self.lanes.need.max(&p.need),
            None => self.lanes.need.clone(),
        }
    }

    pub fn with_profile(&self, name: &str) -> Result<Stack, Vec<crate::Issue>> {
        let s = self.apply_profile(name)?;
        let issues = crate::validate::validate(&s);
        if issues.is_empty() {
            Ok(s)
        } else {
            Err(issues
                .into_iter()
                .map(|i| crate::Issue {
                    path: format!("profiles.{name} ({})", i.path),
                    message: i.message,
                })
                .collect())
        }
    }

    /// [`Self::with_profile`] without the check; unknown names are issues.
    /// The applied stack keeps its `profiles`, to tell what else there is.
    pub(crate) fn apply_profile(&self, name: &str) -> Result<Stack, Vec<crate::Issue>> {
        let issue = |path: String, message: String| crate::Issue { path, message };
        let Some(p) = self.profiles.get(name) else {
            let known: Vec<&str> = self.profiles.keys().map(String::as_str).collect();
            return Err(vec![issue(
                "profiles".into(),
                if known.is_empty() {
                    format!("no profile `{name}`: the stack file has none")
                } else {
                    format!("no profile `{name}` (there are {})", known.join(", "))
                },
            )]);
        };
        let mut s = self.clone();
        let mut issues = Vec::new();
        for svc in s.services.values_mut() {
            for (k, v) in &p.env {
                svc.env.insert(k.clone(), v.clone());
            }
        }
        for (n, o) in &p.services {
            let Some(svc) = s.services.get_mut(n) else {
                issues.push(issue(
                    format!("profiles.{name}.services.{n}"),
                    format!("no service `{n}` in `[services]`"),
                ));
                continue;
            };
            if let Some(k) = o.kind
                && k != svc.kind
            {
                svc.kind = k;
                // What only the old kind takes goes (a dev server's `rebuild`
                // under a `static` profile, say): the profile cannot unset a
                // key, and the stack it makes must be valid. What the profile
                // gives itself is set below.
                if k == Kind::Static {
                    svc.run = String::new();
                    svc.stop = None;
                }
                if k != Kind::Devserver {
                    svc.rebuild = None;
                    svc.restart_on.clear();
                }
                if matches!(k, Kind::Devserver | Kind::Tool) {
                    svc.build = None;
                    svc.output = None;
                }
                if k != Kind::Static {
                    svc.spa = None;
                    svc.forward.clear();
                }
                if k != Kind::Service {
                    svc.hot_reload = None;
                }
                if k != Kind::Job {
                    svc.timeout = None;
                }
                if matches!(k, Kind::Job | Kind::Tool) {
                    svc.health = None;
                    svc.proxy = None;
                }
            }
            if o.build.is_some() {
                svc.build = o.build.clone();
            }
            if o.output.is_some() {
                svc.output = o.output.clone();
            }
            if let Some(r) = &o.run {
                svc.run = r.clone();
            }
            if o.stop.is_some() {
                svc.stop = o.stop.clone();
            }
            if o.spa.is_some() {
                svc.spa = o.spa;
            }
            for (k, v) in &o.forward {
                svc.forward.insert(k.clone(), v.clone());
            }
            if o.cwd.is_some() {
                svc.cwd = o.cwd.clone();
            }
            if o.health.is_some() {
                svc.health = o.health.clone();
            }
            for (k, v) in &o.env {
                svc.env.insert(k.clone(), v.clone());
            }
        }
        if let Some(list) = &p.autostart {
            for (i, n) in list.iter().enumerate() {
                if !s.services.contains_key(n) {
                    issues.push(issue(
                        format!("profiles.{name}.autostart[{i}]"),
                        format!("no service `{n}` in `[services]`"),
                    ));
                }
            }
            for (n, svc) in s.services.iter_mut() {
                svc.autostart = list.contains(n);
            }
        }
        for (i, e) in p.skip.iter().enumerate() {
            let at = format!("profiles.{name}.skip[{i}]");
            if let Some(rest) = e.strip_prefix("compose.") {
                let (group, one) = match rest.split_once('.') {
                    Some((g, s)) => (g, Some(s)),
                    None => (rest, None),
                };
                match (self.compose.get(group), one) {
                    (None, _) => issues.push(issue(at, format!("no compose group `{group}`"))),
                    (Some(g), Some(one)) if !g.services.iter().any(|s| s == one) => {
                        issues.push(issue(
                            at,
                            format!("`{one}` is not started by compose group `{group}` (not in its `services`)"),
                        ))
                    }
                    _ => {}
                }
                continue;
            }
            match s.services.get_mut(e) {
                None => issues.push(issue(
                    at,
                    format!(
                        "no service `{e}` in `[services]` (a container is `compose.<group>.<service>`, a group `compose.<group>`)"
                    ),
                )),
                Some(_) if p.autostart.as_ref().is_some_and(|l| l.contains(e)) => {
                    issues.push(issue(
                        at,
                        format!("`{e}` is in the profile's `autostart` too: it either starts or not"),
                    ))
                }
                Some(svc) => svc.autostart = false,
            }
        }
        if let Some(c) = &p.command
            && !s.commands.contains_key(c)
        {
            issues.push(issue(
                format!("profiles.{name}.command"),
                format!("no command `{c}` in `[commands]`"),
            ));
        }
        let mut limits = BTreeMap::new();
        for (e, l) in &p.limits {
            let at = format!("profiles.{name}.limits.{e}");
            let Some((group, one)) = e.strip_prefix("compose.").and_then(|r| r.split_once('.'))
            else {
                issues.push(issue(
                    at,
                    "a limit names one container, `compose.<group>.<service>`".into(),
                ));
                continue;
            };
            match self.compose.get(group) {
                None => issues.push(issue(at, format!("no compose group `{group}`"))),
                Some(g) if !g.services.iter().any(|s| s == one) => issues.push(issue(
                    at,
                    format!(
                        "`{one}` is not started by compose group `{group}` (not in its `services`)"
                    ),
                )),
                Some(_) if l.cpus.is_none() && l.memory.is_none() => {
                    issues.push(issue(at, "names neither `cpus` nor `memory`".into()))
                }
                Some(_) if l.cpus.is_some_and(|c| !(c > 0.0 && c.is_finite())) => {
                    issues.push(issue(at, "`cpus` is a number above 0".into()))
                }
                // What Docker refuses at the start, or what the overlay's two
                // decimals would round to no limit at all.
                Some(_) if l.cpus.is_some_and(|c| c < 0.01) => {
                    issues.push(issue(at, "`cpus` is at least 0.01".into()))
                }
                Some(_) if l.memory == Some(0) => {
                    issues.push(issue(at, "`memory` is above 0".into()))
                }
                Some(_) if l.memory.is_some_and(|m| m < MIN_LIMIT_MEMORY) => {
                    issues.push(issue(at, "`memory` is at least 6M (Docker's least)".into()))
                }
                Some(_) => {
                    limits.insert((group.to_string(), one.to_string()), *l);
                }
            }
        }
        if !issues.is_empty() {
            return Err(issues);
        }
        s.profile = Some(Active {
            name: name.to_string(),
            workers: p.workers,
            data: p.data.unwrap_or_default(),
            env: p.env.clone(),
            command: p.command.clone(),
            skip: self.skipped_containers(name),
            limits,
        });
        Ok(s)
    }
}

/// Lanes: another working tree (a `git worktree`, an agent's checkout) runs the
/// stack's services beside the main one, on its own ports, with its own
/// containers (plan §3.5, ADR-0030), on this machine or a node of the pool
/// (ADR-0025).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Lanes {
    /// Each lane's services listen on their port plus this times the lane's
    /// number (1, 2, ...): with 100, `api` on 5000 is 5100 in the first lane.
    #[serde(default = "default_port_step")]
    pub port_step: u16,
    /// The image a lane runs in on another machine (ADR-0028): a Linux image
    /// with the stack's toolchains, without devstack. With `dockerfile` too,
    /// `image` wins.
    #[serde(default)]
    pub image: Option<String>,
    /// A Dockerfile in the repository the node builds the lane image from
    /// instead (ADR-0028 point 6), relative to the stack file.
    #[serde(default)]
    pub dockerfile: Option<PathBuf>,
    /// Files git ignores that a lane on another machine needs all the same
    /// (a local TLS certificate, say): globs relative to the repository,
    /// taken from the lane's worktree or, where it has none, from the main
    /// tree. Keep them narrow: they are looked for at every sync.
    #[serde(default)]
    pub sync: Vec<String>,
    /// Whom a lane on a node is shared with unless its owner says otherwise
    /// (ADR-0035): member ids or tags of the pool, `*` for every member;
    /// none (the default): nobody.
    #[serde(default)]
    pub share: Vec<String>,
    /// Whether a lane on a node keeps its data (its volumes, its mirror,
    /// its builds) when it stops, for the next start there (ADR-0038).
    /// `false`: every start there is a fresh one. The node decides how long
    /// it keeps them.
    #[serde(default = "yes")]
    pub keep_data: bool,
    /// What a lane needs at least (ADR-0049 point 5): a floor on what the
    /// pool measured or this machine estimates, never an override.
    #[serde(default)]
    pub need: Need,
}

/// Why a lane of a stack without `[lanes] image` or `dockerfile` cannot
/// run on a node of the pool (ADR-0028).
/// Why a stack whose services use secret references does not run a lane on
/// another machine (ADR-0121): the values would have to go there.
pub const SECRETS_STAY_HERE: &str = "its services use secret references, whose values do not leave this machine: its lanes run here";

pub const NO_LANE_IMAGE: &str =
    "the stack names no lane image: set `[lanes] image` or `[lanes] dockerfile`";

impl Lanes {
    /// Whether a lane can run on a node of the pool: it names the image it
    /// runs in there, or the Dockerfile the node builds it from (ADR-0028).
    pub fn names_image(&self) -> bool {
        self.image.is_some() || self.dockerfile.is_some()
    }
}

impl Default for Lanes {
    fn default() -> Self {
        Self {
            port_step: default_port_step(),
            image: None,
            dockerfile: None,
            sync: Vec::new(),
            share: Vec::new(),
            keep_data: true,
            need: Need::default(),
        }
    }
}

/// `[lanes.need]`, `[profiles.<name>.need]` (ADR-0049 point 5): what a lane
/// needs at least. Sizes are `512M`, `6G`, `25GiB`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Need {
    /// CPU cores.
    #[serde(default)]
    pub cpus: Option<f64>,
    /// Memory.
    #[serde(default, deserialize_with = "opt_size")]
    #[schemars(with = "Option<String>")]
    pub memory: Option<u64>,
    /// Disk, in all: the lane's images, its source and dependencies, its
    /// builds and its volumes.
    #[serde(default, deserialize_with = "opt_size")]
    #[schemars(with = "Option<String>")]
    pub disk: Option<u64>,
    /// GPUs: a lane in the pool goes only to a node that offers them.
    #[serde(default)]
    pub gpus: Option<GpuNeed>,
}

/// `gpus = { count = 1, memory = "16G" }`
#[derive(Debug, Clone, Default, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GpuNeed {
    /// How many; 1 if not given.
    #[serde(default = "one")]
    pub count: u32,
    /// The memory each must have, at least.
    #[serde(default, deserialize_with = "opt_size")]
    #[schemars(with = "Option<String>")]
    pub memory: Option<u64>,
}

fn one() -> u32 {
    1
}

impl Need {
    /// Each part the larger of the two.
    pub fn max(&self, o: &Need) -> Need {
        fn most<T: PartialOrd + Copy>(a: Option<T>, b: Option<T>) -> Option<T> {
            match (a, b) {
                (Some(x), Some(y)) => Some(if y > x { y } else { x }),
                (x, y) => x.or(y),
            }
        }
        Need {
            cpus: most(self.cpus, o.cpus),
            memory: most(self.memory, o.memory),
            disk: most(self.disk, o.disk),
            gpus: match (&self.gpus, &o.gpus) {
                (Some(a), Some(b)) => Some(GpuNeed {
                    count: a.count.max(b.count),
                    memory: most(a.memory, b.memory),
                }),
                (a, b) => a.clone().or_else(|| b.clone()),
            },
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Need::default()
    }
}

fn default_port_step() -> u16 {
    100
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Display name; defaults to the group's key.
    pub label: Option<String>,
    /// `<service>`, `compose.<group>.<service>` or `command.<name>`.
    pub members: Vec<String>,
    /// Sort position in the dashboard; groups without one follow alphabetically.
    pub order: Option<i32>,
}

impl Stack {
    /// The Compose service a name stands for, `(group, service)`, as the
    /// CLI takes it (#128): `<group>.<service>`, the group member's form
    /// `compose.<group>.<service>`, or a bare `<service>` that exactly one
    /// Compose group lists in its `services`. The dotted forms need the
    /// Compose group only (the container routes tell a service the group
    /// does not start). A service or group of the stack file by that name
    /// comes first: callers look for those before.
    pub fn compose_service(&self, name: &str) -> Option<(String, String)> {
        let dotted = name.strip_prefix("compose.").unwrap_or(name);
        if let Some((group, service)) = dotted.split_once('.') {
            return (!service.is_empty()
                && !service.contains('.')
                && self.compose.contains_key(group))
            .then(|| (group.to_string(), service.to_string()));
        }
        if name.starts_with("compose.") {
            return None;
        }
        let mut groups = self
            .compose
            .iter()
            .filter(|(_, g)| g.services.iter().any(|s| s == name));
        let (group, _) = groups.next()?;
        groups
            .next()
            .is_none()
            .then(|| (group.clone(), name.to_string()))
    }

    /// The Compose services group `group` has as members
    /// (`compose.<group>.<service>`), in member order.
    pub fn group_containers(&self, group: &str) -> Vec<(String, String)> {
        self.groups
            .get(group)
            .map(|g| {
                g.parsed_members()
                    .into_iter()
                    .filter_map(|m| match m {
                        Ok(Member::ComposeService { group, service }) => {
                            Some((group.to_string(), service.to_string()))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// A group member, resolved from its string form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Member<'a> {
    Service(&'a str),
    ComposeService { group: &'a str, service: &'a str },
    Command(&'a str),
}

impl Group {
    /// Parse every member; `Err` carries the members that are not well-formed.
    pub fn parsed_members(&self) -> Vec<Result<Member<'_>, &str>> {
        self.members
            .iter()
            .map(|m| {
                if let Some(rest) = m.strip_prefix("compose.") {
                    match rest.split_once('.') {
                        Some((g, s)) if !g.is_empty() && !s.is_empty() && !s.contains('.') => {
                            Ok(Member::ComposeService {
                                group: g,
                                service: s,
                            })
                        }
                        _ => Err(m.as_str()),
                    }
                } else if let Some(c) = m.strip_prefix("command.") {
                    if c.is_empty() {
                        Err(m.as_str())
                    } else {
                        Ok(Member::Command(c))
                    }
                } else if m.is_empty() || m.contains('.') {
                    Err(m.as_str())
                } else {
                    Ok(Member::Service(m))
                }
            })
            .collect()
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StackMeta {
    /// Display name; also the prefix of the daemon's state.
    pub name: String,
    /// Oldest devstack that can run this file, e.g. `"0.1.0"`. Checked before
    /// anything else, so an old devstack asks to be updated instead of failing
    /// on a key it does not know.
    pub requires: Option<String>,
    /// The devstack this file was last brought up to date with (what changed
    /// read, the file held against its reference), e.g. `"0.20.0"`. While it
    /// names an older one than is installed, the dashboard offers a coding
    /// agent the upgrade. Not the agent skills' version: those are refreshed
    /// on their own.
    pub reviewed: Option<String>,
    /// Env files read for `${VAR}` in every service and command, relative to the
    /// repository; missing files are skipped. A service's Compose group files and
    /// the process environment win over them.
    #[serde(default)]
    pub env_files: Vec<String>,
    /// The provider of a secret reference that names none (ADR-0121):
    /// `keychain` (the default), `env` or `exec:<name>`.
    pub secrets: Option<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComposeGroup {
    /// Compose project name. Fixed, never derived from a path.
    pub project: String,
    /// Deployment Compose files first, then the dev overlay.
    pub files: Vec<String>,
    /// Env files; later files win.
    #[serde(default)]
    pub env_files: Vec<String>,
    /// External networks created before `up`.
    #[serde(default)]
    pub networks: Vec<String>,
    /// Services started (`--no-deps`); every other service of the files stays down.
    pub services: Vec<String>,
    /// Of `services`, those a lane uses from the main tree instead of
    /// starting its own (ADR-0030): only for what holds nothing that belongs
    /// to one lane (a telemetry dashboard, a fake SMTP server). Reached by
    /// their published ports; containers of a lane do not see them by name.
    #[serde(default)]
    pub shared: Vec<String>,
    /// Of `services`, those whose published TCP ports are devstack's in the
    /// main tree (ADR-0048): held with a forward on the fixed port, which
    /// `promote --lane` points at the lane's. For what the developer reaches
    /// directly from the host (a UI, the API the browser calls).
    #[serde(default)]
    pub main_ports: Vec<String>,
    /// Groups that must be healthy first.
    #[serde(default)]
    pub after: Vec<String>,
    /// Per started service: paths whose change restarts that container.
    #[serde(default)]
    pub restart_on: BTreeMap<String, Vec<String>>,
    /// Per started service: the address the dashboard links to, e.g.
    /// `https://localhost:9443/ui`; `""` for no link (a database). Without an
    /// entry every published port links to `http://localhost:<port>`.
    #[serde(default)]
    pub urls: BTreeMap<String, String>,
    /// Of `services`, ports whose number the server tells its clients
    /// (ADR-0057): `"media:7881"` (TCP), `"media:7882/udp"`, each published
    /// 1:1 on a fixed port in the Compose files (`7881:7881`). A lane moves
    /// them inside the container too, and every `docker compose` call (and
    /// every `exec` step) gets `DEVSTACK_PORT_<SERVICE>_<PORT>` with the
    /// number clients reach in this tree.
    #[serde(default)]
    pub announced_ports: Vec<String>,
}

/// An entry of `[compose.<group>] announced_ports` (ADR-0057).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AnnouncedPort {
    pub service: String,
    /// The port as the Compose files have it, inside and outside.
    pub port: u16,
    pub udp: bool,
}

impl AnnouncedPort {
    /// `service:port` or `service:port/udp`; why not otherwise.
    pub fn parse(s: &str) -> Result<Self, String> {
        let shape = || format!("`{s}`: an entry is `service:port`, or `service:port/udp`");
        let (service, rest) = s.split_once(':').ok_or_else(shape)?;
        let (port, udp) = match rest.split_once('/') {
            None => (rest, false),
            Some((p, "udp")) => (p, true),
            Some(_) => return Err(shape()),
        };
        if service.is_empty() {
            return Err(shape());
        }
        if port.contains('-') {
            return Err(format!("`{s}`: a port range cannot be announced"));
        }
        let port: u16 = port
            .parse()
            .ok()
            .filter(|p| *p != 0)
            .ok_or_else(|| format!("`{s}`: `{port}` is no port"))?;
        Ok(Self {
            service: service.to_string(),
            port,
            udp,
        })
    }

    /// The variable Compose is told the port's number in:
    /// `DEVSTACK_PORT_<SERVICE>_<PORT>`, the service upper-cased with `-`
    /// (and anything else a variable name cannot have) as `_`, the port as
    /// the files have it. TCP and UDP of one number share it.
    pub fn variable(&self) -> String {
        format!(
            "{PORT_VARIABLE_PREFIX}{}_{}",
            variable_part(&self.service),
            self.port
        )
    }
}

/// A name as part of a variable's: upper-cased, anything a variable name
/// cannot have (`-`, `.`) as `_`.
fn variable_part(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// `s` has the placeholder `{bind}` (not the literal text `{{bind}}`).
pub fn takes_bind(s: &str) -> bool {
    use crate::interpolate::{Placeholder, parse, placeholders};
    parse(s).is_ok_and(|segs| {
        placeholders(&segs)
            .iter()
            .any(|p| matches!(p, Placeholder::Bind))
    })
}

/// What every variable of an announced port starts with (ADR-0057):
/// devstack's own.
pub const PORT_VARIABLE_PREFIX: &str = "DEVSTACK_PORT_";

/// What the variable of a native service's port starts with (#660):
/// `DEVSTACK_SERVICE_<NAME>_PORT`.
pub const SERVICE_VARIABLE_PREFIX: &str = "DEVSTACK_SERVICE_";

/// The host under which the containers of a tree reach its native services
/// (#660): `host.docker.internal` on this machine, the lane container's
/// name on a pool node.
pub const SERVICES_HOST_VARIABLE: &str = "DEVSTACK_SERVICES_HOST";

/// [`SERVICES_HOST_VARIABLE`] on a developer's machine: Docker Desktop
/// knows the name, devstack's overlay adds it on Linux.
pub const LOCAL_SERVICES_HOST: &str = "host.docker.internal";

/// The variable a `docker compose` call and an `exec` step are told native
/// service `name`'s port in (#660): `DEVSTACK_SERVICE_<NAME>_PORT`, by the
/// rules of `DEVSTACK_PORT_*`.
pub fn service_variable(name: &str) -> String {
    format!("{SERVICE_VARIABLE_PREFIX}{}_PORT", variable_part(name))
}

/// What every `docker compose` call and every `exec` step of a tree gets
/// for its native services (#660): `DEVSTACK_SERVICE_<NAME>_PORT` of each
/// service with a port, moved by `offset` (0 when `services` holds the
/// tree's ports already), and `DEVSTACK_SERVICES_HOST` = `host`. A port
/// moved beyond 65535 is left out: the tree refuses to start with it.
pub fn native_variables(
    services: &BTreeMap<String, Service>,
    offset: u16,
    host: &str,
) -> BTreeMap<String, String> {
    let mut env: BTreeMap<String, String> = services
        .iter()
        .filter_map(|(n, s)| {
            Some((
                service_variable(n),
                s.port?.checked_add(offset)?.to_string(),
            ))
        })
        .collect();
    env.insert(SERVICES_HOST_VARIABLE.to_string(), host.to_string());
    env
}

/// The lane a `docker compose` call of a group runs for (ADR-0064): `main`
/// in the main tree, as a native process's `DEVSTACK_LANE`.
pub const LANE_VARIABLE: &str = "DEVSTACK_LANE";

/// The lane's suffix for a `docker compose` call (ADR-0064): empty in the
/// main tree, `_<lane>` in a lane, as `{lane_suffix}` is for a native
/// service.
pub const LANE_SUFFIX_VARIABLE: &str = "DEVSTACK_LANE_SUFFIX";

/// `DEVSTACK_LANE` and `DEVSTACK_LANE_SUFFIX` of the tree `lane` (empty or
/// `main`: the main tree), which every `docker compose` call of a group gets
/// (ADR-0064), so a Compose file can keep apart what a browser shares
/// between trees (`app_refresh${DEVSTACK_LANE_SUFFIX:-}`).
pub fn lane_variables(lane: &str) -> BTreeMap<String, String> {
    let (name, suffix) = match lane {
        "" | "main" => ("main".to_string(), String::new()),
        l => (l.to_string(), format!("_{l}")),
    };
    BTreeMap::from([
        (LANE_VARIABLE.to_string(), name),
        (LANE_SUFFIX_VARIABLE.to_string(), suffix),
    ])
}

impl ComposeGroup {
    /// `announced_ports`, each that parses (`devstack check` rejects the rest).
    pub fn announced(&self) -> Vec<AnnouncedPort> {
        self.announced_ports
            .iter()
            .filter_map(|s| AnnouncedPort::parse(s).ok())
            .collect()
    }

    /// The `DEVSTACK_PORT_*` variables of a tree whose ports are moved by
    /// `offset` (0 in the main tree): each announced port's number, moved
    /// unless its service is in `fixed` (a lane's `shared` services, which
    /// the main tree runs). A port moved beyond 65535 is left out: the
    /// lane's overlay refuses it.
    pub fn port_variables(&self, offset: u16, fixed: &[String]) -> BTreeMap<String, String> {
        self.announced()
            .into_iter()
            .filter_map(|a| {
                let by = if fixed.contains(&a.service) {
                    0
                } else {
                    offset
                };
                Some((a.variable(), a.port.checked_add(by)?.to_string()))
            })
            .collect()
    }

    /// Everything a `docker compose` call of the group gets in the tree
    /// `lane` (empty: the main tree) whose ports `offset` moves: the
    /// [`Self::port_variables`] (ADR-0057) and the [`lane_variables`]
    /// (ADR-0064).
    pub fn variables(&self, lane: &str, offset: u16, fixed: &[String]) -> BTreeMap<String, String> {
        let mut env = self.port_variables(offset, fixed);
        env.extend(lane_variables(lane));
        env
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Long-running, built into an artifact, health-checked.
    #[default]
    Service,
    /// Runs to completion before its dependants start (e.g. a schema migrator).
    Job,
    /// Builds and serves in one process (a hot-reloading dev server).
    Devserver,
    /// Long-running and interactive, no health check (e.g. a test UI).
    Tool,
    /// A frontend's production bundle, built into an artifact and served as
    /// files by devstack (plan §3.4): for end-to-end runs on a pinned build.
    Static,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Windows,
    Linux,
    Macos,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::Macos
        } else {
            Platform::Linux
        }
    }
}

/// A dev server's rebuilds, read from its output (ADR-0042).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum Rebuild {
    /// `auto`, `none`, or a known tool: `angular`, `vite`, `webpack`,
    /// `next`, `dotnet-watch`, `tsc`.
    Named(String),
    /// The tool's own lines, as regular expressions.
    Lines(RebuildLines),
}

/// A tool's lines for a rebuild (ADR-0042 point 3).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RebuildLines {
    /// A rebuild starts; optional (some tools say only when one is done).
    #[serde(default)]
    pub start: Option<String>,
    /// A rebuild is done; a capture group `ms` or `s` gives its time.
    pub ok: String,
    /// A rebuild failed.
    pub failed: String,
}

/// The tools [`Rebuild::Named`] knows, besides `auto` and `none`.
pub const REBUILD_TOOLS: &[&str] = &["angular", "vite", "webpack", "next", "dotnet-watch", "tsc"];

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Service {
    #[serde(default)]
    pub kind: Kind,
    /// Command run in the lane's snapshot with the normal output directories (ADR-0002).
    pub build: Option<String>,
    /// Directory, relative to the repository, copied into the artifact after a successful build.
    pub output: Option<String>,
    /// Command that starts the service (not for `kind = "static"`: devstack
    /// serves the artifact itself).
    #[serde(default)]
    pub run: String,
    /// Command run whenever an instance ends, before the graceful signal
    /// (ADR-0059): for what `run` started outside its process tree, a
    /// container (`docker rm -f api{lane_suffix}-{port}`). The instance's
    /// placeholders, as `run`; at most 30 s; a failure does not hold up the
    /// stop.
    pub stop: Option<String>,
    /// `kind = "static"`: answer paths without a file extension with
    /// `index.html` (client-side routes of a single-page app). Default `true`.
    pub spa: Option<bool>,
    /// `kind = "static"`: requests below a path prefix go to another server,
    /// as a reverse proxy in front of the bundle would send them (ADR-0110):
    /// `{ "/api" = "{service.api.url}" }`. The longest prefix wins, at a
    /// segment boundary; the path goes on unchanged; a target is an origin
    /// (`http://host:port`).
    #[serde(default)]
    pub forward: BTreeMap<String, String>,
    /// Working directory relative to the repository.
    pub cwd: Option<String>,
    /// Paths whose change starts a candidate build (ADR-0003).
    #[serde(default)]
    pub watch: Vec<String>,
    /// Paths whose change restarts a dev server.
    #[serde(default)]
    pub restart_on: Vec<String>,
    /// How devstack reads a dev server's rebuilds from its output
    /// (ADR-0042): absent or `"auto"`, the tool recognised from its lines;
    /// a known tool by name; `"none"`; or its own lines.
    #[serde(default)]
    pub rebuild: Option<Rebuild>,
    /// Fixed port of the main slot.
    pub port: Option<u16>,
    pub health: Option<Health>,
    /// Services, or `compose.<group>.<service>`, that must be ready first.
    #[serde(default)]
    pub after: Vec<String>,
    /// `false`: started on demand only.
    #[serde(default = "yes")]
    pub autostart: bool,
    /// Restrict to these platforms; empty = all.
    #[serde(default)]
    pub platforms: Vec<Platform>,
    /// `true`: runs once per machine, in the main working tree only, never in
    /// a lane (ADR-0024, ADR-0080). For a tray app or something that holds a
    /// global lock; the main tree's instance serves every lane and keeps its
    /// workers while a lane holds the main slot. Read through
    /// [`Service::singleton`].
    #[serde(default)]
    pub singleton: bool,
    /// `lanes = false`: the spelling of `singleton = true` before 0.33.0
    /// (deprecated, `compat::DEPRECATED`).
    #[serde(default = "yes", rename = "lanes")]
    pub legacy_lanes: bool,
    /// Compose service whose environment is the base (ADR-0014).
    pub compose: Option<ComposeRef>,
    /// Compose services whose `name:port` is rewritten to the published host
    /// address (ADR-0014): `<service>` in the service's own group, or
    /// `<group>.<service>` in another one.
    #[serde(default)]
    pub rewrite_hosts: Vec<String>,
    /// Environment; wins over the Compose environment. A value may be a
    /// secret reference, `{ secret = "<path>", provider? = "<name>" }`
    /// (ADR-0121), held as its marker (`secret::SecretRef`).
    #[serde(default, deserialize_with = "crate::secret::env_with_secrets")]
    #[schemars(with = "BTreeMap<String, crate::secret::EnvValue>")]
    pub env: BTreeMap<String, String>,
    /// Worker switches (ADR-0008).
    pub workers: Option<Workers>,
    /// Directories created before start.
    #[serde(default)]
    pub ensure_dirs: Vec<String>,
    pub promote: Option<Promote>,
    /// Serve the fixed port through devstack's proxy (ADR-0010): instances run
    /// on internal ports and a new one takes over without dropped requests.
    /// Default on for long-running services with a port; `false` restarts in
    /// place on the fixed port. For a dev server: its fixed port forwarded
    /// to its instance (ADR-0043), default on where `run` takes `{port}`.
    pub proxy: Option<bool>,
    /// The command for hot-reload mode (plan §3.4a): `devstack hot-reload
    /// <service> on` runs it from the source tree instead of the build, until
    /// switched off. Built services only.
    pub hot_reload: Option<HotReload>,
    /// Installs what a copy of the source lacks (plan §3.5): a snapshot holds
    /// tracked and untracked non-ignored files only, so `node_modules` and the
    /// like are not in it. Runs in the snapshot before the service is built
    /// there, and in a lane's copy before the service starts from it.
    pub prepare: Option<Prepare>,
    /// `kind = "job"`: how long it may run before it counts as failed and is
    /// stopped, e.g. `"10m"`. Default 30 minutes.
    #[schemars(with = "Option<String>")]
    #[serde(default, deserialize_with = "opt_duration")]
    pub timeout: Option<Duration>,
    /// `false`: the dashboard and `devstack tunnel` offer no public link to
    /// it (a Cloudflare Quick Tunnel to its fixed port). Default: offered
    /// for every service with a `port`; a link is only ever opened by
    /// hand, never by the stack file.
    pub tunnel: Option<bool>,
    /// The dashboard link of an instance, where the bare port is not enough
    /// (a token or path printed at start, ADR-0101): read from its output.
    pub link: Option<Link>,
    /// `true`: the dashboard shows the service as a shortcut card of its own,
    /// above the groups and the pins, with a button that opens its link.
    /// Several services may have one; they list by name, as `services` does.
    /// It changes the view only: the service starts and stops as before.
    pub shortcut: Option<bool>,
}

/// `link` of a service: where its dashboard link comes from (ADR-0101).
#[derive(Debug, Clone, PartialEq, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Link {
    /// A regular expression over the instance's output lines; the first
    /// capture group of the first match is the link (`http://` or
    /// `https://`). Until it matches, the link is the plain port.
    pub from_log: String,
}

/// `prepare` of a service: a command run in a copy of the source.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Prepare {
    /// Command, e.g. `npm ci`.
    pub run: String,
    /// Working directory relative to the repository; the service's `cwd` by default.
    pub cwd: Option<String>,
    /// Files whose change runs it again, e.g. `["web/package-lock.json"]`;
    /// empty: once per copy.
    #[serde(default)]
    pub inputs: Vec<String>,
    /// Directories it installs that a lane's worktree gets linked to, e.g.
    /// `["web/node_modules"]` (ADR-0044): the worktree's git hooks and
    /// editor find them there. Relative to the repository; only where the
    /// worktree has nothing of that name, and removed when the lane stops.
    /// With `outputs`, each is one of them or inside one.
    #[serde(default)]
    pub link: Vec<String>,
    /// Directories it makes, e.g. `["web/node_modules"]` (ADR-0062): kept
    /// in the machine's store under the key of the inputs, and copied into
    /// the next copy with the same key instead of running it again.
    /// Relative to the repository; empty: no store.
    #[serde(default)]
    pub outputs: Vec<String>,
    /// A command whose output is part of the store's key, e.g.
    /// `node --version` (ADR-0062): a toolchain update makes a new entry.
    /// Needs `outputs`.
    pub version: Option<String>,
}

/// Hot-reload mode of a built service: the toolchain's own watcher, from
/// the source tree, behind the same port (plan §3.4a).
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HotReload {
    /// Command started instead of `run`, e.g. `dotnet watch run --non-interactive`.
    pub run: String,
    /// Working directory relative to the repository; the service's `cwd` by default.
    pub cwd: Option<String>,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Health {
    /// Path of an HTTP health endpoint on the service's port.
    pub http: String,
    /// How long to wait for the service to become healthy, e.g. `60s`.
    #[schemars(with = "String")]
    #[serde(deserialize_with = "duration")]
    pub timeout: Duration,
    /// Accept a self-signed certificate (dev servers with HTTPS).
    #[serde(default)]
    pub insecure_tls: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComposeRef {
    pub group: String,
    pub service: String,
    /// `false`: the Compose service is a reference only. Its environment is not
    /// taken over (it describes a deployment, not this service, ADR-0014), and
    /// `devstack check --compose` lists its variables the stack file does not
    /// set, so a new one is noticed instead of silently missing.
    #[serde(default = "yes")]
    pub inherit: bool,
    /// With `inherit = false`: variables left out on purpose (globs, `*`).
    #[serde(default)]
    pub ignore: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Workers {
    /// Variables that switch the service's background workers; `{is_main}` resolves per slot.
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Promote {
    /// Promote automatically after a healthy candidate (default true).
    #[serde(default = "yes")]
    pub auto: bool,
    /// A candidate that changed one of these paths waits for an explicit promote (ADR-0013).
    #[serde(default)]
    pub hold_if_changed: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub description: String,
    /// Confirmation text; the command does not run unless it is acknowledged.
    pub confirm: Option<String>,
    /// Services that must be healthy for the command to be enabled.
    #[serde(default)]
    pub requires: Vec<String>,
    pub steps: Vec<Step>,
}

/// One step of a command. Exactly one action key is set; see [`Step::action`].
#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Shell command line.
    pub exec: Option<String>,
    /// Working directory of `exec`, relative to the repository.
    pub cwd: Option<String>,
    /// `METHOD url`, e.g. `POST {service.api.url}/seed`.
    pub http: Option<String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    /// Request body of an `http` step (placeholders and `${VAR}` expanded).
    pub body: Option<String>,
    #[schemars(with = "Option<String>")]
    #[serde(default, deserialize_with = "opt_duration")]
    pub timeout: Option<Duration>,
    pub start: Option<String>,
    pub stop: Option<String>,
    pub restart: Option<String>,
    /// Run a `job` service to completion.
    pub run: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepAction<'a> {
    Exec {
        command: &'a str,
        cwd: Option<&'a str>,
    },
    Http {
        method: &'a str,
        url: &'a str,
    },
    Start(&'a str),
    Stop(&'a str),
    Restart(&'a str),
    Run(&'a str),
}

impl Step {
    /// The step's single action, or the names of all action keys that were set
    /// when that is not exactly one.
    pub fn action(&self) -> Result<StepAction<'_>, Vec<&'static str>> {
        let mut set: Vec<&'static str> = Vec::new();
        let mut action = None;
        if let Some(c) = &self.exec {
            set.push("exec");
            action = Some(StepAction::Exec {
                command: c,
                cwd: self.cwd.as_deref(),
            });
        }
        if let Some(h) = &self.http {
            set.push("http");
            let (method, url) = h.trim().split_once(char::is_whitespace).unwrap_or(("", h));
            action = Some(StepAction::Http {
                method,
                url: url.trim(),
            });
        }
        if let Some(v) = &self.start {
            set.push("start");
            action = Some(StepAction::Start(v));
        }
        if let Some(v) = &self.stop {
            set.push("stop");
            action = Some(StepAction::Stop(v));
        }
        if let Some(v) = &self.restart {
            set.push("restart");
            action = Some(StepAction::Restart(v));
        }
        if let Some(v) = &self.run {
            set.push("run");
            action = Some(StepAction::Run(v));
        }
        match (set.len(), action) {
            (1, Some(a)) => Ok(a),
            _ => Err(set),
        }
    }
}

// ------------------------------------------------------------------ sizes

/// `512M`, `6G`, `6GiB`, `1.5T`; `k`/`M`/`G`/`T` with or without `B`/`iB`
/// are powers of 1024; a bare number is bytes.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let split = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let (num, unit) = t.split_at(split);
    let bad = || format!("invalid size `{s}` (expected e.g. `512M`, `6G`, `25GiB`)");
    let n: f64 = num.parse().map_err(|_| bad())?;
    let unit = unit.trim().to_ascii_lowercase();
    let unit = unit
        .strip_suffix("ib")
        .or_else(|| unit.strip_suffix('b'))
        .unwrap_or(&unit);
    let factor: u64 = match unit {
        "" => 1,
        "k" => 1 << 10,
        "m" => 1 << 20,
        "g" => 1 << 30,
        "t" => 1 << 40,
        _ => return Err(bad()),
    };
    let v = n * factor as f64;
    if !v.is_finite() || v < 0.0 || v > u64::MAX as f64 {
        return Err(bad());
    }
    Ok(v as u64)
}

fn opt_size<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Size {
        Text(String),
        Bytes(u64),
    }
    Ok(match Option::<Size>::deserialize(d)? {
        None => None,
        Some(Size::Bytes(b)) => Some(b),
        Some(Size::Text(t)) => Some(parse_size(&t).map_err(serde::de::Error::custom)?),
    })
}

/// One name or a list of them (`extends = "base"`, `extends = ["a", "b"]`).
#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

fn one_or_many<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    Ok(match OneOrMany::deserialize(d)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
    })
}

// ------------------------------------------------------------------ durations

/// `500ms`, `30s`, `5m`, `1h`; a bare number is seconds.
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: u64 = num
        .parse()
        .map_err(|_| format!("invalid duration `{s}` (expected e.g. `30s`, `5m`, `500ms`)"))?;
    let too_long = || format!("duration `{s}` is too long");
    let d = match unit.trim() {
        "ms" => Duration::from_millis(n),
        "" | "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n.checked_mul(60).ok_or_else(too_long)?),
        "h" => Duration::from_secs(n.checked_mul(3600).ok_or_else(too_long)?),
        other => {
            return Err(format!(
                "invalid duration unit `{other}` in `{s}` (use ms, s, m or h)"
            ));
        }
    };
    Ok(d)
}

fn duration<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    let s = String::deserialize(d)?;
    parse_duration(&s).map_err(serde::de::Error::custom)
}

fn opt_duration<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Duration>, D::Error> {
    let s = Option::<String>::deserialize(d)?;
    s.map(|s| parse_duration(&s).map_err(serde::de::Error::custom))
        .transpose()
}

impl Service {
    /// Runs once per machine, in the main working tree only (`singleton =
    /// true`, or the older `lanes = false`).
    pub fn singleton(&self) -> bool {
        self.singleton || !self.legacy_lanes
    }

    /// `https` when the health check speaks TLS (a dev server with a
    /// certificate), otherwise `http`: how a browser or a command reaches the
    /// service on its fixed port.
    pub fn scheme(&self) -> &'static str {
        if self.health.as_ref().is_some_and(|h| h.insecure_tls) {
            "https"
        } else {
            "http"
        }
    }

    /// Behind devstack's proxy (ADR-0010).
    pub fn proxied(&self) -> bool {
        matches!(self.kind, Kind::Service | Kind::Static)
            && self.port.is_some()
            && self.proxy.unwrap_or(true)
    }

    /// A dev server whose fixed port devstack holds and forwards to its
    /// instance (ADR-0043): one with a `port` whose `run` takes `{port}`,
    /// unless `proxy = false`.
    pub fn fronted(&self) -> bool {
        self.kind == Kind::Devserver
            && self.port.is_some()
            && self.proxy.unwrap_or(true)
            && self.run_takes_port()
    }

    /// The service listens where the containers of its tree reach it: its
    /// `run`, `stop`, `env` or worker switches take `{bind}` (#660). Its
    /// fixed port is then held on that address too.
    pub fn takes_bind(&self) -> bool {
        std::iter::once(&self.run)
            .chain(&self.stop)
            .chain(self.env.values())
            .chain(self.workers.iter().flat_map(|w| w.env.values()))
            .any(|s| takes_bind(s))
    }

    /// `run` has the placeholder `{port}` (not the literal text `{{port}}`).
    pub fn run_takes_port(&self) -> bool {
        use crate::interpolate::{Placeholder, parse, placeholders};
        parse(&self.run).is_ok_and(|segs| {
            placeholders(&segs)
                .iter()
                .any(|p| matches!(p, Placeholder::Port))
        })
    }
}
