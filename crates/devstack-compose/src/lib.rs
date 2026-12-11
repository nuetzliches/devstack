//! The infra plane (ADR-0004): devstack drives the project's own Compose files
//! and never manages containers itself. Every call names the project and the
//! files explicitly; `up` starts exactly the selected services with
//! `--no-deps`, ordering is devstack's job.
//!
//! Formats verified against Docker Compose v5.6: `config --format json` gives
//! `published` as a string and omits it for dynamically assigned ports;
//! `ps --format json` prints one JSON object per line, with `Publishers`.

pub mod engine;
use devstack_config::model::{AnnouncedPort, ComposeGroup, Limit};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum ComposeError {
    #[error("cannot run `{program}`: {source} (is Docker installed and on PATH?)")]
    Spawn {
        program: String,
        source: std::io::Error,
    },
    #[error("`{command}` failed ({status}):\n{output}")]
    Failed {
        command: String,
        status: String,
        output: String,
    },
    #[error("`{command}` did not finish within {secs} s (is Docker answering?)")]
    Timeout { command: String, secs: u64 },
    #[error("cannot read the output of `{command}`: {message}")]
    Parse { command: String, message: String },
    /// Ended by its caller before it finished ([`output_until`]).
    #[error("`{command}` was ended: the lane stops or starts afresh")]
    Stopped { command: String },
    /// `down --volumes` ended, but volumes of the project are still there.
    #[error(
        "the volumes of `{project}` are still there ({volumes}): a container that is not the project's uses them; remove it, then try again"
    )]
    VolumesLeft { project: String, volumes: String },
}

pub type Result<T> = std::result::Result<T, ComposeError>;

/// One Compose group of the stack file, with paths resolved against the repository.
#[derive(Debug, Clone)]
pub struct Group {
    pub name: String,
    pub project: String,
    pub files: Vec<PathBuf>,
    pub env_files: Vec<PathBuf>,
    pub networks: Vec<String>,
    pub services: Vec<String>,
    /// Working directory for every call: the repository root.
    pub dir: PathBuf,
    /// Set for every call of the group, over an env file's value: the
    /// `DEVSTACK_PORT_*` of its announced ports as this tree runs them
    /// (ADR-0057), and `DEVSTACK_LANE` / `DEVSTACK_LANE_SUFFIX` of the tree
    /// (ADR-0064).
    pub env: BTreeMap<String, String>,
}

impl Group {
    /// Whether `up` starts `service` of the group's files: one its
    /// `services` names, or any when it names none (`up` runs `--no-deps`).
    /// Only its host ports are the group's (#641).
    pub fn starts(&self, service: &str) -> bool {
        self.services.is_empty() || self.services.iter().any(|s| s == service)
    }

    /// The group as the main tree runs it: its announced ports' variables
    /// are the files' ports, its lane is `main`.
    pub fn from_config(name: &str, g: &ComposeGroup, repo: &Path) -> Self {
        Self {
            name: name.into(),
            project: g.project.clone(),
            files: g.files.iter().map(|f| repo.join(f)).collect(),
            env_files: g.env_files.iter().map(|f| repo.join(f)).collect(),
            networks: g.networks.clone(),
            services: g.services.clone(),
            dir: repo.to_path_buf(),
            env: g.variables("", 0, &[]),
        }
    }

    /// `compose -p <project> -f … --env-file …` (env files that do not exist are skipped,
    /// so an untracked `.env` may be absent).
    pub fn base_args(&self) -> Vec<OsString> {
        let mut a: Vec<OsString> = vec!["compose".into(), "-p".into(), self.project.clone().into()];
        for f in &self.files {
            a.push("-f".into());
            a.push(f.into());
        }
        for e in self.env_files.iter().filter(|e| e.exists()) {
            a.push("--env-file".into());
            a.push(e.into());
        }
        a
    }
}

// ------------------------------------------------------------------- models

/// A field Compose may write as JSON `null` (it serialises empty Go slices
/// and maps that way): read as its default.
fn nullable<'de, D, T>(d: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// The parts of `docker compose config --format json` devstack reads.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct Model {
    #[serde(default, deserialize_with = "nullable")]
    pub services: BTreeMap<String, ServiceModel>,
    #[serde(default, deserialize_with = "nullable")]
    pub networks: BTreeMap<String, Option<NamedModel>>,
    #[serde(default, deserialize_with = "nullable")]
    pub volumes: BTreeMap<String, Option<NamedModel>>,
    /// Top-level secrets and configs: one from a `file` is a bind mount.
    #[serde(default, deserialize_with = "nullable")]
    pub secrets: BTreeMap<String, Option<FileModel>>,
    #[serde(default, deserialize_with = "nullable")]
    pub configs: BTreeMap<String, Option<FileModel>>,
}

/// A top-level network or volume: what decides whether two Compose projects
/// share it, and what a node checks before it runs a lane's (ADR-0033).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct NamedModel {
    pub name: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub external: bool,
    pub driver: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub driver_opts: BTreeMap<String, serde_json::Value>,
    /// A network's addresses (`config: [{subnet, ...}]`).
    pub ipam: Option<serde_json::Value>,
    pub enable_ipv6: Option<bool>,
    #[serde(default, deserialize_with = "nullable")]
    pub internal: bool,
}

/// A top-level secret or config.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct FileModel {
    pub file: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub external: bool,
    /// The variable of Compose's own environment it is read from.
    pub environment: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ServiceModel {
    /// Values may be null (`environment: [NAME]` without a value).
    #[serde(default, deserialize_with = "nullable")]
    pub environment: BTreeMap<String, Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    pub ports: Vec<PortModel>,
    #[serde(default, deserialize_with = "nullable")]
    pub profiles: Vec<String>,
    pub container_name: Option<String>,
    pub image: Option<String>,
    pub build: Option<BuildModel>,
    // What reaches beyond the container: a node checks it (ADR-0033).
    #[serde(default, deserialize_with = "nullable")]
    pub privileged: bool,
    #[serde(default, deserialize_with = "nullable")]
    pub cap_add: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub devices: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "nullable")]
    pub device_cgroup_rules: Vec<String>,
    pub pid: Option<String>,
    pub ipc: Option<String>,
    pub uts: Option<String>,
    pub cgroup: Option<String>,
    pub network_mode: Option<String>,
    pub userns_mode: Option<String>,
    pub cgroup_parent: Option<String>,
    pub runtime: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub security_opt: Vec<String>,
    /// A map or a list, as the file has it.
    pub sysctls: Option<serde_json::Value>,
    /// A map or a list (`key=value`), as the file has it.
    pub annotations: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "nullable")]
    pub volumes: Vec<MountModel>,
    #[serde(default, deserialize_with = "nullable")]
    pub volumes_from: Vec<String>,
    /// Paths (strings or `{path}`), when read with `--no-env-resolution`.
    #[serde(default, deserialize_with = "nullable")]
    pub env_file: Vec<serde_json::Value>,
    // What it needs of the project: `compose up <service>` starts or
    // creates these too.
    #[serde(default, deserialize_with = "nullable")]
    pub depends_on: BTreeMap<String, serde_json::Value>,
    #[serde(default, deserialize_with = "nullable")]
    pub links: Vec<String>,
    /// The networks it joins, by key (`config` writes a map).
    #[serde(default, deserialize_with = "nullable")]
    pub networks: BTreeMap<String, Option<serde_json::Value>>,
    /// `{source, target}` (or a name), as `config` writes them.
    #[serde(default, deserialize_with = "nullable")]
    pub secrets: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "nullable")]
    pub configs: Vec<serde_json::Value>,
}

/// A service's mount, in the long syntax `config` always writes.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct MountModel {
    /// `bind`, `volume`, `tmpfs`, `npipe`, `image`, `cluster`.
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    pub source: Option<String>,
    pub target: Option<String>,
}

/// A service's `build`.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct BuildModel {
    pub context: Option<String>,
    pub dockerfile: Option<String>,
    pub network: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub additional_contexts: BTreeMap<String, String>,
    #[serde(default, deserialize_with = "nullable")]
    pub privileged: bool,
    #[serde(default, deserialize_with = "nullable")]
    pub entitlements: Vec<String>,
    pub ssh: Option<serde_json::Value>,
    /// More names the built image is tagged with.
    #[serde(default, deserialize_with = "nullable")]
    pub tags: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub cache_from: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub cache_to: Vec<String>,
    /// Top-level secrets the build mounts (`{source, target}` or a name).
    #[serde(default, deserialize_with = "nullable")]
    pub secrets: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PortModel {
    pub target: u16,
    /// Absent when Docker assigns the port at start.
    pub published: Option<String>,
    pub host_ip: Option<String>,
    pub protocol: Option<String>,
}

/// One line of `docker compose ps --format json`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Container {
    pub service: String,
    pub name: String,
    /// `running`, `exited`, `restarting`, …
    pub state: String,
    /// `healthy`, `unhealthy`, `starting`, or empty without a health check.
    #[serde(default, deserialize_with = "nullable")]
    pub health: String,
    #[serde(default, deserialize_with = "nullable")]
    pub exit_code: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub publishers: Vec<Publisher>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Publisher {
    #[serde(rename = "URL", default, deserialize_with = "nullable")]
    pub url: String,
    pub target_port: u16,
    #[serde(default, deserialize_with = "nullable")]
    pub published_port: u16,
    /// `tcp` or `udp`; empty when Compose does not say.
    #[serde(default, deserialize_with = "nullable")]
    pub protocol: String,
}

// What a published port does when this machine connects to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// It answered, or it waits for the client to speak first (a database).
    Open,
    /// Nothing accepts the connection.
    Refused,
    /// The connection is accepted and closed at once, before a byte: Docker
    /// Desktop's port forwarding lost the container (seen after Docker Desktop
    /// restarted). The container itself can be healthy.
    ClosedAtOnce,
}

/// Connect to `addr` (`127.0.0.1:5432`) and listen for a moment: a server
/// either says something, or waits for the client; a dead port forward
/// closes the connection without a word.
pub fn probe(addr: &str) -> Reach {
    use std::io::Read;
    let Ok(sa) = addr.parse::<std::net::SocketAddr>() else {
        return Reach::Open; // not an address we can judge
    };
    let Ok(mut s) = std::net::TcpStream::connect_timeout(&sa, Duration::from_secs(1)) else {
        return Reach::Refused;
    };
    let _ = s.set_read_timeout(Some(Duration::from_millis(400)));
    let mut b = [0u8; 1];
    match s.read(&mut b) {
        Ok(0) => Reach::ClosedAtOnce,
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => Reach::ClosedAtOnce,
        _ => Reach::Open,
    }
}

impl Container {
    /// Ready = running and, if it has a health check, healthy.
    pub fn is_ready(&self) -> bool {
        self.state == "running" && (self.health.is_empty() || self.health == "healthy")
    }

    /// Host address (`127.0.0.1:<port>`) at which `target` is published, if
    /// it is: loopback for a wildcard or loopback binding (IPv4 first), else
    /// the address the port is bound to.
    pub fn published(&self, target: u16) -> Option<String> {
        let mine = || {
            self.publishers
                .iter()
                .filter(move |p| p.target_port == target && p.published_port != 0)
        };
        if let Some(p) = mine().find(|p| matches!(p.url.as_str(), "127.0.0.1" | "0.0.0.0" | "")) {
            return Some(format!("127.0.0.1:{}", p.published_port));
        }
        let p = mine().next()?;
        Some(match p.url.as_str() {
            "::" | "::1" => format!("[::1]:{}", p.published_port),
            ip if ip.contains(':') => format!("[{ip}]:{}", p.published_port),
            ip => format!("{ip}:{}", p.published_port),
        })
    }
}

pub fn parse_config(json: &str) -> std::result::Result<Model, String> {
    serde_json::from_str(json).map_err(|e| e.to_string())
}

/// `ps --format json` prints one object per line (older versions: one array).
pub fn parse_ps(text: &str) -> std::result::Result<Vec<Container>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(Vec::new());
    }
    if t.starts_with('[') {
        return serde_json::from_str(t).map_err(|e| e.to_string());
    }
    t.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|e| e.to_string()))
        .collect()
}

// ------------------------------------------------------------------- driver

/// How long a Docker call may take before devstack gives up on it and ends
/// it (a Docker Desktop that restarts holds every call). `up` and `create`
/// pull and build images: they get long budgets.
pub mod budget {
    use std::time::Duration;
    /// `config`, `ps`, `logs`, `network ...`, `stats`.
    pub const QUICK: Duration = Duration::from_secs(60);
    /// `stop`, `restart`, `down`: containers take their stop timeout.
    pub const STOP: Duration = Duration::from_secs(180);
    /// `system df -v`: Docker walks every volume.
    pub const SLOW: Duration = Duration::from_secs(300);
    /// `create`, and `up` on top of its health wait: pulls and builds.
    pub const PULL: Duration = Duration::from_secs(30 * 60);
}

/// Hide the console window a child would open on Windows (the daemon and
/// the hub have none).
pub use devstack_desktop::no_window;

/// Run `cmd` to its end and collect its output, at most `budget`; `None`
/// when it took longer. It runs as a tree of its own
/// ([`devstack_proc::Call`]): over budget, the program and everything it
/// started end (`docker compose` runs Compose's plugin as a child, which
/// would otherwise go on and hold the pipes). Its streams are read while it
/// runs, so a chatty child cannot block on a full pipe. On Windows it runs
/// without a console window.
pub fn output_within(cmd: Command, budget: Duration) -> std::io::Result<Option<Output>> {
    output_until(cmd, budget, &|| false)
}

/// [`output_within`], ended early as well (`None`) once `stop` says so: a
/// lane's containers started on a node while the lane stops (#164).
pub fn output_until(
    mut cmd: Command,
    budget: Duration,
    stop: &dyn Fn() -> bool,
) -> std::io::Result<Option<Output>> {
    use std::io::Read;
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut call = devstack_proc::Call::spawn(&mut cmd)?;
    fn reader(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    }
    let out = reader(call.child().stdout.take());
    let err = reader(call.child().stderr.take());
    let t0 = std::time::Instant::now();
    let status = loop {
        if let Some(s) = call.child().try_wait()? {
            break s;
        }
        if t0.elapsed() >= budget || stop() {
            call.kill();
            // With the tree gone the pipes close and the readers end. A
            // process that left the tree (a daemon it started) could still
            // hold them: the readers get a moment, then are left alone.
            let until = std::time::Instant::now() + Duration::from_secs(5);
            while !(out.is_finished() && err.is_finished()) && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            if out.is_finished() && err.is_finished() {
                let _ = (out.join(), err.join());
            }
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    // What the program left running (Windows: its job) ends with the call.
    drop(call);
    Ok(Some(Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    }))
}

/// The variables a Docker CLI needs to reach its engine and its own
/// configuration (registry credentials, plugins, contexts), and those a
/// process needs on Windows; [`clean_env`] keeps these only.
const DOCKER_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "TMPDIR",
    "DOCKER_HOST",
    "DOCKER_CONTEXT",
    "DOCKER_CONFIG",
    "DOCKER_CERT_PATH",
    "DOCKER_TLS_VERIFY",
    "DOCKER_API_VERSION",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "TEMP",
    "TMP",
    "PATHEXT",
    "COMSPEC",
];

/// Run `cmd` with only what the Docker CLI needs of this process's
/// environment ([`DOCKER_ENV`]): Compose resolves a service's
/// `environment: [NAME]`, a secret's `environment` and `${VAR}` from it, and
/// a node agent's environment is not a lane's to read (ADR-0033).
pub fn clean_env(cmd: &mut Command) {
    cmd.env_clear();
    for (k, v) in std::env::vars_os() {
        let name = k.to_string_lossy();
        let keep = DOCKER_ENV.iter().any(|d| {
            if cfg!(windows) {
                d.eq_ignore_ascii_case(&name)
            } else {
                *d == name
            }
        });
        if keep {
            cmd.env(k, v);
        }
    }
    // A Docker installed since this process started is found too.
    if let Some(path) = devstack_proc::path_var() {
        cmd.env("PATH", path);
    }
}

/// Runs the Docker CLI. `program` is `docker` unless a test substitutes it.
#[derive(Debug, Clone)]
pub struct Docker {
    pub program: String,
    /// Run it with [`clean_env`] (a node agent's calls), not with this
    /// process's whole environment.
    pub clean_env: bool,
}

impl Default for Docker {
    fn default() -> Self {
        Self {
            program: "docker".into(),
            clean_env: false,
        }
    }
}

impl Docker {
    /// The Docker CLI with only what it needs of the environment
    /// ([`clean_env`]).
    pub fn clean() -> Self {
        Self {
            clean_env: true,
            ..Self::default()
        }
    }

    /// The Docker CLI with `args` in `dir`, `env` set over what it gets of
    /// this process (a group's `DEVSTACK_PORT_*` and `DEVSTACK_LANE*`, also
    /// with [`clean_env`]).
    fn command(&self, dir: &Path, args: &[OsString], env: &BTreeMap<String, String>) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(args).current_dir(dir);
        if self.clean_env {
            clean_env(&mut cmd);
        }
        cmd.envs(env);
        no_window(&mut cmd);
        cmd
    }

    fn run(&self, dir: &Path, args: &[OsString], budget: Duration) -> Result<Output> {
        self.run_until(dir, args, &BTreeMap::new(), budget, &|| false)
    }

    /// A call of group `g`: in its directory, with its variables.
    fn run_group(&self, g: &Group, args: &[OsString], budget: Duration) -> Result<Output> {
        self.run_until(&g.dir, args, &g.env, budget, &|| false)
    }

    fn run_until(
        &self,
        dir: &Path,
        args: &[OsString],
        env: &BTreeMap<String, String>,
        budget: Duration,
        stop: &dyn Fn() -> bool,
    ) -> Result<Output> {
        let out = output_until(self.command(dir, args, env), budget, stop)
            .map_err(|source| ComposeError::Spawn {
                program: self.program.clone(),
                source,
            })?
            .ok_or_else(|| {
                if stop() {
                    ComposeError::Stopped {
                        command: describe(&self.program, args),
                    }
                } else {
                    ComposeError::Timeout {
                        command: describe(&self.program, args),
                        secs: budget.as_secs(),
                    }
                }
            })?;
        if !out.status.success() {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let tail: Vec<&str> = text.lines().rev().take(40).collect();
            return Err(ComposeError::Failed {
                command: describe(&self.program, args),
                status: out.status.to_string(),
                output: tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
            });
        }
        Ok(out)
    }

    /// The fully interpolated model, with every profile enabled so that parked
    /// services (ADR-0004) can still serve as environment sources (ADR-0014).
    pub fn config(&self, g: &Group) -> Result<Model> {
        self.config_with(g, &[])
    }

    /// [`Docker::config`] with more flags for `config` (`--no-env-resolution`:
    /// services' `env_file` stay paths, unread).
    pub fn config_with(&self, g: &Group, flags: &[&str]) -> Result<Model> {
        let mut a = g.base_args();
        a.extend([
            "--profile".into(),
            "*".into(),
            "config".into(),
            "--format".into(),
            "json".into(),
        ]);
        a.extend(flags.iter().map(OsString::from));
        let out = self.run_group(g, &a, budget::QUICK)?;
        parse_config(&String::from_utf8_lossy(&out.stdout)).map_err(|message| ComposeError::Parse {
            command: describe(&self.program, &a),
            message,
        })
    }

    /// `config -q` for `devstack check` (ADR-0015: every group validates on its own).
    pub fn validate(&self, g: &Group) -> Result<()> {
        let mut a = g.base_args();
        a.extend(["config".into(), "-q".into()]);
        self.run_group(g, &a, budget::QUICK).map(|_| ())
    }

    /// Create the group's own networks unless they exist.
    pub fn ensure_networks(&self, g: &Group) -> Result<()> {
        for n in &g.networks {
            self.ensure_network(&g.dir, n, &[])?;
        }
        Ok(())
    }

    /// Create the network `name` with `flags` (`--internal`) unless it
    /// exists. Created first, "exists already" taken as success: two groups
    /// (or two devstacks) that need one at once do not race.
    pub fn ensure_network(&self, dir: &Path, name: &str, flags: &[&str]) -> Result<()> {
        let mut a: Vec<OsString> = vec!["network".into(), "create".into()];
        a.extend(flags.iter().map(OsString::from));
        a.push(name.into());
        match self.run(dir, &a, budget::QUICK) {
            Ok(_) => Ok(()),
            Err(ComposeError::Failed { output, .. }) if output.contains("already exists") => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Create the group's selected services and their networks without
    /// starting anything (rules for the networks can go in first).
    pub fn create(&self, g: &Group) -> Result<()> {
        self.ensure_networks(g)?;
        let mut a = g.base_args();
        a.extend(["create".into(), "--no-recreate".into()]);
        a.extend(g.services.iter().map(OsString::from));
        self.run_group(g, &a, budget::PULL).map(|_| ())
    }

    /// Start exactly the group's selected services without waiting for
    /// their health (Compose still waits for the `depends_on` conditions
    /// among them). [`Docker::up`] afterwards waits.
    pub fn up_detached(&self, g: &Group) -> Result<()> {
        self.ensure_networks(g)?;
        let mut a = g.base_args();
        a.extend(["up".into(), "-d".into(), "--no-deps".into()]);
        a.extend(g.services.iter().map(OsString::from));
        self.run_group(g, &a, budget::PULL).map(|_| ())
    }

    /// Start exactly the group's selected services and wait until they are
    /// running and healthy (`--wait`), at most `timeout` for that, on top of
    /// what pulling and building their images takes.
    pub fn up(&self, g: &Group, timeout: Duration) -> Result<()> {
        self.ensure_networks(g)?;
        let mut a = g.base_args();
        a.extend([
            "up".into(),
            "-d".into(),
            "--wait".into(),
            "--wait-timeout".into(),
            timeout.as_secs().max(1).to_string().into(),
            "--no-deps".into(),
        ]);
        a.extend(g.services.iter().map(OsString::from));
        self.run_group(g, &a, budget::PULL + timeout).map(|_| ())
    }

    /// Start the group's created services as they are, without building
    /// anything (`--no-build`: their images were built with
    /// [`Docker::create`]), ended early once `stop` says so. `wait`: and
    /// wait until they are running and healthy, at most that long. On a
    /// node, where the lane runs by then and could change its build
    /// contexts (#164, ADR-0033 point 11).
    pub fn start_created(
        &self,
        g: &Group,
        wait: Option<Duration>,
        stop: &dyn Fn() -> bool,
    ) -> Result<()> {
        let mut a = g.base_args();
        a.extend(["up".into(), "-d".into()]);
        if let Some(t) = wait {
            a.extend([
                "--wait".into(),
                "--wait-timeout".into(),
                t.as_secs().max(1).to_string().into(),
            ]);
        }
        a.extend(["--no-deps".into(), "--no-build".into()]);
        a.extend(g.services.iter().map(OsString::from));
        let budget = budget::PULL + wait.unwrap_or_default();
        self.run_until(&g.dir, &a, &g.env, budget, stop).map(|_| ())
    }

    pub fn ps(&self, g: &Group) -> Result<Vec<Container>> {
        let mut a = g.base_args();
        a.extend([
            "ps".into(),
            "--all".into(),
            "--format".into(),
            "json".into(),
        ]);
        let out = self.run_group(g, &a, budget::QUICK)?;
        parse_ps(&String::from_utf8_lossy(&out.stdout)).map_err(|message| ComposeError::Parse {
            command: describe(&self.program, &a),
            message,
        })
    }

    pub fn restart(&self, g: &Group, service: &str) -> Result<()> {
        let mut a = g.base_args();
        a.extend(["restart".into(), service.into()]);
        self.run_group(g, &a, budget::STOP).map(|_| ())
    }

    /// Build the image of `service` from its `build` section (#662): with
    /// Docker's build cache, which is the build for the same inputs, or
    /// without it (`no_cache`: built again, ADR-0072).
    pub fn build(&self, g: &Group, service: &str, no_cache: bool) -> Result<()> {
        let mut a = g.base_args();
        a.push("build".into());
        if no_cache {
            a.push("--no-cache".into());
        }
        a.push(service.into());
        self.run_group(g, &a, budget::PULL).map(|_| ())
    }

    /// Replace the container of `service` by a new one from its image as it
    /// is now, without building (after [`Docker::build`]) and without
    /// touching what it depends on; answers once it runs (and is healthy,
    /// where it has a health check), as [`Docker::up`] does.
    pub fn recreate(&self, g: &Group, service: &str) -> Result<()> {
        // As `up`: an external network pruned meanwhile is there again.
        self.ensure_networks(g)?;
        let mut a = g.base_args();
        a.extend([
            "up".into(),
            "-d".into(),
            "--wait".into(),
            "--wait-timeout".into(),
            "300".into(),
            "--no-deps".into(),
            "--no-build".into(),
            "--force-recreate".into(),
            service.into(),
        ]);
        // The health wait on top of the stop and start.
        self.run_group(g, &a, budget::SLOW * 2).map(|_| ())
    }

    /// `docker compose logs --follow` of one container: the last `tail`
    /// lines, then every new one, timestamped, on the child's stdout and
    /// stderr (the container's two streams). The caller reads and ends it.
    pub fn follow_logs(
        &self,
        g: &Group,
        service: &str,
        tail: usize,
    ) -> Result<std::process::Child> {
        let mut a = g.base_args();
        a.extend([
            "logs".into(),
            "--follow".into(),
            "--no-color".into(),
            "--no-log-prefix".into(),
            "--timestamps".into(),
            "--tail".into(),
            tail.to_string().into(),
            service.into(),
        ]);
        self.command(&g.dir, &a, &g.env)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|source| ComposeError::Spawn {
                program: self.program.clone(),
                source,
            })
    }

    /// Stop one container; it stays (and starts again with `up`).
    pub fn stop(&self, g: &Group, service: &str) -> Result<()> {
        let mut a = g.base_args();
        a.extend([
            "stop".into(),
            "--timeout".into(),
            "10".into(),
            service.into(),
        ]);
        self.run_group(g, &a, budget::STOP).map(|_| ())
    }

    /// Stop the group's selected services (`g.services`) where they run;
    /// none selected: nothing (Compose would stop every one).
    pub fn stop_selected(&self, g: &Group) -> Result<()> {
        if g.services.is_empty() {
            return Ok(());
        }
        let mut a = g.base_args();
        a.extend(["stop".into(), "--timeout".into(), "10".into()]);
        a.extend(g.services.iter().map(OsString::from));
        self.run_group(g, &a, budget::STOP).map(|_| ())
    }

    /// Stop a container by its name (`docker stop`), whether or not the
    /// loaded Compose model knows its service.
    pub fn stop_container(&self, dir: &Path, name: &str) -> Result<()> {
        let a: Vec<OsString> = vec![
            "stop".into(),
            "--timeout".into(),
            "10".into(),
            "--".into(),
            name.into(),
        ];
        self.run(dir, &a, budget::STOP).map(|_| ())
    }

    /// The last `tail` lines of a container's output, each starting with its
    /// RFC 3339 timestamp; `since` as Docker takes it (`30m`, a timestamp).
    /// Docker hands stdout and stderr back separately; the timestamps put
    /// them into one order again.
    pub fn logs(
        &self,
        g: &Group,
        service: &str,
        tail: usize,
        since: Option<&str>,
    ) -> Result<String> {
        let mut a = g.base_args();
        a.extend([
            "logs".into(),
            "--no-color".into(),
            "--no-log-prefix".into(),
            "--timestamps".into(),
            "--tail".into(),
            tail.to_string().into(),
        ]);
        if let Some(s) = since {
            a.extend(["--since".into(), s.into()]);
        }
        a.push(service.into());
        let out = self.run_group(g, &a, budget::QUICK)?;
        Ok(merge_by_time(
            &String::from_utf8_lossy(&out.stdout),
            &String::from_utf8_lossy(&out.stderr),
            tail,
        ))
    }

    /// Stop and remove the group's containers (volumes are kept).
    pub fn down(&self, g: &Group) -> Result<()> {
        let mut a = g.base_args();
        a.extend(["down".into(), "--timeout".into(), "10".into()]);
        self.run_group(g, &a, budget::STOP).map(|_| ())
    }

    /// Stop and remove the containers of the group's selected services
    /// (`g.services`), volumes kept; none selected: nothing (Compose would
    /// remove every one).
    pub fn remove_selected(&self, g: &Group) -> Result<()> {
        if g.services.is_empty() {
            return Ok(());
        }
        let mut a = g.base_args();
        a.extend(["rm".into(), "--stop".into(), "--force".into()]);
        a.extend(g.services.iter().map(OsString::from));
        self.run_group(g, &a, budget::STOP).map(|_| ())
    }

    /// Remove the group's containers, its volumes and the networks devstack
    /// created for it: a lane whose worktree is gone (ADR-0030). A volume
    /// that is left is an error: Compose ends `down --volumes` with success
    /// while another container still uses one ("Resource is still in use"),
    /// and a caller that forgets the project then forgets data that is there.
    pub fn remove(&self, g: &Group) -> Result<()> {
        let mut a = g.base_args();
        a.extend([
            "down".into(),
            "--volumes".into(),
            "--remove-orphans".into(),
            "--timeout".into(),
            "10".into(),
        ]);
        self.run_group(g, &a, budget::STOP)?;
        for n in &g.networks {
            let _ = self.run(
                &g.dir,
                &["network".into(), "rm".into(), n.into()],
                budget::QUICK,
            );
        }
        let filter = format!("label=com.docker.compose.project={}", g.project);
        let out = self.run(
            &g.dir,
            &[
                "volume".into(),
                "ls".into(),
                "-q".into(),
                "--filter".into(),
                filter.into(),
            ],
            budget::QUICK,
        )?;
        let left: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        if !left.is_empty() {
            return Err(ComposeError::VolumesLeft {
                project: g.project.clone(),
                volumes: left.join(", "),
            });
        }
        Ok(())
    }
}

/// The Compose overlay that makes a lane's copy of a group its own (ADR-0030):
/// every published host port moved by `offset`, no fixed `container_name`,
/// and every network or volume that has a fixed name renamed `<name>-<lane>`,
/// so nothing is shared with the main tree or another lane. An external
/// network is renamed only when it is one of the group's own `networks`
/// (`own`, the stack file's names), which devstack creates per lane; any
/// other external network is someone else's and stays as it is, like
/// external volumes, which hold data someone put there on purpose. `model`
/// is the group's configuration under the lane's `project`, whose own names
/// (`<project>_<key>`) are its own already. `keep` are services the lane does
/// not run (`shared`); they are left alone. An `announced` port (ADR-0057)
/// moves inside the container too, published 1:1 (`7981:7981`): the server
/// listens on, and announces, the lane's number. YAML, with the merge tags
/// of Compose 2.24 (`!override`, `!reset`).
pub fn lane_overlay(
    model: &Model,
    project: &str,
    lane: &str,
    offset: u16,
    keep: &[String],
    own: &[String],
    announced: &[AnnouncedPort],
) -> std::result::Result<String, String> {
    let mut o = overlay(model, project, lane, Some(offset), keep, own, announced)?;
    // Built under a fixed name (`image:` beside `build:`), the lane's build
    // would tag the main tree's image; without `image:` Compose names it
    // after the lane's project already (#662). A node names its own builds
    // (`node_overlay`).
    for (name, svc) in model.services.iter().filter(|(n, _)| !keep.contains(n)) {
        if svc.build.is_some() && svc.image.is_some() {
            o.services.entry(name.clone()).or_default().push(format!(
                "    image: {}",
                quote(&format!("{project}-{name}"))
            ));
        }
    }
    Ok(o.render(lane))
}

/// Whether `port` of `service` is one of `announced` (ADR-0057).
pub fn is_announced(announced: &[AnnouncedPort], service: &str, port: &PortModel) -> bool {
    let udp = port
        .protocol
        .as_deref()
        .is_some_and(|p| p.eq_ignore_ascii_case("udp"));
    announced
        .iter()
        .any(|a| a.service == service && a.port == port.target && a.udp == udp)
}

/// Each `announced` port (ADR-0057) is a port the Compose files publish
/// 1:1 on a fixed host port (`7881:7881`, on any address): the number a
/// client reaches is the number the server listens on, in every tree.
/// Checked on the model whenever devstack reads it for a start, and by
/// `devstack check --compose`.
pub fn check_announced(
    model: &Model,
    announced: &[AnnouncedPort],
) -> std::result::Result<(), String> {
    let mut bad = Vec::new();
    for a in announced {
        let udp = if a.udp { "/udp" } else { "" };
        let entry = format!("{}:{}{udp}", a.service, a.port);
        let one_to_one = format!("\"{0}:{0}{udp}\"", a.port);
        let Some(svc) = model.services.get(&a.service) else {
            bad.push(format!(
                "`{entry}`: the Compose files have no service `{}`",
                a.service
            ));
            continue;
        };
        let ports: Vec<&PortModel> = svc
            .ports
            .iter()
            .filter(|p| is_announced(std::slice::from_ref(a), &a.service, p))
            .collect();
        if ports.is_empty() {
            bad.push(format!(
                "`{entry}`: the Compose files do not publish it; publish it 1:1 ({one_to_one})"
            ));
            continue;
        }
        for p in ports {
            let fixed = p
                .published
                .as_deref()
                .and_then(|h| h.trim().parse::<u16>().ok());
            if fixed != Some(a.port) {
                let how = match p.published {
                    None => "on a port Docker assigns".to_string(),
                    Some(_) => format!("as \"{}\"", port_spec(p)),
                };
                bad.push(format!(
                    "`{entry}` is published {how}: an announced port is published 1:1 on a fixed port ({one_to_one}), so the number the server announces is the one clients reach"
                ));
            }
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("`announced_ports`: {}", bad.join("; ")))
    }
}

/// A port of a main-tree container that devstack holds (ADR-0048): the
/// Compose files publish `target` on `fixed` (on `host_ip`; every interface
/// without one), and devstack listens there instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldPort {
    pub service: String,
    pub target: u16,
    pub fixed: u16,
    pub host_ip: Option<String>,
}

/// The main tree's overlay (ADR-0048, ADR-0082): for a group's
/// `main_ports`, each TCP port of those services that the Compose files
/// publish on a fixed host port is published on a loopback port Docker
/// assigns instead, which devstack forwards the fixed one to. Their UDP
/// ports, port ranges, ports Docker assigns and `announced` ports (ADR-0057:
/// a client learns those from the server it signalled with) stay as they
/// are. With a `shift` (the stack runs shifted on this machine), every
/// published host port of every service moves by it, a held one too, and
/// an announced one inside the container as well, as a lane's do
/// ([`lane_overlay`]), but the project, the container names, the networks
/// and the volumes stay the main tree's. `None` when nothing is held and
/// nothing moves.
pub fn main_overlay(
    model: &Model,
    services: &[String],
    announced: &[AnnouncedPort],
    shift: u16,
) -> std::result::Result<Option<(String, Vec<HeldPort>)>, String> {
    let mut o = Overlay::default();
    let mut held = Vec::new();
    if let Some(name) = services.iter().find(|n| !model.services.contains_key(*n)) {
        return Err(format!(
            "`main_ports` names `{name}`, which the Compose files do not have"
        ));
    }
    for (name, svc) in &model.services {
        let holds = services.contains(name);
        if svc.ports.is_empty() || (!holds && shift == 0) {
            continue;
        }
        let mut body = vec!["    ports: !override".to_string()];
        let mut moved = shift > 0;
        for port in &svc.ports {
            let tcp = port.protocol.as_deref().is_none_or(|p| p == "tcp");
            let fixed = port
                .published
                .as_deref()
                .and_then(|p| p.trim().parse::<u16>().ok());
            let spec = match fixed {
                Some(fixed) if holds && tcp && !is_announced(announced, name, port) => {
                    moved = true;
                    held.push(HeldPort {
                        service: name.clone(),
                        target: port.target,
                        fixed: fixed
                            .checked_add(shift)
                            .ok_or_else(|| format!("port {fixed} + {shift} is beyond 65535"))?,
                        host_ip: port.host_ip.clone().filter(|ip| !ip.is_empty()),
                    });
                    format!("127.0.0.1::{}", port.target)
                }
                _ if shift > 0 => moved_spec(name, svc, port, shift, announced, "on this machine")?,
                _ => port_spec(port),
            };
            body.push(format!("      - {}", quote(&spec)));
        }
        if moved {
            o.services.insert(name.clone(), body);
        }
    }
    if o.services.is_empty() {
        return Ok(None);
    }
    let header = if shift > 0 {
        format!(
            "# Written by devstack for the main working tree, shifted by {shift} on this\n# machine (ADR-0082){}. Do not edit; it is written again at every start.\n",
            if held.is_empty() {
                ""
            } else {
                ", and the fixed ports devstack holds (ADR-0048)"
            }
        )
    } else {
        "# Written by devstack for the main working tree (ADR-0048): devstack holds\n# these services' fixed ports. Do not edit; it is written again at every start.\n"
            .to_string()
    };
    Ok(Some((o.render_with(header), held)))
}

/// A published port of `service` (`svc`) moved by `by` (ADR-0030,
/// ADR-0082), in Compose's short syntax: its host port, a range moved as a
/// whole; an `announced` one (ADR-0057) 1:1 and moved on both sides, so the
/// server listens on, and announces, the moved number, which nothing else
/// of it may have inside (`where_` says where it moves, for that error). A
/// port Docker assigns stays so.
fn moved_spec(
    name: &str,
    svc: &ServiceModel,
    port: &PortModel,
    by: u16,
    announced: &[AnnouncedPort],
    where_: &str,
) -> std::result::Result<String, String> {
    let shift = |p: &str| -> std::result::Result<String, String> {
        let one = |n: &str| -> std::result::Result<String, String> {
            let n: u16 = n
                .trim()
                .parse()
                .map_err(|_| format!("port `{p}` is not a number"))?;
            n.checked_add(by)
                .map(|m| m.to_string())
                .ok_or_else(|| format!("port {n} + {by} is beyond 65535"))
        };
        match p.split_once('-') {
            Some((a, b)) => Ok(format!("{}-{}", one(a)?, one(b)?)),
            None => one(p),
        }
    };
    let mut spec = String::new();
    let mut target = port.target;
    if is_announced(announced, name, port) {
        let moved = port
            .target
            .checked_add(by)
            .ok_or_else(|| format!("port {} + {by} is beyond 65535", port.target))?;
        let proto = |p: &PortModel| p.protocol.as_deref().unwrap_or("tcp").to_ascii_lowercase();
        if by != 0
            && let Some(other) = svc
                .ports
                .iter()
                .find(|p| p.target == moved && proto(p) == proto(port))
        {
            return Err(format!(
                "`{name}` announces {}, which moves to {moved} {where_}, and has \"{}\" inside already",
                port.target,
                port_spec(other)
            ));
        }
        if let Some(ip) = port.host_ip.as_deref().filter(|ip| !ip.is_empty()) {
            spec.push_str(ip);
            spec.push(':');
        }
        spec.push_str(&format!("{moved}:"));
        target = moved;
    } else if let Some(published) = &port.published {
        if let Some(ip) = port.host_ip.as_deref().filter(|ip| !ip.is_empty()) {
            spec.push_str(ip);
            spec.push(':');
        }
        spec.push_str(&shift(published)?);
        spec.push(':');
    }
    spec.push_str(&target.to_string());
    if let Some(proto) = port.protocol.as_deref().filter(|p| *p != "tcp") {
        spec.push('/');
        spec.push_str(proto);
    }
    Ok(spec)
}

/// A published port in Compose's short syntax, as the files have it.
fn port_spec(port: &PortModel) -> String {
    let mut spec = String::new();
    if let Some(published) = &port.published {
        if let Some(ip) = port.host_ip.as_deref().filter(|ip| !ip.is_empty()) {
            spec.push_str(ip);
            spec.push(':');
        }
        spec.push_str(published);
        spec.push(':');
    }
    spec.push_str(&port.target.to_string());
    if let Some(proto) = port.protocol.as_deref().filter(|p| *p != "tcp") {
        spec.push('/');
        spec.push_str(proto);
    }
    spec
}

/// What a node adds to a lane's overlay (ADR-0033).
#[derive(Debug, Clone, Default)]
pub struct NodeOptions {
    /// The group's own networks, as the stack file names them (ADR-0030).
    pub own_networks: Vec<String>,
    /// Every network of the lane `internal`: its containers reach each other
    /// and nothing else (a node's `none`).
    pub isolated: bool,
    /// No IPv6 on the lane's networks: the node's egress rules are IPv4's.
    pub no_ipv6: bool,
    /// Images are built without a network (`build.network: none`).
    pub build_offline: bool,
    /// Limits of every container: memory (bytes), CPU (cores), processes.
    pub memory: Option<u64>,
    pub cpus: Option<f64>,
    pub pids: Option<u32>,
    /// The image name a service with `build` is built as: one the node
    /// chose, so another lane cannot name it.
    pub build_images: BTreeMap<String, String>,
    /// The hard limits the lane's profile gives single containers, by
    /// service (#666); with `memory`/`cpus` the tighter one holds.
    pub limits: BTreeMap<String, Limit>,
}

/// The smaller of two limits, either may be missing.
fn tighter<T: PartialOrd>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b < a { b } else { a }),
        (a, b) => a.or(b),
    }
}

/// The lines of a service's overlay that set its limits; none without one.
/// One place for each: Compose refuses `mem_limit` beside a different
/// `deploy.resources.limits.memory`, so the files' own key goes for what is
/// set here, and only for that: a cap on CPU leaves the files' memory and
/// process limits as they are (#666).
fn limit_lines(memory: Option<u64>, cpus: Option<f64>, pids: Option<u32>) -> Vec<String> {
    if memory.is_none() && cpus.is_none() && pids.is_none() {
        return Vec::new();
    }
    let mut body = Vec::new();
    if memory.is_some() {
        body.push("    mem_limit: !reset null".to_string());
        body.push("    memswap_limit: !reset null".to_string());
    }
    if cpus.is_some() {
        body.push("    cpus: !reset null".to_string());
    }
    if pids.is_some() {
        body.push("    pids_limit: !reset null".to_string());
    }
    body.push("    deploy:\n      resources:\n        limits:".to_string());
    if let Some(m) = memory {
        // A string with its unit: Compose takes no bare number here.
        body.push(format!("          memory: \"{m}b\""));
    }
    if let Some(c) = cpus {
        body.push(format!("          cpus: {}", quote(&format!("{c:.2}"))));
    }
    if let Some(p) = pids {
        body.push(format!("          pids: {p}"));
    }
    body
}

/// The overlay that gives a tree's containers the hard limits of its
/// profile (#666), by service; `None` without one. The tree adds it after
/// its other Compose files.
pub fn limits_overlay(limits: &BTreeMap<String, Limit>) -> Option<String> {
    let mut o = Overlay::default();
    for (name, l) in limits {
        let body = limit_lines(l.memory, l.cpus, None);
        if !body.is_empty() {
            o.services.insert(name.clone(), body);
        }
    }
    (!o.services.is_empty()).then(|| {
        o.render_with(
            "# Written by devstack: the hard limits of the profile this tree runs with.\n# Do not edit; it is written again at every start.\n".into(),
        )
    })
}

/// The overlay that lets the containers of a group's `model` reach the
/// tree's native services by `host.docker.internal` (#660): on Linux, where
/// only Docker Desktop knows the name, `extra_hosts` maps it to the host's
/// gateway (`host-gateway`). `None` elsewhere: Docker Desktop on Windows and
/// macOS has the name already. The tree adds it after its other Compose
/// files.
pub fn hosts_overlay(model: &Model) -> Option<String> {
    if cfg!(target_os = "linux") {
        host_gateway_overlay(model)
    } else {
        None
    }
}

/// Whether Docker takes `extra_hosts` for a container with this
/// `network_mode`: not for one in the host's or another container's
/// network namespace (`host`, `container:…`, Compose's `service:…`), whose
/// `/etc/hosts` is not its own; Docker refuses to create it.
fn takes_extra_hosts(network_mode: Option<&str>) -> bool {
    !network_mode.is_some_and(|m| {
        let m = m.trim();
        m == "host" || m.starts_with("container:") || m.starts_with("service:")
    })
}

/// [`hosts_overlay`] as Linux has it: for every service of the group's
/// model, so a container Compose starts for another (`depends_on`) has it
/// too, except one that cannot take `extra_hosts` ([`takes_extra_hosts`]);
/// `None` without one.
pub fn host_gateway_overlay(model: &Model) -> Option<String> {
    let mut o = Overlay::default();
    for (s, svc) in &model.services {
        if !takes_extra_hosts(svc.network_mode.as_deref()) {
            continue;
        }
        o.services.insert(
            s.clone(),
            vec![
                "    extra_hosts:".into(),
                "      - \"host.docker.internal:host-gateway\"".into(),
            ],
        );
    }
    (!o.services.is_empty()).then(|| {
        o.render_with(
            "# Written by devstack: the containers reach the tree's native services at\n# host.docker.internal. Do not edit; it is written again at every start.\n".into(),
        )
    })
}

/// An IPv4 network, `172.18.0.0/16`: where the containers of a Docker
/// network have their addresses (#660, who may call a native service on
/// the bridge's gateway).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ipv4Subnet {
    pub addr: std::net::Ipv4Addr,
    pub prefix: u8,
}

impl Ipv4Subnet {
    /// `a.b.c.d/n`; `None` for anything else (an IPv6 network among them).
    pub fn parse(s: &str) -> Option<Self> {
        let (a, p) = s.trim().split_once('/')?;
        let prefix: u8 = p.parse().ok().filter(|p| *p <= 32)?;
        Some(Self {
            addr: a.parse().ok()?,
            prefix,
        })
    }

    /// Whether `ip` lies in it.
    pub fn contains(&self, ip: std::net::Ipv4Addr) -> bool {
        let mask = u32::MAX
            .checked_shl(32 - u32::from(self.prefix))
            .unwrap_or(0);
        u32::from(ip) & mask == u32::from(self.addr) & mask
    }
}

/// The IPv4 subnets in `docker network inspect --format '{{range
/// .IPAM.Config}}{{.Subnet}} {{end}}'` of some networks.
pub fn parse_subnets(text: &str) -> Vec<Ipv4Subnet> {
    let mut out: Vec<Ipv4Subnet> = text
        .split_whitespace()
        .filter_map(Ipv4Subnet::parse)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The network names in `docker ps --format '{{.Networks}}'`, one line
/// per container, names split by `,`; `host` and `none` have no subnet.
pub fn parse_ps_networks(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .split([',', '\n', '\r'])
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != "host" && *n != "none")
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The gateway of Docker's default bridge in `docker network inspect
/// bridge --format '{{range .IPAM.Config}}{{.Gateway}} {{end}}'`: what
/// `host-gateway` resolves to (#660), its first IPv4 address.
pub fn parse_bridge_gateway(text: &str) -> Option<std::net::Ipv4Addr> {
    text.split_whitespace().find_map(|w| w.parse().ok())
}

impl Docker {
    /// The gateway of Docker's default bridge ([`parse_bridge_gateway`]):
    /// where a container reaches the host through `host-gateway`. `None`
    /// when Docker does not answer or has no IPv4 gateway there.
    pub fn bridge_gateway(&self) -> Option<std::net::Ipv4Addr> {
        let a: Vec<OsString> = vec![
            "network".into(),
            "inspect".into(),
            "bridge".into(),
            "--format".into(),
            "{{range .IPAM.Config}}{{.Gateway}} {{end}}".into(),
        ];
        let out = self.run(Path::new("."), &a, budget::QUICK).ok()?;
        parse_bridge_gateway(&String::from_utf8_lossy(&out.stdout))
    }

    /// The IPv4 subnets of the networks the containers of Compose project
    /// `project` are on, as they run now ([`parse_ps_networks`],
    /// [`parse_subnets`]): where a container of it comes from when it
    /// calls the host (#660). The project's own networks, the external
    /// ones it joins, the default bridge for one on it; nothing for a
    /// container in another's network namespace (it has that one's).
    pub fn project_subnets(&self, project: &str) -> Result<Vec<Ipv4Subnet>> {
        let a: Vec<OsString> = vec![
            "ps".into(),
            "--filter".into(),
            format!("label=com.docker.compose.project={project}").into(),
            "--format".into(),
            "{{.Networks}}".into(),
        ];
        let out = self.run(Path::new("."), &a, budget::QUICK)?;
        let names = parse_ps_networks(&String::from_utf8_lossy(&out.stdout));
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut a: Vec<OsString> = vec![
            "network".into(),
            "inspect".into(),
            "--format".into(),
            "{{range .IPAM.Config}}{{.Subnet}} {{end}}".into(),
            "--".into(),
        ];
        a.extend(names.into_iter().map(OsString::from));
        let out = self.run(Path::new("."), &a, budget::QUICK)?;
        Ok(parse_subnets(&String::from_utf8_lossy(&out.stdout)))
    }
}

/// The overlay for a lane on a node (ADR-0025): as [`lane_overlay`], but
/// nothing is published on the node's host at all (the lane container
/// reaches every service by its name on the lane's network, and two lanes on
/// one node would otherwise want the same host ports), with what the node's
/// `options` add.
pub fn node_overlay(
    model: &Model,
    project: &str,
    lane: &str,
    options: &NodeOptions,
) -> std::result::Result<String, String> {
    let mut o = overlay(model, project, lane, None, &[], &options.own_networks, &[])?;
    for (name, svc) in &model.services {
        let body = o.services.entry(name.clone()).or_default();
        // The node's limit of every container and the profile's of this one
        // (#666): the tighter of the two.
        let own = options.limits.get(name).copied().unwrap_or_default();
        let memory = tighter(options.memory, own.memory);
        let cpus = tighter(options.cpus, own.cpus);
        body.extend(limit_lines(memory, cpus, options.pids));
        if svc.build.is_some() {
            if options.build_offline {
                body.push("    build:\n      network: none".into());
            }
            if let Some(image) = options.build_images.get(name) {
                body.push(format!("    image: {}", quote(image)));
            }
        }
    }
    if options.isolated || options.no_ipv6 {
        // The `default` network always exists for services without networks.
        let mut keys: Vec<&str> = model
            .networks
            .iter()
            .filter(|(_, m)| !m.as_ref().is_some_and(|m| m.external))
            .map(|(k, _)| k.as_str())
            .collect();
        if !model.networks.contains_key("default") {
            keys.push("default");
        }
        for k in keys {
            let body = o.networks.entry(k.to_string()).or_default();
            if options.isolated {
                body.push("    internal: true".into());
            }
            if options.no_ipv6 {
                body.push("    enable_ipv6: false".into());
            }
        }
    }
    Ok(o.render(lane))
}

/// A YAML string.
fn quote(v: &str) -> String {
    format!("\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\""))
}

/// An overlay as it is put together: the lines under each service, network
/// and volume, by key.
#[derive(Default)]
struct Overlay {
    services: BTreeMap<String, Vec<String>>,
    networks: BTreeMap<String, Vec<String>>,
    volumes: BTreeMap<String, Vec<String>>,
}

impl Overlay {
    fn render(&self, lane: &str) -> String {
        self.render_with(format!(
            "# Written by devstack for lane `{lane}` (ADR-0030): its own ports, names,\n# networks and volumes. Do not edit; it is written again at every start.\n"
        ))
    }

    fn render_with(&self, header: String) -> String {
        let mut out = header;
        for (kind, items) in [
            ("services", &self.services),
            ("networks", &self.networks),
            ("volumes", &self.volumes),
        ] {
            let items: Vec<_> = items.iter().filter(|(_, b)| !b.is_empty()).collect();
            if items.is_empty() {
                continue;
            }
            out.push_str(kind);
            out.push_str(":\n");
            for (key, body) in items {
                out.push_str(&format!("  {}:\n", quote(key)));
                for line in body {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        out
    }
}

/// `offset`: move published ports by it, an `announced` one inside the
/// container too; `None`: publish none.
fn overlay(
    model: &Model,
    project: &str,
    lane: &str,
    offset: Option<u16>,
    keep: &[String],
    own: &[String],
    announced: &[AnnouncedPort],
) -> std::result::Result<Overlay, String> {
    let by = offset.unwrap_or(0);
    let mut o = Overlay::default();
    for (name, svc) in model.services.iter().filter(|(n, _)| !keep.contains(n)) {
        let mut body = Vec::new();
        if !svc.ports.is_empty() && offset.is_none() {
            body.push("    ports: !reset []".to_string());
        } else if !svc.ports.is_empty() {
            body.push("    ports: !override".to_string());
            for port in &svc.ports {
                let spec = moved_spec(name, svc, port, by, announced, "in this lane")?;
                body.push(format!("      - {}", quote(&spec)));
            }
        }
        if svc.container_name.is_some() {
            body.push("    container_name: !reset null".to_string());
        }
        if !body.is_empty() {
            o.services.insert(name.clone(), body);
        }
    }
    let renamed = |items: &BTreeMap<String, Option<NamedModel>>,
                   external: &dyn Fn(&str) -> bool| {
        let mut out = BTreeMap::new();
        for (key, m) in items {
            let Some(m) = m else { continue };
            let name = m.name.as_deref().unwrap_or(key);
            if m.external && !external(name) {
                continue;
            }
            if !m.external && (m.name.is_none() || name == format!("{project}_{key}")) {
                continue; // project-scoped already
            }
            out.insert(
                key.clone(),
                vec![format!("    name: {}", quote(&format!("{name}-{lane}")))],
            );
        }
        out
    };
    o.networks = renamed(&model.networks, &|n| own.iter().any(|o| o == n));
    o.volumes = renamed(&model.volumes, &|_| false);
    Ok(o)
}

// Two timestamped streams as one, in time order, the last `tail` lines.
/// RFC 3339 timestamps of one container sort as text; a line without one
/// (a continuation) stays after the line before it.
pub fn merge_by_time(stdout: &str, stderr: &str, tail: usize) -> String {
    let mut lines: Vec<(&str, usize, &str)> = Vec::new();
    for (i, text) in [stdout, stderr].into_iter().enumerate() {
        let mut key = "";
        for l in text.lines() {
            if let Some((ts, _)) = l
                .split_once(' ')
                .filter(|(t, _)| t.len() >= 20 && t.as_bytes()[4] == b'-')
            {
                key = ts;
            }
            lines.push((key, i, l));
        }
    }
    lines.sort_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
    let skip = lines.len().saturating_sub(tail);
    lines
        .into_iter()
        .skip(skip)
        .map(|(_, _, l)| l)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Live load of one container (`docker stats`, plan §12).
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerStats {
    pub name: String,
    /// Percent of one core.
    pub cpu: f64,
    /// Bytes.
    pub memory: u64,
}

/// One named volume with its size (`docker system df -v`, plan §12).
#[derive(Debug, Clone, PartialEq)]
pub struct VolumeSize {
    pub name: String,
    pub project: Option<String>,
    pub size: u64,
}

/// The memory of the machine the engine runs containers on, when that is a
/// VM of its own (Docker Desktop on Windows and macOS, #309): its total, and
/// what every running container uses in it now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineMemory {
    pub total: u64,
    pub used: u64,
}

impl Docker {
    /// [`EngineMemory`] of Docker Desktop's VM; `None` for an engine that
    /// runs on the host itself (its containers take the host's memory) or
    /// one that does not answer. Takes about two seconds (`docker stats`).
    pub fn engine_memory(&self) -> Option<EngineMemory> {
        let a: Vec<OsString> = vec![
            "info".into(),
            "--format".into(),
            "{{.MemTotal}}|{{.OperatingSystem}}".into(),
        ];
        let out = self.run(Path::new("."), &a, budget::QUICK).ok()?;
        let (total, os) = parse_engine_info(&String::from_utf8_lossy(&out.stdout))?;
        if !os.contains("Docker Desktop") {
            return None;
        }
        let a: Vec<OsString> = vec![
            "stats".into(),
            "--no-stream".into(),
            "--format".into(),
            "json".into(),
        ];
        let out = self.run(Path::new("."), &a, budget::QUICK).ok()?;
        let used = parse_stats(&String::from_utf8_lossy(&out.stdout))
            .ok()?
            .iter()
            .map(|c| c.memory)
            .sum();
        Some(EngineMemory { total, used })
    }

    /// One `docker stats --no-stream` sample of the named containers. Takes
    /// about two seconds: Docker measures over an interval.
    pub fn stats(&self, names: &[String]) -> Result<Vec<ContainerStats>> {
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut a: Vec<OsString> = vec![
            "stats".into(),
            "--no-stream".into(),
            "--format".into(),
            "json".into(),
        ];
        a.extend(names.iter().map(OsString::from));
        let out = self.run(Path::new("."), &a, budget::QUICK)?;
        parse_stats(&String::from_utf8_lossy(&out.stdout)).map_err(|message| ComposeError::Parse {
            command: describe(&self.program, &a),
            message,
        })
    }

    /// Every volume with its size. Slow (Docker walks the volumes): sample rarely.
    pub fn volumes(&self) -> Result<Vec<VolumeSize>> {
        let a: Vec<OsString> = vec![
            "system".into(),
            "df".into(),
            "-v".into(),
            "--format".into(),
            "json".into(),
        ];
        let out = self.run(Path::new("."), &a, budget::SLOW)?;
        parse_volumes(&String::from_utf8_lossy(&out.stdout)).map_err(|message| {
            ComposeError::Parse {
                command: describe(&self.program, &a),
                message,
            }
        })
    }

    /// The bytes the images of the Compose projects' containers take,
    /// stopped containers too: each image once, at its logical size.
    pub fn project_images(&self, projects: &[String]) -> Result<u64> {
        let mut images: Vec<String> = Vec::new();
        for p in projects {
            let a: Vec<OsString> = vec![
                "ps".into(),
                "-a".into(),
                "--filter".into(),
                format!("label=com.docker.compose.project={p}").into(),
                "--format".into(),
                "{{.Image}}".into(),
            ];
            let out = self.run(Path::new("."), &a, budget::QUICK)?;
            for i in String::from_utf8_lossy(&out.stdout).lines().map(str::trim) {
                if !i.is_empty() && !images.iter().any(|x| x == i) {
                    images.push(i.to_string());
                }
            }
        }
        let mut total = 0;
        for i in &images {
            let a: Vec<OsString> = vec![
                "image".into(),
                "inspect".into(),
                "--format".into(),
                "{{.Size}}".into(),
                "--".into(),
                i.into(),
            ];
            // An image removed meanwhile counts nothing.
            if let Ok(out) = self.run(Path::new("."), &a, budget::QUICK) {
                total += String::from_utf8_lossy(&out.stdout)
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(0);
            }
        }
        Ok(total)
    }

    /// The host ports every running Compose container on this engine
    /// publishes, with its project and service: who holds a port while no
    /// daemon of its stack runs (ADR-0096).
    pub fn published_by_projects(&self) -> Result<Vec<ProjectPort>> {
        let a: Vec<OsString> = vec![
            "ps".into(),
            "--filter".into(),
            "label=com.docker.compose.project".into(),
            "--format".into(),
            "{{.Label \"com.docker.compose.project\"}}\t{{.Label \"com.docker.compose.service\"}}\t{{.Ports}}".into(),
        ];
        let out = self.run(Path::new("."), &a, budget::QUICK)?;
        Ok(parse_project_ports(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Stop and remove the containers of the Compose project `project`,
    /// volumes and networks of other projects kept: what `down` does
    /// without its files, by the project's labels (ADR-0096).
    pub fn down_project(&self, project: &str) -> Result<()> {
        let a: Vec<OsString> = vec![
            "compose".into(),
            "-p".into(),
            project.into(),
            "down".into(),
            "--timeout".into(),
            "10".into(),
        ];
        self.run(Path::new("."), &a, budget::STOP).map(|_| ())
    }
}

/// A host port a running Compose container publishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectPort {
    pub project: String,
    pub service: String,
    /// On this machine.
    pub port: u16,
    /// In the container.
    pub target: u16,
    /// `tcp` or `udp`.
    pub proto: String,
}

/// Lines of `project\tservice\tports`, `ports` as `docker ps` writes them
/// (`127.0.0.1:4317-4318->4317-4318/tcp, [::]:80->80/tcp, 9000/tcp`): each
/// published host port and protocol once; an exposed port without a host
/// side is none.
pub fn parse_project_ports(text: &str) -> Vec<ProjectPort> {
    let range = |s: &str| -> Option<(u16, u16)> {
        match s.split_once('-') {
            Some((a, b)) => Some((a.parse().ok()?, b.parse().ok()?)),
            None => {
                let p = s.parse().ok()?;
                Some((p, p))
            }
        }
    };
    let mut out: Vec<ProjectPort> = Vec::new();
    for line in text.lines() {
        let mut f = line.splitn(3, '\t');
        let (Some(project), Some(service), Some(ports)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        if project.trim().is_empty() {
            continue;
        }
        for p in ports.split(',').map(str::trim) {
            let Some((host, inner)) = p.split_once("->") else {
                continue;
            };
            let (inner, proto) = inner.split_once('/').unwrap_or((inner, "tcp"));
            let Some((_, host)) = host.rsplit_once(':') else {
                continue;
            };
            let (Some((h0, h1)), Some((t0, _))) = (range(host), range(inner)) else {
                continue;
            };
            for (i, port) in (h0..=h1).enumerate() {
                let e = ProjectPort {
                    project: project.trim().to_string(),
                    service: service.trim().to_string(),
                    port,
                    target: t0.saturating_add(i as u16),
                    proto: proto.to_string(),
                };
                if !out.contains(&e) {
                    out.push(e);
                }
            }
        }
    }
    out
}

pub fn parse_stats(text: &str) -> std::result::Result<Vec<ContainerStats>, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Line {
        name: String,
        #[serde(rename = "CPUPerc")]
        cpu_perc: String,
        mem_usage: String,
    }
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let line: Line = serde_json::from_str(l).map_err(|e| e.to_string())?;
            let used = line.mem_usage.split('/').next().unwrap_or("").trim();
            Ok(ContainerStats {
                name: line.name,
                cpu: line
                    .cpu_perc
                    .trim()
                    .trim_end_matches('%')
                    .parse()
                    .unwrap_or(0.0),
                memory: parse_size(used).unwrap_or(0),
            })
        })
        .collect()
}

pub fn parse_volumes(json: &str) -> std::result::Result<Vec<VolumeSize>, String> {
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Df {
        #[serde(default)]
        volumes: Vec<Volume>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Volume {
        name: String,
        #[serde(default)]
        labels: String,
        #[serde(default)]
        size: String,
    }
    let df: Df = serde_json::from_str(json).map_err(|e| e.to_string())?;
    Ok(df
        .volumes
        .into_iter()
        .map(|v| VolumeSize {
            project: v
                .labels
                .split(',')
                .find_map(|kv| kv.strip_prefix("com.docker.compose.project="))
                .map(str::to_string),
            size: parse_size(&v.size).unwrap_or(0),
            name: v.name,
        })
        .collect())
}

/// `docker info --format "{{.MemTotal}}|{{.OperatingSystem}}"`: the bytes
/// and the engine's OS name.
pub fn parse_engine_info(text: &str) -> Option<(u64, String)> {
    let (total, os) = text.trim().split_once('|')?;
    Some((total.trim().parse().ok()?, os.trim().to_string()))
}

/// Docker's human sizes: `12B`, `37.56kB`, `1.2MB` (SI), `35.27MiB`, `31.35GiB` (binary).
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.'))?;
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mult: f64 = match unit.trim() {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        "KiB" => 1024.0,
        "MiB" => 1024.0 * 1024.0,
        "GiB" => 1024.0 * 1024.0 * 1024.0,
        "TiB" => 1024.0f64.powi(4),
        _ => return None,
    };
    Some((n * mult).round() as u64)
}

fn describe(program: &str, args: &[OsString]) -> String {
    let mut s = program.to_string();
    for a in args {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn published_ports_by_project_come_from_docker_ps() {
        let text = "shop-dev\totel\t127.0.0.1:4317-4318->4317-4318/tcp\n\
                    shop-dev\tweb\t0.0.0.0:80->8080/tcp, [::]:80->8080/tcp, 9000/tcp\n\
                    shop-dev\tdns\t127.0.0.1:5353->53/udp\n\
                    \tloose\t0.0.0.0:1234->1234/tcp\n\
                    docs-dev\tdb\t\n";
        let got = parse_project_ports(text);
        let ports: Vec<(&str, &str, u16, u16, &str)> = got
            .iter()
            .map(|p| {
                (
                    p.project.as_str(),
                    p.service.as_str(),
                    p.port,
                    p.target,
                    p.proto.as_str(),
                )
            })
            .collect();
        assert_eq!(
            ports,
            vec![
                ("shop-dev", "otel", 4317, 4317, "tcp"),
                ("shop-dev", "otel", 4318, 4318, "tcp"),
                ("shop-dev", "web", 80, 8080, "tcp"),
                ("shop-dev", "dns", 5353, 53, "udp"),
            ]
        );
    }

    #[test]
    fn probe_tells_a_lost_forward_from_a_silent_server() {
        use std::net::TcpListener;
        // Accepts and closes at once, like Docker Desktop with a lost forward.
        let closing = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = closing.local_addr().unwrap().to_string();
        let t = std::thread::spawn(move || {
            let (s, _) = closing.accept().unwrap();
            drop(s);
        });
        assert_eq!(probe(&a), Reach::ClosedAtOnce);
        t.join().unwrap();
        // Accepts and waits for the client, like a database.
        let silent = TcpListener::bind("127.0.0.1:0").unwrap();
        let b = silent.local_addr().unwrap().to_string();
        let t = std::thread::spawn(move || {
            let (s, _) = silent.accept().unwrap();
            std::thread::sleep(Duration::from_millis(800));
            drop(s);
        });
        assert_eq!(probe(&b), Reach::Open);
        t.join().unwrap();
        // Nobody listens.
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = free.local_addr().unwrap().to_string();
        drop(free);
        assert_eq!(probe(&c), Reach::Refused);
    }

    #[test]
    fn logs_merge_stdout_and_stderr_by_time() {
        let out = "2026-10-15T10:00:01.000000000Z ready\n2026-10-15T10:00:03.000000000Z query ok";
        let err = "2026-10-15T10:00:02.000000000Z ERROR: relation missing\n\tat line 4";
        assert_eq!(
            merge_by_time(out, err, 10),
            "2026-10-15T10:00:01.000000000Z ready\n2026-10-15T10:00:02.000000000Z ERROR: relation missing\n\tat line 4\n2026-10-15T10:00:03.000000000Z query ok"
        );
        assert_eq!(
            merge_by_time(out, err, 1),
            "2026-10-15T10:00:03.000000000Z query ok"
        );
    }

    const CONFIG: &str = r#"{"name":"probe","services":{
      "api":{"profiles":["container-app"],"environment":{"DB_URL":"http://db:5432/x","EMPTY":null},
             "ports":[{"mode":"ingress","host_ip":"127.0.0.1","target":8080,"published":"18080","protocol":"tcp"}]},
      "db":{"ports":[{"mode":"ingress","target":8081,"protocol":"tcp"}]}}}"#;

    const PS: &str = r#"{"Service":"db","Name":"probe-db-1","State":"running","Health":"healthy","ExitCode":0,"Publishers":[{"URL":"::","TargetPort":8081,"PublishedPort":54804,"Protocol":"tcp"},{"URL":"0.0.0.0","TargetPort":8081,"PublishedPort":54804,"Protocol":"tcp"},{"URL":"127.0.0.1","TargetPort":5432,"PublishedPort":15432,"Protocol":"tcp"}],"Status":"Up"}
{"Service":"queue","Name":"probe-queue-1","State":"running","Health":"starting","Publishers":[]}"#;

    #[test]
    fn stats_and_sizes() {
        assert_eq!(
            parse_engine_info("33610137600|Docker Desktop\n"),
            Some((33_610_137_600, "Docker Desktop".into()))
        );
        assert_eq!(
            parse_engine_info("16000000000|Ubuntu 24.04.1 LTS"),
            Some((16_000_000_000, "Ubuntu 24.04.1 LTS".into()))
        );
        assert_eq!(parse_engine_info(""), None);
        let text = r#"{"BlockIO":"1.63GB / 0B","CPUPerc":"12.50%","Container":"cb21","ID":"cb21","MemPerc":"0.11%","MemUsage":"35.27MiB / 31.35GiB","Name":"probe-db-1","NetIO":"1MB / 1MB","PIDs":"11"}"#;
        let s = parse_stats(text).unwrap();
        assert_eq!(s[0].name, "probe-db-1");
        assert_eq!(s[0].cpu, 12.5);
        assert_eq!(s[0].memory, (35.27 * 1024.0 * 1024.0f64).round() as u64);
        assert_eq!(parse_size("0B"), Some(0));
        assert_eq!(parse_size("37.56kB"), Some(37_560));
        assert_eq!(parse_size("1.5GiB"), Some(1_610_612_736));
        assert_eq!(parse_size("N/A"), None);
        let df = r#"{"Images":[],"Volumes":[{"Labels":"com.docker.compose.project=probe,com.docker.compose.volume=data","Name":"probe_data","Size":"122.4MB"},{"Labels":"","Name":"loose","Size":"N/A"}]}"#;
        let v = parse_volumes(df).unwrap();
        assert_eq!(v[0].project.as_deref(), Some("probe"));
        assert_eq!(v[0].size, 122_400_000);
        assert_eq!((v[1].project.as_deref(), v[1].size), (None, 0));
    }

    #[test]
    fn config_model() {
        let m = parse_config(CONFIG).unwrap();
        let api = &m.services["api"];
        assert_eq!(
            api.environment["DB_URL"].as_deref(),
            Some("http://db:5432/x")
        );
        assert_eq!(api.environment["EMPTY"], None);
        assert_eq!(api.ports[0].published.as_deref(), Some("18080"));
        assert_eq!(m.services["db"].ports[0].published, None);
        assert_eq!(api.profiles, ["container-app"]);
    }

    #[test]
    fn ps_lines_and_publishers() {
        let c = parse_ps(PS).unwrap();
        assert_eq!(c.len(), 2);
        assert!(c[0].is_ready() && !c[1].is_ready());
        assert_eq!(c[0].published(8081).as_deref(), Some("127.0.0.1:54804"));
        assert_eq!(c[0].published(5432).as_deref(), Some("127.0.0.1:15432"));
        assert_eq!(c[0].published(9999), None);
        assert!(parse_ps("").unwrap().is_empty());
        assert_eq!(parse_ps("[]").unwrap().len(), 0);
    }

    #[test]
    fn a_clean_environment_keeps_what_docker_needs_only() {
        let mut cmd = Command::new("docker");
        clean_env(&mut cmd);
        let kept: Vec<String> = cmd
            .get_envs()
            .map(|(k, _)| k.to_string_lossy().to_uppercase())
            .collect();
        assert!(
            kept.iter().all(|k| DOCKER_ENV.contains(&k.as_str())),
            "{kept:?}"
        );
        if std::env::var_os("PATH").is_some() {
            assert!(kept.iter().any(|k| k == "PATH"), "{kept:?}");
        }
        assert!(Docker::clean().clean_env && !Docker::default().clean_env);
    }

    #[test]
    fn base_args_name_project_and_files_and_skip_missing_env_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".env.defaults"), "").unwrap();
        let g = Group {
            name: "app".into(),
            project: "p-dev".into(),
            files: vec![dir.path().join("a.yml"), dir.path().join("b.yml")],
            env_files: vec![dir.path().join(".env.defaults"), dir.path().join(".env")],
            networks: vec![],
            services: vec!["db".into()],
            dir: dir.path().into(),
            env: BTreeMap::new(),
        };
        let a: Vec<String> = g
            .base_args()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        assert_eq!(&a[..3], ["compose", "-p", "p-dev"]);
        assert_eq!(a.iter().filter(|x| *x == "-f").count(), 2);
        assert_eq!(
            a.iter().filter(|x| *x == "--env-file").count(),
            1,
            "missing .env must be skipped: {a:?}"
        );
    }

    #[test]
    fn the_main_overlay_holds_the_tcp_ports_of_main_ports_only() {
        let model = parse_config(
            r#"{
              "services": {
                "web": {"ports": [{"target": 80, "published": "8290", "protocol": "tcp"},
                                  {"target": 81, "published": "8291", "host_ip": "127.0.0.1"},
                                  {"target": 53, "published": "5353", "protocol": "udp"},
                                  {"target": 9000}]},
                "db": {"ports": [{"target": 3306, "published": "3306"}]},
                "worker": {}
              }
            }"#,
        )
        .unwrap();
        let (y, held) = main_overlay(&model, &["web".to_string(), "worker".to_string()], &[], 0)
            .unwrap()
            .unwrap();
        assert!(
            y.contains("\"web\":\n    ports: !override\n      - \"127.0.0.1::80\"\n      - \"127.0.0.1::81\"\n      - \"5353:53/udp\"\n      - \"9000\""),
            "{y}"
        );
        // Not named: Docker's, as the files say.
        assert!(!y.contains("db") && !y.contains("worker"), "{y}");
        assert_eq!(
            held,
            vec![
                HeldPort {
                    service: "web".into(),
                    target: 80,
                    fixed: 8290,
                    host_ip: None
                },
                HeldPort {
                    service: "web".into(),
                    target: 81,
                    fixed: 8291,
                    host_ip: Some("127.0.0.1".into())
                },
            ]
        );
        // Nothing to hold: no overlay.
        assert_eq!(
            main_overlay(&model, &["worker".to_string()], &[], 0).unwrap(),
            None
        );
        assert!(main_overlay(&model, &["nope".to_string()], &[], 0).is_err());
    }

    #[test]
    fn a_lane_overlay_moves_ports_and_renames_what_projects_would_share() {
        let model = parse_config(
            r#"{
              "services": {
                "db": {"container_name": "shop-db",
                       "ports": [{"target": 5432, "published": "5432", "host_ip": "127.0.0.1", "protocol": "tcp"}]},
                "dns": {"ports": [{"target": 53, "published": "5353", "protocol": "udp"},
                                  {"target": 8080}]},
                "mail": {"ports": [{"target": 8025, "published": "8025"}]},
                "worker": {}
              },
              "networks": {"default": {"name": "shop-fix_default"}, "edge": {"name": "edge", "external": true}},
              "volumes": {"data": {"name": "shop-fix_data"}, "fixed": {"name": "shared-files"}, "keep": {"name": "kept", "external": true}}
            }"#,
        )
        .unwrap();
        let y = lane_overlay(
            &model,
            "shop-fix",
            "fix",
            100,
            &["mail".to_string()],
            &["edge".to_string()],
            &[],
        )
        .unwrap();
        assert!(y.contains("\"db\":\n    ports: !override\n      - \"127.0.0.1:5532:5432\"\n    container_name: !reset null"), "{y}");
        assert!(
            y.contains("- \"5453:53/udp\"") && y.contains("- \"8080\""),
            "{y}"
        );
        assert!(
            !y.contains("\"mail\""),
            "a shared service stays as it is: {y}"
        );
        assert!(!y.contains("\"worker\""), "{y}");
        assert!(y.contains("\"edge\":\n    name: \"edge-fix\""), "{y}");
        assert!(
            !y.contains("default") && !y.contains("shop-fix_data"),
            "names of the lane's project are its own already: {y}"
        );
        assert!(
            y.contains("\"fixed\":\n    name: \"shared-files-fix\""),
            "{y}"
        );
        assert!(!y.contains("kept"), "external volumes stay: {y}");
        let over = lane_overlay(&model, "shop-fix", "fix", 65000, &[], &[], &[]);
        assert!(over.is_err());
        // A service built under a fixed image name builds a lane's own image:
        // a lane's restart must not tag the main tree's (#662).
        let model = parse_config(
            r#"{"services": {
                 "mock": {"image": "shop/mock:dev", "build": {"context": "."}},
                 "plain": {"build": {"context": "."}},
                 "db": {"image": "postgres:17"}
               }}"#,
        )
        .unwrap();
        let y = lane_overlay(&model, "shop-fix", "fix", 100, &[], &[], &[]).unwrap();
        assert!(y.contains("\"mock\":\n    image: \"shop-fix-mock\""), "{y}");
        assert!(
            !y.contains("\"plain\"") && !y.contains("\"db\""),
            "Compose names a built image after the project already; a pulled one is shared: {y}"
        );
    }

    fn announced(entries: &[&str]) -> Vec<AnnouncedPort> {
        entries
            .iter()
            .map(|e| AnnouncedPort::parse(e).unwrap())
            .collect()
    }

    const MEDIA: &str = r#"{"services":{
        "media":{"ports":[{"target":7880,"published":"7880","host_ip":"127.0.0.1"},
                          {"target":7881,"published":"7881","host_ip":"127.0.0.1","protocol":"tcp"},
                          {"target":7882,"published":"7882","protocol":"udp"}]},
        "db":{"ports":[{"target":7881,"published":"17881"}]}}}"#;

    #[test]
    fn a_lane_moves_an_announced_port_inside_the_container_too() {
        let model = parse_config(MEDIA).unwrap();
        let a = announced(&["media:7881", "media:7882/udp"]);
        let y = lane_overlay(&model, "rtc-fix", "fix", 100, &[], &[], &a).unwrap();
        assert!(
            y.contains(
                "\"media\":\n    ports: !override\n      - \"127.0.0.1:7980:7880\"\n      - \"127.0.0.1:7981:7981\"\n      - \"7982:7982/udp\""
            ),
            "{y}"
        );
        // Another service's port of the same number moves on the host only.
        assert!(y.contains("- \"17981:7881\""), "{y}");
        // Without the entry: the host side only, as before.
        let y = lane_overlay(&model, "rtc-fix", "fix", 100, &[], &[], &[]).unwrap();
        assert!(y.contains("- \"127.0.0.1:7981:7881\""), "{y}");
        // A shared service is the main tree's: left alone.
        let y = lane_overlay(&model, "rtc-fix", "fix", 100, &["media".into()], &[], &a).unwrap();
        assert!(!y.contains("\"media\""), "{y}");
        // Moved onto a port the container has already: refused.
        let e = lane_overlay(
            &model,
            "rtc-fix",
            "fix",
            1,
            &[],
            &[],
            &announced(&["media:7880"]),
        )
        .unwrap_err();
        assert!(
            e.contains("moves to 7881") && e.contains("127.0.0.1:7881:7881"),
            "{e}"
        );
        // On a node nothing is published, announced or not.
        let y = node_overlay(&model, "rtc-ab12", "ab12", &NodeOptions::default()).unwrap();
        assert!(!y.contains("7981"), "{y}");
    }

    #[test]
    fn the_main_slot_leaves_an_announced_port_to_docker() {
        let model = parse_config(MEDIA).unwrap();
        let (y, held) = main_overlay(
            &model,
            &["media".to_string()],
            &announced(&["media:7881", "media:7882/udp"]),
            0,
        )
        .unwrap()
        .unwrap();
        assert!(
            y.contains(
                "- \"127.0.0.1::7880\"\n      - \"127.0.0.1:7881:7881\"\n      - \"7882:7882/udp\""
            ),
            "{y}"
        );
        assert_eq!(held.len(), 1, "{held:?}");
        assert_eq!(held[0].target, 7880);
        // Only announced ports: nothing held, no overlay.
        let only = parse_config(
            r#"{"services":{"media":{"ports":[{"target":7881,"published":"7881"}]}}}"#,
        )
        .unwrap();
        assert_eq!(
            main_overlay(
                &only,
                &["media".to_string()],
                &announced(&["media:7881"]),
                0
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn a_shifted_main_tree_moves_host_and_announced_ports_and_keeps_its_names() {
        let model = parse_config(
            r#"{
              "services": {
                "db": {"container_name": "shop-db",
                       "ports": [{"target": 5432, "published": "5432", "host_ip": "127.0.0.1"}]},
                "web": {"ports": [{"target": 80, "published": "8290"},
                                  {"target": 9000},
                                  {"target": 53, "published": "5353", "protocol": "udp"},
                                  {"target": 7000, "published": "7000-7002"}]},
                "media": {"ports": [{"target": 7881, "published": "7881"}]},
                "worker": {}
              },
              "networks": {"edge": {"name": "edge"}},
              "volumes": {"data": {"name": "shop-data"}}
            }"#,
        )
        .unwrap();
        let (y, held) = main_overlay(
            &model,
            &["web".to_string()],
            &announced(&["media:7881"]),
            1000,
        )
        .unwrap()
        .unwrap();
        // Host ports move; the container's own stay, but an announced one.
        assert!(
            y.contains("\"db\":\n    ports: !override\n      - \"127.0.0.1:6432:5432\""),
            "{y}"
        );
        assert!(
            y.contains("\"media\":\n    ports: !override\n      - \"8881:8881\""),
            "{y}"
        );
        // A held port is held on its shifted number; the rest moves.
        assert!(
            y.contains("- \"127.0.0.1::80\"\n      - \"9000\"\n      - \"6353:53/udp\"\n      - \"8000-8002:7000\""),
            "{y}"
        );
        assert_eq!(
            held,
            vec![HeldPort {
                service: "web".into(),
                target: 80,
                fixed: 9290,
                host_ip: None
            }]
        );
        // The main tree's names stay: no rename, no container name reset.
        assert!(!y.contains("container_name") && !y.contains("name:"), "{y}");
        assert!(!y.contains("worker") && !y.contains("networks"), "{y}");
        assert!(y.contains("shifted by 1000"), "{y}");
        // Without `main_ports`, a shift alone writes it as well.
        let (y, held) = main_overlay(&model, &[], &[], 2000).unwrap().unwrap();
        assert!(held.is_empty());
        assert!(y.contains("- \"10290:80\""), "{y}");
        // An announced port that would move onto another port inside it.
        let clash = parse_config(
            r#"{"services":{"media":{"ports":[{"target":7881,"published":"7881"},{"target":8881}]}}}"#,
        )
        .unwrap();
        let e = main_overlay(&clash, &[], &announced(&["media:7881"]), 1000).unwrap_err();
        assert!(e.contains("on this machine"), "{e}");
        assert!(
            main_overlay(&model, &[], &[], 60000).is_err(),
            "beyond 65535"
        );
    }

    #[test]
    fn an_announced_port_is_published_one_to_one_on_a_fixed_port() {
        let model = parse_config(
            r#"{"services":{
              "media":{"ports":[{"target":7881,"published":"7881"},
                                {"target":7882,"published":"7882","protocol":"udp"},
                                {"target":7883,"published":"17883"},
                                {"target":7884},
                                {"target":7885,"published":"7885-7890"}]}}}"#,
        )
        .unwrap();
        check_announced(&model, &announced(&["media:7881", "media:7882/udp"])).unwrap();
        let e = check_announced(
            &model,
            &announced(&[
                "media:7882",
                "media:7883",
                "media:7884",
                "media:7885",
                "nope:1",
            ]),
        )
        .unwrap_err();
        for want in [
            "`media:7882`: the Compose files do not publish it; publish it 1:1 (\"7882:7882\")",
            "`media:7883` is published as \"17883:7883\"",
            "`media:7884` is published on a port Docker assigns",
            "`media:7885` is published as \"7885-7890:7885\"",
            "`nope:1`: the Compose files have no service `nope`",
        ] {
            assert!(e.contains(want), "{want}\n{e}");
        }
    }

    #[test]
    fn every_call_of_a_group_gets_its_port_variables() {
        let env: BTreeMap<String, String> =
            [("DEVSTACK_PORT_MEDIA_7881".to_string(), "7981".to_string())].into();
        for docker in [Docker::default(), Docker::clean()] {
            let cmd = docker.command(Path::new("."), &[], &env);
            let set: Vec<(String, String)> = cmd
                .get_envs()
                .filter_map(|(k, v)| {
                    Some((
                        k.to_string_lossy().into_owned(),
                        v?.to_string_lossy().into_owned(),
                    ))
                })
                .collect();
            assert!(
                set.contains(&("DEVSTACK_PORT_MEDIA_7881".into(), "7981".into())),
                "clean: {}: {set:?}",
                docker.clean_env
            );
        }
        // The main tree's group: the files' ports.
        let stack = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.rtc]\nproject = \"p\"\nfiles = [\"c.yml\"]\nservices = [\"media\"]\nannounced_ports = [\"media:7881\", \"media:7881/udp\"]\n",
            Path::new("t.toml"),
        )
        .unwrap();
        let g = Group::from_config("rtc", &stack.compose["rtc"], Path::new("."));
        assert_eq!(
            g.env,
            [
                ("DEVSTACK_LANE".to_string(), "main".to_string()),
                ("DEVSTACK_LANE_SUFFIX".to_string(), String::new()),
                ("DEVSTACK_PORT_MEDIA_7881".to_string(), "7881".to_string())
            ]
            .into()
        );
    }

    #[test]
    fn a_node_overlay_publishes_nothing() {
        let model = parse_config(
            r#"{"services":{"db":{"ports":[{"target":5432,"published":"5432"}],"container_name":"shop-db"},
                "cache":{}},"networks":{"default":{"name":"shop_default"}}}"#,
        )
        .unwrap();
        let y = node_overlay(&model, "shop-ab12", "ab12", &NodeOptions::default()).unwrap();
        assert!(y.contains("ports: !reset []"), "{y}");
        assert!(y.contains("container_name: !reset null"), "{y}");
        assert!(!y.contains("5432"), "{y}");
        let isolated = NodeOptions {
            isolated: true,
            ..NodeOptions::default()
        };
        let y = node_overlay(&model, "shop-ab12", "ab12", &isolated).unwrap();
        assert!(y.contains("internal: true"), "{y}");
    }

    #[test]
    fn an_external_network_is_renamed_only_when_the_group_owns_it() {
        let model = parse_config(
            r#"{"services":{"web":{}},
                "networks":{"edge":{"name":"edge","external":true},"proxy":{"name":"proxy","external":true}}}"#,
        )
        .unwrap();
        let y = lane_overlay(&model, "shop-fix", "fix", 0, &[], &["edge".into()], &[]).unwrap();
        assert!(
            y.contains(
                "\"edge\":
    name: \"edge-fix\""
            ),
            "{y}"
        );
        assert!(
            !y.contains("proxy"),
            "someone else's network stays as it is: {y}"
        );
    }

    #[test]
    fn on_linux_the_containers_get_host_docker_internal_from_the_gateway() {
        // #660: Docker Desktop knows the name; a Linux engine does not.
        let model = parse_config(r#"{"services":{"api":{},"web":{}}}"#).unwrap();
        let y = host_gateway_overlay(&model).unwrap();
        for s in ["\"api\"", "\"web\""] {
            assert!(
                y.contains(&format!(
                    "  {s}:\n    extra_hosts:\n      - \"host.docker.internal:host-gateway\"\n"
                )),
                "{y}"
            );
        }
        assert!(y.starts_with("# Written by devstack"), "{y}");
        assert!(host_gateway_overlay(&Model::default()).is_none());
        assert_eq!(
            hosts_overlay(&model).is_some(),
            cfg!(target_os = "linux"),
            "only Linux gets it"
        );
    }

    #[test]
    fn the_hosts_overlay_covers_every_container_that_can_take_extra_hosts() {
        // The group names `api` and `vpn`; Compose starts `db` too
        // (`depends_on`). `vpn` shares `api`'s network namespace, `probe` the
        // host's, `side` another container's: Docker refuses `extra_hosts`
        // there.
        let model = parse_config(
            r#"{"services":{
                "api":{"depends_on":{"db":{"condition":"service_started"}}},
                "db":{},
                "vpn":{"network_mode":"service:api"},
                "probe":{"network_mode":"host"},
                "side":{"network_mode":"container:abc"},
                "jail":{"network_mode":"none"}}}"#,
        )
        .unwrap();
        let y = host_gateway_overlay(&model).unwrap();
        let has = |s: &str| y.contains(&format!("  \"{s}\":\n    extra_hosts:"));
        for s in ["vpn", "probe", "side"] {
            assert!(!has(s), "{s} cannot take extra_hosts: {y}");
        }
        assert!(has("db"), "a dependency Compose starts gets it too: {y}");
        assert!(has("api") && has("jail"), "{y}");
        let only_shared =
            parse_config(r#"{"services":{"vpn":{"network_mode":"service:api"}}}"#).unwrap();
        assert!(host_gateway_overlay(&only_shared).is_none());
    }

    #[test]
    fn a_projects_networks_and_their_subnets_are_read_from_docker() {
        assert_eq!(
            parse_ps_networks("shop_default,edge\nshop_default\n\nhost\nnone\r\n"),
            vec!["edge".to_string(), "shop_default".to_string()]
        );
        let s = parse_subnets("172.18.0.0/16 fd00:1::/64 \n10.5.0.0/24 172.18.0.0/16 junk");
        assert_eq!(
            s,
            vec![
                Ipv4Subnet::parse("10.5.0.0/24").unwrap(),
                Ipv4Subnet::parse("172.18.0.0/16").unwrap()
            ]
        );
        let net = Ipv4Subnet::parse("172.18.0.0/16").unwrap();
        assert!(net.contains("172.18.4.2".parse().unwrap()));
        assert!(!net.contains("172.19.0.2".parse().unwrap()));
        let all = Ipv4Subnet::parse("0.0.0.0/0").unwrap();
        assert!(all.contains("8.8.8.8".parse().unwrap()));
        let one = Ipv4Subnet::parse("127.0.0.3/32").unwrap();
        assert!(one.contains("127.0.0.3".parse().unwrap()));
        assert!(!one.contains("127.0.0.4".parse().unwrap()));
        assert!(Ipv4Subnet::parse("10.0.0.0/33").is_none());
    }

    #[test]
    fn the_bridges_gateway_is_its_first_ipv4_address() {
        assert_eq!(
            parse_bridge_gateway("172.17.0.1 \n"),
            Some(std::net::Ipv4Addr::new(172, 17, 0, 1))
        );
        assert_eq!(
            parse_bridge_gateway("fd00::1 10.0.0.1 "),
            Some(std::net::Ipv4Addr::new(10, 0, 0, 1))
        );
        assert_eq!(parse_bridge_gateway(" \n"), None);
        assert_eq!(parse_bridge_gateway("<no value>"), None);
    }

    #[test]
    fn a_profiles_limits_cap_single_containers() {
        // A tree on this machine: only the limited container gets lines,
        // and the files' own `mem_limit`/`cpus` go (#666).
        let limits: BTreeMap<String, Limit> = [(
            "db".to_string(),
            Limit {
                cpus: Some(4.0),
                memory: Some(8 << 30),
            },
        )]
        .into();
        let y = limits_overlay(&limits).unwrap();
        assert!(y.contains("\"db\":\n    mem_limit: !reset null"), "{y}");
        assert!(
            y.contains("memory: \"8589934592b\"") && y.contains("cpus: \"4.00\""),
            "{y}"
        );
        assert!(limits_overlay(&BTreeMap::new()).is_none());
        // Only what the profile sets goes: a cap on CPU leaves the files'
        // `mem_limit` and `pids_limit` as they are.
        let cpu_only: BTreeMap<String, Limit> = [(
            "db".to_string(),
            Limit {
                cpus: Some(2.0),
                memory: None,
            },
        )]
        .into();
        let y = limits_overlay(&cpu_only).unwrap();
        assert!(y.contains("    cpus: !reset null"), "{y}");
        assert!(
            !y.contains("mem_limit") && !y.contains("memswap_limit") && !y.contains("pids_limit"),
            "{y}"
        );
        // On a node: the tighter of the node's limit and the profile's.
        let model = parse_config(r#"{"services":{"db":{},"web":{}}}"#).unwrap();
        let o = NodeOptions {
            memory: Some(4 << 30),
            cpus: Some(8.0),
            limits,
            ..NodeOptions::default()
        };
        let y = node_overlay(&model, "shop-ab12", "ab12", &o).unwrap();
        let db = &y[y.find("\"db\"").unwrap()..y.find("\"web\"").unwrap()];
        let web = &y[y.find("\"web\"").unwrap()..];
        assert!(
            db.contains("memory: \"4294967296b\""),
            "the node's is tighter: {y}"
        );
        assert!(
            db.contains("cpus: \"4.00\""),
            "the profile's is tighter: {y}"
        );
        assert!(web.contains("cpus: \"8.00\""), "{y}");
    }

    #[test]
    fn an_isolated_node_overlay_marks_networks_not_services_named_alike() {
        // A service named like a network: the old text search put
        // `internal: true` under the service.
        let model = parse_config(
            r#"{"services":{"backend":{"build":{"context":"/src/api"}},"db":{}},
                "networks":{"backend":{"name":"shop_backend"},"default":{"name":"shop-ab12_default"}}}"#,
        )
        .unwrap();
        let o = NodeOptions {
            isolated: true,
            no_ipv6: true,
            build_offline: true,
            memory: Some(2 << 30),
            cpus: Some(1.5),
            pids: Some(512),
            build_images: [("backend".to_string(), "devstack-build-x".to_string())].into(),
            ..NodeOptions::default()
        };
        let y = node_overlay(&model, "shop-ab12", "ab12", &o).unwrap();
        let services = &y[y.find("services:").unwrap()..y.find("networks:").unwrap()];
        let networks = &y[y.find("networks:").unwrap()..];
        assert!(!services.contains("internal"), "{y}");
        assert!(
            networks.contains(
                "  \"backend\":
    name: \"shop_backend-ab12\"
    internal: true
    enable_ipv6: false"
            ),
            "{y}"
        );
        assert!(
            networks.contains(
                "  \"default\":
    internal: true"
            ),
            "{y}"
        );
        assert!(
            services.contains("memory: \"2147483648b\"") && services.contains("cpus: \"1.50\""),
            "{y}"
        );
        assert!(services.contains("pids: 512"), "{y}");
        assert!(
            services.contains(
                "build:
      network: none"
            ),
            "{y}"
        );
        assert!(services.contains("image: \"devstack-build-x\""), "{y}");
    }

    #[test]
    fn compose_nulls_read_as_empty() {
        let m = parse_config(
            r#"{"services":{"db":{"environment":null,"ports":null,"profiles":null,"volumes":null,"cap_add":null}},"networks":null,"volumes":null}"#,
        )
        .unwrap();
        assert!(m.services["db"].ports.is_empty());
        let c = parse_ps(
            r#"{"Service":"db","Name":"x","State":"running","Health":"","Publishers":null}"#,
        )
        .unwrap();
        assert!(c[0].publishers.is_empty());
    }

    #[test]
    fn a_port_bound_to_one_address_is_reached_there() {
        let c = parse_ps(
            r#"{"Service":"db","Name":"x","State":"running","Publishers":[{"URL":"10.0.0.7","TargetPort":5432,"PublishedPort":15432},{"URL":"::","TargetPort":80,"PublishedPort":8080},{"URL":"fd00::1","TargetPort":81,"PublishedPort":8081}]}"#,
        )
        .unwrap();
        assert_eq!(c[0].published(5432).as_deref(), Some("10.0.0.7:15432"));
        assert_eq!(c[0].published(80).as_deref(), Some("[::1]:8080"));
        assert_eq!(c[0].published(81).as_deref(), Some("[fd00::1]:8081"));
    }

    #[test]
    fn a_call_that_takes_too_long_is_ended() {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-Command", "Start-Sleep -Seconds 20"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("20");
            c
        };
        no_window(&mut cmd);
        let t0 = std::time::Instant::now();
        assert!(
            output_within(cmd, Duration::from_millis(300))
                .unwrap()
                .is_none()
        );
        assert!(t0.elapsed() < Duration::from_secs(10));
        let mut echo = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/C", "echo hi"]);
            c
        } else {
            let mut c = Command::new("echo");
            c.arg("hi");
            c
        };
        no_window(&mut echo);
        let out = output_within(echo, Duration::from_secs(20))
            .unwrap()
            .unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("hi"));
    }
}
