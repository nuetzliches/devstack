//! Runs of the stack file's `commands` (plan §4.4, §6): steps in order, every
//! run with an id, its own log and a final status, kept for the history.

use crate::state::{EventBody, now_ms};
use crate::supervisor::Supervisor;
use devstack_config::interpolate::{Placeholder, Resolve, expand};
use devstack_config::model::StepAction;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Serialize)]
pub struct RunInfo {
    pub id: u64,
    pub command: String,
    pub started: u128,
    pub finished: Option<u128>,
    /// `running`, `succeeded`, `failed`
    pub status: String,
    pub error: Option<String>,
    pub log: PathBuf,
}

#[derive(Default)]
pub struct Runs {
    next: AtomicU64,
    runs: Mutex<BTreeMap<u64, RunInfo>>,
    /// Runs asked to stop (`POST /v1/runs/{id}/cancel`).
    cancelled: Mutex<BTreeSet<u64>>,
    /// The job a run's `run` step runs now, by run: a cancel stops it.
    jobs: Mutex<BTreeMap<u64, String>>,
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("no command `{0}`")]
    Unknown(String),
    #[error("{0}")]
    NeedsConfirmation(String),
    #[error("service `{0}` must be healthy for this command")]
    NotReady(String),
}

impl Runs {
    /// A run has not finished: it keeps the daemon (ADR-0095).
    pub fn any_running(&self) -> bool {
        self.runs
            .lock()
            .unwrap()
            .values()
            .any(|r| r.finished.is_none())
    }

    pub fn list(&self, command: Option<&str>) -> Vec<RunInfo> {
        self.runs
            .lock()
            .unwrap()
            .values()
            .filter(|r| command.is_none_or(|c| r.command == c))
            .cloned()
            .collect()
    }
    pub fn get(&self, id: u64) -> Option<RunInfo> {
        self.runs.lock().unwrap().get(&id).cloned()
    }
    fn update(&self, id: u64, f: impl FnOnce(&mut RunInfo)) {
        if let Some(r) = self.runs.lock().unwrap().get_mut(&id) {
            f(r);
        }
    }

    fn is_cancelled(&self, id: u64) -> bool {
        self.cancelled.lock().unwrap().contains(&id)
    }

    /// Stop run `id`: an `exec` step's process tree is killed, a `run`
    /// step's job stopped; other steps finish, and no further step starts.
    /// `Ok(false)`: it is not running (any more). Blocking.
    pub fn cancel(&self, sup: &Supervisor, id: u64) -> Result<bool, String> {
        match self.get(id) {
            None => return Err(format!("no run {id}")),
            Some(r) if r.status != "running" => return Ok(false),
            Some(_) => {}
        }
        self.cancelled.lock().unwrap().insert(id);
        let job = self.jobs.lock().unwrap().get(&id).cloned();
        if let Some(job) = job {
            sup.stop(&job)?;
        }
        Ok(true)
    }
}

/// Placeholders a command may use: repository, service URLs, the
/// published addresses of Compose services and the groups' projects.
struct CommandContext {
    repo: PathBuf,
    urls: BTreeMap<String, String>,
    /// `{service.<name>.public_url}` with a named tunnel (ADR-0090).
    public_urls: BTreeMap<String, String>,
    published: BTreeMap<(String, String, u16), String>,
    projects: BTreeMap<String, String>,
    lane: String,
}

impl Resolve for CommandContext {
    fn resolve(&self, p: &Placeholder) -> Result<String, String> {
        match p {
            Placeholder::Repo => Ok(self.repo.to_string_lossy().into_owned()),
            Placeholder::Lane => Ok(devstack_env::lane_name(&self.lane).to_string()),
            Placeholder::LaneSuffix => Ok(devstack_env::lane_suffix(&self.lane)),
            Placeholder::ServiceUrl(s) => self
                .urls
                .get(s)
                .cloned()
                .ok_or_else(|| format!("service `{s}` has no URL")),
            Placeholder::ServicePort(s) => self
                .urls
                .get(s)
                .and_then(|u| u.rsplit(':').next())
                .map(str::to_string)
                .ok_or_else(|| format!("service `{s}` has no port")),
            Placeholder::ServicePublicUrl(s) => self
                .public_urls
                .get(s)
                .or_else(|| self.urls.get(s))
                .cloned()
                .ok_or_else(|| format!("service `{s}` has no URL")),
            Placeholder::ComposePort {
                group,
                service,
                port,
                part,
            } => self
                .published
                .get(&(group.clone(), service.clone(), *port))
                .map(|a| part.of(a))
                .ok_or_else(|| format!("port {port} of `{group}/{service}` is not published")),
            Placeholder::ComposeProject(group) => self
                .projects
                .get(group)
                .cloned()
                .ok_or_else(|| format!("no compose group `{group}`")),
            other => Err(format!("`{other}` is not available in a command")),
        }
    }
}

/// A `start`, `stop` or `restart` step on a service that runs in the main
/// working tree only (`singleton`) has nothing to act on in a lane: the
/// main tree's instance serves it. The step is skipped, and the run's log
/// says why, as `after` skips such a service: a command written for both
/// trees does not end as failed in a lane after everything it needed ran.
fn main_tree_only(
    stack: &devstack_config::Stack,
    lane: &str,
    action: &StepAction,
) -> Option<String> {
    let (StepAction::Start(name) | StepAction::Stop(name) | StepAction::Restart(name)) = action
    else {
        return None;
    };
    (!lane.is_empty() && stack.services.get(*name).is_some_and(|s| s.singleton())).then(|| {
        format!(
            "`{name}` runs in the main working tree only (`singleton`); its instance there serves this lane"
        )
    })
}

/// Run logs kept per command.
const KEEP_COMMAND_LOGS: usize = 20;

/// Start a run in the background; returns its id.
pub fn start(
    sup: &Arc<Supervisor>,
    runs: &Arc<Runs>,
    name: &str,
    confirmed: bool,
) -> Result<u64, RunError> {
    let cmd = sup
        .stack()
        .commands
        .get(name)
        .ok_or_else(|| RunError::Unknown(name.into()))?
        .clone();
    if let Some(text) = &cmd.confirm
        && !confirmed
    {
        return Err(RunError::NeedsConfirmation(text.clone()));
    }
    let view = sup.view();
    for r in &cmd.requires {
        // A job is ready once it completed, not while it runs (#544).
        let ready = |s: &crate::state::ServiceView| match s.kind.as_str() {
            "job" => s.status == crate::state::Status::Completed { exit_code: 0 },
            _ => s.status.is_ready(),
        };
        if !view.services.iter().any(|s| &s.name == r && ready(s)) {
            return Err(RunError::NotReady(r.clone()));
        }
    }
    let id = runs.next.fetch_add(1, Ordering::SeqCst) + 1;
    let log = sup
        .state_dir
        .join("logs")
        .join("commands")
        .join(name)
        .join(format!("{}-{id}.log", now_ms()));
    let _ = std::fs::create_dir_all(log.parent().unwrap());
    crate::diag::prune(log.parent().unwrap(), "", KEEP_COMMAND_LOGS);
    runs.runs.lock().unwrap().insert(
        id,
        RunInfo {
            id,
            command: name.into(),
            started: now_ms(),
            finished: None,
            status: "running".into(),
            error: None,
            log: log.clone(),
        },
    );
    sup.emit(EventBody::Command {
        command: name.into(),
        run: id,
        status: "running".into(),
    });

    let (sup, runs, name) = (Arc::clone(sup), Arc::clone(runs), name.to_string());
    let t0 = std::time::Instant::now();
    std::thread::spawn(move || {
        let result = execute(&sup, &runs, id, &cmd.steps, &log);
        runs.cancelled.lock().unwrap().remove(&id);
        runs.jobs.lock().unwrap().remove(&id);
        let status = if result.is_ok() {
            "succeeded"
        } else {
            "failed"
        };
        // Its time, and why it failed (the diagnostic line; only its first
        // line leaves the machine, ADR-0037).
        let mut extra = serde_json::Map::new();
        extra.insert("ms".into(), (t0.elapsed().as_millis() as u64).into());
        if let Err(e) = &result {
            extra.insert("error".into(), e.clone().into());
        }
        runs.update(id, |r| {
            r.finished = Some(now_ms());
            r.status = status.into();
            r.error = result.err();
        });
        sup.emit_with(
            EventBody::Command {
                command: name,
                run: id,
                status: status.into(),
            },
            Some(extra),
        );
    });
    Ok(id)
}

/// The error of a run that was cancelled.
const CANCELLED: &str = "cancelled";

/// What an `exec` step gets on top of the daemon's environment: a
/// profile's variables (ADR-0041), with the tree's own addresses, and the
/// `DEVSTACK_PORT_*` of the tree's announced ports (ADR-0057) and its
/// `DEVSTACK_LANE` / `DEVSTACK_LANE_SUFFIX` (ADR-0064), so a `docker
/// compose` there keeps the moved ports and the lane's values. devstack's
/// names win.
fn exec_env(
    sup: &Supervisor,
    ctx: &CommandContext,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut step_env = BTreeMap::new();
    for (k, v) in sup.stack().profile.iter().flat_map(|p| &p.env) {
        step_env.insert(k.clone(), expand(v, ctx, env).map_err(|e| e.to_string())?);
    }
    step_env.extend(sup.compose_variables());
    Ok(step_env)
}

/// End a running `exec` step with its whole process tree (#751), and write
/// what that ended to the diagnostic log: the command lines of processes
/// that outlived the tree's job go there only, as they may hold secrets.
fn stop_step(tree: &mut devstack_proc::Owned, run: u64, step: usize) -> devstack_proc::KillReport {
    let report = tree.kill_reporting();
    let escaped: Vec<serde_json::Value> = report
        .escaped
        .iter()
        .map(|e| {
            serde_json::json!({
                "pid": e.pid,
                "exe": e.name,
                "gone": e.ended,
                "command_line": e.command_line,
            })
        })
        .collect();
    let level = if escaped.is_empty() { "info" } else { "warn" };
    crate::diag::log(
        level,
        "command_step_stopped",
        serde_json::json!({
            "run_id": run,
            "step": step,
            "ended": report.ended,
            "escaped": escaped,
        }),
    );
    report
}

/// What a stopped step's message adds: how many processes the stop ended,
/// and which outlived the step's job and had to be ended one by one (pid
/// and executable; a command line may hold secrets, it goes to the
/// diagnostic log only).
fn stopped(report: &devstack_proc::KillReport) -> String {
    let mut s = match report.ended {
        0 => String::new(),
        1 => " with its 1 process".to_string(),
        n => format!(" with its {n} processes"),
    };
    let named = |ended: bool| -> Vec<String> {
        report
            .escaped
            .iter()
            .filter(|e| e.ended == ended)
            .map(|e| format!("{} (pid {})", e.name, e.pid))
            .collect()
    };
    let (gone, left) = (named(true), named(false));
    if !gone.is_empty() {
        s.push_str(&format!(
            "; {} of them had outlived its job and {} ended by the process tree: {}",
            gone.len(),
            if gone.len() == 1 { "was" } else { "were" },
            gone.join(", ")
        ));
    }
    if !left.is_empty() {
        s.push_str(&format!(
            "; {} could not be ended and still {}",
            left.join(", "),
            if left.len() == 1 { "runs" } else { "run" },
        ));
    }
    s
}

fn execute(
    sup: &Arc<Supervisor>,
    runs: &Runs,
    id: u64,
    steps: &[devstack_config::model::Step],
    log: &PathBuf,
) -> Result<(), String> {
    // In a lane, a command runs in its copy, never in the worktree (ADR-0024
    // point 2: git must be able to remove a worktree at any time; a process
    // in it would hold it open on Windows). The copy follows the worktree
    // first. `{repo}` is that copy, as for the lane's services.
    sup.sync_copy()?;
    let root = sup.run_root();
    let mut urls = BTreeMap::new();
    for (n, s) in &sup.stack().services {
        if let Some(p) = s.port {
            urls.insert(n.clone(), format!("{}://127.0.0.1:{p}", s.scheme()));
        }
    }
    let ctx = CommandContext {
        repo: root.clone(),
        public_urls: sup.public_urls(),
        urls,
        published: sup.published_ports(),
        projects: sup.compose_projects(),
        // On a node the lane's name (ADR-0064 addendum), as for its services.
        lane: sup.presented_lane(),
    };
    let vars = devstack_env::variables(&sup.stack(), None, &sup.repo);
    let env = |k: &str| vars.get(k).cloned();
    let mut out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| e.to_string())?;
    for (i, step) in steps.iter().enumerate() {
        if runs.is_cancelled(id) {
            let _ = writeln!(out, "--- {CANCELLED}");
            return Err(CANCELLED.into());
        }
        let action = step.action().map_err(|_| format!("step {i} is invalid"))?;
        let _ = writeln!(out, "--- step {} : {action:?}", i + 1);
        if let Some(why) = main_tree_only(&sup.stack(), &sup.lane, &action) {
            let _ = writeln!(out, "--- skipped: {why}");
            continue;
        }
        let r = match action {
            StepAction::Exec { command, cwd } => {
                let command = expand(command, &ctx, &env).map_err(|e| e.to_string())?;
                let cwd = match cwd {
                    Some(c) => root.join(expand(c, &ctx, &env).map_err(|e| e.to_string())?),
                    None => root.clone(),
                };
                let file = out.try_clone().map_err(|e| e.to_string())?;
                // A profile's variables reach its commands too (ADR-0041),
                // with the tree's own addresses.
                let step_env = exec_env(sup, &ctx, &env)?;
                let spec = devstack_proc::Spec {
                    name: "command".into(),
                    command,
                    cwd,
                    env: step_env,
                    log: file,
                };
                let (mut tree, _) =
                    devstack_proc::spawn(spec, sup.proc_options()).map_err(|e| e.to_string())?;
                // `timeout` bounds an `exec` step too (none: no limit); a
                // cancel kills it at once.
                let t0 = std::time::Instant::now();
                let code = loop {
                    if let Some(c) = tree.try_exit_code() {
                        break Ok(c);
                    }
                    if runs.is_cancelled(id) {
                        let report = stop_step(&mut tree, id, i + 1);
                        // The run's error stays `cancelled`; its log says
                        // what the stop ended.
                        let _ = writeln!(out, "--- step {} was stopped{}", i + 1, stopped(&report));
                        break Err(CANCELLED.to_string());
                    }
                    if let Some(t) = step.timeout
                        && t0.elapsed() >= t
                    {
                        let report = stop_step(&mut tree, id, i + 1);
                        // Into the command's log as `--- failed: …` below.
                        break Err(format!(
                            "step {} still ran after {} s (its `timeout`), and was stopped{}",
                            i + 1,
                            t.as_secs(),
                            stopped(&report)
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(100));
                };
                match code {
                    Ok(0) => Ok(()),
                    Ok(code) => Err(format!("step {} exited with code {code}", i + 1)),
                    Err(e) => Err(e),
                }
            }
            StepAction::Http { method, url } => {
                let url = expand(url, &ctx, &env).map_err(|e| e.to_string())?;
                let agent = ureq::Agent::config_builder()
                    .timeout_global(Some(step.timeout.unwrap_or(Duration::from_secs(30))))
                    .http_status_as_error(false)
                    .build()
                    .new_agent();
                let mut req = ureq::http::Request::builder().method(method).uri(&url);
                for (k, v) in &step.headers {
                    req = req.header(k, expand(v, &ctx, &env).map_err(|e| e.to_string())?);
                }
                let sent = match &step.body {
                    Some(b) => {
                        let b = expand(b, &ctx, &env).map_err(|e| e.to_string())?;
                        agent.run(req.body(b).map_err(|e| e.to_string())?)
                    }
                    None => agent.run(req.body(()).map_err(|e| e.to_string())?),
                };
                match sent {
                    Ok(mut resp) => {
                        let status = resp.status();
                        let body = resp.body_mut().read_to_string().unwrap_or_default();
                        let _ = writeln!(out, "{method} {url} -> {status}\n{body}");
                        if status.is_success() {
                            Ok(())
                        } else {
                            Err(format!("{method} {url} answered {status}"))
                        }
                    }
                    Err(e) => Err(format!("{method} {url}: {e}")),
                }
            }
            StepAction::Start(s) => sup.start(s),
            StepAction::Stop(s) => sup.stop(s),
            StepAction::Restart(s) => sup.restart(s),
            StepAction::Run(s) => {
                runs.jobs.lock().unwrap().insert(id, s.to_string());
                let r = sup.stop(s).and_then(|_| sup.start(s));
                runs.jobs.lock().unwrap().remove(&id);
                match r {
                    Err(_) if runs.is_cancelled(id) => Err(CANCELLED.into()),
                    r => r,
                }
            }
        };
        if let Err(e) = r {
            let _ = writeln!(out, "--- failed: {e}");
            return Err(e);
        }
    }
    let _ = writeln!(out, "--- done");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STACK: &str = r#"
version = 1
[stack]
name = "s"
[compose.app]
project = "shop-dev"
files = ["compose.yml"]
services = ["db"]
[services.api]
run = "x"
[services.worker]
run = "x"
singleton = true
"#;

    /// #751: a stopped step says what the stop ended, and names what
    /// outlived its job by pid and executable, never by command line.
    #[test]
    fn a_stopped_step_says_what_it_ended() {
        use devstack_proc::{Escaped, KillReport};
        assert_eq!(stopped(&KillReport::default()), "");
        let one = KillReport {
            ended: 1,
            escaped: Vec::new(),
        };
        assert_eq!(stopped(&one), " with its 1 process");
        let mut escaped = KillReport {
            ended: 6,
            escaped: vec![
                Escaped {
                    pid: 4711,
                    ended: true,
                    name: "node.exe".into(),
                    command_line: Some("node worker.js --token=secret".into()),
                },
                Escaped {
                    pid: 4712,
                    ended: true,
                    name: "node.exe".into(),
                    command_line: None,
                },
            ],
        };
        let s = stopped(&escaped);
        assert_eq!(
            s,
            " with its 6 processes; 2 of them had outlived its job and were ended \
             by the process tree: node.exe (pid 4711), node.exe (pid 4712)"
        );
        assert!(!s.contains("secret"));
        // One that could not be ended is not among the ended ones.
        escaped.ended = 5;
        escaped.escaped[1].ended = false;
        assert_eq!(
            stopped(&escaped),
            " with its 5 processes; 1 of them had outlived its job and was ended \
             by the process tree: node.exe (pid 4711); node.exe (pid 4712) could \
             not be ended and still runs"
        );
    }

    fn stack() -> devstack_config::Stack {
        devstack_config::from_str(STACK, std::path::Path::new("t")).unwrap()
    }

    #[test]
    fn a_main_tree_only_service_is_skipped_in_a_lane() {
        let stack = stack();
        for action in [
            StepAction::Start("worker"),
            StepAction::Stop("worker"),
            StepAction::Restart("worker"),
        ] {
            let why = main_tree_only(&stack, "feat-x", &action);
            assert!(
                why.as_deref()
                    .is_some_and(|w| w.contains("main working tree only")),
                "{action:?}: {why:?}"
            );
            assert_eq!(main_tree_only(&stack, "", &action), None, "the main tree");
        }
        // A service a lane runs, and a `run` step, are acted on.
        assert_eq!(
            main_tree_only(&stack, "feat-x", &StepAction::Start("api")),
            None
        );
        assert_eq!(
            main_tree_only(&stack, "feat-x", &StepAction::Run("worker")),
            None
        );
    }

    #[test]
    fn an_exec_step_gets_the_trees_announced_ports_and_lane() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let text = STACK.replace(
            "services = [\"db\"]\n",
            "services = [\"db\", \"media\", \"mail\"]\nshared = [\"mail\"]\nannounced_ports = [\"media:7881\", \"media:7882/udp\", \"mail:1025\"]\n",
        );
        let stack = devstack_config::from_str(&text, std::path::Path::new("t")).unwrap();
        for (lane, media, mail) in [("", "7881", "1025"), ("feat-x", "7981", "1025")] {
            let d = tempfile::tempdir().unwrap();
            let file = d.path().join("devstack.toml");
            let state = d.path().join(".devstack");
            let sup = if lane.is_empty() {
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
                    stack.clone(),
                    file,
                    d.path().to_path_buf(),
                    state.join(format!("lane-{lane}")),
                    devstack_proc::Options::default(),
                    rt.handle().clone(),
                    lane.into(),
                    100,
                    Arc::new(Mutex::new(None)),
                    None,
                )
            }
            .unwrap();
            let ctx = CommandContext {
                repo: d.path().to_path_buf(),
                urls: BTreeMap::new(),
                public_urls: BTreeMap::new(),
                published: BTreeMap::new(),
                projects: sup.compose_projects(),
                lane: lane.into(),
            };
            let env = exec_env(&sup, &ctx, &|_| None).unwrap();
            assert_eq!(env["DEVSTACK_PORT_MEDIA_7881"], media, "lane `{lane}`");
            assert_eq!(
                env["DEVSTACK_PORT_MEDIA_7882"],
                if lane.is_empty() { "7882" } else { "7982" }
            );
            // `shared`: the main tree's container, on the files' port.
            assert_eq!(env["DEVSTACK_PORT_MAIL_1025"], mail, "lane `{lane}`");
            // The lane, as `{lane}` and `{lane_suffix}` have it (ADR-0064).
            assert_eq!(
                env["DEVSTACK_LANE"],
                devstack_env::lane_name(lane),
                "lane `{lane}`"
            );
            assert_eq!(
                env["DEVSTACK_LANE_SUFFIX"],
                devstack_env::lane_suffix(lane),
                "lane `{lane}`"
            );
            // Where the tree's native services are (#660): none has a port.
            assert_eq!(env["DEVSTACK_SERVICES_HOST"], "host.docker.internal");
            assert_eq!(env.len(), 6, "{env:?}");
        }
    }

    #[test]
    fn a_groups_project_is_the_one_this_tree_runs() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        for (lane, project) in [("", "shop-dev"), ("feat-x", "shop-dev-feat-x")] {
            let d = tempfile::tempdir().unwrap();
            let file = d.path().join("devstack.toml");
            let state = d.path().join(".devstack");
            let sup = if lane.is_empty() {
                Supervisor::new(
                    stack(),
                    file,
                    d.path().to_path_buf(),
                    state,
                    devstack_proc::Options::default(),
                    rt.handle().clone(),
                )
            } else {
                Supervisor::new_lane(
                    stack(),
                    file,
                    d.path().to_path_buf(),
                    state.join(format!("lane-{lane}")),
                    devstack_proc::Options::default(),
                    rt.handle().clone(),
                    lane.into(),
                    100,
                    Arc::new(Mutex::new(None)),
                    None,
                )
            }
            .unwrap();
            let ctx = CommandContext {
                repo: d.path().to_path_buf(),
                urls: BTreeMap::new(),
                public_urls: BTreeMap::new(),
                published: BTreeMap::new(),
                projects: sup.compose_projects(),
                lane: lane.into(),
            };
            assert_eq!(
                expand(
                    "docker compose -p {compose.app.project} exec -T db true",
                    &ctx,
                    &|_| None
                )
                .unwrap(),
                format!("docker compose -p {project} exec -T db true"),
                "lane `{lane}`"
            );
        }
    }
}
