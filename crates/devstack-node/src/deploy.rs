//! Deploy targets (#701; review card approved 2026-12-10): a pushed commit
//! goes to an environment through a service the pool calls.
//!
//! - **devstack carries the request, the target deploys** (card point 2).
//!   A target is an HTTP service an operator runs (its control plane, or an
//!   adapter in front of a deploy pipeline). The coordinator calls it with a
//!   bearer token from its own state, as it calls the provisioner
//!   (ADR-0051); members never hold the hosting's credentials.
//! - **The pool grants, off by default** (card point 4): a target serves one
//!   repository and the environments it names; a grant gives members (an
//!   id, a tag, or `*`) environments and ref patterns. Without a grant a
//!   member does not see the target.
//! - **Only a pushed commit**: the member names a full commit id and the ref
//!   it is on; the target resolves both from a source it trusts itself and
//!   never takes a tree or an image from the member.
//! - **A deployment moves as a candidate does** (card point 6): `queued`,
//!   `building`, `starting`, `held` (waits for a person: `confirm`, a schema
//!   change), `live`, `failed`, and `replaced` once a later one is live.
//! - Kept in `deploy-targets.json` in the coordinator's directory; every
//!   change of the list and every deploy, confirmation and rollback in the
//!   audit log (card point 7).

use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

const FILE: &str = "deploy-targets.json";

/// At most this many targets in a pool, and grants on one.
pub const MAX: usize = 64;

/// One deploy target as the pool knows it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// `[a-z0-9-]`, 1 to 32.
    pub name: String,
    /// Where the coordinator reaches it: `https://`, or `http://` on the
    /// coordinator's own loopback (an adapter beside it, a test).
    pub url: String,
    /// The bearer token it expects. Written, never shown ([`Target::redacted`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    /// The repository it deploys, `owner/name` as its remote has it.
    pub repository: String,
    /// The environments it serves, as the stack file names them.
    pub environments: Vec<String>,
    /// Who may deploy what; none: nobody.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<Grant>,
}

/// Members, environments and refs a target admits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Member ids, tags (ADR-0033), or `*` for every member.
    pub who: Vec<String>,
    /// Environment names of the target, or `*`.
    pub environments: Vec<String>,
    /// Branch patterns (`main`, `release/*`; `*` matches any text).
    pub refs: Vec<String>,
}

/// An environment's name, as the stack file allows it.
fn valid_env(e: &str) -> bool {
    !e.is_empty()
        && e.len() <= 64
        && !e.starts_with('-')
        && e.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A branch a member names: no option, no range, no ref syntax git would
/// read as something else, and nothing a shell or a batch file would read as
/// code: it reaches the target's command (`DEVSTACK_DEPLOY_REF`), where
/// `%`, `&`, `|`, `$` and quotes could run something. Letters, digits and
/// `. _ - + / @`. `refs/heads/` is taken off.
pub fn branch(r: &str) -> Option<&str> {
    let b = r.strip_prefix("refs/heads/").unwrap_or(r);
    let ok = !b.is_empty()
        && b.len() <= 255
        && !b.starts_with(['-', '/', '.'])
        && !b.ends_with(['/', '.'])
        && !b.contains("..")
        && !b.contains("//")
        && !b.contains("@{")
        && b.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-+/@".contains(&c));
    ok.then_some(b)
}

/// A member's name as a target's command gets it: letters, digits, space
/// and `. _ -`, the rest dropped, so that it cannot run as code there.
pub fn plain_name(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || " ._-".contains(*c))
        .take(64)
        .collect()
}

/// A full commit id: 40 (SHA-1) or 64 (SHA-256) hex digits.
pub fn valid_commit(c: &str) -> bool {
    matches!(c.len(), 40 | 64) && c.bytes().all(|b| b.is_ascii_hexdigit())
}

/// An id a target gave a deployment, safe in a path.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// `pattern` against `text`; `*` matches any text, `/` included.
pub fn matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() || !text.ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for p in &parts[1..parts.len() - 1] {
        match rest.find(p) {
            Some(i) => rest = &rest[i + p.len()..],
            None => return false,
        }
    }
    true
}

fn names(who: &[String], id: &str, tags: &[String]) -> bool {
    who.iter()
        .any(|w| w == "*" || w == id || tags.iter().any(|t| t == w))
}

impl Grant {
    fn covers_env(&self, env: &str) -> bool {
        self.environments.iter().any(|e| e == "*" || e == env)
    }
}

impl Target {
    /// What is wrong with it, if anything.
    pub fn check(&self) -> Result<(), String> {
        let n = &self.name;
        if n.is_empty()
            || n.len() > 32
            || !n
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(format!("`{n}`: a name is 1 to 32 of a-z, 0-9 and -"));
        }
        let u = self.url.trim();
        // The authority, without userinfo: `http://localhost:1@host/` is
        // `host`, and the token would go there in clear.
        let (scheme, rest) = u.split_once("://").unwrap_or(("", ""));
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host = authority
            .rsplit_once(':')
            .filter(|(_, port)| port.bytes().all(|b| b.is_ascii_digit()) && !port.is_empty())
            .map_or(authority, |(h, _)| h);
        let loopback = scheme == "http"
            && matches!(host, "127.0.0.1" | "localhost" | "[::1]")
            && host != authority;
        if u != self.url
            || authority.is_empty()
            || authority.contains('@')
            || !(scheme == "https" || loopback)
        {
            return Err(format!(
                "`{u}`: a deploy target is reached over https (plain http only on the coordinator's loopback)"
            ));
        }
        if u.len() > 2048 {
            return Err("the URL is too long".into());
        }
        if let Some(t) = &self.token
            && (t.len() > 4096 || t.chars().any(char::is_whitespace))
        {
            return Err("a token is up to 4096 characters without spaces".into());
        }
        if !crate::skills::valid_repo(&self.repository) {
            return Err(format!(
                "`{}`: the repository is `owner/name`, as its remote has it",
                self.repository
            ));
        }
        if self.environments.is_empty() || self.environments.len() > MAX {
            return Err("a target serves 1 to 64 environments".into());
        }
        if let Some(e) = self.environments.iter().find(|e| !valid_env(e)) {
            return Err(format!(
                "`{e}`: an environment's name uses lowercase letters, digits and -"
            ));
        }
        if self.grants.len() > MAX {
            return Err(format!("a target has {MAX} grants at most"));
        }
        for g in &self.grants {
            if g.who.is_empty() || g.environments.is_empty() || g.refs.is_empty() {
                return Err("a grant names who, environments and refs, each at least one".into());
            }
            if let Some(w) = g.who.iter().find(|w| w.is_empty() || w.len() > 64) {
                return Err(format!("`{w}`: a member id, a tag or `*`"));
            }
            if let Some(e) = g
                .environments
                .iter()
                .find(|e| *e != "*" && !self.environments.contains(e))
            {
                return Err(format!("`{e}`: the target serves no such environment"));
            }
            if let Some(r) = g
                .refs
                .iter()
                .find(|r| r.is_empty() || r.len() > 255 || r.chars().any(char::is_whitespace))
            {
                return Err(format!(
                    "`{r}`: a branch pattern such as `main` or `release/*`"
                ));
            }
        }
        Ok(())
    }

    /// The target as admins see it: a token only as `true` (one is set).
    pub fn redacted(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).expect("a target serialises");
        if self.token.is_some() {
            v["token"] = serde_json::Value::Bool(true);
        }
        v
    }

    /// Whether the member `id` with `tags` may deploy `branch` to `env`.
    pub fn grants_deploy(&self, id: &str, tags: &[String], env: &str, branch: &str) -> bool {
        self.environments.iter().any(|e| e == env)
            && self.grants.iter().any(|g| {
                names(&g.who, id, tags)
                    && g.covers_env(env)
                    && g.refs.iter().any(|p| matches(p, branch))
            })
    }

    /// Whether the member may see and act on `env` at all (its
    /// deployments, a rollback): some grant names them and it.
    pub fn grants_env(&self, id: &str, tags: &[String], env: &str) -> bool {
        self.environments.iter().any(|e| e == env)
            && self
                .grants
                .iter()
                .any(|g| names(&g.who, id, tags) && g.covers_env(env))
    }

    /// What a member sees of it: its name, repository, and the environments
    /// and refs granted to them; `None` when nothing is.
    pub fn for_member(&self, id: &str, tags: &[String]) -> Option<MemberTarget> {
        let mine: Vec<&Grant> = self
            .grants
            .iter()
            .filter(|g| names(&g.who, id, tags))
            .collect();
        if mine.is_empty() {
            return None;
        }
        let environments = self
            .environments
            .iter()
            .filter_map(|e| {
                let refs: Vec<String> = mine
                    .iter()
                    .filter(|g| g.covers_env(e))
                    .flat_map(|g| g.refs.iter().cloned())
                    .collect();
                (!refs.is_empty()).then(|| MemberEnvironment {
                    name: e.clone(),
                    refs,
                })
            })
            .collect();
        Some(MemberTarget {
            name: self.name.clone(),
            repository: self.repository.clone(),
            environments,
        })
    }

    /// A client for it.
    pub fn client(&self) -> Client {
        Client {
            name: self.name.clone(),
            url: self.url.trim_end_matches('/').to_string(),
            token: self.token.clone(),
        }
    }
}

/// A target as a member sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberTarget {
    pub name: String,
    pub repository: String,
    pub environments: Vec<MemberEnvironment>,
}

/// An environment granted to a member, with the branch patterns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberEnvironment {
    pub name: String,
    pub refs: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default)]
    targets: Vec<Target>,
}

/// The targets in the coordinator's `dir`; none without a file, or with one
/// that cannot be read (what only reads; a change goes through [`read`]).
pub fn load(dir: &Path) -> Vec<Target> {
    read(dir).unwrap_or_default()
}

/// The targets in `dir`: none without a file, `Err` for one that cannot be
/// read. A change never writes over such a file: it would drop every other
/// target and its token.
pub fn read(dir: &Path) -> Result<Vec<Target>, String> {
    let path = dir.join(FILE);
    match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice::<File>(&b)
            .map(|f| f.targets)
            .map_err(|e| {
                format!(
                    "{} cannot be read: {e}; repair or remove it",
                    path.display()
                )
            }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The target `name` in `dir`.
pub fn find(dir: &Path, name: &str) -> Option<Target> {
    load(dir).into_iter().find(|t| t.name == name)
}

fn save(dir: &Path, all: &[Target]) -> std::io::Result<()> {
    let path = dir.join(FILE);
    let tmp = path.with_extension(format!("{}.tmp", crate::coordinator::random_hex(4)));
    let bytes = serde_json::to_vec_pretty(&File {
        targets: all.to_vec(),
    })
    .expect("the list serialises");
    // It holds the targets' tokens: readable by the coordinator's user only.
    crate::pki::write_private(&tmp, &String::from_utf8_lossy(&bytes))
        .and_then(|()| std::fs::rename(&tmp, &path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// Add `t` to the targets in `dir`, or replace the one of its name. A
/// change without a token keeps the one set (nobody ever reads it back to
/// send it again); an empty one takes it away. `Err` with why not (the
/// caller's mistake, or a file that cannot be read), or an I/O error as
/// `Ok(Err)`.
pub fn put(dir: &Path, mut t: Target) -> Result<std::io::Result<()>, String> {
    let mut all = read(dir)?;
    match t.token.as_deref() {
        Some("") => t.token = None,
        Some(_) => {}
        None => {
            t.token = all
                .iter()
                .find(|o| o.name == t.name)
                .and_then(|o| o.token.clone());
        }
    }
    t.check()?;
    let full = all.len() >= MAX;
    match all.iter_mut().find(|o| o.name == t.name) {
        Some(o) => *o = t,
        None if full => return Err(format!("a pool has {MAX} deploy targets at most")),
        None => all.push(t),
    }
    Ok(save(dir, &all))
}

/// Remove the target `name` from `dir`: whether there was one.
pub fn remove(dir: &Path, name: &str) -> std::io::Result<bool> {
    let mut all = read(dir).map_err(std::io::Error::other)?;
    let before = all.len();
    all.retain(|t| t.name != name);
    if all.len() == before {
        return Ok(false);
    }
    save(dir, &all).map(|()| true)
}

// ------------------------------------------------------------- the protocol

/// Where a deployment is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Queued,
    Building,
    Starting,
    /// Waits for a person's confirmation (`confirm`, a schema change).
    Held,
    Live,
    Failed,
    /// Was live; a later deployment is.
    Replaced,
}

/// Who asked: a member of the pool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Requester {
    pub id: String,
    pub name: String,
}

/// A deployment as a target reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    /// The target's id for it.
    pub id: String,
    pub environment: String,
    pub commit: String,
    #[serde(rename = "ref")]
    pub branch: String,
    pub state: State,
    /// Why it is `held` or `failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub requested_by: Requester,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<Requester>,
    /// The deployment this one rolls back to, for a rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollback_of: Option<String>,
    /// Unix seconds.
    pub created: u64,
    pub updated: u64,
}

/// `POST /deployments`: deploy `commit` (on `ref`) to `environment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeployRequest {
    pub repository: String,
    pub environment: String,
    pub commit: String,
    #[serde(rename = "ref")]
    pub branch: String,
    pub requested_by: Requester,
}

/// `POST /rollbacks`: put an earlier deployment of `environment` back; the
/// one before the live one when `to` is not given.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RollbackRequest {
    pub repository: String,
    pub environment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub requested_by: Requester,
}

/// `POST /deployments/{id}/confirm`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfirmRequest {
    pub confirmed_by: Requester,
}

/// A part of a deployment's log, from `offset` (bytes).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log {
    pub text: String,
    /// Where the next part starts.
    pub offset: u64,
    /// No more will come.
    pub done: bool,
}

/// What a member asks the coordinator for: a deploy of `commit` on `ref`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberDeploy {
    pub environment: String,
    pub commit: String,
    #[serde(rename = "ref")]
    pub branch: String,
}

/// What a member asks the coordinator for: a rollback of `environment`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRollback {
    pub environment: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
}

/// Why a call to a target did not give an answer: its status (`0`: it was
/// not reached) and what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetError {
    pub status: u16,
    pub message: String,
}

/// A target as the coordinator reaches it.
#[derive(Debug, Clone)]
pub struct Client {
    name: String,
    url: String,
    token: Option<String>,
}

impl Client {
    fn agent() -> ureq::Agent {
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .http_status_as_error(false)
            .build()
            .new_agent()
    }

    fn auth<B>(&self, r: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        match &self.token {
            Some(t) => r.header("Authorization", format!("Bearer {t}")),
            None => r,
        }
    }

    fn answer<T: serde::de::DeserializeOwned>(
        &self,
        r: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<T, TargetError> {
        let unreached = |e: String| TargetError {
            status: 0,
            message: format!("the deploy target `{}`: {e}", self.name),
        };
        let mut r = r.map_err(|e| unreached(e.to_string()))?;
        let status = r.status().as_u16();
        let text = r
            .body_mut()
            .read_to_string()
            .map_err(|e| unreached(e.to_string()))?;
        if !(200..300).contains(&status) {
            // Its own refusal reads as its sentence; a failure says how.
            let message = if (400..500).contains(&status) && status != 401 && status != 403 {
                format!("the deploy target `{}`: {}", self.name, text.trim())
            } else {
                format!(
                    "the deploy target `{}` answered {status}: {}",
                    self.name,
                    text.trim()
                )
            };
            return Err(TargetError { status, message });
        }
        serde_json::from_str(&text).map_err(|e| TargetError {
            status: 0,
            message: format!("the deploy target `{}`'s answer: {e}", self.name),
        })
    }

    fn post<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, TargetError> {
        self.answer(
            self.auth(Self::agent().post(&format!("{}{path}", self.url)))
                .header("Content-Type", "application/json")
                .send(serde_json::to_string(body).expect("a request serialises")),
        )
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, TargetError> {
        self.answer(
            self.auth(Self::agent().get(&format!("{}{path}", self.url)))
                .call(),
        )
    }

    pub fn deploy(&self, r: &DeployRequest) -> Result<Deployment, TargetError> {
        self.post("/deployments", r)
    }

    /// The deployments of `environment`, newest first.
    pub fn list(&self, environment: &str) -> Result<Vec<Deployment>, TargetError> {
        self.get(&format!("/deployments?environment={environment}"))
    }

    pub fn get_one(&self, id: &str) -> Result<Deployment, TargetError> {
        self.get(&format!("/deployments/{id}"))
    }

    pub fn log(&self, id: &str, offset: u64) -> Result<Log, TargetError> {
        self.get(&format!("/deployments/{id}/log?offset={offset}"))
    }

    pub fn confirm(&self, id: &str, by: &Requester) -> Result<Deployment, TargetError> {
        self.post(
            &format!("/deployments/{id}/confirm"),
            &ConfirmRequest {
                confirmed_by: by.clone(),
            },
        )
    }

    pub fn rollback(&self, r: &RollbackRequest) -> Result<Deployment, TargetError> {
        self.post("/rollbacks", r)
    }
}

// ------------------------------------------------- the member's side: which

/// A target that serves a repository, in the pool that grants it.
pub struct Serving {
    pub pool: String,
    pub local: crate::member::Local,
    pub target: MemberTarget,
}

/// Of `pools` (name and this machine's membership), the targets that serve
/// the repository at `url`, narrowed to `env` and `target` where given.
/// Pools this machine is not an approved member of are left out.
pub fn serving(
    pools: Vec<(String, crate::member::Local)>,
    url: &str,
    env: Option<&str>,
    target: Option<&str>,
) -> Vec<Serving> {
    let mut out = Vec::new();
    for (pool, local) in pools {
        let approved = local
            .membership()
            .ok()
            .flatten()
            .is_some_and(|m| m.state == crate::store::State::Approved);
        if !approved {
            continue;
        }
        let targets = local.deploy_targets().unwrap_or_default();
        for t in targets {
            let serves = crate::skills::repo_matches(std::slice::from_ref(&t.repository), url)
                && target.is_none_or(|n| n == t.name)
                && env.is_none_or(|e| t.environments.iter().any(|x| x.name == e));
            if serves {
                out.push(Serving {
                    pool: pool.clone(),
                    local: local.clone(),
                    target: t,
                });
            }
        }
    }
    out
}

/// An environment a member may deploy to, with its last deployments, or why
/// they could not be read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvStatus {
    pub pool: String,
    pub target: String,
    pub repository: String,
    pub environment: String,
    /// The branch patterns granted there.
    pub refs: Vec<String>,
    #[serde(default)]
    pub deployments: Vec<Deployment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The environments of `serving`, narrowed to `env`, each with at most
/// `last` deployments, newest first.
pub fn status(serving: &[Serving], env: Option<&str>, last: usize) -> Vec<EnvStatus> {
    let mut out = Vec::new();
    for s in serving {
        for e in s
            .target
            .environments
            .iter()
            .filter(|e| env.is_none_or(|x| x == e.name))
        {
            let (deployments, error) = match s.local.deployments(&s.target.name, &e.name) {
                Ok(list) => (list.into_iter().take(last).collect(), None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            };
            out.push(EnvStatus {
                pool: s.pool.clone(),
                target: s.target.name.clone(),
                repository: s.target.repository.clone(),
                environment: e.name.clone(),
                refs: e.refs.clone(),
                deployments,
                error,
            });
        }
    }
    out
}

pub mod tree {
    //! What a working tree deploys: its HEAD, if the remote has it. Read
    //! from the local refs only, as ADR-0088 reads ahead and behind:
    //! devstack never fetches, so "pushed" means "on the upstream branch as
    //! this clone last saw it".

    use std::path::Path;
    use std::process::Command;

    /// A tree's HEAD, ready to be deployed.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Head {
        /// The full commit id.
        pub commit: String,
        /// The branch on the remote (`feature/x` for `origin/feature/x`).
        pub branch: String,
        /// The remote's URL.
        pub remote_url: String,
        /// Changes not committed: they are not deployed.
        pub dirty: bool,
    }

    fn git(tree: &Path, args: &[&str]) -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(tree)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }

    /// The URL of the remote the tree's branch tracks, else of `origin`.
    pub fn remote_url(tree: &Path) -> Option<String> {
        let remote = git(tree, &["symbolic-ref", "-q", "HEAD"])
            .and_then(|local| {
                git(
                    tree,
                    &["for-each-ref", "--format=%(upstream:remotename)", &local],
                )
            })
            .filter(|r| !r.is_empty())
            .unwrap_or_else(|| "origin".into());
        git(tree, &["remote", "get-url", &remote]).filter(|u| !u.is_empty())
    }

    /// `[ahead 2, behind 1]` as `(2, 1)`; `None` for `[gone]`.
    fn track(t: &str) -> Option<(u32, u32)> {
        if t.contains("gone") {
            return None;
        }
        let count = |word: &str| {
            t.split(word)
                .nth(1)
                .and_then(|r| r.trim().split([',', ']']).next())
                .and_then(|n| n.trim().parse().ok())
                .unwrap_or(0)
        };
        Some((count("ahead"), count("behind")))
    }

    /// The HEAD of `tree` if the remote has it; why not otherwise.
    pub fn head(tree: &Path) -> Result<Head, String> {
        let commit = git(tree, &["rev-parse", "HEAD"])
            .filter(|c| super::valid_commit(c))
            .ok_or_else(|| format!("{} is no git working tree with a commit", tree.display()))?;
        let local = git(tree, &["symbolic-ref", "-q", "HEAD"])
            .filter(|r| !r.is_empty())
            .ok_or("HEAD is detached: deploy from a branch the remote has")?;
        let short = local
            .strip_prefix("refs/heads/")
            .unwrap_or(&local)
            .to_string();
        let info = git(
            tree,
            &[
                "for-each-ref",
                "--format=%(upstream:remotename)%00%(upstream:lstrip=3)%00%(upstream:track)",
                &local,
            ],
        )
        .unwrap_or_default();
        let mut parts = info.split('\0');
        let (remote, branch, tracking) = (
            parts.next().unwrap_or_default().to_string(),
            parts.next().unwrap_or_default().to_string(),
            parts.next().unwrap_or_default().to_string(),
        );
        if remote.is_empty() || branch.is_empty() {
            return Err(format!(
                "`{short}` has no upstream: push it first (`git push -u origin {short}`)"
            ));
        }
        let Some((ahead, _)) = track(&tracking) else {
            return Err(format!(
                "the upstream of `{short}` is gone from `{remote}`: push it again"
            ));
        };
        if ahead > 0 {
            return Err(format!(
                "`{short}` has {ahead} commit{} the remote does not: push first (only a pushed commit is deployed)",
                if ahead == 1 { "" } else { "s" }
            ));
        }
        // Behind is fine: HEAD itself is on the remote's branch.
        let remote_url = git(tree, &["remote", "get-url", &remote])
            .ok_or_else(|| format!("the remote `{remote}` has no URL"))?;
        let dirty = git(tree, &["status", "--porcelain", "--untracked-files=no"])
            .is_some_and(|s| !s.is_empty());
        Ok(Head {
            commit,
            branch,
            remote_url,
            dirty,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn tracking_reads_ahead_and_behind() {
            assert_eq!(track(""), Some((0, 0)));
            assert_eq!(track("[ahead 2]"), Some((2, 0)));
            assert_eq!(track("[behind 3]"), Some((0, 3)));
            assert_eq!(track("[ahead 1, behind 4]"), Some((1, 4)));
            assert_eq!(track("[gone]"), None);
        }

        fn run(dir: &Path, args: &[&str]) {
            let ok = Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        }

        #[test]
        fn only_a_pushed_head_is_deployed() {
            let remote = tempfile::tempdir().unwrap();
            run(remote.path(), &["init", "-q", "--bare", "-b", "main"]);
            let dir = tempfile::tempdir().unwrap();
            let tree = dir.path();
            run(tree, &["init", "-q", "-b", "main"]);
            run(tree, &["config", "user.email", "t@example.com"]);
            run(tree, &["config", "user.name", "t"]);
            run(tree, &["config", "commit.gpgsign", "false"]);
            std::fs::write(tree.join("a.txt"), "1").unwrap();
            run(tree, &["add", "a.txt"]);
            run(tree, &["commit", "-q", "-m", "one"]);
            let e = head(tree).unwrap_err();
            assert!(e.contains("no upstream"), "{e}");

            let url = remote.path().to_string_lossy().to_string();
            run(tree, &["remote", "add", "origin", &url]);
            run(tree, &["push", "-q", "-u", "origin", "main"]);
            let h = head(tree).unwrap();
            assert_eq!(h.branch, "main");
            assert!(!h.dirty);
            assert!(crate::deploy::valid_commit(&h.commit));

            std::fs::write(tree.join("a.txt"), "2").unwrap();
            assert!(head(tree).unwrap().dirty);
            run(tree, &["commit", "-q", "-am", "two"]);
            let e = head(tree).unwrap_err();
            assert!(e.contains("1 commit the remote does not"), "{e}");

            run(tree, &["checkout", "-q", "--detach"]);
            let e = head(tree).unwrap_err();
            assert!(e.contains("detached"), "{e}");
        }
    }
}

pub mod mock {
    //! A deploy target without hosting, for tests and for trying the
    //! protocol on one machine: it "deploys" by recording, holds what it is
    //! told to, and keeps one log line per step.

    use super::*;
    use axum::extract::{Path as UrlPath, Query, State as AxState};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    /// What the mock does.
    #[derive(Debug, Clone, Default)]
    pub struct Behaviour {
        /// The bearer token it expects; `None`: any.
        pub token: Option<String>,
        /// Environments whose deployments wait for a confirmation.
        pub hold: Vec<String>,
        /// Refuse every deploy with this reason (`422`).
        pub refuse: Option<String>,
    }

    /// What the mock was asked.
    #[derive(Debug, Clone, Default)]
    pub struct Seen {
        pub deploys: Vec<DeployRequest>,
        pub confirms: Vec<(String, Requester)>,
        pub rollbacks: Vec<RollbackRequest>,
        /// Calls it refused for their token.
        pub unauthorised: u32,
    }

    #[derive(Default)]
    struct Inner {
        behaviour: Mutex<Behaviour>,
        seen: Mutex<Seen>,
        deployments: Mutex<Vec<Deployment>>,
        logs: Mutex<HashMap<String, String>>,
    }

    /// A running mock target.
    #[derive(Clone)]
    pub struct Mock {
        pub url: String,
        inner: Arc<Inner>,
    }

    fn now() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    impl Mock {
        /// Serve on a free loopback port, on a thread of its own, until the
        /// process ends.
        pub fn start(behaviour: Behaviour) -> Self {
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("a free port");
            Self::serve(listener, behaviour)
        }

        /// Serve on `listener`.
        pub fn serve(listener: std::net::TcpListener, behaviour: Behaviour) -> Self {
            let url = format!("http://{}", listener.local_addr().expect("an address"));
            let inner = Arc::new(Inner {
                behaviour: Mutex::new(behaviour),
                ..Inner::default()
            });
            let app = Router::new()
                .route("/deployments", post(deploy).get(list))
                .route("/deployments/{id}", get(one))
                .route("/deployments/{id}/log", get(log))
                .route("/deployments/{id}/confirm", post(confirm))
                .route("/rollbacks", post(rollback))
                .with_state(inner.clone());
            listener.set_nonblocking(true).expect("non-blocking");
            std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().expect("a runtime");
                rt.block_on(async move {
                    let l = tokio::net::TcpListener::from_std(listener).expect("a listener");
                    let _ = axum::serve(l, app).await;
                });
            });
            Self { url, inner }
        }

        pub fn seen(&self) -> Seen {
            self.inner.seen.lock().unwrap().clone()
        }

        /// Change what it does from now on.
        pub fn set(&self, f: impl FnOnce(&mut Behaviour)) {
            f(&mut self.inner.behaviour.lock().unwrap());
        }
    }

    type Answer<T> = Result<Json<T>, (StatusCode, String)>;

    fn authorised(s: &Inner, h: &HeaderMap) -> Result<(), (StatusCode, String)> {
        let Some(want) = s.behaviour.lock().unwrap().token.clone() else {
            return Ok(());
        };
        let ok = h
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v == format!("Bearer {want}"));
        if ok {
            Ok(())
        } else {
            s.seen.lock().unwrap().unauthorised += 1;
            Err((StatusCode::UNAUTHORIZED, "a wrong token".into()))
        }
    }

    /// Make `d` live: the live one of its environment is replaced.
    fn go_live(all: &mut [Deployment], id: &str) {
        let env = all
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.environment.clone());
        for d in all.iter_mut() {
            if Some(&d.environment) == env.as_ref() && d.state == State::Live {
                d.state = State::Replaced;
                d.updated = now();
            }
        }
        if let Some(d) = all.iter_mut().find(|d| d.id == id) {
            d.state = State::Live;
            d.reason = None;
            d.updated = now();
        }
    }

    fn add(
        s: &Inner,
        env: &str,
        commit: &str,
        branch: &str,
        by: &Requester,
        rollback_of: Option<String>,
    ) -> Deployment {
        let hold =
            rollback_of.is_none() && s.behaviour.lock().unwrap().hold.iter().any(|h| h == env);
        let mut all = s.deployments.lock().unwrap();
        let id = format!("d{}", all.len() + 1);
        all.push(Deployment {
            id: id.clone(),
            environment: env.into(),
            commit: commit.into(),
            branch: branch.into(),
            state: State::Held,
            reason: hold.then(|| "this environment waits for a confirmation".into()),
            requested_by: by.clone(),
            confirmed_by: None,
            rollback_of,
            created: now(),
            updated: now(),
        });
        s.logs
            .lock()
            .unwrap()
            .insert(id.clone(), format!("deploying {commit} to {env}\n"));
        if !hold {
            go_live(&mut all, &id);
            s.logs
                .lock()
                .unwrap()
                .entry(id.clone())
                .or_default()
                .push_str("live\n");
        }
        all.iter()
            .find(|d| d.id == id)
            .cloned()
            .expect("just added")
    }

    async fn deploy(
        AxState(s): AxState<Arc<Inner>>,
        h: HeaderMap,
        Json(r): Json<DeployRequest>,
    ) -> Answer<Deployment> {
        authorised(&s, &h)?;
        s.seen.lock().unwrap().deploys.push(r.clone());
        if let Some(reason) = s.behaviour.lock().unwrap().refuse.clone() {
            return Err((StatusCode::UNPROCESSABLE_ENTITY, reason));
        }
        Ok(Json(add(
            &s,
            &r.environment,
            &r.commit,
            &r.branch,
            &r.requested_by,
            None,
        )))
    }

    #[derive(Deserialize)]
    struct Env {
        environment: String,
    }

    async fn list(
        AxState(s): AxState<Arc<Inner>>,
        h: HeaderMap,
        Query(q): Query<Env>,
    ) -> Answer<Vec<Deployment>> {
        authorised(&s, &h)?;
        let all = s.deployments.lock().unwrap();
        Ok(Json(
            all.iter()
                .rev()
                .filter(|d| d.environment == q.environment)
                .cloned()
                .collect(),
        ))
    }

    fn found(s: &Inner, id: &str) -> Result<Deployment, (StatusCode, String)> {
        s.deployments
            .lock()
            .unwrap()
            .iter()
            .find(|d| d.id == id)
            .cloned()
            .ok_or((StatusCode::NOT_FOUND, format!("no deployment `{id}`")))
    }

    async fn one(
        AxState(s): AxState<Arc<Inner>>,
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
        AxState(s): AxState<Arc<Inner>>,
        h: HeaderMap,
        UrlPath(id): UrlPath<String>,
        Query(q): Query<Offset>,
    ) -> Answer<Log> {
        authorised(&s, &h)?;
        let d = found(&s, &id)?;
        let text = s.logs.lock().unwrap().get(&id).cloned().unwrap_or_default();
        let from = usize::try_from(q.offset)
            .unwrap_or(usize::MAX)
            .min(text.len());
        Ok(Json(Log {
            text: text.get(from..).unwrap_or_default().to_string(),
            offset: text.len() as u64,
            done: matches!(d.state, State::Live | State::Failed | State::Replaced),
        }))
    }

    async fn confirm(
        AxState(s): AxState<Arc<Inner>>,
        h: HeaderMap,
        UrlPath(id): UrlPath<String>,
        Json(c): Json<ConfirmRequest>,
    ) -> Answer<Deployment> {
        authorised(&s, &h)?;
        if found(&s, &id)?.state != State::Held {
            return Err((StatusCode::CONFLICT, format!("`{id}` is not held")));
        }
        s.seen
            .lock()
            .unwrap()
            .confirms
            .push((id.clone(), c.confirmed_by.clone()));
        let mut all = s.deployments.lock().unwrap();
        if let Some(d) = all.iter_mut().find(|d| d.id == id) {
            d.confirmed_by = Some(c.confirmed_by);
        }
        go_live(&mut all, &id);
        s.logs
            .lock()
            .unwrap()
            .entry(id.clone())
            .or_default()
            .push_str("confirmed, live\n");
        Ok(Json(
            all.iter().find(|d| d.id == id).cloned().expect("found"),
        ))
    }

    async fn rollback(
        AxState(s): AxState<Arc<Inner>>,
        h: HeaderMap,
        Json(r): Json<RollbackRequest>,
    ) -> Answer<Deployment> {
        authorised(&s, &h)?;
        s.seen.lock().unwrap().rollbacks.push(r.clone());
        let back = {
            let all = s.deployments.lock().unwrap();
            match &r.to {
                Some(id) => all
                    .iter()
                    .find(|d| &d.id == id && d.environment == r.environment),
                None => all
                    .iter()
                    .rev()
                    .find(|d| d.environment == r.environment && d.state == State::Replaced),
            }
            .cloned()
        };
        let Some(back) = back else {
            return Err((
                StatusCode::CONFLICT,
                format!("nothing to roll `{}` back to", r.environment),
            ));
        };
        Ok(Json(add(
            &s,
            &r.environment,
            &back.commit,
            &back.branch,
            &r.requested_by,
            Some(back.id),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            name: "shop".into(),
            url: "https://deploy.example.com/v1".into(),
            token: Some("secret".into()),
            repository: "acme/shop".into(),
            environments: vec!["staging".into(), "production".into()],
            grants: vec![
                Grant {
                    who: vec!["team:dev".into()],
                    environments: vec!["staging".into()],
                    refs: vec!["*".into()],
                },
                Grant {
                    who: vec!["m-lead".into()],
                    environments: vec!["*".into()],
                    refs: vec!["main".into(), "release/*".into()],
                },
            ],
        }
    }

    #[test]
    fn a_pattern_matches_with_stars() {
        assert!(matches("main", "main"));
        assert!(!matches("main", "mainline"));
        assert!(matches("release/*", "release/1.2"));
        assert!(matches("release/*", "release/1/hotfix"));
        assert!(!matches("release/*", "releases/1"));
        assert!(matches("*", "anything/at/all"));
        assert!(matches("feat/*-ui", "feat/x-ui"));
        assert!(!matches("feat/*-ui", "feat/x-api"));
        assert!(!matches("a*a", "a"));
    }

    #[test]
    fn a_grant_names_members_environments_and_refs() {
        let t = target();
        let dev = ["team:dev".to_string()];
        assert!(t.grants_deploy("m-1", &dev, "staging", "feature/x"));
        assert!(!t.grants_deploy("m-1", &dev, "production", "main"));
        assert!(t.grants_deploy("m-lead", &[], "production", "release/2"));
        assert!(!t.grants_deploy("m-lead", &[], "production", "feature/x"));
        assert!(!t.grants_deploy("m-2", &[], "staging", "main"));
        assert!(!t.grants_deploy("m-lead", &[], "qa", "main"));
        assert!(t.grants_env("m-1", &dev, "staging"));
        assert!(!t.grants_env("m-1", &dev, "production"));

        let seen = t.for_member("m-1", &dev).unwrap();
        assert_eq!(seen.environments.len(), 1);
        assert_eq!(seen.environments[0].name, "staging");
        assert!(t.for_member("m-2", &[]).is_none());
    }

    #[test]
    fn a_target_is_checked_and_its_token_never_shown() {
        let t = target();
        t.check().unwrap();
        assert_eq!(t.redacted()["token"], serde_json::Value::Bool(true));
        for (bad, why) in [
            (
                Target {
                    url: "http://deploy.example.com".into(),
                    ..target()
                },
                "https",
            ),
            (
                Target {
                    repository: "shop".into(),
                    ..target()
                },
                "owner/name",
            ),
            (
                Target {
                    environments: vec!["Prod".into()],
                    grants: vec![],
                    ..target()
                },
                "lowercase",
            ),
            (
                Target {
                    grants: vec![Grant {
                        who: vec!["*".into()],
                        environments: vec!["qa".into()],
                        refs: vec!["main".into()],
                    }],
                    ..target()
                },
                "no such environment",
            ),
        ] {
            let e = bad.check().unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        Target {
            url: "http://127.0.0.1:8080".into(),
            ..target()
        }
        .check()
        .unwrap();
    }

    #[test]
    fn a_member_names_a_full_commit_and_a_branch() {
        assert!(valid_commit(&"a".repeat(40)));
        assert!(valid_commit(&"0".repeat(64)));
        assert!(!valid_commit("abc1234"));
        assert!(!valid_commit(&"g".repeat(40)));
        assert_eq!(branch("refs/heads/main"), Some("main"));
        assert_eq!(branch("release/1.2"), Some("release/1.2"));
        for bad in ["", "-x", "a..b", "a b", "x^", "x:y", "x/"] {
            assert_eq!(branch(bad), None, "{bad}");
        }
        assert!(valid_id("d1"));
        assert!(!valid_id("../x"));
        assert!(!valid_id("a/b"));
    }

    #[test]
    fn a_change_without_a_token_keeps_the_one_set() {
        let dir = tempfile::tempdir().unwrap();
        put(dir.path(), target()).unwrap().unwrap();
        put(
            dir.path(),
            Target {
                token: None,
                ..target()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            find(dir.path(), "shop").unwrap().token.as_deref(),
            Some("secret")
        );
        put(
            dir.path(),
            Target {
                token: Some(String::new()),
                ..target()
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(find(dir.path(), "shop").unwrap().token, None);
        assert!(remove(dir.path(), "shop").unwrap());
        assert!(!remove(dir.path(), "shop").unwrap());
    }
}
