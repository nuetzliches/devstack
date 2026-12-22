//! The CLI as a client of the daemon's API (ADR-0007): it implements no
//! lifecycle logic of its own.

use anyhow::{Context, Result, anyhow, bail};
use devstack_node::share::GpuNeed;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Client {
    base: String,
    token: String,
    agent: ureq::Agent,
    /// The daemon's version from `daemon.json` (empty: a daemon older than
    /// the field).
    version: String,
    /// `/v1/lanes/<name>` when the CLI runs in a lane's working tree: every
    /// call goes to that lane's API (plan §3.5).
    prefix: String,
    /// The lane of this worktree when it is not started: its kept logs
    /// stay readable (ADR-0132), nothing else of it answers.
    stopped: Option<String>,
}

/// A linked `git worktree` of a repository whose main working tree has a
/// stack file: it runs as a lane of the main tree's daemon (plan §3.5).
#[derive(Debug, Clone)]
pub struct Worktree {
    /// The worktree's root.
    pub path: PathBuf,
    /// The main working tree's stack file.
    pub main_file: PathBuf,
}

static WORKTREE: std::sync::OnceLock<Option<Worktree>> = std::sync::OnceLock::new();

/// What this process is to the daemon (`X-Devstack-Client`, ADR-0067):
/// `cli` unless the MCP server says otherwise at its start.
static CLIENT: std::sync::OnceLock<&'static str> = std::sync::OnceLock::new();

/// This process serves MCP: its requests say `mcp` (ADR-0067).
pub fn serve_as(client: &'static str) {
    let _ = CLIENT.set(client);
}

/// The worktree the CLI runs in, if it is a lane (decided once per process).
pub fn worktree() -> Option<&'static Worktree> {
    WORKTREE.get().and_then(Option::as_ref)
}

/// Two spellings of one directory (`D:/x` from git, `D:\X` from a shell).
fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s.trim_end_matches('/').to_string();
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    // The same directory under another name: macOS's temporary directories
    // are under /var, a link to /private/var, and a shell's working
    // directory is the real path.
    norm(a) == norm(b)
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

/// `<repo>/.git` is a file `gitdir: <main>/.git/worktrees/<name>` in a linked
/// worktree; the main working tree is then `<main>`.
pub fn main_tree_of(repo: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(repo.join(".git")).ok()?;
    let dir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
    let dir = if dir.is_relative() {
        repo.join(dir)
    } else {
        dir
    };
    let worktrees = dir.parent()?;
    if worktrees.file_name()? != "worktrees" {
        return None;
    }
    let git = worktrees.parent()?;
    if git.file_name()? != ".git" {
        return None;
    }
    Some(git.parent()?.to_path_buf())
}

/// How long a call that should answer at once may take (the liveness probe):
/// a daemon that accepts and never answers is reported, not waited for.
const PROBE: Duration = Duration::from_secs(10);

impl Client {
    /// Connect to a running daemon of this stack, if there is one.
    pub fn connect(state_dir: &Path) -> Option<Self> {
        Self::probe(state_dir).ok().flatten()
    }

    /// `Ok(None)`: no daemon runs (no `daemon.json`, or its process is gone).
    /// `Err`: one runs but does not answer (it hangs, or its port belongs to
    /// a process that accepts and never answers).
    pub fn probe(state_dir: &Path) -> Result<Option<Self>> {
        let Some(info) = devstack_daemon::read_info(state_dir) else {
            return Ok(None);
        };
        if !pid_alive(info.pid) {
            return Ok(None); // a stale daemon.json: the daemon was killed
        }
        if info.stopping {
            return Ok(None); // on its way out: `ensure_daemon` waits for it
        }
        let Some(token) = devstack_daemon::token::load() else {
            return Ok(None);
        };
        // Long enough for a lane's move to a node, which the daemon answers
        // when done (it waits up to 30 minutes itself). A start on a node
        // answers at once and is followed.
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(1900)))
            .http_status_as_error(false)
            .build()
            .new_agent();
        let mut c = Self {
            base: format!("http://127.0.0.1:{}", info.port),
            token,
            agent,
            version: info.version,
            prefix: String::new(),
            stopped: None,
        };
        match c.call_timeout("GET", "/v1/stack", None, Some(PROBE)) {
            Ok((s, _)) if s < 400 => {}
            // It ends with its last tree (ADR-0095) and has just decided to:
            // as good as gone once it says so in `daemon.json`, which
            // `ensure_daemon` then waits on.
            Ok((503, body))
                if serde_json::from_str::<Value>(&body).is_ok_and(|v| v["ending"] == true) =>
            {
                let t0 = Instant::now();
                while t0.elapsed() < Duration::from_secs(5)
                    && devstack_daemon::read_info(state_dir)
                        .is_some_and(|i| !i.stopping && pid_alive(i.pid))
                {
                    std::thread::sleep(Duration::from_millis(100));
                }
                return Ok(None);
            }
            Ok((s, body)) => bail!(
                "the daemon (pid {}, port {}) refused: {} (HTTP {s})",
                info.pid,
                info.port,
                error_text(&body)
            ),
            Err(e) if is_refused(&e) => return Ok(None), // starting, or just gone
            Err(e) => bail!(
                "the daemon of this stack (pid {}, port {}) does not answer: {e:#}; \
                 if it hangs, end that process and run `devstack up` again",
                info.pid,
                info.port
            ),
        }
        if let Some(wt) = worktree() {
            // The lane of this worktree, if it is started (`up` starts it).
            let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes")?)?;
            let me = devstack_proc::long_path(&wt.path);
            let mine = |l: &&Value| {
                l["path"]
                    .as_str()
                    .map(|p| same_dir(&devstack_proc::long_path(Path::new(p)), &me))
                    == Some(true)
            };
            if let Some(l) = lanes.iter().filter(mine).find(|l| l["active"] != false) {
                c.prefix = format!("/v1/lanes/{}", l["name"].as_str().unwrap_or(""));
            } else {
                c.prefix = "/v1/lanes/-".into(); // not a lane yet: every call says so
                c.stopped = lanes
                    .iter()
                    .find(mine)
                    .and_then(|l| l["name"].as_str())
                    .map(str::to_string);
            }
        }
        Ok(Some(c))
    }

    /// The lane this client talks to, if any.
    pub fn lane(&self) -> Option<&str> {
        self.prefix.strip_prefix("/v1/lanes/")
    }

    /// Register this worktree as a lane (and make sure the shared
    /// infrastructure runs); from then on calls go to it.
    ///
    /// On a node (`on`) the daemon answers `202` once the lane is leased
    /// and goes on syncing and starting it there: this follows the lane's
    /// `moving` until it runs there (or its start failed, an error), at most
    /// `within`, and tells `progress` each new step.
    #[allow(clippy::too_many_arguments)]
    pub fn join_lane(
        &mut self,
        wt: &Worktree,
        workers: bool,
        force: bool,
        on: Option<&str>,
        profile: Option<&str>,
        gpus: Option<GpuNeed>,
        within: Option<Duration>,
        mut progress: impl FnMut(&Value),
    ) -> Result<String> {
        let (status, body) = self.call_raw(
            "POST",
            "/v1/lanes",
            Some(serde_json::json!({
                "path": wt.path, "infra": on.is_none(), "workers": workers, "force": force, "on": on,
                "profile": profile, "gpus": gpus
            })),
        )?;
        if status >= 400 {
            bail!("{}", error_text(&body));
        }
        let name = serde_json::from_str::<Value>(&body)?["name"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if status == 202 {
            self.follow_start(&name, within, &mut progress)?;
        }
        self.prefix = format!("/v1/lanes/{name}");
        self.stopped = None;
        Ok(name)
    }

    /// Follow the start of lane `name` on a node until it runs there; its
    /// error if it failed.
    fn follow_start(
        &self,
        name: &str,
        within: Option<Duration>,
        progress: &mut dyn FnMut(&Value),
    ) -> Result<()> {
        let t0 = Instant::now();
        let mut last = Value::Null;
        loop {
            let lanes: Vec<Value> = serde_json::from_str(&self.get("/v1/lanes")?)?;
            let Some(lane) = lanes.into_iter().find(|l| l["name"] == name) else {
                bail!("lane `{name}` is gone (its worktree was removed?)");
            };
            let m = &lane["moving"];
            if m.is_object() {
                if let Some(e) = m["error"].as_str() {
                    bail!("{e}");
                }
                if *m != last {
                    progress(m);
                    last = m.clone();
                }
            } else if lane["active"] == true {
                return Ok(());
            } else {
                bail!("lane `{name}`: its start on the node ended, and it does not run");
            }
            if within.is_some_and(|w| t0.elapsed() > w) {
                bail!(
                    "lane `{name}` is still starting on its node after {} s ({}); it continues: \
                     `devstack lane list` shows how far it got",
                    t0.elapsed().as_secs(),
                    m["what"].as_str().unwrap_or("")
                );
            }
            std::thread::sleep(Duration::from_millis(700));
        }
    }

    /// The lane of this worktree when it is not started (its kept logs
    /// answer, ADR-0132).
    pub fn stopped_lane(&self) -> Option<&str> {
        self.stopped.as_deref()
    }

    /// The path a call goes to: in a lane's worktree, the lane's API.
    fn route(&self, path: &str) -> Result<String> {
        if self.prefix == "/v1/lanes/-"
            && path.starts_with("/v1/")
            && !path.starts_with("/v1/lanes")
        {
            if let Some(lane) = &self.stopped
                && kept_log_read(path)
            {
                return Ok(format!("/v1/lanes/{lane}{path}"));
            }
            bail!("this worktree's lane is not started: run `devstack up` here");
        }
        Ok(
            if path.starts_with("/v1/") && !path.starts_with("/v1/lanes") {
                format!("{}{path}", self.prefix)
            } else {
                path.to_string()
            },
        )
    }

    pub(crate) fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> Result<(u16, String)> {
        self.call_raw(method, &self.route(path)?, body)
    }

    /// Without the lane prefix: the main daemon's own routes.
    pub fn call_raw(&self, method: &str, path: &str, body: Option<Value>) -> Result<(u16, String)> {
        self.call_timeout(method, path, body, None)
    }

    /// One request; `timeout` replaces the agent's long one, `None` for
    /// it, `Some(None)` for no timeout at all (a stream).
    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        timeout: Option<Option<Duration>>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
        let req = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("Authorization", format!("Bearer {}", self.token))
            .header("X-Devstack-Client", *CLIENT.get().unwrap_or(&"cli"));
        let req = match body {
            Some(b) => req
                .header("Content-Type", "application/json")
                .body(b.to_string())?,
            None => req.body(String::new())?,
        };
        let resp = match timeout {
            Some(t) => {
                let req = self.agent.configure_request(req).timeout_global(t).build();
                self.agent.run(req)
            }
            None => self.agent.run(req),
        };
        resp.map_err(|e| anyhow!("daemon: {e}"))
    }

    /// A 404 without a body is a route the daemon does not have (an older
    /// daemon): said here, for every method.
    fn call_timeout(
        &self,
        method: &str,
        path: &str,
        body: Option<Value>,
        timeout: Option<Duration>,
    ) -> Result<(u16, String)> {
        let mut resp = self.request(method, path, body, timeout.map(Some))?;
        let status = resp.status().as_u16();
        let text = resp.body_mut().read_to_string().unwrap_or_default();
        if status == 404 && text.trim().is_empty() {
            bail!("{}", self.no_route(path));
        }
        Ok((status, text))
    }

    /// Why the daemon has no route for `path`.
    fn no_route(&self, path: &str) -> String {
        no_route_text(path, &self.version)
    }

    /// Follow a server-sent event stream (no timeout) until `on_event`
    /// returns false or the daemon ends it.
    pub fn stream(&self, path: &str, on_event: impl FnMut(Value) -> bool) -> Result<()> {
        let path = self.route(path)?;
        let mut resp = self.request("GET", &path, None, Some(None))?;
        let status = resp.status().as_u16();
        if status >= 400 {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            if status == 404 && body.trim().is_empty() {
                bail!("{}", self.no_route(&path));
            }
            bail!("{} (HTTP {status})", error_text(&body));
        }
        let reader = std::io::BufReader::new(resp.into_body().into_reader());
        read_sse(reader, on_event)?;
        Ok(())
    }

    /// The stack's journal (ADR-0067); an older daemon has none.
    pub fn journal(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.get("/v1/journal").map_err(
            |e| e.context("this daemon keeps no journal (devstack 0.25.0 or later does)"),
        )?)?)
    }

    pub fn get(&self, path: &str) -> Result<String> {
        let (status, body) = self.call("GET", path, None)?;
        if status >= 400 {
            bail!("{} (HTTP {status})", error_text(&body));
        }
        Ok(body)
    }

    pub fn post(&self, path: &str, body: Option<Value>) -> Result<(u16, String)> {
        self.call("POST", path, body)
    }

    pub fn stack(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.get("/v1/stack")?)?)
    }
}

fn no_route_text(path: &str, daemon_version: &str) -> String {
    let route = path.split('?').next().unwrap_or(path);
    let ours = devstack_config::VERSION;
    match daemon_version {
        "" => format!(
            "the running daemon does not know `{route}`; it is older than this devstack ({ours}): restart the stack (`devstack down` + `devstack up`)"
        ),
        v if v != ours => format!(
            "the running daemon is devstack {v}, this is {ours}, and it does not know `{route}`: restart the stack (`devstack down` + `devstack up`)"
        ),
        _ => format!("the daemon has no `{route}` (HTTP 404)"),
    }
}

/// Server-sent events: the JSON of every `data:` event; comments (keep-alive)
/// are skipped. Ends when the stream ends or `on_event` returns false.
pub fn read_sse(
    mut reader: impl std::io::BufRead,
    mut on_event: impl FnMut(Value) -> bool,
) -> std::io::Result<()> {
    let mut data = String::new();
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&line);
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            if !data.is_empty() {
                let event = serde_json::from_str::<Value>(&data);
                data.clear();
                if let Ok(v) = event
                    && !on_event(v)
                {
                    return Ok(());
                }
            }
        } else if let Some(d) = text.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(d.strip_prefix(' ').unwrap_or(d));
        }
    }
}

/// Whether the process `pid` still runs.
pub(crate) fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, GetLastError, STILL_ACTIVE,
        };
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };
        // SAFETY: plain Win32 calls on a handle we open and close here.
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                // Refused: it exists, but belongs to someone else.
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code) != 0;
            CloseHandle(h);
            ok && code == STILL_ACTIVE as u32
        }
    }
    #[cfg(not(windows))]
    {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe {
            libc::kill(pid as i32, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
}

/// Nothing listens (yet): the connection was refused, unlike a daemon that
/// accepted and did not answer.
fn is_refused(e: &anyhow::Error) -> bool {
    let t = format!("{e:#}").to_lowercase();
    t.contains("refused") || t.contains("10061")
}

pub fn error_text(body: &str) -> String {
    let text = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| body.to_string());
    daemon_older_than_file(&text, devstack_config::VERSION).unwrap_or(text)
}

/// A daemon older than the stack file it loads says "Update devstack"
/// (`LoadError::TooOld`). When this devstack (`ours`) is new enough, what is
/// old is the running daemon, which the lanes run in too: restarting the
/// main tree's daemon is what helps, as for a route it does not know.
fn daemon_older_than_file(text: &str, ours: &str) -> Option<String> {
    const UPDATE: &str = ". Update devstack (README, \"Install\").";
    let (file, rest) = text.split_once(" needs devstack ")?;
    let (required, rest) = rest.split_once(" or newer, this is ")?;
    let (daemon, after) = rest.split_once(UPDATE)?;
    let order = devstack_config::version_order;
    if order(ours)? < order(required)? {
        return None;
    }
    Some(format!(
        "{file} needs devstack {required} or newer; the running daemon is {daemon}, this devstack is {ours}. \
         Restart the main working tree's daemon to run it: \"Reload\" on the stack's page in the dashboard, or \
         `devstack down` + `devstack up` in the main working tree (`devstack down --all` while lanes run). \
         The main tree's services stop for a moment.{after}"
    ))
}

/// Start the daemon in the background unless it runs; wait until it answers.
pub fn ensure_daemon(stack_file: &Path, state_dir: &Path) -> Result<Client> {
    // A daemon that runs but does not answer is an error: a second one would
    // only fail on its state lock.
    if let Some(c) = Client::probe(state_dir)? {
        if !stale_and_idle(&c) {
            return Ok(c);
        }
        // It read the stack file before it changed and runs nothing: a
        // `down` that only stopped the tree (the MCP tool, the dashboard)
        // leaves it for a few seconds before it ends by itself, and an `up`
        // then ran with the old file (#490). Ended here, unless a lane
        // started meanwhile; the new one reads the file as it is.
        match c.post("/v1/shutdown?unless_lanes=true", None) {
            Ok((409, _)) => return Ok(c),
            _ => {
                let t0 = Instant::now();
                while devstack_daemon::read_info(state_dir).is_some()
                    && t0.elapsed() < Duration::from_secs(30)
                {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }
    wait_for_stopping(state_dir);
    devstack_daemon::ensure_state_dir(state_dir)?;
    // stdout/stderr (a panic, say); the daemon's own diagnostic log is
    // daemon.log. Appended: a second `up` at the same moment must not empty
    // the file the first daemon writes to; started anew once it is large.
    let out = state_dir.join("daemon.out");
    let large = std::fs::metadata(&out).is_ok_and(|m| m.len() > 1024 * 1024);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!large)
        .truncate(large)
        .open(&out)?;
    let exe = std::env::current_exe()?;
    let stack_file = std::path::absolute(stack_file)?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("daemon")
        .arg("-f")
        .arg(&stack_file)
        // Not the caller's directory: a daemon started from a worktree would
        // hold it for its lifetime, and Windows refuses `git worktree remove`.
        .current_dir(stack_file.parent().unwrap_or(state_dir))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    // The daemon carries no profile: the main tree's comes with its start
    // (`POST /v1/up`, ADR-0041 point 2).
    cmd.env_remove("DEVSTACK_PROFILE");
    // Own console without a window, out of the terminal's job, no inherited
    // pipes (devstack_proc::spawn_detached).
    let mut child = devstack_proc::spawn_detached(&mut cmd).context("start the daemon")?;
    let t0 = Instant::now();
    let mut exited: Option<(Instant, std::process::ExitStatus)> = None;
    let mut noted = false;
    loop {
        if let Some(c) = Client::connect(state_dir) {
            return Ok(c);
        }
        match exited {
            // Another `up` may have started a daemon at the same moment, and
            // ours gave up on the state lock: give that one a few seconds.
            // While that one's process lives, or something holds the state
            // lock (a daemon that has not written `daemon.json` yet: a slow
            // Docker engine), it is still starting: waited for up to the
            // limit below.
            Some((at, status))
                if at.elapsed() > EXITED_GRACE
                    && !devstack_daemon::read_info(state_dir)
                        .is_some_and(|i| i.pid != child.id() && pid_alive(i.pid))
                    && devstack_proc::StateLock::acquire(state_dir).is_ok() =>
            {
                bail!(
                    "the daemon exited ({status}):\n{}",
                    daemon_report(state_dir)
                )
            }
            Some(_) => {}
            None => {
                if let Ok(Some(status)) = child.try_wait() {
                    exited = Some((Instant::now(), status));
                }
            }
        }
        // It binds its port once it knows the state of the infrastructure,
        // which a Docker engine that is just starting takes a while to tell.
        if !noted && exited.is_none() && t0.elapsed() > Duration::from_secs(20) {
            eprintln!(
                "note: the daemon is still starting (a slow Docker engine?); waiting up to 2 minutes"
            );
            noted = true;
        }
        if t0.elapsed() > Duration::from_secs(120) {
            bail!(
                "the daemon did not answer within 2 minutes; it may still come up (`devstack status` tells):\n{}",
                daemon_report(state_dir)
            )
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A daemon on its way out (`down`, then `up` at once) holds the state lock
/// until its services stopped, longer than a new one waits for it: wait
/// here, up to as long as it gives its services, instead of starting one
/// that gives up.
fn wait_for_stopping(state_dir: &Path) {
    let stopping =
        || devstack_daemon::read_info(state_dir).is_some_and(|i| i.stopping && pid_alive(i.pid));
    let t0 = Instant::now();
    let mut noted = false;
    while stopping() && t0.elapsed() < Duration::from_secs(120) {
        if !noted && t0.elapsed() > Duration::from_secs(2) {
            eprintln!("note: the previous daemon of this stack is still stopping; waiting for it");
            noted = true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The daemon `c` reaches read the main tree's stack file before it changed,
/// and nothing runs in it: no service of the main tree, no lane. Asked from
/// the main working tree only; a lane reads its own file at its start
/// (#487).
fn stale_and_idle(c: &Client) -> bool {
    if worktree().is_some() {
        return false;
    }
    let Ok(stack) = c
        .get("/v1/stack")
        .map(|b| serde_json::from_str::<Value>(&b))
    else {
        return false;
    };
    let Ok(stack) = stack else { return false };
    if stack["config_changed"] != true {
        return false;
    }
    let idle = stack["services"].as_array().is_some_and(|s| {
        s.iter().all(|svc| {
            matches!(
                svc["status"]["state"].as_str(),
                Some("stopped" | "completed")
            )
        })
    });
    let lanes = c
        .get("/v1/lanes")
        .ok()
        .and_then(|b| serde_json::from_str::<Vec<Value>>(&b).ok())
        .unwrap_or_default();
    idle && !lanes.iter().any(|l| l["active"] != false)
}

/// How long `ensure_daemon` still looks for a daemon after its own exited.
const EXITED_GRACE: Duration = Duration::from_secs(8);

/// What a daemon that did not come up left behind: its output and the end of
/// its diagnostic log.
fn daemon_report(state_dir: &Path) -> String {
    let out = std::fs::read_to_string(state_dir.join("daemon.out")).unwrap_or_default();
    // An agent reads this too (MCP `up`).
    let log: Vec<String> = devstack_daemon::diag::tail(&state_dir.join("daemon.log"), 20, None)
        .iter()
        .map(|l| devstack_daemon::diag::pretty_for_agent(l))
        .collect();
    format!(
        "{}\n--- {} (last lines)\n{}",
        out.trim_end(),
        state_dir.join("daemon.log").display(),
        log.join("\n")
    )
}

/// Where the daemon of this stack keeps its state. In a lane's worktree:
/// the main working tree's (its daemon runs the lane).
pub fn state_dir(stack_file: &Path) -> Result<PathBuf> {
    let abs = std::path::absolute(stack_file)?;
    let repo = abs.parent().map(Path::to_path_buf).unwrap_or(abs.clone());
    let wt = WORKTREE.get_or_init(|| {
        let main = main_tree_of(&repo)?;
        let main_file = main.join(abs.file_name()?);
        main_file.is_file().then(|| Worktree {
            path: repo.clone(),
            main_file,
        })
    });
    Ok(match wt {
        Some(w) => w
            .main_file
            .parent()
            .unwrap_or(Path::new("."))
            .join(".devstack"),
        None => repo.join(".devstack"),
    })
}

/// The stack file the daemon runs from: the main working tree's in a lane.
pub fn daemon_file(stack_file: &Path) -> PathBuf {
    let _ = state_dir(stack_file);
    match worktree() {
        Some(w) => w.main_file.clone(),
        None => stack_file.to_path_buf(),
    }
}

pub fn need(state_dir: &Path) -> Result<Client> {
    Client::probe(state_dir)?
        .ok_or_else(|| anyhow!("no daemon is running for this stack (start it with `devstack up`)"))
}

pub fn state_of(s: &Value) -> String {
    let st = &s["status"];
    match st["state"].as_str().unwrap_or("?") {
        "failed" => format!(
            "failed: {}",
            st["reason"]
                .as_str()
                .unwrap_or("")
                .lines()
                .next()
                .unwrap_or("")
        ),
        "unhealthy" => format!("unhealthy: {}", st["reason"].as_str().unwrap_or("")),
        "exited" | "completed" => {
            format!("{} ({})", st["state"].as_str().unwrap(), st["exit_code"])
        }
        "building" => match st["build_id"].as_str() {
            Some(id) => format!("building {id}"),
            None => "building".into(),
        },
        // A dev server whose first build failed, and what waits for it (#635).
        "starting" if s["rebuild"]["state"] == "failed" => match s["rebuild"]["errors"][0].as_str()
        {
            Some(e) => format!("starting: first build failed: {e}"),
            None => "starting: first build failed".into(),
        },
        "stopped" if s["waiting_for"].is_object() => format!(
            "waiting for {}: {}",
            s["waiting_for"]["service"].as_str().unwrap_or("?"),
            s["waiting_for"]["reason"].as_str().unwrap_or("not ready")
        ),
        other => other.to_string(),
    }
}

pub fn print_status(stack: &Value) {
    print!("{}", status_text(stack));
}

/// `devstack status`: the table, a note when the generated agent skills no
/// longer match, and where the dashboard shows this tree.
pub fn print_status_for(stack: &Value, stack_file: &Path) {
    print_status(&with_shift_back(stack.clone(), stack_file));
    let c = Client::probe(&state_dir(stack_file).unwrap_or_default())
        .ok()
        .flatten();
    if let Some(n) = c.as_ref().and_then(lanes_note) {
        println!("\n{n}");
    }
    if let Some(n) = c.as_ref().and_then(links_note) {
        println!("\n{n}");
    }
    let lane = c.as_ref().and_then(Client::lane).filter(|l| *l != "-");
    println!(
        "\n{}",
        crate::hubcmd::dashboard_line(&daemon_file(stack_file), lane)
    );
}

/// `stack` with `shift_back`, the main tree's shift note as it stands now:
/// whether `devstack up --shift none` would start, or who holds its own
/// ports (ADR-0082, the check `up` makes). Only for the main tree with a
/// shift; else, or when the check fails, `stack` as it is.
pub fn with_shift_back(mut stack: Value, stack_file: &Path) -> Value {
    if worktree().is_some()
        || stack["lane"].is_string()
        || stack["shift"].as_u64().is_none_or(|n| n == 0)
    {
        return stack;
    }
    let u = devstack_config::load(stack_file)
        .ok()
        .and_then(|cfg| crate::shift::now(&cfg, stack_file, true).ok())
        .and_then(|n| n.unshifted);
    if let Some(u) = u {
        stack["shift_back"] = Value::String(crate::shift::shift_back_text(&u));
    }
    stack
}

/// The service table and the infrastructure, as `devstack status` shows them.
/// `SERVICE` is a `[services.*]` entry only, as in the stack file and in
/// "main ports"; Compose containers have their own table, by group (#184).
/// How long ago `at` (Unix ms) was.
fn since(at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    crate::poolcmd::ago(now.saturating_sub(at) / 1000)
}

/// The last `n` entries of the journal (ADR-0067), oldest first.
pub fn journal_text(entries: &Value, n: usize) -> String {
    use std::fmt::Write;
    let all = entries.as_array().cloned().unwrap_or_default();
    if all.is_empty() {
        return "nothing changed at runtime yet\n".into();
    }
    let mut out = format!(
        "{:<14} {:<10} {:<14} {:<6} WHAT\n",
        "WHEN", "VIA", "LANE", "STATUS"
    );
    for e in &all[all.len().saturating_sub(n)..] {
        let what = format!(
            "{} {}{}",
            e["method"].as_str().unwrap_or(""),
            e["path"].as_str().unwrap_or(""),
            e["error"]
                .as_str()
                .map(|r| format!(": {}", truncate(r.lines().next().unwrap_or(""), 80)))
                .unwrap_or_default()
        );
        let _ = writeln!(
            out,
            "{:<14} {:<10} {:<14} {:<6} {what}",
            since(e["at"].as_u64().unwrap_or(0)),
            e["via"].as_str().unwrap_or("?"),
            e["lane"].as_str().unwrap_or("main"),
            e["status"].as_u64().unwrap_or(0),
        );
    }
    out
}

pub fn status_text(stack: &Value) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    // Who gave a lane the main ports (ADR-0067): a user's choice, not a fault.
    let m = &stack["main_served"];
    if let Some(lane) = m["lane"].as_str() {
        let _ = writeln!(
            out,
            "main ports: served by lane `{lane}`, set {}{} (`devstack promote --lane main` gives them back)\n",
            match m["via"].as_str() {
                Some("auto") => "by devstack".to_string(),
                Some("unknown") | None => "by an unknown client".to_string(),
                Some(v) => format!("in the {v}"),
            },
            m["at"]
                .as_u64()
                .map(|a| format!(", {}", since(a)))
                .unwrap_or_default()
        );
    }
    if let Some(p) = stack["profile"].as_str() {
        let _ = writeln!(out, "profile: {p} (ADR-0041)\n");
    }
    if let Some(n) = stack["shift"].as_u64().filter(|n| *n > 0) {
        let _ = writeln!(
            out,
            "ports: shifted +{n} on this machine ({})\n",
            stack["shift_back"]
                .as_str()
                .unwrap_or("ADR-0082; `devstack up --shift none` takes it back")
        );
    }
    if stack["config_changed"].as_bool() == Some(true) {
        // A lane reads its file again at the `up` after a `down` (#487);
        // the main tree's daemon only when it starts, and lanes that run
        // keep it (ADR-0024).
        let _ = writeln!(
            out,
            "{}\n",
            if stack["lane"].is_string() {
                "! the stack file changed since this lane started; it applies with `devstack down` + `devstack up` here"
            } else {
                "! the stack file changed since the daemon started; it applies with `devstack down` + `devstack up` (while lanes run, the daemon stays: `devstack down --all` stops them too)"
            }
        );
    }
    if let Some(e) = stack["watcher_error"].as_str() {
        let _ = writeln!(out, "! {e}\n");
    }
    // Reachable from the internet: said before anything else of a service.
    for svc in stack["services"].as_array().into_iter().flatten() {
        let link = &svc["public_link"];
        let name = svc["name"].as_str().unwrap_or("?");
        match link["state"].as_str() {
            Some("open") => {
                let _ = writeln!(
                    out,
                    "! {name} is public at {}, since {} (`devstack tunnel {name} --stop`)
",
                    link["url"].as_str().unwrap_or("?"),
                    since(link["since"].as_u64().unwrap_or(0))
                );
            }
            Some("starting") => {
                let _ = writeln!(
                    out,
                    "! {name}: a public link is starting
"
                );
            }
            Some("failed") => {
                let _ = writeln!(
                    out,
                    "! {name}: the public link failed: {}
",
                    link["error"].as_str().unwrap_or("?")
                );
            }
            _ => {}
        }
    }
    // What no request reports (ADR-0050).
    for n in stack["notices"].as_array().into_iter().flatten() {
        if let Some(t) = n["text"].as_str() {
            let _ = writeln!(out, "! {t}\n");
        }
    }
    // A lane on a node: a port something else holds here answers with that,
    // whatever the node says of the member behind it (#615).
    for h in stack["not_forwarded_here"].as_array().into_iter().flatten() {
        if let Some(e) = h["error"].as_str() {
            let _ = writeln!(out, "! {e}\n");
        }
    }
    let services = stack["services"].as_array().filter(|s| !s.is_empty());
    let groups = stack["infra"].as_array().filter(|g| !g.is_empty());
    // A stack of containers only has no service table.
    if services.is_some() || groups.is_none() {
        let _ = writeln!(
            out,
            "{:<22} {:<38} {:<17} {:>6} {:>7}",
            "SERVICE", "STATE", "BUILD", "PORT", "PID"
        );
    }
    for s in services.into_iter().flatten() {
        let _ = writeln!(
            out,
            "{:<22} {:<38} {:<17} {:>6} {:>7}",
            s["name"].as_str().unwrap_or(""),
            truncate(
                &if s["not_forwarded_here"].is_string() {
                    format!("{}, not forwarded here", state_of(s))
                } else {
                    state_of(s)
                },
                38
            ),
            if s["hot_reload"] == true {
                "hot reload"
            } else {
                s["build_id"].as_str().unwrap_or("-")
            },
            s["port"].as_u64().map_or("-".into(), |p| p.to_string()),
            s["pid"].as_u64().map_or("-".into(), |p| p.to_string()),
        );
        // Stopped by someone: who, and when (ADR-0067).
        let a = &s["last_action"];
        if s["status"]["state"] == "stopped"
            && let (Some(action), Some(via), Some(at)) =
                (a["action"].as_str(), a["via"].as_str(), a["at"].as_u64())
        {
            let _ = writeln!(out, "  -> last `{action}` via {via}, {}", since(at));
        }
        // A newer build on its way, or why it did not arrive: the running one
        // is not the latest change (ADR-0003).
        let c = &s["candidate"];
        if c.is_object() {
            let reason = c["reason"]
                .as_str()
                .and_then(|r| r.lines().find(|l| !l.trim().is_empty()))
                .map(|r| format!(": {}", r.trim()))
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "  -> not yet active: {} {}{}",
                c["state"].as_str().unwrap_or("?"),
                c["build_id"].as_str().unwrap_or(""),
                truncate(&reason, 100)
            );
        }
    }
    // A service's own link, as its running instance printed it (`link =
    // { from_log }`, ADR-0101): whole, since a token in it is what makes it work.
    let links: Vec<(&str, &str)> = services
        .into_iter()
        .flatten()
        .filter_map(|s| Some((s["name"].as_str()?, s["link"].as_str()?)))
        .collect();
    if !links.is_empty() {
        let _ = writeln!(out, "\nLINK (printed by the service; it may hold a token)");
        for (name, link) in links {
            let _ = writeln!(out, "{name:<22} {link}");
        }
    }
    if groups.is_some() {
        if services.is_some() {
            out.push('\n');
        }
        let _ = writeln!(out, "{:<22} {:<24} PORTS", "CONTAINER", "STATE");
    }
    for g in groups.into_iter().flatten() {
        let _ = writeln!(
            out,
            "compose.{} ({})",
            g["group"].as_str().unwrap_or(""),
            g["project"].as_str().unwrap_or("")
        );
        if let Some(e) = g["error"].as_str() {
            let _ = writeln!(out, "  error: {e}");
        }
        for c in g["containers"].as_array().into_iter().flatten() {
            let mut notes: Vec<&str> = c["health"]
                .as_str()
                .filter(|h| !h.is_empty())
                .into_iter()
                .collect();
            if c["not_forwarded_here"].is_string() {
                notes.push("not forwarded here");
            }
            let health = if notes.is_empty() {
                String::new()
            } else {
                format!(" ({})", notes.join(", "))
            };
            let ports: Vec<&str> = c["ports"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str())
                .collect();
            let state = format!("{}{health}", c["state"].as_str().unwrap_or(""));
            let row = format!(
                "  {:<20} {state:<24} {}",
                c["service"].as_str().unwrap_or(""),
                ports.join(", ")
            );
            let _ = writeln!(out, "{}", row.trim_end());
            let lost: Vec<&str> = c["unreachable"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str())
                .collect();
            if !lost.is_empty() {
                let _ = writeln!(
                    out,
                    "    ! {} closes connections from this machine at once: Docker lost the port forward (restart the container), or nothing listens inside",
                    lost.join(", ")
                );
            }
        }
    }
    printable(&out)
}

/// `text` without control characters but line breaks and tabs: names,
/// states and reasons in a stack's state may come from a lane on a node,
/// whose code shapes them, and an escape sequence would act on the user's
/// terminal (security review before 0.53.0, finding 4).
pub fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() && c != '\n' && c != '\t' {
                '\u{FFFD}'
            } else {
                c
            }
        })
        .collect()
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.into()
    } else {
        format!("{}…", s.chars().take(n - 1).collect::<String>())
    }
}

/// `devstack up`: infra, then autostart services; follow until all are ready
/// or one fails. Exit code 1 on failure.
/// What `--profile` asks of a start (ADR-0041): its command, checked
/// against the stack file before anything starts.
pub struct ProfileStart {
    pub name: String,
    pub command: Option<String>,
    pub fresh: bool,
}

pub fn profile_start(
    stack_file: &Path,
    profile: Option<&str>,
    run: bool,
) -> Result<Option<ProfileStart>> {
    let Some(name) = profile else { return Ok(None) };
    let stack = devstack_config::load(stack_file)?;
    stack.with_profile(name).map_err(|issues| {
        anyhow!(
            "{}",
            issues
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
        )
    })?;
    let p = &stack.profiles[name];
    if run && p.command.is_none() {
        bail!("the profile `{name}` names no `command` to run (`[profiles.{name}] command = ...`)");
    }
    Ok(Some(ProfileStart {
        name: name.to_string(),
        command: p.command.clone(),
        fresh: p.data == Some(devstack_config::model::DataMode::Fresh),
    }))
}

#[allow(clippy::too_many_arguments)]
pub fn up(
    stack_file: &Path,
    workers: bool,
    force: bool,
    on: Option<&str>,
    gpus: Option<GpuNeed>,
    profile: Option<&str>,
    run: bool,
    yes: bool,
    shift: Option<&str>,
) -> Result<()> {
    // Resolves whether this is a lane's worktree.
    let sd = state_dir(stack_file)?;
    let shift = shift.map(crate::shift::parse).transpose()?;
    let wanted = profile_start(stack_file, profile, run)?;
    // In a worktree, no `--on`: where this machine starts lanes by default
    // (ADR-0025); `--on local` keeps it here. The main tree runs here.
    let explicit = on.filter(|o| !devstack_node::member::is_here(o));
    // `--on local` (or this machine's own name) said in so many words: a
    // lane started on a node comes here, as `lane move --to local` does.
    let asked_here = names_here(on);
    let resolved = if worktree().is_some() {
        devstack_daemon::remote::effective_on(on)
    } else {
        explicit.map(str::to_string)
    };
    let on = resolved.as_deref();
    if let Some(o) = explicit
        && on.is_none()
        && worktree().is_some()
    {
        println!("`{o}` is this machine: the lane runs here, as with `--on local`");
    }
    if on.is_some() && worktree().is_none() {
        bail!(
            "--on runs a worktree's lane on another machine: run it in a `git worktree` of the repository"
        );
    }
    // A lane on a node needs no Docker here: everything of it runs there.
    if on.is_none() {
        ensure_engine(stack_file, |l| println!("{l}"))?;
    }
    // In the main tree the daemon runs it; a fresh start there throws away
    // the data that usually matters (ADR-0041).
    let main_profile = wanted.as_ref().filter(|_| worktree().is_none());
    if let Some(p) = main_profile
        && p.fresh
        && !yes
    {
        bail!(
            "the profile `{}` starts the main working tree with fresh data: its containers' volumes go. Confirm with --yes, or run it in a lane",
            p.name
        );
    }
    // Several stacks on this machine (ADR-0082): the main tree's ports
    // against the others' claims, at the shift it runs with.
    for line in shift_before_up(stack_file, &sd, shift)? {
        if line.starts_with("warning:") {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
    let mut c = ensure_daemon(&daemon_file(stack_file), &sd)?;
    // Started already somewhere else than `--on` names (here, or another
    // node): it moves there, a cold start there that takes over once ready,
    // as `devstack lane move` does. Without `--on`, a started lane stays
    // where it runs.
    let mut moved = false;
    if let Some((name, to)) = move_wanted(&c, on, asked_here)? {
        lane_move(stack_file, &name, &to)?;
        moved = true;
    }
    // Started already, here or on a node: nothing restarts it (#314).
    // `down` stops its services, not the lane: it keeps how it was started
    // (and its lease on a node) until `lane stop` (#674).
    if let Some(name) = c.lane().filter(|l| *l != "-")
        && (workers || force)
    {
        eprintln!(
            "note: this worktree's lane is started already; --workers and --force apply when it starts (`devstack lane stop {name}` first)"
        );
    }
    // Started already and no node named: the lane is not joined again, so a
    // profile asked for here would be dropped without a word (#674); the
    // lane's daemon says which it runs with.
    if let Some(name) = c.lane().filter(|l| *l != "-")
        && !moved
        && on.is_none()
        && profile.is_some()
    {
        let runs = c.stack()?["profile"].as_str().map(str::to_string);
        devstack_daemon::lanes::profile_clash(name, runs.as_deref(), profile)
            .map_err(|e| anyhow::anyhow!(e))?;
    }
    if let Some(wt) = worktree()
        && !moved
        && (on.is_some() || c.lane().is_none_or(|l| l == "-"))
    {
        if let Some(node) = on {
            println!("leasing, syncing and starting the lane on {node}...");
        }
        // A start on a node answers once leased; its steps follow.
        let name = c
            .join_lane(wt, workers, force, on, profile, gpus, None, |m| {
                if m["step"] != 0 {
                    println!("{}", step_line(m));
                }
            })
            .map_err(|e| match on {
                // No node runs it, now or later: the stack file is the way on.
                Some(_) if format!("{e:#}").contains(devstack_config::model::NO_LANE_IMAGE) => anyhow!(
                    "{e:#}
no node of the pool can run this lane: name the Linux image it runs in there in the stack file (see `[lanes]` in docs/stack-file.md); `devstack up --on local` runs it on this machine"
                ),
                Some(node) => anyhow!(
                    "{e:#}
{}",
                    refused_ways(node, explicit.is_none())
                ),
                None => e,
            })?;
        // `pool`: the coordinator chose; say which node, and whether it
        // runs another devstack (known once the start is followed).
        let view = on.and_then(|_| lane_view(&c, &name));
        let placed = on.map(|node| {
            view.as_ref()
                .and_then(|l| l["node"].as_str().map(str::to_string))
                .unwrap_or_else(|| node.to_string())
        });
        if let Some(w) = view.as_ref().and_then(|l| l["node_warning"].as_str()) {
            eprintln!("warning: {w}");
        }
        // Said once at the start (#735).
        for n in view.as_ref().map(start_note_lines).unwrap_or_default() {
            eprintln!("{n}");
        }
        match placed.as_deref() {
            Some(node) => println!(
                "this worktree runs as lane `{name}` of {} on {node}",
                wt.main_file.display()
            ),
            None => println!(
                "this worktree runs as lane `{name}` of {}",
                wt.main_file.display()
            ),
        }
    }
    crate::hubcmd::ensure_quietly();
    let t0 = Instant::now();
    let outcome = start_and_wait(
        &c,
        stack_file,
        main_start(profile, yes),
        None,
        |name, st| {
            println!("{:>6.1}s  {name:<22} {st}", t0.elapsed().as_secs_f64());
        },
    )?;
    match outcome {
        UpOutcome::Ready(stack) => {
            println!();
            print_status_for(&stack, stack_file);
            if run && let Some(cmd) = wanted.as_ref().and_then(|p| p.command.as_deref()) {
                println!("\nrunning `{cmd}`, the profile's command");
                println!("{}", run_command_on(&c, cmd, yes)?);
            }
            Ok(())
        }
        UpOutcome::Failed { service, reason } => {
            eprintln!("\n{service} failed:\n{reason}");
            std::process::exit(1);
        }
        UpOutcome::TimedOut(_) => unreachable!("no timeout given"),
    }
}

/// What `up` checks and sets of the main tree's port shift before its
/// daemon starts (ADR-0082, [`crate::shift::before_up`]); in a worktree,
/// whose lane follows the main tree's shift, `--shift` is refused.
pub fn shift_before_up(
    stack_file: &Path,
    sd: &Path,
    asked: Option<crate::shift::Asked>,
) -> Result<Vec<String>> {
    if worktree().is_some() {
        if asked.is_some() {
            bail!(
                "--shift moves the main working tree's ports, and its lanes with them: run it in the main working tree"
            );
        }
        return Ok(Vec::new());
    }
    let running = Client::probe(sd).ok().flatten().is_some();
    crate::shift::before_up(stack_file, running, asked)
}

pub enum UpOutcome {
    /// Every autostart service and every container of the stack is ready;
    /// the stack view at that moment.
    Ready(Value),
    Failed {
        service: String,
        reason: String,
    },
    /// Still starting when the timeout ran out; the stack view at that moment.
    TimedOut(Value),
}

/// The body of a main tree's `POST /v1/up` (ADR-0041 point 2): it runs
/// with `profile`, or without one, from this start on; `None` in a
/// worktree, whose lane got its profile when it joined.
pub fn main_start(profile: Option<&str>, yes: bool) -> Option<Value> {
    worktree()
        .is_none()
        .then(|| serde_json::json!({ "profile": profile.unwrap_or(""), "yes": yes }))
}

/// `POST /v1/up` (with `start`, [`main_start`]), then follow the stack until
/// every autostart service and every container of its Compose groups is
/// ready, or one fails. `progress` hears every change of a service's or a
/// container's state.
pub fn start_and_wait(
    c: &Client,
    stack_file: &Path,
    start: Option<Value>,
    timeout: Option<Duration>,
    mut progress: impl FnMut(&str, &str),
) -> Result<UpOutcome> {
    let (status, body) = c.post("/v1/up", start)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    let mut ready = Readiness::new(c, stack_file, false)?;
    let t0 = Instant::now();
    loop {
        let stack = c.stack()?;
        match ready.judge(&stack, &mut progress) {
            Verdict::Ready => return Ok(UpOutcome::Ready(stack)),
            Verdict::Failed { service, reason } => {
                return Ok(UpOutcome::Failed { service, reason });
            }
            Verdict::Pending(_) => {}
        }
        if timeout.is_some_and(|t| t0.elapsed() >= t) {
            return Ok(UpOutcome::TimedOut(stack));
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

/// Whether a stack is ready: the rule `devstack up` waits with, and
/// `devstack status --wait` (#715) with it, so that both mean the same.
/// Every service that should run is healthy or running, a job completed
/// with 0, and every container of its Compose groups is ready.
pub struct Readiness {
    cfg: devstack_config::Stack,
    /// The containers the profile leaves out (`skip`, ADR-0058).
    skip: Vec<String>,
    /// The autostart services of the tree's profile on this platform.
    expected: Vec<String>,
    in_lane: bool,
    /// For `status --wait`: a service started by hand counts too, one
    /// stopped by someone does not, and a change that is not yet active
    /// holds the stack up (or fails it, when it cannot become active).
    status_wait: bool,
    last: std::collections::BTreeMap<String, String>,
    /// Since when the containers alone hold the start up.
    containers_since: Option<Instant>,
    /// Since when a group's view has carried an error.
    errored: std::collections::BTreeMap<String, Instant>,
}

/// What [`Readiness::judge`] makes of one stack view.
pub enum Verdict {
    Ready,
    /// What it still waits for, one line each.
    Pending(Vec<String>),
    Failed {
        service: String,
        reason: String,
    },
}

impl Readiness {
    pub fn new(c: &Client, stack_file: &Path, status_wait: bool) -> Result<Self> {
        let stack_cfg = devstack_config::load(stack_file)?;
        // What starts is what the profile the tree runs with says (ADR-0041).
        let profile = c.stack()?["profile"].as_str().map(str::to_string);
        // The containers the profile leaves out (`skip`, ADR-0058) never start.
        let skip: Vec<String> = profile
            .as_deref()
            .and_then(|p| stack_cfg.profiles.get(p))
            .map(|p| p.skip.clone())
            .unwrap_or_default();
        let stack_cfg = match profile.as_deref() {
            Some(p) => stack_cfg.with_profile(p).unwrap_or(stack_cfg),
            None => stack_cfg,
        };
        let expected: Vec<String> = stack_cfg
            .services
            .iter()
            .filter(|(_, s)| {
                s.autostart
                    && (s.platforms.is_empty()
                        || s.platforms
                            .contains(&devstack_config::model::Platform::current()))
                    && (c.lane().is_none() || !s.singleton())
            })
            .map(|(n, _)| n.clone())
            .collect();
        Ok(Self {
            cfg: stack_cfg,
            skip,
            expected,
            in_lane: c.lane().is_some(),
            status_wait,
            last: Default::default(),
            containers_since: None,
            errored: Default::default(),
        })
    }

    /// Judge one stack view (`GET /v1/stack`); `progress` hears every change
    /// of a service's or a container's state since the last view.
    pub fn judge(&mut self, stack: &Value, progress: &mut dyn FnMut(&str, &str)) -> Verdict {
        {
            // A lane serves the main ports: what it took over is stopped here
            // and stays so (a restart gives a carried lane the main slot back
            // right after `up`, ADR-0052); waiting for it would never end.
            let served_elsewhere = stack["main_served_by"].is_string();
            let mut done = true;
            let mut pending: Vec<String> = Vec::new();
            let mut failed: Vec<(String, String)> = Vec::new();
            for s in stack["services"].as_array().into_iter().flatten() {
                let name = s["name"].as_str().unwrap_or("").to_string();
                let st = state_of(s);
                if self.last.get(&name) != Some(&st) {
                    progress(&name, &st);
                    self.last.insert(name.clone(), st.clone());
                }
                let state = s["status"]["state"].as_str().unwrap_or("");
                let counts = if self.status_wait {
                    // Stopped by someone (`devstack stop`, the dashboard): not
                    // to wait for; started by hand: to wait for.
                    let stopped_on_purpose = state == "stopped"
                        && s["last_action"].is_object()
                        && !s["waiting_for"].is_object();
                    (self.expected.contains(&name) && !stopped_on_purpose)
                        || !matches!(state, "stopped" | "")
                } else {
                    self.expected.contains(&name)
                };
                if !counts {
                    continue;
                }
                let waits = match state {
                    // A job runs until it ends (#544): `up` waits for it.
                    "running" if s["kind"] == "job" => true,
                    "healthy" | "running" => false,
                    "stopped" if served_elsewhere => false,
                    "completed" if s["status"]["exit_code"] == 0 => false,
                    "failed" | "exited" => {
                        failed.push((
                            name.clone(),
                            s["status"]["reason"].as_str().unwrap_or("").to_string(),
                        ));
                        false
                    }
                    _ => true,
                };
                if waits {
                    done = false;
                    pending.push(format!("{name}: {st}"));
                }
                // A change on its way is not live yet (ADR-0003); one that
                // cannot get there (failed, or held for a promotion) never is.
                if self.status_wait && !failed.iter().any(|(n, _)| n == &name) {
                    let c = &s["candidate"];
                    match c["state"].as_str() {
                    None => {}
                    Some("failed") => failed.push((
                        name.clone(),
                        format!(
                            "the latest change did not become active: {}",
                            c["reason"]
                                .as_str()
                                .and_then(|r| r.lines().find(|l| !l.trim().is_empty()))
                                .unwrap_or("its build failed")
                                .trim()
                        ),
                    )),
                    Some("held") => failed.push((
                        name.clone(),
                        format!(
                            "the latest change is held for a promotion (`devstack promote {name}` lets it go on)"
                        ),
                    )),
                    Some(other) => {
                        done = false;
                        pending.push(format!("{name}: not yet active: {other}"));
                    }
                }
                }
            }
            // Its containers too: a stack of Compose groups alone has no service
            // to wait for, and `up` answered while its images were still built.
            let mut waiting = Vec::new();
            for (g, group) in &self.cfg.compose {
                if self.skip.iter().any(|k| k == &format!("compose.{g}")) {
                    continue;
                }
                let view = stack["infra"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|v| v["group"] == g.as_str());
                match view.and_then(|v| v["error"].as_str()) {
                    Some(e) => {
                        let since = *self.errored.entry(g.clone()).or_insert_with(Instant::now);
                        if since.elapsed() >= CONTAINER_ERROR_FOR {
                            failed.push((format!("compose.{g}"), e.to_string()));
                            continue;
                        }
                    }
                    None => {
                        self.errored.remove(g);
                    }
                }
                for (svc, st) in container_states(group, view, self.in_lane) {
                    let name = format!("{g}.{svc}");
                    if self.skip.iter().any(|k| k == &format!("compose.{name}")) {
                        continue;
                    }
                    let shown = st.as_deref().unwrap_or("not created yet").to_string();
                    if st.is_some() && self.last.get(&name) != Some(&shown) {
                        progress(&name, &shown);
                        self.last.insert(name.clone(), shown.clone());
                    }
                    if !st.as_deref().is_some_and(container_ready) {
                        waiting.push(format!("{name}: {shown}"));
                    }
                }
            }
            if done && failed.is_empty() && !waiting.is_empty() {
                done = false;
                let since = *self.containers_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= CONTAINERS_READY_WITHIN {
                    return Verdict::Failed {
                        service: "the containers".into(),
                        reason: format!(
                            "not ready within {} s:
{}",
                            CONTAINERS_READY_WITHIN.as_secs(),
                            waiting.join(
                                "
"
                            )
                        ),
                    };
                }
            } else if waiting.is_empty() {
                self.containers_since = None;
            }
            // Wait until every autostart service is ready or failed: one failure
            // does not stop the others (the daemon starts what does not depend on it).
            if done && !failed.is_empty() {
                return Verdict::Failed {
                    service: failed
                        .iter()
                        .map(|(n, _)| n.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    reason: failed
                        .iter()
                        .map(|(n, r)| format!("{n}: {r}"))
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                };
            }
            if done {
                return Verdict::Ready;
            }
            pending.extend(waiting);
            Verdict::Pending(pending)
        }
    }
}

/// How [`wait_ready`] ended; `devstack status --wait` exits with 0, 1 or 2.
pub enum WaitOutcome {
    Ready(Value),
    Failed {
        service: String,
        reason: String,
        stack: Option<Value>,
    },
    /// The stack view last seen (none while nothing had started) and what
    /// it still waited for.
    TimedOut {
        stack: Option<Value>,
        pending: Vec<String>,
    },
}

/// `devstack status --wait` (#715): wait until this tree's stack is ready by
/// the rule `up` waits with ([`Readiness`]), every prepared link of its lane
/// made, or a service failed, or `timeout` ran out. A stack that has not
/// started yet (an `up` in the background, a lane not joined yet) is waited
/// for, not an error: that is what a script runs this right after.
pub fn wait_ready(
    stack_file: &Path,
    timeout: Duration,
    mut progress: impl FnMut(&str, &str),
) -> Result<WaitOutcome> {
    let sd = state_dir(stack_file)?;
    let t0 = Instant::now();
    let mut client: Option<Client> = None;
    let mut ready: Option<Readiness> = None;
    let mut seen: Option<Value> = None;
    let mut pending = vec!["the stack: not started yet".to_string()];
    loop {
        if client.is_none() {
            // A worktree whose lane is not joined yet probes as lane `-`.
            client = Client::probe(&sd)?.filter(|c| c.lane() != Some("-"));
        }
        if let Some(c) = &client {
            match c.stack() {
                Ok(stack) => {
                    let r = match ready.as_mut() {
                        Some(r) => r,
                        None => ready.insert(Readiness::new(c, stack_file, true)?),
                    };
                    let mut links = links_pending(c);
                    match r.judge(&stack, &mut progress) {
                        Verdict::Ready if links.is_empty() => return Ok(WaitOutcome::Ready(stack)),
                        Verdict::Ready => pending = links,
                        Verdict::Failed { service, reason } => {
                            return Ok(WaitOutcome::Failed {
                                service,
                                reason,
                                stack: Some(stack),
                            });
                        }
                        Verdict::Pending(mut p) => {
                            p.append(&mut links);
                            pending = p;
                        }
                    }
                    seen = Some(stack);
                }
                // The daemon went away (a restart): find it again.
                Err(e) => {
                    pending = vec![format!("the daemon: {e:#}")];
                    client = None;
                    ready = None;
                }
            }
        }
        if t0.elapsed() >= timeout {
            return Ok(WaitOutcome::TimedOut {
                stack: seen,
                pending,
            });
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The links of this worktree's lane that `prepare` still makes
/// (`preparing`, ADR-0063), one line each.
fn links_pending(c: &Client) -> Vec<String> {
    let Some(lane) = c.lane().filter(|l| *l != "-") else {
        return Vec::new();
    };
    let Ok(body) = c.get("/v1/lanes") else {
        return Vec::new();
    };
    let lanes: Vec<Value> = serde_json::from_str(&body).unwrap_or_default();
    lanes
        .iter()
        .find(|l| l["name"] == lane)
        .and_then(|l| l["links"].as_array())
        .into_iter()
        .flatten()
        .filter(|k| k["state"] == "preparing")
        .map(|k| format!("{}: preparing", k["path"].as_str().unwrap_or("?")))
        .collect()
}

/// `90s`, `10m`, `1h`: a timeout as a person gave it.
pub fn duration_text(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        _ if s >= 3600 && s.is_multiple_of(3600) => format!("{}h", s / 3600),
        _ if s >= 60 && s.is_multiple_of(60) => format!("{}m", s / 60),
        _ => format!("{s}s"),
    }
}

/// How long the containers alone may hold `up` up once every service is
/// ready: the daemon waits as long for a container to get healthy.
const CONTAINERS_READY_WITHIN: Duration = Duration::from_secs(300);
/// How long a group's view may carry an error (Docker answered with one)
/// before `up` reports it: one failed `docker compose ps` is no failure.
const CONTAINER_ERROR_FOR: Duration = Duration::from_secs(10);

/// The containers `up` waits for in a group, each with its state as
/// `state/health/exit code`, or `None` while it does not exist: the group's
/// `services` (in a lane without its `shared` ones, which run in the main
/// tree), or every container of its project when it names none (at least
/// one).
fn container_states(
    group: &devstack_config::model::ComposeGroup,
    view: Option<&Value>,
    in_lane: bool,
) -> Vec<(String, Option<String>)> {
    let containers: Vec<&Value> = view
        .and_then(|v| v["containers"].as_array())
        .into_iter()
        .flatten()
        .filter(|c| c["managed"] != false)
        .collect();
    let state = |c: &Value| {
        format!(
            "{}/{}/{}",
            c["state"].as_str().unwrap_or(""),
            c["health"].as_str().unwrap_or(""),
            c["exit_code"].as_i64().unwrap_or(0)
        )
    };
    if group.services.is_empty() {
        if containers.is_empty() {
            return vec![("*".into(), None)];
        }
        return containers
            .iter()
            .map(|c| {
                (
                    c["service"].as_str().unwrap_or("").to_string(),
                    Some(state(c)),
                )
            })
            .collect();
    }
    group
        .services
        .iter()
        .filter(|s| !(in_lane && group.shared.contains(s)))
        .map(|s| {
            let c = containers.iter().find(|c| c["service"] == s.as_str());
            (s.clone(), c.map(|c| state(c)))
        })
        .collect()
}

/// A container is ready when it runs and, with a health check, is healthy,
/// or when it ran to completion (an init container, exit code 0).
fn container_ready(st: &str) -> bool {
    let mut p = st.splitn(3, '/');
    let (state, health, code) = (
        p.next().unwrap_or(""),
        p.next().unwrap_or(""),
        p.next().unwrap_or(""),
    );
    match state {
        "running" => matches!(health, "" | "none" | "healthy"),
        "exited" => code == "0",
        _ => false,
    }
}

pub fn service_action(stack_file: &Path, name: &str, action: &str) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    let (status, body) = c.post(&format!("/v1/services/{name}/{action}"), None)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    print_status(&serde_json::from_str(&body)?);
    Ok(())
}

/// `devstack tunnel <service> [--stop]`: open a public link and wait until
/// it is registered (or failed), or close it.
pub fn public_link(stack_file: &Path, name: &str, stop: bool) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    let path = format!("/v1/services/{name}/public-link");
    if stop {
        let (status, body) = c.call("DELETE", &path, None)?;
        if status >= 400 {
            bail!("{}", error_text(&body));
        }
        println!("{name}: no public link");
        return Ok(());
    }
    let (status, body) = c.post(&path, None)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    let t0 = std::time::Instant::now();
    let mut said = false;
    loop {
        let stack = c.stack()?;
        let link = stack["services"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["name"] == name)
            .map(|s| s["public_link"].clone())
            .unwrap_or(Value::Null);
        match link["state"].as_str() {
            Some("open") => {
                println!("{}", link["url"].as_str().unwrap_or_default());
                eprintln!(
                    "{name} is public: anyone with the link reaches it, until `devstack tunnel {name} --stop`, a stop of {name} or of the stack"
                );
                return Ok(());
            }
            Some("failed") => bail!(
                "{name}: no public link: {}",
                link["error"].as_str().unwrap_or("cloudflared failed")
            ),
            None => bail!("{name}: the public link was closed meanwhile"),
            _ => {}
        }
        if !said && t0.elapsed() > Duration::from_secs(2) {
            eprintln!("waiting for cloudflared to register the tunnel...");
            said = true;
        }
        if t0.elapsed() > Duration::from_secs(60) {
            bail!("{name}: the public link is still starting; see `devstack status`");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `devstack tunnel --all [--stop]`: a public link to every service of the
/// tree that may have one and runs, or every link closed.
pub fn public_links_all(stack_file: &Path, stop: bool) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    if stop {
        let (status, body) = c.call("DELETE", "/v1/public-link", None)?;
        if status >= 400 {
            bail!("{}", error_text(&body));
        }
        println!("no public links");
        return Ok(());
    }
    let (status, body) = c.post("/v1/public-link", None)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    let t0 = std::time::Instant::now();
    loop {
        let stack = c.stack()?;
        let links: Vec<(String, Value)> = stack["services"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| s["public_link"].is_object())
            .map(|s| {
                (
                    s["name"].as_str().unwrap_or("?").to_string(),
                    s["public_link"].clone(),
                )
            })
            .collect();
        let starting = links.iter().any(|(_, l)| l["state"] == "starting");
        if !starting || t0.elapsed() > Duration::from_secs(60) {
            for (name, l) in &links {
                match l["state"].as_str() {
                    Some("open") => println!("{name}  {}", l["url"].as_str().unwrap_or("?")),
                    Some("failed") => {
                        println!("{name}  failed: {}", l["error"].as_str().unwrap_or("?"))
                    }
                    _ => println!("{name}  still starting"),
                }
            }
            eprintln!(
                "these are public: anyone with a link reaches its service, until `devstack tunnel --all --stop`"
            );
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// `devstack logs --daemon` / `--hub`: the diagnostic log, readable or raw.
/// Reads the file directly, so it works after the daemon is gone too.
/// `kept`: the lines a lane that ran on a node left here (ADR-0132), shown
/// among them by time.
pub fn diag_log(
    path: &Path,
    kept: Option<&Path>,
    tail: usize,
    grep: Option<&str>,
    follow: bool,
    json: bool,
) -> Result<()> {
    use devstack_daemon::diag;
    let show = |l: &str| {
        if json {
            println!("{l}");
        } else {
            println!("{}", diag::pretty(l));
        }
    };
    let lines = devstack_daemon::keptlogs::daemon_tail(path, kept, tail, grep);
    if lines.is_empty() && !path.exists() {
        println!("no log yet at {}", path.display());
    }
    for l in &lines {
        show(l);
    }
    if !follow {
        return Ok(());
    }
    let mut seen = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let needle = grep.map(str::to_lowercase);
    loop {
        std::thread::sleep(Duration::from_millis(500));
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if len < seen {
            seen = 0; // rotated
        }
        if len == seen {
            continue;
        }
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(path)?;
        f.seek(SeekFrom::Start(seen))?;
        let mut text = String::new();
        f.read_to_string(&mut text)?;
        seen = len;
        for l in text.lines() {
            if needle.as_ref().is_none_or(|g| l.to_lowercase().contains(g)) {
                show(l);
            }
        }
    }
}

/// `devstack logs [service] --grep X`: matching lines of one service, or of
/// every service (`service | line`).
pub fn logs_grep(stack_file: &Path, service: Option<&str>, grep: &str, tail: usize) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    let q = enc(grep);
    let text = match service {
        Some(s) => c.get(&logs_path(&c, s, &format!("tail={tail}&grep={q}"))?)?,
        None => c.get(&format!("/v1/logs?tail={tail}&grep={q}"))?,
    };
    if text.is_empty() {
        println!("no line contains `{grep}`");
    } else {
        println!("{}", for_terminal(&text));
    }
    Ok(())
}

/// Which kept logs `logs_kept` reads.
pub struct LogFilter<'a> {
    pub tail: usize,
    pub grep: Option<&'a str>,
    pub build: Option<&'a str>,
    pub since: Option<&'a str>,
    pub file: Option<&'a str>,
}

impl LogFilter<'_> {
    pub fn query(&self) -> String {
        let mut q = format!("tail={}", self.tail);
        for (k, v) in [
            ("grep", self.grep),
            ("build", self.build),
            ("since", self.since),
            ("file", self.file),
        ] {
            if let Some(v) = v.filter(|v| !v.is_empty()) {
                q.push_str(&format!("&{k}={}", enc(v)));
            }
        }
        q
    }
}

/// Earlier logs of a service (by build, by time, or one file), or with
/// `since` and `grep` and no service a search across every service.
pub fn logs_kept(stack_file: &Path, service: Option<&str>, f: LogFilter) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    let text = match service {
        // A container's logs know no builds and no kept files.
        Some(s) if f.build.is_none() && f.file.is_none() => {
            c.get(&logs_path(&c, s, &f.query())?)?
        }
        Some(s) => c.get(&format!("/v1/services/{s}/logs?{}", f.query()))?,
        None if f.grep.is_some() && f.build.is_none() && f.file.is_none() => {
            c.get(&format!("/v1/logs?{}", f.query()))?
        }
        None => {
            anyhow::bail!("name a service (without one, only --grep with --since searches all)")
        }
    };
    if text.is_empty() {
        println!("no kept log matches");
    } else {
        println!("{}", for_terminal(&text));
    }
    Ok(())
}

/// The builds of a service as text, newest first (also the MCP tool `builds`).
pub fn builds_text(list: &[Value]) -> String {
    if list.is_empty() {
        return "no build in the diagnostic log yet".into();
    }
    list.iter()
        .map(|b| {
            let at = jiff::Timestamp::from_millisecond(b["started_ms"].as_i64().unwrap_or(0))
                .map(|t| {
                    t.to_zoned_datetime(jiff::tz::TimeZone::system())
                        .strftime("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default();
            let secs = (b["updated_ms"]
                .as_u64()
                .unwrap_or(0)
                .saturating_sub(b["started_ms"].as_u64().unwrap_or(0)))
                / 1000;
            let id = b["build"].as_str().unwrap_or("");
            let mut line = format!(
                "{at}  {:<12}  {:<10}  {secs:>4} s{}",
                short_id(id),
                b["outcome"].as_str().unwrap_or(""),
                if b["current"].as_bool() == Some(true) {
                    "  (running now)"
                } else {
                    ""
                }
            );
            if let Some(r) = b["reason"].as_str() {
                line.push_str(&format!("\n    {}", r.lines().next().unwrap_or("")));
            }
            line
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn builds(stack_file: &Path, service: &str, limit: usize) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    let list: Vec<Value> =
        serde_json::from_str(&c.get(&format!("/v1/services/{service}/builds?limit={limit}"))?)?;
    println!("{}", builds_text(&list));
    Ok(())
}

/// The kept logs of a service, newest first.
pub fn log_files(stack_file: &Path, service: &str) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    let files: Vec<Value> =
        serde_json::from_str(&c.get(&format!("/v1/services/{service}/logs/files"))?)?;
    if files.is_empty() {
        println!("`{service}` has no kept log");
    }
    for f in files {
        let at = jiff::Timestamp::from_millisecond(f["started_ms"].as_i64().unwrap_or(0))
            .map(|t| {
                t.to_zoned_datetime(jiff::tz::TimeZone::system())
                    .strftime("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let build = f["build"].as_str().map(short_id).unwrap_or("-");
        let port = f["port"]
            .as_u64()
            .map(|p| p.to_string())
            .unwrap_or_else(|| "-".into());
        println!(
            "{at}  {:<5}  build {build:<12}  port {port:<5}  {:>8}  {}{}",
            f["kind"].as_str().unwrap_or(""),
            human_bytes(f["bytes"].as_u64().unwrap_or(0)),
            f["file"].as_str().unwrap_or(""),
            if f["current"].as_bool() == Some(true) {
                "  (running now)"
            } else {
                ""
            },
        );
    }
    Ok(())
}

/// The first 12 characters of a build id (never splits a character).
fn short_id(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(i, _)| &id[..i])
}

fn human_bytes(b: u64) -> String {
    match b {
        0..1024 => format!("{b} B"),
        1024..1_048_576 => format!("{:.0} KB", b as f64 / 1024.0),
        _ => format!("{:.1} MB", b as f64 / 1_048_576.0),
    }
}

pub(crate) fn main_client(stack_file: &Path) -> Result<Client> {
    need(&state_dir(stack_file)?)
}

pub fn lane_list(stack_file: &Path) -> Result<()> {
    let c = main_client(stack_file)?;
    let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes")?)?;
    let left = left_by_gone_lanes(stack_file, &lanes);
    if lanes.is_empty() {
        println!("no lanes: this repository has no other worktree (`git worktree add` makes one)");
        for l in left {
            println!("  ! {l}");
        }
        return Ok(());
    }
    // Whether a lane's work is on the base and nothing keeps it (#606).
    let repo = stack_file.parent().unwrap_or(Path::new("."));
    let base = crate::lanedone::base(repo);
    let procs = std::cell::OnceCell::new();
    println!(
        "{:<24} {:<24} {:>8} {:>9}  {:<5}  {:<16} {:<16} PATH",
        "LANE", "BRANCH", "PORTS +", "RUNNING", "MAIN", "RUNS ON", "DONE"
    );
    let mut troubles = Vec::new();
    let mut hints = Vec::new();
    for l in lanes {
        let done = match crate::lanedone::path_of(&l) {
            Some(p) if l["removing"] != true => {
                crate::lanedone::of(&p, base.as_deref(), l["active"] != false, &procs)
            }
            _ => crate::lanedone::Done::Unknown,
        };
        let running = if l["removing"] == true {
            "removing".to_string()
        } else if l["active"] == false {
            "stopped".to_string()
        } else {
            format!("{}/{}", l["running"], l["services"])
        };
        let name = l["name"].as_str().unwrap_or("");
        if let Some(p) = l["profile"].as_str() {
            troubles.push(format!("{name}: runs with the profile `{p}`"));
        }
        if l["workers"] == true && l["owns_main"] != true {
            troubles.push(format!("{name}: runs its background workers"));
        }
        if let Some(e) = l["node_error"].as_str() {
            troubles.push(format!("{name}: {e}"));
        }
        if l["removing"] == true {
            troubles.push(format!(
                "{name}: its worktree is gone; the lane stops and its data is removed"
            ));
        }
        // A start on a node or a move under way, or one that failed lately.
        let m = &l["moving"];
        if m.is_object() {
            let to = m["to"].as_str().unwrap_or("");
            let kind = if m["kind"] == "move" {
                "moving to"
            } else {
                "starting on"
            };
            troubles.push(match m["error"].as_str() {
                Some(e) => format!("{name}: {kind} {to} failed: {e}"),
                None => format!("{name}: {kind} {to}{}", step_line(m)),
            });
        }
        if let Some(w) = l["node_warning"].as_str() {
            troubles.push(format!("{name}: {w}"));
        }
        // It started from nothing on its node: its kept data went (#735).
        for n in l["notices"].as_array().into_iter().flatten() {
            if n["id"] == "kept_data_gone"
                && let Some(t) = n["text"].as_str()
            {
                troubles.push(format!("{name}: {t}"));
            }
        }
        if let Some(t) = not_forwarded_line(&l["not_forwarded"], l["not_forwarded_reason"].as_str())
        {
            troubles.push(format!("{name}: {t}"));
        }
        // A lane on a node: its worktree's links to a copy here (ADR-0063).
        for k in l["links"].as_array().into_iter().flatten() {
            troubles.push(format!(
                "{name}: {} {}{}",
                k["path"].as_str().unwrap_or(""),
                k["state"].as_str().unwrap_or(""),
                k["why"]
                    .as_str()
                    .map(|w| format!(": {w}"))
                    .unwrap_or_default()
            ));
        }
        hints.extend(done.hint(name, l["path"].as_str().unwrap_or(""), l["branch"].as_str()));
        println!(
            "{:<24} {:<24} {:>8} {:>9}  {:<5}  {:<16} {:<16} {}",
            name,
            l["branch"].as_str().unwrap_or("(detached)"),
            l["port_offset"],
            running,
            if l["owns_main"] == true { "yes" } else { "" },
            match (l["pool"].as_str(), l["node"].as_str()) {
                (Some(p), Some(n)) if p != "default" => format!("{p}:{n}"),
                (_, Some(n)) => n.to_string(),
                _ => "local".into(),
            },
            done.label(),
            l["path"].as_str().unwrap_or("")
        );
    }
    // A lane on a node: its reasons are the node's words (S2).
    for t in troubles.into_iter().chain(left) {
        println!("  ! {}", printable(&t));
    }
    for h in hints {
        println!("  - {h}");
    }
    if base.is_none() {
        println!("  (DONE: no base branch, neither origin/HEAD nor main or master)");
    }
    Ok(())
}

/// What gone lanes left on this machine and could not be removed (ADR-0038,
/// amended 2026-12-10): the ledger's Compose projects of lanes `lanes` (the
/// daemon's list) does not have, one line each. Empty when the ledger cannot
/// be read: `lane prune` says so.
fn left_by_gone_lanes(stack_file: &Path, lanes: &[Value]) -> Vec<String> {
    let Ok(state) = state_dir(stack_file) else {
        return Vec::new();
    };
    let main: Vec<String> = devstack_config::load(&daemon_file(stack_file))
        .map(|s| s.compose.values().map(|c| c.project.clone()).collect())
        .unwrap_or_default();
    devstack_daemon::laneprojects::list(&state)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| !lanes.iter().any(|l| l["name"] == e.lane.as_str()))
        .filter(|e| !main.contains(&e.project))
        .map(|e| {
            format!(
                "{}: its worktree is gone, but its Compose project `{}` (its volumes too) is still here; `devstack lane prune` removes it",
                e.lane, e.project
            )
        })
        .collect()
}

/// A lane's `not_forwarded` (`["5353/udp"]`) as a line: `UDP port 5353 is
/// not forwarded ...`, with the daemon's reason (ADR-0056); `None` when
/// there is none (#192).
fn not_forwarded_line(ports: &Value, reason: Option<&str>) -> Option<String> {
    let ports: Vec<(String, String)> = ports
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .map(|p| {
            let (port, proto) = p.split_once('/').unwrap_or((p, "udp"));
            (proto.to_ascii_uppercase(), port.to_string())
        })
        .collect();
    let (first, rest) = ports.split_first()?;
    let listed = if rest.iter().all(|(proto, _)| *proto == first.0) {
        let numbers: Vec<&str> = ports.iter().map(|(_, n)| n.as_str()).collect();
        let s = if numbers.len() == 1 { "" } else { "s" };
        format!("{} port{s} {}", first.0, numbers.join(", "))
    } else {
        let each: Vec<String> = ports.iter().map(|(p, n)| format!("{p} {n}")).collect();
        format!("ports {}", each.join(", "))
    };
    let are = if ports.len() == 1 { "is" } else { "are" };
    // A daemon before ADR-0056 gives no reason: it relays no UDP.
    let reason = reason.unwrap_or(if ports.iter().any(|(p, _)| p == "UDP") {
        "an older devstack forwards TCP only"
    } else {
        "devstack forwards TCP and UDP only"
    });
    Some(format!(
        "{listed} {are} not forwarded to this machine ({reason})"
    ))
}

/// A lane's `moving` as a line: `  [2/3] sync: ...`.
fn step_line(m: &Value) -> String {
    format!(
        "  [{}/{}] {}",
        m["step"],
        m["steps"],
        m["what"].as_str().unwrap_or("")
    )
}

/// Print the steps of a lane's start on a node or its move while `done` is
/// false: the lane is the one named `name`, or the one in `path`.
fn follow_steps(
    stack_file: &Path,
    name: Option<String>,
    path: Option<PathBuf>,
) -> (
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    use std::sync::atomic::{AtomicBool, Ordering};
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let d = done.clone();
    let file = stack_file.to_path_buf();
    let handle = std::thread::spawn(move || {
        let Ok(c) = main_client(&file) else { return };
        let mut last = String::new();
        while !d.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(700));
            let Ok(text) = c.get("/v1/lanes") else {
                continue;
            };
            let Ok(lanes) = serde_json::from_str::<Vec<Value>>(&text) else {
                continue;
            };
            let lane = lanes.iter().find(|l| {
                name.as_deref().is_some_and(|n| l["name"] == n)
                    || path.as_ref().is_some_and(|p| {
                        l["path"]
                            .as_str()
                            .is_some_and(|lp| same_dir(Path::new(lp), p))
                    })
            });
            let Some(m) = lane.map(|l| &l["moving"]).filter(|m| m.is_object()) else {
                continue;
            };
            let line = step_line(m);
            if line != last && m["step"] != 0 {
                println!("{line}");
                last = line;
            }
        }
    });
    (done, handle)
}

/// `on` as given names this machine (`local`, `here`, its own member name).
pub(crate) fn names_here(on: Option<&str>) -> bool {
    on.is_some_and(|o| {
        devstack_node::member::is_here(o.trim())
            || devstack_daemon::remote::is_this_machine(o.trim())
    })
}

/// The worktree's lane is started (here or on a node), and `on` (resolved:
/// `None` here) or `asked_here` names another place than where it runs:
/// the lane and where it is to move. A pool's own choice (`pool`) is no
/// other place; without either, a started lane stays where it runs.
pub(crate) fn move_wanted(
    c: &Client,
    on: Option<&str>,
    asked_here: bool,
) -> Result<Option<(String, String)>> {
    let Some(name) = c.lane().filter(|l| *l != "-").map(str::to_string) else {
        return Ok(None);
    };
    let now = lane_node(c, &name)?;
    let node = on.and_then(|o| {
        devstack_node::member::resolve_on(&devstack_daemon::remote::state_dir(), o)
            .ok()
            .filter(|(_, n)| n != "pool")
            .map(|(_, n)| n)
    });
    let to = match (node, asked_here) {
        (Some(n), _) if now.as_deref() != Some(n.as_str()) => on.map(str::to_string),
        (None, true) if now.is_some() => Some("local".to_string()),
        _ => None,
    };
    Ok(to.map(|t| (name, t)))
}

/// Move the lane `name` to `to` and wait until it runs there, without a
/// word (for `devstack mcp`, whose output is its protocol).
pub(crate) fn lane_move_quiet(stack_file: &Path, name: &str, to: &str) -> Result<()> {
    let c = main_client(stack_file)?;
    let (status, body) = c.call_raw(
        "POST",
        &format!("/v1/lanes/{name}/move"),
        Some(serde_json::json!({ "to": to })),
    )?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    Ok(())
}

/// The node the lane `name` runs on; `None`: this machine.
fn lane_node(c: &Client, name: &str) -> Result<Option<String>> {
    let (_, body) = c.call_raw("GET", "/v1/lanes", None)?;
    let lanes: Vec<Value> = serde_json::from_str(&body).unwrap_or_default();
    Ok(lanes
        .iter()
        .find(|l| l["name"] == name)
        .and_then(|l| l["node"].as_str())
        .map(str::to_string))
}

pub fn lane_move(stack_file: &Path, name: &str, to: &str) -> Result<()> {
    let c = main_client(stack_file)?;
    println!("moving lane `{name}` to {to}: starting it there; it takes over once it is ready...");
    let t0 = Instant::now();
    let (done, steps) = follow_steps(stack_file, Some(name.to_string()), None);
    let answer = c.call_raw(
        "POST",
        &format!("/v1/lanes/{name}/move"),
        Some(serde_json::json!({ "to": to })),
    );
    done.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = steps.join();
    let (status, body) = answer?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    println!(
        "lane `{name}` runs on {to} now ({:.0} s); its ports here are the same",
        t0.elapsed().as_secs_f64()
    );
    Ok(())
}

pub fn lane_share(stack_file: &Path, name: &str, with: &[String]) -> Result<()> {
    let c = main_client(stack_file)?;
    let (status, body) = c.call_raw(
        "POST",
        &format!("/v1/lanes/{name}/share"),
        Some(serde_json::json!({ "with": with })),
    )?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    if with.is_empty() {
        println!("lane `{name}` is shared with nobody");
    } else {
        println!(
            "lane `{name}` is shared with {} (while it runs on a node of the pool): they open its services and see its state, logs and events, read only",
            with.join(", ")
        );
    }
    Ok(())
}

pub fn lane_stop(stack_file: &Path, name: &str) -> Result<()> {
    let c = main_client(stack_file)?;
    let (status, body) = c.call_raw("POST", &format!("/v1/lanes/{name}/stop"), None)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    println!(
        "lane `{name}` stopped; `devstack lane start {name}` (or `devstack up` in its worktree) starts it again"
    );
    if let Some(note) = logs_note(&body, name) {
        println!("{note}");
    }
    // Its volumes stay for its next start (ADR-0030): said, with the way to
    // throw them away, so that nobody wonders later what holds the disk.
    let lane = lane_name_of(&c, name);
    let kept: Vec<String> = devstack_config::load(&daemon_file(stack_file))
        .map(|s| {
            s.compose
                .values()
                .flat_map(|g| {
                    devstack_daemon::laneprojects::volumes(&devstack_env::lane_project(
                        &g.project, &lane,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    if !kept.is_empty() {
        println!(
            "its volumes stay for that start ({}); `devstack lane reset {lane}` throws them away",
            kept.join(", ")
        );
    }
    let texts = lane_stop_texts(&c, name);
    if !texts.is_empty() {
        println!("\n{texts}");
    }
    Ok(())
}

/// What a lane stop's answer (the lanes) says the lane `name` (its name or
/// branch) could not keep of its logs on its node (ADR-0132).
pub fn logs_note(body: &str, name: &str) -> Option<String> {
    let lanes: Vec<Value> = serde_json::from_str(body).ok()?;
    lanes
        .iter()
        .find(|l| l["name"] == name || l["branch"] == name)?["logs_note"]
        .as_str()
        .map(str::to_string)
}

/// The lane `name` names (its name or branch, as `lane list` shows them);
/// `name` itself when the daemon's list has neither.
fn lane_name_of(c: &Client, name: &str) -> String {
    let lanes: Vec<Value> = c
        .get("/v1/lanes")
        .ok()
        .and_then(|b| serde_json::from_str(&b).ok())
        .unwrap_or_default();
    lanes
        .iter()
        .find(|l| l["name"] == name || l["branch"] == name)
        .and_then(|l| l["name"].as_str())
        .unwrap_or(name)
        .to_string()
}

/// The texts of the pools' `lane-stop` hooks that apply in the worktree of
/// the lane `name` (its name or branch), for whoever stopped it (#462).
/// Empty when none, and on any error: the stop stands.
pub fn lane_stop_texts(c: &Client, name: &str) -> String {
    let lanes: Vec<Value> = c
        .get("/v1/lanes")
        .ok()
        .and_then(|b| serde_json::from_str(&b).ok())
        .unwrap_or_default();
    let Some(path) = lanes
        .iter()
        .find(|l| l["name"] == name || l["branch"] == name)
        .and_then(|l| l["path"].as_str())
    else {
        return String::new();
    };
    devstack_hub::agenthooks::texts_here(devstack_node::hooks::Event::LaneStop, Path::new(path))
}

/// A lane started from wherever this runs (#103): its name and its
/// node's version warning, if any; `client` then talks to it.
pub struct StartedLane {
    pub client: Client,
    pub name: String,
    pub file: PathBuf,
    pub warning: Option<String>,
    /// What its start on a node said once (#735), as lines to print.
    pub notes: Vec<String>,
    /// What its `--profile` asks (its command), checked before it started.
    pub wanted: Option<ProfileStart>,
}

/// Start the lane `name` (its name or branch, see `lane list`) of this
/// repository, here or on a node (`on`), from the main working tree or any
/// worktree: the daemon is started if it does not run. `step` hears a start
/// on a node step by step. `profile` (and with `run` its command) is
/// checked against the lane's own stack file before anything starts.
#[allow(clippy::too_many_arguments)]
pub fn start_lane(
    stack_file: &Path,
    name: &str,
    on: Option<&str>,
    gpus: Option<GpuNeed>,
    profile: Option<&str>,
    run: bool,
    within: Option<Duration>,
    step: impl FnMut(&Value),
) -> Result<StartedLane> {
    let main_file = daemon_file(stack_file);
    // No `on`: where this machine starts lanes by default (ADR-0025).
    let resolved = devstack_daemon::remote::effective_on(on);
    let on = resolved.as_deref();
    // A lane on a node needs no Docker here: everything of it runs there.
    if on.is_none() {
        ensure_engine(&main_file, |l| println!("{l}"))?;
    }
    let mut c = ensure_daemon(&main_file, &state_dir(stack_file)?)?;
    let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes")?)?;
    let lane = lanes
        .iter()
        .find(|l| l["name"] == name)
        .or_else(|| lanes.iter().find(|l| l["branch"] == name))
        .ok_or_else(|| {
            let known: Vec<&str> = lanes.iter().filter_map(|l| l["name"].as_str()).collect();
            anyhow!(
                "no lane `{name}`: {} (a lane is a `git worktree` of the repository)",
                if known.is_empty() {
                    "the repository has no other worktree".to_string()
                } else {
                    format!("the lanes are {}", known.join(", "))
                }
            )
        })?;
    let path = PathBuf::from(lane["path"].as_str().unwrap_or_default());
    // Its own stack file says which services it starts; its branch may
    // differ from the main tree's.
    let file = main_file
        .file_name()
        .map(|f| path.join(f))
        .filter(|f| f.is_file())
        .unwrap_or_else(|| main_file.clone());
    // Its branch's profiles, before it starts (ADR-0041).
    let wanted = profile_start(&file, profile, run)?;
    let wt = Worktree {
        path,
        main_file: main_file.clone(),
    };
    let name = c.join_lane(&wt, false, false, on, profile, gpus, within, step)?;
    let view = on.and_then(|_| lane_view(&c, &name));
    let warning = view
        .as_ref()
        .and_then(|l| l["node_warning"].as_str().map(str::to_string));
    let notes = view.as_ref().map(start_note_lines).unwrap_or_default();
    Ok(StartedLane {
        client: c,
        name,
        file,
        warning,
        notes,
        wanted,
    })
}

/// Lane `name` as the daemon lists it.
pub fn lane_view(c: &Client, name: &str) -> Option<Value> {
    c.call_raw("GET", "/v1/lanes", None)
        .ok()
        .and_then(|(_, body)| serde_json::from_str::<Vec<Value>>(&body).ok())
        .and_then(|ls| ls.into_iter().find(|l| l["name"] == name))
}

/// What a lane's start on a node said once (#735), a line each: its kept
/// data went, its disk need above what the node keeps (`warning:`), when
/// it ends without this machine's daemon (`note:`).
pub fn start_note_lines(lane: &Value) -> Vec<String> {
    lane["start_notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| {
            // A node's words may be in it, and a daemon before 0.61.0 did
            // not clean them (security review of #737, S2): one line, no
            // escape sequence.
            let text = printable(n["text"].as_str()?).replace(['\n', '\t'], " ");
            Some(if n["level"] == "warn" {
                format!("warning: {text}")
            } else {
                format!("note: {text}")
            })
        })
        .collect()
}

/// `devstack lane start <lane> [--on <node>]`: as `devstack up` in that
/// worktree, from anywhere in the repository.
pub fn lane_start(
    stack_file: &Path,
    name: &str,
    on: Option<&str>,
    gpus: Option<GpuNeed>,
    profile: Option<&str>,
    run: bool,
) -> Result<()> {
    if let Some(node) = on {
        println!("leasing, syncing and starting the lane on {node}...");
    }
    let started = start_lane(stack_file, name, on, gpus, profile, run, None, |m| {
        if m["step"] != 0 {
            println!("{}", step_line(m));
        }
    })?;
    if let Some(w) = &started.warning {
        eprintln!("warning: {w}");
    }
    for n in &started.notes {
        eprintln!("{n}");
    }
    let wanted = started.wanted.as_ref();
    println!("lane `{}` started", started.name);
    let t0 = Instant::now();
    let outcome = start_and_wait(&started.client, &started.file, None, None, |name, st| {
        println!("{:>6.1}s  {name:<22} {st}", t0.elapsed().as_secs_f64());
    })?;
    match outcome {
        UpOutcome::Ready(stack) => {
            println!();
            print!("{}", status_text(&stack));
            println!(
                "\n{}",
                crate::hubcmd::dashboard_line(&daemon_file(stack_file), Some(&started.name))
            );
            if run && let Some(cmd) = wanted.and_then(|p| p.command.as_deref()) {
                println!(
                    "\nrunning `{cmd}` in lane `{}`, the profile's command",
                    started.name
                );
                println!("{}", run_command_on(&started.client, cmd, false)?);
            }
            Ok(())
        }
        UpOutcome::Failed { service, reason } => {
            eprintln!("\n{service} failed:\n{reason}");
            std::process::exit(1);
        }
        UpOutcome::TimedOut(_) => unreachable!("no timeout given"),
    }
}

/// The lane of the worktree the CLI runs in, started or not, by the
/// daemon's list; `None` in the main working tree, or without a daemon.
pub fn worktree_lane(stack_file: &Path) -> Option<String> {
    let c = Client::probe(&state_dir(stack_file).ok()?).ok().flatten()?;
    lane_at(&c, &worktree()?.path).ok()
}

/// The name of the lane whose worktree is `path`, by the daemon's list.
fn lane_at(c: &Client, path: &Path) -> Result<String> {
    let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes")?)?;
    let me = devstack_proc::long_path(path);
    lanes
        .iter()
        .find(|l| {
            l["path"]
                .as_str()
                .is_some_and(|p| same_dir(&devstack_proc::long_path(Path::new(p)), &me))
        })
        .and_then(|l| l["name"].as_str().map(str::to_string))
        .ok_or_else(|| anyhow!("the daemon knows no lane at {}", path.display()))
}

/// The lane of the worktree the CLI runs in, for `devstack lane` without a
/// name (#476): an error in the main working tree or outside a worktree.
/// With `start`, the daemon is started to ask it, as `up` does.
pub fn lane_here(stack_file: &Path, start: bool) -> Result<String> {
    let state = state_dir(stack_file)?;
    let Some(wt) = worktree() else {
        bail!("this is not a lane's worktree");
    };
    let c = if start {
        ensure_daemon(&daemon_file(stack_file), &state)?
    } else {
        need(&state)?
    };
    lane_at(&c, &wt.path)
}

/// In the worktree of a lane on a node, for `status`: what `prepare` makes,
/// linked into the worktree from a copy on this machine, per path
/// (ADR-0063).
pub fn links_note(c: &Client) -> Option<String> {
    let lane = c.lane().filter(|l| *l != "-")?;
    let (status, body) = c.call_raw("GET", "/v1/lanes", None).ok()?;
    if status >= 400 {
        return None;
    }
    let lanes: Vec<Value> = serde_json::from_str(&body).ok()?;
    let links: Vec<String> = lanes
        .iter()
        .find(|l| l["name"] == lane)?
        .get("links")?
        .as_array()?
        .iter()
        .map(|k| {
            format!(
                "  {} {}{}",
                k["path"].as_str().unwrap_or(""),
                k["state"].as_str().unwrap_or(""),
                k["why"]
                    .as_str()
                    .map(|w| format!(": {w}"))
                    .unwrap_or_default()
            )
        })
        .collect();
    (!links.is_empty()).then(|| format!("linked into this worktree:\n{}", links.join("\n")))
}

/// One line on the lanes for `status` in the main working tree (#103): that
/// worktrees exist, which run, and how to start one beside the main tree.
pub fn lanes_note(c: &Client) -> Option<String> {
    if c.lane().is_some() {
        return None;
    }
    let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes").ok()?).ok()?;
    if lanes.is_empty() {
        return None;
    }
    let started: Vec<String> = lanes
        .iter()
        .filter(|l| l["active"] != false)
        .map(|l| {
            let name = l["name"].as_str().unwrap_or("");
            match l["node"].as_str() {
                Some(node) => format!("{name} on {node}"),
                None => name.to_string(),
            }
        })
        .collect();
    Some(format!(
        "lanes: {} worktree(s), {} started{}; `devstack lane list`, `devstack lane start <lane>`",
        lanes.len(),
        started.len(),
        if started.is_empty() {
            String::new()
        } else {
            format!(" ({})", started.join(", "))
        }
    ))
}

/// What `lane reset` and `lane prune` found and did, one line each.
fn print_pruned(list: &[Value], dry_run: bool) {
    for p in list {
        let size = p["bytes"]
            .as_u64()
            .map(|b| format!(", {} MiB", b >> 20))
            .unwrap_or_default();
        let done = match (p["removed"].as_bool(), p["error"].as_str()) {
            (_, Some(e)) => format!("not removed: {e}"),
            (Some(true), _) => "removed".to_string(),
            _ if dry_run => "would go".to_string(),
            _ => "kept".to_string(),
        };
        println!(
            "{:<24} {:<20} {}{size}: {done}",
            p["lane"].as_str().unwrap_or(""),
            p["place"].as_str().unwrap_or(""),
            p["why"].as_str().unwrap_or("")
        );
    }
}

pub fn lane_reset(stack_file: &Path, name: &str) -> Result<()> {
    let c = main_client(stack_file)?;
    let (status, body) = c.call_raw("POST", &format!("/v1/lanes/{name}/reset"), None)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    let list: Vec<Value> = serde_json::from_str(&body)?;
    print_pruned(&list, false);
    println!("lane `{name}` starts fresh next time; its worktree and builds stay");
    Ok(())
}

pub fn lane_prune(stack_file: &Path, older_than: Option<&str>, dry_run: bool) -> Result<()> {
    let state = state_dir(stack_file)?;
    let Some(c) = Client::probe(&state)? else {
        return lane_prune_here(stack_file, &state, older_than, dry_run);
    };
    let (status, body) = c.call_raw(
        "POST",
        "/v1/lanes/prune",
        Some(serde_json::json!({ "older_than": older_than, "dry_run": dry_run })),
    )?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    let list: Vec<Value> = serde_json::from_str(&body)?;
    if list.is_empty() {
        println!(
            "nothing to prune: every lane's data belongs to a worktree (`devstack lane list` says which lanes are done)"
        );
        return Ok(());
    }
    print_pruned(&list, dry_run);
    if dry_run {
        println!("(dry run: nothing removed; without --dry-run these go)");
    }
    Ok(())
}

/// `lane prune` while no daemon of the stack runs (ADR-0038, amended
/// 2026-12-10): what gone lanes left on this machine needs only Docker, the
/// stack file and the daemon's state; the kept lanes on pool nodes and the
/// store (`--older-than`) wait for the daemon, and the output says so.
fn lane_prune_here(
    stack_file: &Path,
    state: &Path,
    older_than: Option<&str>,
    dry_run: bool,
) -> Result<()> {
    let main_file = daemon_file(stack_file);
    let main_file = std::path::absolute(&main_file)?;
    let repo = main_file
        .parent()
        .ok_or_else(|| anyhow!("{} has no directory", main_file.display()))?;
    let stack = devstack_config::load(&main_file)?;
    let alive = devstack_daemon::lanes::alive_here(state, repo).map_err(|e| {
        anyhow!(
            "no daemon is running for this stack, and which of its lanes are still there cannot be told without it ({e}); start it with `devstack up`, then run `devstack lane prune` again"
        )
    })?;
    let list: Vec<Value> = devstack_daemon::lanes::prune_here(state, repo, &stack, &alive, dry_run)
        .iter()
        .map(|p| serde_json::to_value(p).unwrap_or_default())
        .collect();
    if list.is_empty() {
        println!(
            "nothing to prune on this machine: every lane's Compose project belongs to a worktree"
        );
    } else {
        print_pruned(&list, dry_run);
        if dry_run {
            println!("(dry run: nothing removed; without --dry-run these go)");
        }
    }
    let store = if older_than.is_some() {
        " and the store's unused entries (--older-than)"
    } else {
        ""
    };
    println!(
        "no daemon runs for this stack: only this machine's Compose projects were checked; the kept lanes on pool nodes{store} are pruned once it runs (`devstack up`, then `devstack lane prune`)"
    );
    Ok(())
}

pub fn promote_lane(stack_file: &Path, lane: &str) -> Result<()> {
    let c = main_client(stack_file)?;
    let (status, body) = c.call_raw("POST", &format!("/v1/lanes/{lane}/main"), None)?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    if lane == "main" {
        println!("the main working tree serves the main ports again");
    } else {
        println!(
            "lane `{lane}` serves the main ports now, dev servers included; `devstack promote --lane main` gives them back"
        );
    }
    Ok(())
}

/// Percent-encoding for a query value (no dependency for one parameter).
pub fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Service output for this terminal: colour codes stay where a terminal shows
/// them, and are dropped when the output goes to a file or a pipe.
pub fn for_terminal(text: &str) -> std::borrow::Cow<'_, str> {
    use std::io::IsTerminal;
    if std::io::stdout().is_terminal() {
        std::borrow::Cow::Borrowed(text)
    } else {
        devstack_daemon::ansi::strip(text)
    }
}

pub fn logs(stack_file: &Path, name: &str, tail: usize, follow: bool) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    if follow {
        return follow_logs(&c, name, tail, None);
    }
    let shown = c.get(&logs_path(&c, name, &format!("tail={tail}"))?)?;
    print!("{}", for_terminal(&shown));
    if !shown.is_empty() {
        println!();
    }
    Ok(())
}

/// The Compose group of `name` when it names a container and no service:
/// its logs come from `/v1/infra/{group}/{name}/…`, which a lane's node
/// answers for a lane there (its daemon has no Docker, #101).
pub fn container_group(c: &Client, name: &str) -> Result<Option<String>> {
    let stack = c.stack()?;
    let is_service = stack["services"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|s| s["name"] == name);
    if is_service {
        return Ok(None);
    }
    Ok(stack["infra"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|g| {
            g["containers"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|k| k["service"] == name)
        })
        .and_then(|g| g["group"].as_str())
        .map(str::to_string))
}

/// Whether the daemon `path` (`/v1/...`, with its query) reads a lane's
/// logs that its kept files answer once it stopped (ADR-0132).
fn kept_log_read(path: &str) -> bool {
    path.strip_prefix("/v1/")
        .and_then(devstack_daemon::keptlogs::read_of)
        .is_some()
}

/// The copy of the diagnostic lines of this worktree's lane, from the node
/// it ran on (ADR-0132), if there is one: shown among the daemon's own.
pub fn kept_daemon_log(stack_file: &Path) -> Option<PathBuf> {
    let state = state_dir(stack_file).ok()?;
    let me = devstack_proc::long_path(&worktree()?.path);
    let lanes: Vec<devstack_daemon::lanes::LaneEntry> =
        serde_json::from_slice(&std::fs::read(state.join("lanes.json")).ok()?).ok()?;
    let lane = lanes
        .iter()
        .find(|l| same_dir(&devstack_proc::long_path(&l.path), &me))?;
    let log = state
        .join(format!("lane-{}", lane.name))
        .join(devstack_daemon::keptlogs::DAEMON_LOG);
    (log.is_file() || devstack_daemon::diag::rotated(&log).is_file()).then_some(log)
}

/// The path of `name`'s logs with `query` (`tail`, `grep`, `since`): a
/// container's, or a service's. A stopped lane kept its services' logs only.
pub fn logs_path(c: &Client, name: &str, query: &str) -> Result<String> {
    if c.stopped_lane().is_some() {
        return Ok(format!("/v1/services/{name}/logs?{query}"));
    }
    Ok(match container_group(c, name)? {
        Some(g) => format!("/v1/infra/{g}/{name}/logs?{query}"),
        None => format!("/v1/services/{name}/logs?{query}"),
    })
}

/// `devstack logs <name> --follow [--grep]`: the last `tail` lines, then
/// every new one, from the daemon's log stream (a service's, or a Compose
/// container's by its service name).
pub fn follow_logs(c: &Client, name: &str, tail: usize, grep: Option<&str>) -> Result<()> {
    if c.stopped_lane().is_some() {
        bail!(
            "this worktree's lane is not started: nothing to follow (`devstack up` here; its kept logs: `devstack logs {name} --since 2h`)"
        );
    }
    let path = match container_group(c, name)? {
        Some(g) => format!("/v1/infra/{g}/{name}/logs/stream?tail={tail}"),
        None => format!("/v1/services/{name}/logs/stream?tail={tail}"),
    };
    let needle = grep.map(str::to_lowercase);
    use std::io::Write as _;
    let mut closed = false;
    c.stream(&path, |ev| {
        let mut out = std::io::stdout().lock();
        let ok = match ev["type"].as_str() {
            Some("line") => {
                let text = ev["text"].as_str().unwrap_or("");
                if needle
                    .as_ref()
                    .is_none_or(|g| text.to_lowercase().contains(g))
                {
                    writeln!(out, "{}", for_terminal(text)).is_ok()
                } else {
                    true
                }
            }
            Some("instance") => writeln!(
                out,
                "--- another instance took over (build {})",
                ev["build_id"].as_str().unwrap_or("-")
            )
            .is_ok(),
            _ => true,
        };
        // A closed pipe (`| head`) ends it.
        closed = !(ok && out.flush().is_ok());
        !closed
    })?;
    if !closed {
        eprintln!("the daemon ended the log stream (stopped?)");
    }
    Ok(())
}

pub fn run_command(stack_file: &Path, name: &str, yes: bool) -> Result<()> {
    let c = need(&state_dir(stack_file)?)?;
    println!("{}", run_command_on(&c, name, yes)?);
    Ok(())
}

/// Run command `name` where `c` points (the main tree or a lane) and follow
/// it to its end: its output, or an error with it.
pub fn run_command_on(c: &Client, name: &str, yes: bool) -> Result<String> {
    let (mut status, mut body) = c.post(
        &format!("/v1/commands/{name}"),
        Some(serde_json::json!({ "confirm": yes })),
    )?;
    if status == 428 {
        let text = serde_json::from_str::<Value>(&body)?["confirm"]
            .as_str()
            .unwrap_or("Continue?")
            .to_string();
        // Nobody to answer (a script, an agent): say so instead of waiting.
        use std::io::IsTerminal;
        if !std::io::stdin().is_terminal() {
            bail!("`{name}` asks for confirmation: \"{text}\"; run it with --yes to confirm");
        }
        eprint!("{text} [y/N] ");
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim(), "y" | "Y" | "yes" | "j" | "J" | "ja") {
            bail!("not confirmed");
        }
        (status, body) = c.post(
            &format!("/v1/commands/{name}"),
            Some(serde_json::json!({ "confirm": true })),
        )?;
    }
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    let run = serde_json::from_str::<Value>(&body)?["run"]
        .as_u64()
        .unwrap_or(0);
    loop {
        let info: Value = serde_json::from_str(&c.get(&format!("/v1/runs/{run}"))?)?;
        if info["status"] != "running" {
            let log = c.get(&format!("/v1/runs/{run}/log"))?;
            if info["status"] == "succeeded" {
                return Ok(log);
            }
            bail!(
                "{log}\ncommand `{name}` failed: {}",
                info["error"].as_str().unwrap_or("")
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

pub fn down(stack_file: &Path, infra: bool, all: bool) -> Result<()> {
    let sd = state_dir(stack_file)?;
    let c = match Client::probe(&sd) {
        Ok(Some(c)) => c,
        Ok(None) => {
            // Its containers may run all the same: Docker starts them
            // again by their restart policy (ADR-0096).
            if infra && worktree().is_none() {
                let stack = devstack_config::load(stack_file)?;
                let removed =
                    devstack_daemon::leftover::remove(&stack, all).map_err(|e| anyhow!(e))?;
                if !removed.is_empty() {
                    println!(
                        "no daemon is running for this stack; its containers removed (volumes kept): {}",
                        removed.join(", ")
                    );
                    return Ok(());
                }
            }
            println!("no daemon is running for this stack");
            return Ok(());
        }
        // It runs but refuses (a token that changed since it started) or
        // hangs: end it by its pid, or nothing could.
        Err(e) => return end_unanswering_daemon(&sd, e, all),
    };
    if c.lane() == Some("-") {
        println!("this worktree's lane is not started: nothing to stop");
        return Ok(());
    }
    if let Some(lane) = c.lane() {
        // A lane stops its own services; the daemon and the infrastructure
        // belong to the main working tree.
        let (status, body) = c.post(&format!("/v1/down?infra={infra}"), None)?;
        if status >= 400 {
            bail!("{}", error_text(&body));
        }
        println!("lane `{lane}` stopped");
        return Ok(());
    }
    // `--all`: the lanes stop first, their containers too, so the main
    // tree's go as well (a daemon before 0.17.1 ignores it). With
    // `--keep-infra` every container stays, the lanes' too.
    let (status, body) = c.post(
        &format!("/v1/down?infra={infra}&all={}", all && infra),
        None,
    )?;
    if status >= 400 {
        bail!("{}", error_text(&body));
    }
    // Lanes that still run keep the daemon they live in (ADR-0024), what
    // serves them and the `shared` containers they use (ADR-0030, ADR-0068).
    let lanes = running_lanes(status, &body);
    if !lanes.is_empty() && !all {
        let list = |key: &str| -> Vec<String> {
            serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| serde_json::from_value(v[key].clone()).ok())
                .unwrap_or_default()
        };
        // What serves the lanes (`singleton`) runs on for them.
        let kept = list("kept");
        let containers = list("containers");
        let mut stays = vec!["the daemon".to_string()];
        if !kept.is_empty() {
            stays.push(format!("{} that serve them", kept.join(", ")));
        }
        if !infra {
            stays.push("the containers".into());
        } else if !containers.is_empty() {
            stays.push(format!("the containers {}", containers.join(", ")));
        }
        println!(
            "main working tree stopped{}; lanes keep running: {} ({} stay; `devstack down --all` stops them too)",
            if infra {
                ", its containers removed"
            } else {
                ""
            },
            lanes.join(", "),
            stays.join(", "),
        );
        return Ok(());
    }
    // A lane started since `/v1/down` answered keeps the daemon (ADR-0024),
    // unless `--all` says otherwise.
    let path = if all {
        "/v1/shutdown"
    } else {
        "/v1/shutdown?unless_lanes=true"
    };
    // A daemon on its way out may close the connection before it answers.
    if let Ok((409, body)) = c.post(path, None) {
        let lanes = serde_json::from_str::<Value>(&body)
            .ok()
            .and_then(|v| serde_json::from_value::<Vec<String>>(v["lanes"].clone()).ok())
            .unwrap_or_default();
        println!(
            "main working tree stopped; a lane started meanwhile and keeps running: {} (`devstack down --all` stops it too)",
            lanes.join(", ")
        );
        return Ok(());
    }
    let t0 = Instant::now();
    while devstack_daemon::read_info(&sd).is_some() && t0.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
    }
    println!(
        "stopped{}",
        if infra {
            ", containers removed (their volumes stay)"
        } else {
            "; containers keep running (`devstack down` removes them)"
        }
    );
    Ok(())
}

/// `down` when the stack's daemon runs but does not answer (`why`): it
/// refuses the token (replaced since it started) or hangs. Its process is
/// the one `daemon.json` names and it holds the stack's lock, so it is ours
/// to end: with `--all` from the main working tree (the lanes in it end with
/// it), else the error says how.
fn end_unanswering_daemon(state_dir: &Path, why: anyhow::Error, all: bool) -> Result<()> {
    let Some(info) = devstack_daemon::read_info(state_dir) else {
        return Err(why);
    };
    if worktree().is_some() {
        bail!(
            "{why:#}\nthe daemon lives in the main working tree: `devstack down --all` there ends it (pid {}), with every lane in it",
            info.pid
        );
    }
    if !all {
        bail!(
            "{why:#}\n`devstack down --all` ends it by its pid ({}), with every lane in it; its infrastructure stays",
            info.pid
        );
    }
    // Nobody holds the lock: that pid is not this stack's daemon (any more).
    if devstack_proc::StateLock::acquire(state_dir).is_ok() {
        println!("no daemon is running for this stack");
        return Ok(());
    }
    eprintln!("{why:#}");
    println!("ending the daemon by its pid ({})", info.pid);
    devstack_proc::end_pid(info.pid).with_context(|| format!("cannot end process {}", info.pid))?;
    let t0 = Instant::now();
    while pid_alive(info.pid) && t0.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(200));
    }
    if pid_alive(info.pid) {
        bail!("process {} is still there after 15 s", info.pid);
    }
    // It had no chance to say it is gone.
    let _ = std::fs::remove_file(devstack_daemon::info_path(state_dir));
    println!(
        "stopped; its services ended with it, its containers keep running (`devstack up`, then `devstack down`, removes them)"
    );
    Ok(())
}

/// What to do when a lane's start on `node` failed (#310): the error alone
/// gives no way on, and `up` again asks the same. `default`: `node` is
/// this machine's default (`devstack pool default-on`), not `--on`.
fn refused_ways(node: &str, default: bool) -> String {
    format!(
        "{}the ways on: try again once something is free; `devstack pool placement <lane>` says what is free where; \
         `devstack up --on <node>` picks another; `devstack up --on local` runs it on this machine (its memory check applies){}",
        if default {
            format!(
                "the lane did not start on `{node}`, where this machine starts lanes by default (`devstack pool default-on`).\n"
            )
        } else {
            format!("the lane did not start on `{node}`.\n")
        },
        if default {
            ": the user chose the pool as the default, so ask them before running it here"
        } else {
            ""
        }
    )
}

/// The lanes a `200` from the main tree's `/v1/down` names: they still run.
pub fn running_lanes(status: u16, body: &str) -> Vec<String> {
    if status != 200 {
        return Vec::new();
    }
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| serde_json::from_value(v["lanes"].clone()).ok())
        .unwrap_or_default()
}

/// A stack with Compose groups needs the Docker engine. Start Docker Desktop
/// when it is installed and not running, instead of letting every compose call
/// fail with a message about a pipe. `progress` hears what it does (the CLI
/// prints it, the MCP tool `up` returns it).
pub fn ensure_engine(stack_file: &Path, mut progress: impl FnMut(&str)) -> Result<()> {
    use devstack_compose::engine::{self, Engine};
    let has_compose = devstack_config::load(stack_file)
        .map(|s| !s.compose.is_empty())
        .unwrap_or(false);
    if !has_compose {
        return Ok(());
    }
    match engine::status("docker") {
        Engine::Running { .. } => Ok(()),
        Engine::Missing => Err(anyhow::anyhow!(
            "this stack has Compose groups, but `docker` is not on PATH (install Docker Desktop or the Docker Engine)"
        )),
        Engine::Stopped {
            starter: None,
            hint,
        } => Err(anyhow::anyhow!("the Docker engine is not running: {hint}")),
        Engine::Stopped {
            starter: Some(_), ..
        } => {
            let name = engine::start().map_err(|e| anyhow::anyhow!(e))?;
            progress(&format!(
                "Docker is not running; started {name}, waiting for it (up to 3 min) ..."
            ));
            let version = engine::wait("docker", Duration::from_secs(180)).map_err(|e| {
                anyhow::anyhow!("{e}; start {name} yourself and run `devstack up` again")
            })?;
            progress(&format!("Docker {version} is ready."));
            Ok(())
        }
    }
}

/// Where a lane could start (ADR-0025, ADR-0026 point 3): this machine's
/// free capacity, and per joined pool each node with its load, its lanes
/// and the coordinator's order and reason; and where lanes go by default.
/// What `devstack pool placement` prints and the MCP `placement` returns.
pub fn placement(stack_file: &Path, lane: &str, profile: Option<&str>) -> Result<Value> {
    use devstack_node::member;
    let stack = devstack_config::load(stack_file)?;
    let repo = stack.stack.name.clone();
    let file = devstack_proc::long_path(&std::path::absolute(stack_file)?);
    let blocked = devstack_daemon::lanes::lane_not_in_pool(&file, lane);
    // With the profile named, else the one the lane runs with.
    let profile = profile
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .or_else(|| running_profile(stack_file, lane));
    let need = placement_need(&file, lane, profile.as_deref());
    let state = devstack_daemon::remote::state_dir();
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let here = serde_json::json!({
        "cpus": cores,
        "memory_free": devstack_proc::memory_available(),
        "memory_total": devstack_proc::memory_total(),
    });
    let mut pools = Vec::new();
    for (name, _) in member::pools(&state) {
        let local = devstack_daemon::remote::local_member(&name);
        let Some(me) = local
            .membership()
            .ok()
            .flatten()
            .filter(|m| m.state == devstack_node::store::State::Approved)
        else {
            continue;
        };
        let nodes = local.nodes().unwrap_or_default();
        // An older coordinator has no order to give: the same ranking from
        // its nodes' reports, without their policies (it says so).
        let mut computed_here = false;
        let order = local
            .placement(&repo, lane, need, Some(need), profile.as_deref())
            .or_else(|e| {
                if !e.to_string().starts_with("404") {
                    return Err(e.to_string());
                }
                computed_here = true;
                let reports: Vec<(&str, &str, &devstack_node::coordinator::Report)> = nodes
                    .iter()
                    // Nodes only: a developer's machine that asks for lanes is none.
                    .filter(|n| n.online && !n.paused && n.id != me.id)
                    .filter(|n| matches!(n.kind.as_str(), "server" | "node"))
                    .filter_map(|n| Some((n.id.as_str(), n.name.as_str(), n.report.as_ref()?)))
                    .collect();
                Ok(devstack_node::coordinator::rank(
                    &reports,
                    &me.id,
                    &repo,
                    lane,
                    devstack_node::policy::floor_need(need),
                    Some(&devstack_node::version::Release::this()),
                ))
            });
        let leases = local.leases().unwrap_or_default();
        // No node can run a lane without an image (ADR-0028).
        let mut order = order;
        if let (Ok(list), Some(why)) = (&mut order, blocked) {
            devstack_node::coordinator::not_in_pool(list, why);
        }
        let ranked: Vec<Value> = match &order {
            Ok(list) => list
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let rep = nodes.iter().find(|n| n.id == p.node).and_then(|n| n.report.as_ref());
                    serde_json::json!({
                        "node": p.name,
                        "on": if name == member::DEFAULT_POOL { p.name.clone() } else { format!("{name}:{}", p.name) },
                        "rank": i + 1,
                        "eligible": p.eligible,
                        "why": p.why,
                        "cpus_free": p.cpus,
                        "memory_free": p.memory,
                        "cpus_total": rep.and_then(|r| r.total).map(|t| t.cpus),
                        "memory_total": rep.and_then(|r| r.total).map(|t| t.memory),
                        "cpus_used": rep.and_then(|r| r.used).map(|u| u.cpus),
                        "memory_used": rep.and_then(|r| r.used).map(|u| u.memory),
                        "disk_free": rep.and_then(|r| r.disk_free),
                        "lanes": leases.iter().filter(|l| l.node == p.node).count(),
                        "devstack": rep.and_then(|r| r.devstack.as_ref()).map(|d| d.version.clone()),
                    })
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        // What the lane takes: its peak (the build included), what it
        // uses once up, and where that comes from.
        let need = order
            .as_ref()
            .ok()
            .and_then(|l| l.iter().find(|p| p.need.is_some()))
            .map(|p| {
                serde_json::json!({
                    "cpus": p.need.map(|n| n.cpus),
                    "memory": p.need.map(|n| n.memory),
                    "from": p.need_from,
                    "steady": p.steady,
                })
            });
        pools.push(serde_json::json!({
            "pool": name,
            "on": if name == member::DEFAULT_POOL { "pool".to_string() } else { name.clone() },
            "need": need,
            "nodes": ranked,
            "error": order.err(),
            "note": computed_here.then_some("the coordinator runs an older devstack: this order is computed here from its nodes' reports, without their policies"),
        }));
    }
    Ok(serde_json::json!({
        "lane": lane,
        "repository": repo,
        "profile": profile,
        "gpus": need.gpus,
        "default_on": member::default_on(&state).unwrap_or_else(|| "local".into()),
        "here": here,
        "pools": pools,
    }))
}

/// What a placement asks the pool for `lane` of the stack in `file`, with
/// `profile`: what its lease will hold at least (#728), the floor its stack
/// file declares (`[lanes.need]` raised by the profile's `need`, GPUs
/// included), as the lease of `up --on pool` takes it (ADR-0049 point 5,
/// ADR-0114). Sent as the estimate and as the floor: the coordinator raises
/// it to what its runs took, never below it (#731).
fn placement_need(file: &Path, lane: &str, profile: Option<&str>) -> devstack_node::share::Need {
    devstack_daemon::lanes::lane_declared_need(file, lane, profile).unwrap_or_default()
}

/// The profile `lane` runs with, if this stack's daemon runs it.
fn running_profile(stack_file: &Path, lane: &str) -> Option<String> {
    let c = Client::probe(&state_dir(stack_file).ok()?).ok()??;
    let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes").ok()?).ok()?;
    lanes
        .iter()
        .find(|l| l["name"] == lane)?
        .get("profile")?
        .as_str()
        .map(str::to_string)
}

/// `devstack pool placement <lane>`: [`placement`] as a table.
pub fn print_placement(stack_file: &Path, lane: &str, profile: Option<&str>) -> Result<()> {
    let p = placement(stack_file, lane, profile)?;
    let gib = |v: &Value| {
        v.as_u64().map_or("-".into(), |b| {
            format!("{:.1} GiB", b as f64 / (1u64 << 30) as f64)
        })
    };
    println!(
        "lane `{lane}` of `{}`{}; without --on it starts: {}",
        p["repository"].as_str().unwrap_or(""),
        p["profile"]
            .as_str()
            .map_or(String::new(), |p| format!(" with profile `{p}`")),
        p["default_on"].as_str().unwrap_or("local")
    );
    if let Some(n) = p["gpus"]["count"].as_u64() {
        println!(
            "it needs {n} GPU(s){}",
            match p["gpus"]["memory"].as_u64().unwrap_or(0) {
                0 => String::new(),
                m => format!(" with {} each", gib(&m.into())),
            }
        );
    }
    println!(
        "here: {} cores, {} of {} memory free",
        p["here"]["cpus"],
        gib(&p["here"]["memory_free"]),
        gib(&p["here"]["memory_total"])
    );
    for pool in p["pools"].as_array().into_iter().flatten() {
        println!(
            "\npool `{}` (--on {}):",
            pool["pool"].as_str().unwrap_or(""),
            pool["on"].as_str().unwrap_or("")
        );
        if let Some(e) = pool["error"].as_str() {
            println!("  no order from the coordinator: {e}");
            continue;
        }
        if let Some(n) = pool["note"].as_str() {
            println!("  ({n})");
        }
        let need = &pool["need"];
        if need.is_object() {
            let steady = &need["steady"];
            println!(
                "  the lane starts with up to {:.1} CPU and {}{} ({})",
                need["cpus"].as_f64().unwrap_or(0.0),
                gib(&need["memory"]),
                if steady.is_object() {
                    format!(
                        ", then runs on about {:.1} CPU and {}",
                        steady["cpus"].as_f64().unwrap_or(0.0),
                        gib(&steady["memory"])
                    )
                } else {
                    String::new()
                },
                need["from"].as_str().unwrap_or("")
            );
        }
        for n in pool["nodes"].as_array().into_iter().flatten() {
            println!(
                "  {}. {:<20} {:>5.1} CPU / {:>9} free, {} lane(s), disk {}  {}{}",
                n["rank"],
                n["node"].as_str().unwrap_or(""),
                n["cpus_free"].as_f64().unwrap_or(0.0),
                gib(&n["memory_free"]),
                n["lanes"],
                gib(&n["disk_free"]),
                if n["eligible"] == true {
                    ""
                } else {
                    "cannot take it: "
                },
                n["why"].as_str().unwrap_or("")
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    /// A [`super::Readiness`] for `api` (autostart) and `tool` (not), as
    /// `status --wait` (`status_wait`) or `up` judges.
    fn readiness(status_wait: bool) -> super::Readiness {
        let cfg = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[services.api]\nrun = \"x\"\n\
             [services.tool]\nrun = \"y\"\nautostart = false\n",
            std::path::Path::new("devstack.toml"),
        )
        .unwrap();
        super::Readiness {
            cfg,
            skip: Vec::new(),
            expected: vec!["api".into()],
            in_lane: false,
            status_wait,
            last: Default::default(),
            containers_since: None,
            errored: Default::default(),
        }
    }

    fn verdict(r: &mut super::Readiness, services: serde_json::Value) -> String {
        match r.judge(&serde_json::json!({ "services": services }), &mut |_, _| {}) {
            super::Verdict::Ready => "ready".into(),
            super::Verdict::Pending(p) => format!("pending: {}", p.join("; ")),
            super::Verdict::Failed { service, reason } => format!("failed: {service}: {reason}"),
        }
    }

    #[test]
    fn placement_asks_for_the_gpus_the_profile_needs() {
        // #728: a profile's `gpus` did not reach the placement, which then
        // ranked a node without a GPU as able to take the lane.
        use devstack_node::coordinator::{Report, rank};
        use devstack_node::share::Gpu;
        const GIB: u64 = 1 << 30;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("devstack.toml");
        std::fs::write(
            &file,
            "version = 1\n[stack]\nname = \"t\"\n[services.api]\nrun = \"x\"\n\
             [lanes.need]\ncpus = 2\n\
             [profiles.face]\nneed = { cpus = 6, disk = \"60G\", gpus = { count = 1, memory = \"14G\" } }\n",
        )
        .unwrap();
        let plain = super::placement_need(&file, "wt", None);
        assert_eq!((plain.cpus, plain.gpus), (2.0, None));
        let need = super::placement_need(&file, "wt", Some("face"));
        assert_eq!(need.cpus, 6.0);
        let g = need.gpus.expect("the profile's GPUs");
        assert_eq!((g.count, g.memory), (1, 14 * GIB));

        let node = |gpus: Vec<Gpu>| Report {
            sharing: true,
            cpus: 12.0,
            memory: 48 * GIB,
            api: Some("https://n:1".into()),
            devstack: Some(devstack_node::version::Release::this()),
            disk_free: Some(900 * GIB),
            gpus,
            ..Report::default()
        };
        let gpu = |memory: u64| Gpu {
            name: "gpu".into(),
            memory,
            offered: true,
            ..Gpu::default()
        };
        let (none, small, big) = (
            node(Vec::new()),
            node(vec![gpu(8 * GIB)]),
            node(vec![gpu(16 * GIB)]),
        );
        let got = rank(
            &[
                ("a", "none", &none),
                ("b", "small", &small),
                ("c", "big", &big),
            ],
            "me",
            "t",
            "wt",
            devstack_node::policy::floor_need(need),
            Some(&devstack_node::version::Release::this()),
        );
        let by = |n: &str| got.iter().find(|p| p.name == n).unwrap();
        assert!(by("big").eligible, "{got:?}");
        for n in ["none", "small"] {
            assert!(!by(n).eligible, "{n} takes it: {got:?}");
            assert!(by(n).why.contains("no GPU with 14.0 GiB"), "{got:?}");
        }
    }

    #[test]
    fn status_wait_holds_for_a_change_on_its_way_and_fails_on_one_that_cannot_arrive() {
        // #715: healthy with a candidate building is not live yet.
        use serde_json::json;
        let api = |c: serde_json::Value| json!([{ "name": "api", "status": { "state": "healthy" }, "candidate": c }]);
        let mut r = readiness(true);
        assert_eq!(verdict(&mut r, api(json!(null))), "ready");
        assert_eq!(
            verdict(
                &mut r,
                api(json!({ "state": "building", "build_id": "b2" }))
            ),
            "pending: api: not yet active: building"
        );
        assert!(verdict(&mut r, api(json!({ "state": "held" }))).contains("devstack promote api"),);
        assert_eq!(
            verdict(
                &mut r,
                api(json!({ "state": "failed", "reason": "\nerror CS1002: ; expected\nmore" }))
            ),
            "failed: api: api: the latest change did not become active: error CS1002: ; expected"
        );
        // `up` does not wait for candidates: what runs is up.
        assert_eq!(
            verdict(&mut readiness(false), api(json!({ "state": "building" }))),
            "ready"
        );
    }

    #[test]
    fn status_wait_counts_what_was_started_by_hand_not_what_someone_stopped() {
        use serde_json::json;
        let mut r = readiness(true);
        // `tool` started by hand and still starting: waited for; `up` would not.
        let started = json!([
            { "name": "api", "status": { "state": "healthy" } },
            { "name": "tool", "status": { "state": "starting" } }
        ]);
        assert_eq!(verdict(&mut r, started.clone()), "pending: tool: starting");
        assert_eq!(verdict(&mut readiness(false), started), "ready");
        // `api` stopped by someone: not waited for; never started: waited for.
        let stopped = |action: serde_json::Value| {
            json!([{ "name": "api", "status": { "state": "stopped" }, "last_action": action },
                   { "name": "tool", "status": { "state": "stopped" } }])
        };
        assert_eq!(
            verdict(
                &mut r,
                stopped(json!({ "action": "stop", "via": "cli", "at": 1 }))
            ),
            "ready"
        );
        assert_eq!(
            verdict(&mut r, stopped(json!(null))),
            "pending: api: stopped"
        );
    }

    #[test]
    fn a_state_says_a_failed_first_build_and_what_a_service_waits_for() {
        // #635: `starting` for minutes said nothing of either.
        use super::state_of;
        use serde_json::json;
        let web = json!({ "status": { "state": "starting" },
            "rebuild": { "state": "failed", "errors": ["error TS2322: Type 'x' is not assignable"] } });
        assert_eq!(
            state_of(&web),
            "starting: first build failed: error TS2322: Type 'x' is not assignable"
        );
        let api = json!({ "status": { "state": "stopped" },
            "waiting_for": { "service": "web", "reason": "its first build failed" } });
        assert_eq!(state_of(&api), "waiting for web: its first build failed");
        // A rebuild of a running one is not its first build.
        let up = json!({ "status": { "state": "healthy" }, "rebuild": { "state": "failed", "errors": ["x"] } });
        assert_eq!(state_of(&up), "healthy");
    }

    #[test]
    fn up_waits_for_the_containers_a_group_starts() {
        use super::{container_ready, container_states};
        let group = |services: &[&str], shared: &[&str]| {
            serde_json::from_value::<devstack_config::model::ComposeGroup>(serde_json::json!({
                "project": "p", "files": ["c.yml"], "services": services, "shared": shared,
            }))
            .unwrap()
        };
        let view = serde_json::json!({ "group": "data", "error": null, "containers": [
            { "service": "db", "state": "running", "health": "starting", "exit_code": 0, "managed": true },
            { "service": "init", "state": "exited", "health": "", "exit_code": 0, "managed": true },
            { "service": "old", "state": "exited", "health": "", "exit_code": 1, "managed": false },
        ]});
        // Named: each, a missing one as not created yet; in a lane not the
        // `shared` ones, which run in the main tree.
        let g = group(&["db", "cache"], &["cache"]);
        assert_eq!(
            container_states(&g, Some(&view), false),
            vec![
                ("db".to_string(), Some("running/starting/0".to_string())),
                ("cache".to_string(), None)
            ]
        );
        assert_eq!(container_states(&g, Some(&view), true).len(), 1);
        // None named: every container the group manages, at least one.
        let all = group(&[], &[]);
        assert_eq!(container_states(&all, Some(&view), false).len(), 2);
        assert_eq!(
            container_states(&all, None, false),
            vec![("*".to_string(), None)]
        );
        assert!(!container_ready("running/starting/0"));
        assert!(!container_ready("running/unhealthy/0"));
        assert!(container_ready("running/healthy/0"));
        assert!(container_ready("running//0"));
        assert!(container_ready("exited//0"));
        assert!(!container_ready("exited//1"));
        assert!(!container_ready("created//0"));
    }

    use super::*;

    /// In a worktree whose lane is stopped, its kept logs answer and
    /// nothing else (ADR-0132); following a log needs the lane to run.
    #[test]
    fn a_stopped_lane_answers_log_reads_only() {
        let c = Client {
            base: String::new(),
            token: String::new(),
            agent: ureq::Agent::new_with_defaults(),
            version: String::new(),
            prefix: "/v1/lanes/-".into(),
            stopped: Some("wt".into()),
        };
        for read in [
            "/v1/services/api/logs?tail=200",
            "/v1/services/api/logs?since=2h&tail=200",
            "/v1/services/api/logs/files",
            "/v1/logs?grep=x&tail=50",
        ] {
            assert_eq!(c.route(read).unwrap(), format!("/v1/lanes/wt{read}"));
        }
        for refused in [
            "/v1/services/api/logs/stream?tail=10",
            "/v1/stack",
            "/v1/up",
        ] {
            let e = c.route(refused).unwrap_err().to_string();
            assert!(e.contains("not started"), "{refused}: {e}");
        }
        assert_eq!(c.route("/v1/lanes").unwrap(), "/v1/lanes");
        assert!(
            follow_logs(&c, "api", 10, None)
                .unwrap_err()
                .to_string()
                .contains("--since")
        );
        let never = Client { stopped: None, ..c };
        assert!(never.route("/v1/services/api/logs").is_err());
    }

    #[test]
    fn a_lane_stop_says_what_of_its_logs_it_could_not_keep() {
        let body = r#"[{"name":"wt","branch":"fix","logs_note":"its logs on n1 were not all kept here"},{"name":"b"}]"#;
        assert_eq!(
            logs_note(body, "fix").as_deref(),
            Some("its logs on n1 were not all kept here")
        );
        assert_eq!(logs_note(body, "b"), None);
        assert_eq!(logs_note("not json", "wt"), None);
    }

    #[test]
    fn a_refused_start_on_the_pool_names_the_ways_on() {
        let by_default = refused_ways("pool", true);
        assert!(
            by_default.contains("default-on")
                && by_default.contains("--on local")
                && by_default.contains("ask them"),
            "{by_default}"
        );
        let asked = refused_ways("node-1", false);
        assert!(
            asked.contains("--on local") && !asked.contains("ask them"),
            "{asked}"
        );
    }

    #[test]
    fn server_sent_events_are_read_one_by_one() {
        let stream = b": keep-alive\n\ndata: {\"type\":\"line\",\"text\":\"a\"}\n\n\
data: {\"type\":\"instance\",\r\ndata: \"build_id\":\"x\"}\r\n\r\n\
data: not json\n\n\
data: {\"type\":\"line\",\"text\":\"b\"}\n\n\
data: {\"type\":\"line\",\"text\":\"c\"}\n\n";
        let mut seen = Vec::new();
        read_sse(&stream[..], |v| {
            seen.push(v);
            seen.len() < 3
        })
        .unwrap();
        assert_eq!(seen.len(), 3, "stops when told: {seen:?}");
        assert_eq!(seen[0]["text"], "a");
        assert_eq!(seen[1]["build_id"], "x", "multi-line data");
        assert_eq!(seen[2]["text"], "b", "an unparsable event is skipped");
    }

    #[test]
    fn the_status_says_when_the_file_watcher_misses_edits() {
        let stack = serde_json::json!({ "services": [], "watcher_error": "the file watcher lost events (overflow)" });
        assert!(status_text(&stack).starts_with("! the file watcher lost events (overflow)\n"));
        assert!(!status_text(&serde_json::json!({ "services": [] })).contains('!'));
    }

    #[test]
    fn the_shift_note_says_who_holds_the_own_ports() {
        let plain = status_text(&serde_json::json!({ "services": [], "shift": 2000 }));
        assert!(
            plain.starts_with("ports: shifted +2000 on this machine (ADR-0082; `devstack up --shift none` takes it back)"),
            "{plain}"
        );
        let held = status_text(&serde_json::json!({
            "services": [],
            "shift": 2000,
            "shift_back": "`devstack up --shift none` would not start now: the stack `timetrack` (/work/timetrack) runs on 5433"
        }));
        assert!(
            held.starts_with("ports: shifted +2000 on this machine (`devstack up --shift none` would not start now: the stack `timetrack`"),
            "{held}"
        );
        assert!(!held.contains("takes it back"), "{held}");
    }

    #[test]
    fn containers_are_listed_apart_from_services() {
        let container = serde_json::json!({ "group": "app", "project": "shop", "containers": [
            { "service": "db", "state": "running", "health": "healthy", "ports": ["127.0.0.1:3306"] },
            { "service": "migrate", "state": "exited", "ports": [] }
        ] });
        // Containers only: no service table, nothing under `SERVICE`.
        let only = status_text(&serde_json::json!({ "services": [], "infra": [container] }));
        assert_eq!(
            only,
            "CONTAINER              STATE                    PORTS\n\
             compose.app (shop)\n  \
             db                   running (healthy)        127.0.0.1:3306\n  \
             migrate              exited\n"
        );
        // Both: the service table, then the containers'.
        let both = status_text(&serde_json::json!({
            "services": [{ "name": "api", "status": { "state": "stopped" } }],
            "infra": [container]
        }));
        let s = both.find("SERVICE ").unwrap();
        let api = both.find("\napi ").unwrap();
        let c = both.find("\n\nCONTAINER ").unwrap();
        assert!(s < api && api < c, "{both}");
        // Neither: the empty service table.
        assert!(status_text(&serde_json::json!({ "services": [] })).starts_with("SERVICE "));
        assert!(!both.contains("LINK"), "{both}");
    }

    /// #615: a lane on a node whose port is held here by something else
    /// answers here with that something else. The member it serves is not
    /// "healthy" for this machine, and `status` says why.
    #[test]
    fn a_lanes_text_reaches_the_terminal_without_escapes() {
        // Security review before 0.53.0, finding 4: a lane on a node shapes
        // what its state says; no escape sequence of it reaches the terminal.
        let text = status_text(&serde_json::json!({
            "services": [{ "name": "api\u{1b}[2J", "status": { "state": "failed", "reason": "boom\u{1b}]0;title\u{7}" } }],
            "not_forwarded_here": [{ "port": 1, "error": "x\u{1b}[31my" }]
        }));
        assert!(
            !text.contains('\u{1b}') && !text.contains('\u{7}'),
            "{text:?}"
        );
        assert!(text.contains("api\u{FFFD}[2J"), "{text:?}");
        assert_eq!(printable("a\tb\nc\u{0}"), "a\tb\nc\u{FFFD}");
    }

    #[test]
    fn a_port_not_forwarded_here_is_said_with_its_member() {
        let held = "port 5700 here: address in use (os error 10048) (something else holds it; tried again until it is free)";
        let text = status_text(&serde_json::json!({
            "services": [{ "name": "api", "port": 6000, "status": { "state": "healthy" },
                           "not_forwarded_here": "port 6000 here: in use" }],
            "infra": [{ "group": "app", "project": "p", "containers": [
                { "service": "web", "state": "running", "health": "healthy", "ports": ["5700->web:80"],
                  "not_forwarded_here": held }
            ] }],
            "not_forwarded_here": [
                { "port": 6000, "error": "port 6000 here: in use" },
                { "port": 5700, "error": held }
            ]
        }));
        assert!(
            text.starts_with(&format!("! {held}\n")) || text.contains(&format!("! {held}\n")),
            "{text}"
        );
        assert!(text.contains("healthy, not forwarded here"), "{text}");
        assert!(
            text.contains("running (healthy, not forwarded here)"),
            "{text}"
        );
    }

    #[test]
    fn a_services_own_link_follows_the_table() {
        let text = status_text(&serde_json::json!({ "services": [
            { "name": "api", "status": { "state": "healthy" }, "port": 5000 },
            { "name": "lab", "status": { "state": "healthy" }, "port": 8888,
              "link": "http://localhost:8888/lab?token=abc" }
        ] }));
        assert!(
            text.ends_with(
                "\nLINK (printed by the service; it may hold a token)\n\
                 lab                    http://localhost:8888/lab?token=abc\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn the_status_lists_the_trees_notices() {
        let stack = serde_json::json!({ "services": [], "notices": [
            { "id": "copy", "level": "warn", "text": "The lane's copy is behind.", "since": 1 }
        ] });
        assert!(status_text(&stack).starts_with("! The lane's copy is behind.\n"));
    }

    #[test]
    fn a_start_on_a_node_prints_what_it_said_once() {
        // #735: warnings as such, the grace as a note; a daemon that does
        // not say prints nothing.
        let lane = serde_json::json!({ "name": "fix", "start_notes": [
            { "level": "warn", "text": "lane `fix` starts from nothing: its kept data on n1 went at 2026-12-16 18:40 UTC (its time)" },
            { "level": "info", "text": "the lane ends on n1 when this machine's devstack daemon is gone for longer than 15 min" }
        ] });
        assert_eq!(
            start_note_lines(&lane),
            [
                "warning: lane `fix` starts from nothing: its kept data on n1 went at 2026-12-16 18:40 UTC (its time)",
                "note: the lane ends on n1 when this machine's devstack daemon is gone for longer than 15 min"
            ]
        );
        assert!(start_note_lines(&serde_json::json!({ "name": "fix" })).is_empty());
    }

    /// Security review of #737 (S2): a start note may carry a node's text
    /// (from a daemon before the cleaning, too): no escape sequence reaches
    /// the terminal or an agent's answer.
    #[test]
    fn a_start_note_prints_no_control_characters() {
        let lane = serde_json::json!({ "name": "fix", "start_notes": [
            { "level": "warn", "text": "went (\u{1b}]0;owned\u{7}\u{1b}[2J)" }
        ] });
        let lines = start_note_lines(&lane);
        assert_eq!(lines.len(), 1);
        for l in lines {
            assert!(!l.chars().any(char::is_control), "{l:?}");
        }
    }

    #[test]
    fn short_ids_never_split_a_character() {
        assert_eq!(short_id("0123456789abcdef"), "0123456789ab");
        assert_eq!(short_id("abc"), "abc");
        assert_eq!(short_id("ääääääääääääää"), "ääääääääääää");
    }

    #[test]
    fn a_missing_route_names_the_daemon_version() {
        assert!(no_route_text("/v1/x?y=1", "").contains("older than this devstack"));
        assert!(no_route_text("/v1/x", "0.0.1").contains("is devstack 0.0.1"));
        assert_eq!(
            no_route_text("/v1/x", devstack_config::VERSION),
            "the daemon has no `/v1/x` (HTTP 404)"
        );
    }

    #[test]
    fn a_daemon_older_than_the_file_is_restarted_not_updated() {
        // As an older daemon words it (`LoadError::TooOld`).
        let old = devstack_config::LoadError::TooOld {
            path: "wt/devstack.toml".into(),
            required: "0.9.0".into(),
            have: "0.8.0".into(),
        }
        .to_string();
        assert!(old.contains("Update devstack"), "{old}");
        // This devstack is new enough: the daemon has to restart.
        let text = daemon_older_than_file(&old, "0.9.0").unwrap();
        assert!(
            text.starts_with("wt/devstack.toml needs devstack 0.9.0 or newer")
                && text.contains("the running daemon is 0.8.0, this devstack is 0.9.0")
                && text.contains("`devstack down` + `devstack up` in the main working tree")
                && text.contains("\"Reload\"")
                && !text.contains("Update devstack"),
            "{text}"
        );
        // Through `error_text`, as the daemon answers it.
        let body = serde_json::json!({ "error": format!("lane `feat`: {old}") }).to_string();
        let ours = devstack_config::VERSION;
        let mine = devstack_config::LoadError::TooOld {
            path: "wt/devstack.toml".into(),
            required: ours.into(),
            have: "0.0.1".into(),
        };
        let body_mine = serde_json::json!({ "error": mine.to_string() }).to_string();
        assert!(error_text(&body_mine).contains("Restart the main working tree's daemon"));
        assert!(error_text(&body).starts_with("lane `feat`: wt/devstack.toml"));
        // This devstack is too old as well: updating is still the answer.
        assert_eq!(daemon_older_than_file(&old, "0.8.5"), None);
        assert_eq!(daemon_older_than_file("another error", "0.9.0"), None);
    }

    #[test]
    fn this_process_is_alive() {
        assert!(pid_alive(std::process::id()));
        assert!(!pid_alive(u32::MAX - 1));
    }

    #[test]
    fn a_lanes_ports_not_forwarded_are_said() {
        let line = |v: Value| not_forwarded_line(&v, None);
        assert_eq!(line(serde_json::json!(null)), None, "an older daemon");
        assert_eq!(line(serde_json::json!([])), None);
        assert_eq!(
            line(serde_json::json!(["5353/udp"])).as_deref(),
            Some(
                "UDP port 5353 is not forwarded to this machine (an older devstack forwards TCP only)"
            )
        );
        assert_eq!(
            line(serde_json::json!(["5060/udp", "5353/udp"])).as_deref(),
            Some(
                "UDP ports 5060, 5353 are not forwarded to this machine (an older devstack forwards TCP only)"
            )
        );
        assert_eq!(
            line(serde_json::json!(["9000/sctp"])).as_deref(),
            Some(
                "SCTP port 9000 is not forwarded to this machine (devstack forwards TCP and UDP only)"
            )
        );
        // The daemon's reason (ADR-0056): the node is too old to relay.
        let why = "the node build-1 runs devstack 0.19.0, which forwards TCP only: devstack 0.20.0 or later there relays UDP";
        assert_eq!(
            not_forwarded_line(&serde_json::json!(["5353/udp", "9000/sctp"]), Some(why)),
            Some(format!(
                "ports UDP 5353, SCTP 9000 are not forwarded to this machine ({why})"
            ))
        );
    }
}
