//! A reference deploy target (#701, ADR-0128): the target's API in front of
//! a deploy pipeline that exists already. It is no hosting agent: per
//! environment it runs the operator's command (a script that pulls the image
//! built for the commit, triggers a workflow, calls a PaaS) and reports
//! what that command prints and how it ends.
//!
//! - **The command decides what is deployed.** It gets the commit, the
//!   branch and the environment in its environment and must resolve the
//!   commit from a source it trusts (an image tagged with it, its own clone),
//!   never from the member (card point 4).
//! - **One deployment per environment at a time**; later ones wait,
//!   `queued`. `confirm = true` holds every deploy of the environment until
//!   a member the pool lets deploy there confirms it.
//! - **A rollback runs the same command** with the commit of the deployment
//!   it puts back.
//! - The deployments are kept in `deployments.json` and their logs in
//!   `logs/` of its state directory; one that ran while the adapter stopped
//!   is `failed` on the next start.

use crate::deploy::{
    self, ConfirmRequest, DeployRequest, Deployment, Log, Requester, RollbackRequest, State,
};
use axum::extract::{Path as UrlPath, Query, State as AxState};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{BufRead as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The adapter's file (TOML).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Where it listens, e.g. `127.0.0.1:4280` (beside the coordinator), or
    /// behind a TLS proxy.
    pub listen: String,
    /// A file with the bearer token the coordinator sends; none: any caller
    /// (only on a loopback address).
    #[serde(default)]
    pub token_file: Option<PathBuf>,
    /// The repository it deploys, `owner/name`.
    pub repository: String,
    /// Its deployments and logs; default `state/` beside the file.
    #[serde(default)]
    pub state_dir: Option<PathBuf>,
    pub environments: BTreeMap<String, EnvConfig>,
}

/// One environment of the adapter.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvConfig {
    /// The command and its arguments; a program named with a path
    /// (`./deploy.sh`) is relative to the file. Run with `DEVSTACK_DEPLOY_ID`,
    /// `_COMMIT`, `_REF`, `_ENVIRONMENT`, `_REPOSITORY`, `_REQUESTED_BY` and
    /// (for a rollback) `_ROLLBACK_OF`; exit 0 is live.
    pub deploy: Vec<String>,
    /// Every deploy waits for a confirmation.
    #[serde(default)]
    pub confirm: bool,
    /// Where the command runs; default the file's folder.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
}

impl Config {
    /// Read `path`; relative paths in it are the file's folder's.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut c: Config =
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let base = path.parent().unwrap_or(Path::new("."));
        let abs = |p: &mut PathBuf| {
            if p.is_relative() {
                *p = base.join(&*p);
            }
        };
        if let Some(t) = &mut c.token_file {
            abs(t);
        }
        let mut state = c.state_dir.take().unwrap_or_else(|| PathBuf::from("state"));
        abs(&mut state);
        c.state_dir = Some(state);
        for e in c.environments.values_mut() {
            let mut cwd = e.cwd.take().unwrap_or_else(|| base.to_path_buf());
            abs(&mut cwd);
            e.cwd = Some(cwd);
            // A program named with a path (`./deploy.sh`) is the file's
            // folder's: a shell need not look in the current folder
            // (Windows with `NoDefaultCurrentDirectoryInExePath`).
            if let Some(program) = e.deploy.first_mut()
                && program.contains(['/', '\\'])
                && Path::new(program.as_str()).is_relative()
            {
                *program = base.join(program.as_str()).to_string_lossy().into_owned();
            }
        }
        c.check()?;
        Ok(c)
    }

    fn check(&self) -> Result<(), String> {
        if !crate::skills::valid_repo(&self.repository) {
            return Err(format!(
                "`{}`: the repository is `owner/name`",
                self.repository
            ));
        }
        if self.environments.is_empty() {
            return Err("name at least one environment".into());
        }
        for (name, e) in &self.environments {
            let probe = deploy::Target {
                name: "probe".into(),
                url: "https://x".into(),
                repository: self.repository.clone(),
                environments: vec![name.clone()],
                ..Default::default()
            };
            probe.check()?;
            if e.deploy.is_empty() || e.deploy[0].trim().is_empty() {
                return Err(format!(
                    "environments.{name}.deploy: the command and its arguments"
                ));
            }
        }
        Ok(())
    }

    fn state_dir(&self) -> PathBuf {
        self.state_dir
            .clone()
            .unwrap_or_else(|| PathBuf::from("state"))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    deployments: Vec<Deployment>,
}

struct Adapter {
    config: Config,
    token: Option<String>,
    deployments: Mutex<Vec<Deployment>>,
    /// One deployment per environment at a time, in the order they came:
    /// per environment with a worker, the ids waiting behind the one it
    /// runs. No entry: no worker.
    queues: Mutex<BTreeMap<String, std::collections::VecDeque<String>>>,
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Adapter {
    fn file(&self) -> PathBuf {
        self.config.state_dir().join("deployments.json")
    }

    fn log_path(&self, id: &str) -> PathBuf {
        self.config
            .state_dir()
            .join("logs")
            .join(format!("{id}.log"))
    }

    fn save(&self, all: &[Deployment]) {
        let path = self.file();
        let tmp = path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(&Saved {
            deployments: all.to_vec(),
        })
        .expect("deployments serialise");
        if std::fs::write(&tmp, bytes)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .is_err()
        {
            eprintln!("could not write {}", path.display());
        }
    }

    fn log(&self, id: &str, line: &str) {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path(id))
        {
            let _ = writeln!(f, "{line}");
        }
    }

    /// Change the deployment `id` and keep the list.
    fn update(&self, id: &str, f: impl FnOnce(&mut Vec<Deployment>, usize)) -> Option<Deployment> {
        let mut all = self.deployments.lock().unwrap();
        let i = all.iter().position(|d| d.id == id)?;
        f(&mut all, i);
        all[i].updated = now();
        self.save(&all);
        Some(all[i].clone())
    }

    /// Queue `id` behind what its environment runs; the environment's worker
    /// runs them one after the other, in order.
    fn start(self: &Arc<Self>, id: String) {
        let Some(env) = self
            .deployments
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.environment.clone())
        else {
            return;
        };
        {
            let mut queues = self.queues.lock().unwrap();
            if let Some(waiting) = queues.get_mut(&env) {
                waiting.push_back(id);
                return;
            }
            queues.insert(env.clone(), std::collections::VecDeque::new());
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let mut next = Some(id);
            while let Some(id) = next {
                me.run(&id);
                // Taken under the same lock that `start` adds under: no id
                // is left behind a worker that just ended.
                let mut queues = me.queues.lock().unwrap();
                next = queues.get_mut(&env).and_then(|q| q.pop_front());
                if next.is_none() {
                    queues.remove(&env);
                }
            }
        });
    }

    /// Run the environment's command for `id`, now.
    fn run(self: &Arc<Self>, id: &str) {
        let me = self;
        let id = id.to_string();
        {
            let Some(d) = me
                .deployments
                .lock()
                .unwrap()
                .iter()
                .find(|d| d.id == id)
                .cloned()
            else {
                return;
            };
            // Its environment may be gone from the file since it was asked
            // for (a held one, confirmed after a restart).
            let Some(env) = me.config.environments.get(&d.environment) else {
                let why = format!("this target no longer serves `{}`", d.environment);
                me.log(&id, &why);
                me.update(&id, |all, i| {
                    all[i].state = State::Failed;
                    all[i].reason = Some(why);
                });
                return;
            };
            me.update(&id, |all, i| all[i].state = State::Building);
            me.log(&id, &format!("$ {}", env.deploy.join(" ")));
            let mut cmd = std::process::Command::new(&env.deploy[0]);
            cmd.args(&env.deploy[1..])
                .current_dir(env.cwd.clone().unwrap_or_else(|| PathBuf::from(".")))
                .env("DEVSTACK_DEPLOY_ID", &d.id)
                .env("DEVSTACK_DEPLOY_COMMIT", &d.commit)
                .env("DEVSTACK_DEPLOY_REF", &d.branch)
                .env("DEVSTACK_DEPLOY_ENVIRONMENT", &d.environment)
                .env("DEVSTACK_DEPLOY_REPOSITORY", &me.config.repository)
                // Plain characters only: a batch file expands `%VAR%` before
                // it parses the line (the branch is plain by `deploy::branch`).
                .env(
                    "DEVSTACK_DEPLOY_REQUESTED_BY",
                    deploy::plain_name(&d.requested_by.name),
                )
                .env(
                    "DEVSTACK_DEPLOY_ROLLBACK_OF",
                    d.rollback_of.clone().unwrap_or_default(),
                )
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            let outcome = match cmd.spawn() {
                Err(e) => Err(format!("the deploy command did not start: {e}")),
                Ok(mut child) => {
                    let pipes: Vec<Box<dyn std::io::Read + Send>> = [
                        child
                            .stdout
                            .take()
                            .map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
                        child
                            .stderr
                            .take()
                            .map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
                    ]
                    .into_iter()
                    .flatten()
                    .collect();
                    let readers: Vec<_> = pipes
                        .into_iter()
                        .map(|p| {
                            let (me, id) = (me.clone(), id.clone());
                            std::thread::spawn(move || {
                                for line in std::io::BufReader::new(p).lines().map_while(Result::ok)
                                {
                                    me.log(&id, &line);
                                }
                            })
                        })
                        .collect();
                    let status = child.wait();
                    for r in readers {
                        let _ = r.join();
                    }
                    match status {
                        Ok(s) if s.success() => Ok(()),
                        Ok(s) => Err(format!("the deploy command exited with {s}")),
                        Err(e) => Err(format!("the deploy command: {e}")),
                    }
                }
            };
            match outcome {
                Ok(()) => {
                    me.log(&id, "live");
                    me.update(&id, |all, i| {
                        let env = all[i].environment.clone();
                        for (j, o) in all.iter_mut().enumerate() {
                            if j != i && o.environment == env && o.state == State::Live {
                                o.state = State::Replaced;
                                o.updated = now();
                            }
                        }
                        all[i].state = State::Live;
                        all[i].reason = None;
                    });
                }
                Err(why) => {
                    me.log(&id, &why);
                    me.update(&id, |all, i| {
                        all[i].state = State::Failed;
                        all[i].reason = Some(why);
                    });
                }
            }
        }
    }

    fn add(self: &Arc<Self>, mut d: Deployment, hold: bool) -> Deployment {
        let id = {
            let mut all = self.deployments.lock().unwrap();
            let n = all
                .iter()
                .filter_map(|d| d.id.strip_prefix('d').and_then(|n| n.parse::<u64>().ok()))
                .max()
                .unwrap_or(0)
                + 1;
            d.id = format!("d{n}");
            d.state = if hold { State::Held } else { State::Queued };
            if hold {
                d.reason = Some("this environment waits for a confirmation".into());
            }
            all.push(d.clone());
            self.save(&all);
            d.id.clone()
        };
        self.log(
            &id,
            &format!(
                "{} {} ({}) to {} for {}",
                if d.rollback_of.is_some() {
                    "rollback:"
                } else {
                    "deploy:"
                },
                d.commit,
                d.branch,
                d.environment,
                d.requested_by.name
            ),
        );
        if !hold {
            self.start(id);
        }
        d
    }
}

type Shared = Arc<Adapter>;
type Answer<T> = Result<Json<T>, (StatusCode, String)>;

fn authorised(s: &Adapter, h: &HeaderMap) -> Result<(), (StatusCode, String)> {
    let Some(want) = &s.token else { return Ok(()) };
    // In constant time: the target may stand on the internet behind a proxy.
    let ok = h
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| same(v.as_bytes(), format!("Bearer {want}").as_bytes()));
    if ok {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "a wrong token".into()))
    }
}

/// `a == b` in time that depends on the lengths only.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn bad(m: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::UNPROCESSABLE_ENTITY, m.into())
}

fn checked(s: &Adapter, repository: &str, env: &str) -> Result<(), (StatusCode, String)> {
    if !repository.eq_ignore_ascii_case(&s.config.repository) {
        return Err(bad(format!(
            "this target deploys `{}`, not `{repository}`",
            s.config.repository
        )));
    }
    if !s.config.environments.contains_key(env) {
        return Err(bad(format!("this target serves no environment `{env}`")));
    }
    Ok(())
}

async fn create(
    AxState(s): AxState<Shared>,
    h: HeaderMap,
    Json(r): Json<DeployRequest>,
) -> Answer<Deployment> {
    authorised(&s, &h)?;
    checked(&s, &r.repository, &r.environment)?;
    if !deploy::valid_commit(&r.commit) || deploy::branch(&r.branch).is_none() {
        return Err(bad("a full commit id and the branch it is on"));
    }
    let hold = s.config.environments[&r.environment].confirm;
    let d = Deployment {
        id: String::new(),
        environment: r.environment,
        commit: r.commit.to_ascii_lowercase(),
        branch: r.branch,
        state: State::Queued,
        reason: None,
        requested_by: r.requested_by,
        confirmed_by: None,
        rollback_of: None,
        created: now(),
        updated: now(),
    };
    Ok(Json(s.add(d, hold)))
}

#[derive(Deserialize)]
struct EnvQuery {
    environment: String,
}

async fn list(
    AxState(s): AxState<Shared>,
    h: HeaderMap,
    Query(q): Query<EnvQuery>,
) -> Answer<Vec<Deployment>> {
    authorised(&s, &h)?;
    let all = s.deployments.lock().unwrap();
    Ok(Json(
        all.iter()
            .rev()
            .filter(|d| d.environment == q.environment)
            .take(50)
            .cloned()
            .collect(),
    ))
}

fn found(s: &Adapter, id: &str) -> Result<Deployment, (StatusCode, String)> {
    s.deployments
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.id == id)
        .cloned()
        .ok_or((StatusCode::NOT_FOUND, format!("no deployment `{id}`")))
}

async fn one(
    AxState(s): AxState<Shared>,
    h: HeaderMap,
    UrlPath(id): UrlPath<String>,
) -> Answer<Deployment> {
    authorised(&s, &h)?;
    found(&s, &id).map(Json)
}

#[derive(Deserialize)]
struct Offset {
    #[serde(default)]
    offset: u64,
}

async fn log(
    AxState(s): AxState<Shared>,
    h: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Query(q): Query<Offset>,
) -> Answer<Log> {
    authorised(&s, &h)?;
    let d = found(&s, &id)?;
    let text = std::fs::read(s.log_path(&id)).unwrap_or_default();
    let from = usize::try_from(q.offset)
        .unwrap_or(usize::MAX)
        .min(text.len());
    Ok(Json(Log {
        text: String::from_utf8_lossy(&text[from..]).into_owned(),
        offset: text.len() as u64,
        done: matches!(d.state, State::Live | State::Failed | State::Replaced),
    }))
}

async fn confirm(
    AxState(s): AxState<Shared>,
    h: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Json(c): Json<ConfirmRequest>,
) -> Answer<Deployment> {
    authorised(&s, &h)?;
    found(&s, &id)?;
    let by: Requester = c.confirmed_by;
    let name = by.name.clone();
    // Checked and changed under one lock: two confirmations at once start
    // the command once, and the other is told it waits for none.
    let mut was_held = false;
    let d = s
        .update(&id, |all, i| {
            if all[i].state == State::Held {
                was_held = true;
                all[i].confirmed_by = Some(by);
                all[i].state = State::Queued;
                all[i].reason = None;
            }
        })
        .ok_or((StatusCode::NOT_FOUND, format!("no deployment `{id}`")))?;
    if !was_held {
        return Err((
            StatusCode::CONFLICT,
            format!("`{id}` waits for no confirmation"),
        ));
    }
    s.log(&id, &format!("confirmed by {}", deploy::plain_name(&name)));
    s.start(id);
    Ok(Json(d))
}

async fn rollback(
    AxState(s): AxState<Shared>,
    h: HeaderMap,
    Json(r): Json<RollbackRequest>,
) -> Answer<Deployment> {
    authorised(&s, &h)?;
    checked(&s, &r.repository, &r.environment)?;
    let back = {
        let all = s.deployments.lock().unwrap();
        match &r.to {
            Some(id) => all
                .iter()
                .find(|d| {
                    &d.id == id
                        && d.environment == r.environment
                        && matches!(d.state, State::Live | State::Replaced)
                })
                .cloned(),
            None => all
                .iter()
                .rev()
                .find(|d| d.environment == r.environment && d.state == State::Replaced)
                .cloned(),
        }
    };
    let Some(back) = back else {
        return Err((
            StatusCode::CONFLICT,
            format!("nothing to roll `{}` back to", r.environment),
        ));
    };
    let d = Deployment {
        id: String::new(),
        environment: r.environment,
        commit: back.commit,
        branch: back.branch,
        state: State::Queued,
        reason: None,
        requested_by: r.requested_by,
        confirmed_by: None,
        rollback_of: Some(back.id),
        created: now(),
        updated: now(),
    };
    // It was live before: it waits for nobody.
    Ok(Json(s.add(d, false)))
}

/// Serve the adapter of `config` until the process ends.
pub async fn serve(config: Config) -> Result<(), String> {
    let token = match &config.token_file {
        Some(f) => Some(
            std::fs::read_to_string(f)
                .map_err(|e| format!("{}: {e}", f.display()))?
                .trim()
                .to_string(),
        )
        .filter(|t| !t.is_empty()),
        None => None,
    };
    let listener = tokio::net::TcpListener::bind(&config.listen)
        .await
        .map_err(|e| format!("{}: {e}", config.listen))?;
    let local = listener.local_addr().map_err(|e| e.to_string())?;
    if token.is_none() && !local.ip().is_loopback() {
        return Err(format!(
            "{local} is reachable from other machines: set `token_file`, the token the pool's coordinator sends"
        ));
    }
    serve_on(config, token, listener).await
}

/// Serve on `listener` (tests: a free port).
pub async fn serve_on(
    config: Config,
    token: Option<String>,
    listener: tokio::net::TcpListener,
) -> Result<(), String> {
    let dir = config.state_dir();
    std::fs::create_dir_all(dir.join("logs")).map_err(|e| format!("{}: {e}", dir.display()))?;
    // A file that cannot be read is not started over: it holds what a
    // rollback goes back to.
    let file = dir.join("deployments.json");
    let mut saved: Saved = match std::fs::read(&file) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| {
            format!(
                "{} cannot be read: {e}; repair or move it away",
                file.display()
            )
        })?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Saved::default(),
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    // What ran when the adapter stopped did not end here.
    for d in &mut saved.deployments {
        if matches!(d.state, State::Queued | State::Building | State::Starting) {
            d.state = State::Failed;
            d.reason = Some("the adapter stopped while it ran".into());
        }
    }
    let adapter = Arc::new(Adapter {
        config,
        token,
        deployments: Mutex::new(saved.deployments),
        queues: Mutex::new(BTreeMap::new()),
    });
    {
        let all = adapter.deployments.lock().unwrap();
        adapter.save(&all);
    }
    let app = Router::new()
        .route("/deployments", post(create).get(list))
        .route("/deployments/{id}", get(one))
        .route("/deployments/{id}/log", get(log))
        .route("/deployments/{id}/confirm", post(confirm))
        .route("/rollbacks", post(rollback))
        .with_state(adapter);
    axum::serve(listener, app).await.map_err(|e| e.to_string())
}
