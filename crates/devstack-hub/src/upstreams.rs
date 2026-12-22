//! MCP upstreams (ADR-0069; review card on #316, approved 2026-10-27): the
//! MCP servers a user configured once in the hub, logged in once by the hub,
//! whose tools `devstack mcp` offers beside its own (that part follows).
//!
//! - **Configuration** per user in `upstreams.toml` in the hub's state
//!   directory: name, URL, prefix, tool allowlist, how it logs in. No secret
//!   in it (card point 4).
//! - **Secrets** in [`crate::secrets`]: a static token the user pasted, or
//!   the OAuth tokens of the hub's own login.
//! - **OAuth** (card point 1): the hub is the only client of an upstream.
//!   It finds the authorization server from the upstream (RFC 9728, then
//!   RFC 8414), registers itself where the server allows it (RFC 7591),
//!   and runs the authorization code flow with PKCE (S256) and the
//!   upstream as `resource` (RFC 8707). The browser comes back to the hub's
//!   own loopback port; a callback is taken only for a flow the hub started,
//!   by its one-time `state`, within ten minutes. No route hands a token out.
//! - **A client secret** (review card approved 2026-10-30): for an
//!   authorization server that wants one even with PKCE (GitHub), an
//!   upstream with a client id may have the secret of an app registered for
//!   desktop clients (RFC 8252 §8.5: not confidential by nature). The hub
//!   sends it only to the token endpoint. The user's own goes into the
//!   secrets store, a pool's comes with its list; no route gives it out
//!   ([`ClientSecret`] serialises as `true`).
//! - **A pool's upstreams** (ADR-0069 option B; review card approved
//!   2026-10-28): each pool this machine is an approved member of may name
//!   upstreams (URL only, no credential but an OAuth app's client secret).
//!   The hub keeps the last list it got in `pool-upstreams.json` and offers
//!   them in the dashboard; one is used, as `<pool>:<name>`, only once the
//!   user accepted it at its URL. The
//!   user's own configuration goes first: an entry with the name or prefix
//!   of one of theirs is not taken, nor two entries of different pools with
//!   one prefix until the user gives one another. An entry the pool drops,
//!   or of a pool the machine left, goes with its login.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest as _;

use crate::secrets::Secrets;

/// The path the authorization server sends the browser back to, outside
/// `/hub/`: that navigation carries no session (the cookie is `Strict`), so
/// the flow's `state` is what admits it.
pub const CALLBACK: &str = "/oauth/upstream/callback";

/// How long a started login waits for its callback.
const FLOW_FOR: Duration = Duration::from_secs(600);

/// One upstream as the user configured it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Upstream {
    /// Its name in the dashboard and in the keychain: `[a-z0-9-]`, 1 to 32.
    pub name: String,
    /// Its MCP endpoint (Streamable HTTP); empty for one that is a command.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    /// The command the hub starts for it instead (stdio, card point 3): the
    /// program and its arguments, as the user entered them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub command: Vec<String>,
    /// The variables the command gets besides a base to run at all (no
    /// secret: the configuration is not the keychain).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    /// For a command logging in with a token the hub keeps: the variable it
    /// is given in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_var: Option<String>,
    /// What its tools are prefixed with (`<prefix>__<tool>`); the name with
    /// `_` for `-` when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// The tools offered; empty: all of them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    #[serde(default)]
    pub auth: Auth,
}

/// How an upstream logs in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Auth {
    /// No credential.
    #[default]
    None,
    /// A static bearer token the user gives the hub (kept in the keychain),
    /// or one from the environment variable `env` (a machine without a
    /// browser, ADR-0069 point 6).
    Token {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<String>,
    },
    /// The hub's OAuth login. `client_id` where the authorization server
    /// does not register clients itself, `client_secret` with it where the
    /// server wants one even with PKCE.
    Oauth {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_secret: Option<ClientSecret>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        scopes: Vec<String>,
    },
}

/// An OAuth app's client secret: taken as its value, never given out.
/// Written (to the dashboard, to `upstreams.toml`) it is `true`: one is set.
/// Read, `true` is [`ClientSecret::Set`], a string its value, and an empty
/// string or `false` takes the one set away.
#[derive(Clone, PartialEq, Eq)]
pub enum ClientSecret {
    /// One is set: for the user's own upstream, in the secrets store.
    Set,
    /// The value: as the user gave it (before the hub keeps it), or a pool's.
    Value(String),
}

impl std::fmt::Debug for ClientSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClientSecret(..)")
    }
}

impl Serialize for ClientSecret {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bool(true)
    }
}

impl<'de> Deserialize<'de> for ClientSecret {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Flag(bool),
            Value(String),
        }
        Ok(match Raw::deserialize(d)? {
            Raw::Flag(true) => Self::Set,
            Raw::Flag(false) => Self::Value(String::new()),
            Raw::Value(v) => Self::Value(v),
        })
    }
}

/// At most this long, a client secret.
const SECRET_MAX: usize = 1024;

/// Where the secrets store keeps the client secret of the user's upstream
/// `name`: beside its login, which logging out forgets.
fn client_key(name: &str) -> String {
    format!("{name}#client")
}

impl Upstream {
    /// It is a command the hub starts (stdio), not a URL.
    pub fn is_command(&self) -> bool {
        !self.command.is_empty()
    }

    pub fn prefix(&self) -> String {
        self.prefix
            .clone()
            .unwrap_or_else(|| self.name.replace('-', "_"))
    }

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
        let p = self.prefix();
        if p.is_empty()
            || p.len() > 32
            || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(format!("`{p}`: a prefix is 1 to 32 of a-z, 0-9 and _"));
        }
        let var =
            |e: &str| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if self.is_command() {
            if !self.url.trim().is_empty() {
                return Err("an upstream is a URL or a command, not both".into());
            }
            if self.command[0].trim().is_empty() {
                return Err("the command names no program".into());
            }
            if let Some(k) = self.env.keys().find(|k| !var(k)) {
                return Err(format!("`{k}`: not the name of an environment variable"));
            }
            if matches!(self.auth, Auth::Oauth { .. }) {
                return Err("a command logs in with a token, not with OAuth".into());
            }
            match (&self.auth, &self.token_var) {
                (Auth::Token { env: None }, Some(t)) if var(t) => {}
                (Auth::Token { env: None }, _) => {
                    return Err(
                        "a command with a token the hub keeps needs the variable it is given in"
                            .into(),
                    );
                }
                (_, Some(_)) => {
                    return Err("`token_var` is for a command with a token the hub keeps".into());
                }
                _ => {}
            }
        } else {
            let u = self.url.trim();
            if !secure(u) {
                return Err(format!(
                    "`{u}`: an upstream is reached over https (plain http on this machine only)"
                ));
            }
            if !self.env.is_empty() || self.token_var.is_some() {
                return Err("`env` and `token_var` are for an upstream that is a command".into());
            }
        }
        if let Auth::Token { env: Some(e) } = &self.auth
            && (e.is_empty() || !e.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
        {
            return Err(format!("`{e}`: not the name of an environment variable"));
        }
        if let Auth::Oauth {
            client_id,
            client_secret: Some(c),
            ..
        } = &self.auth
        {
            if client_id.is_none() {
                return Err("a client secret comes with its client id".into());
            }
            if let ClientSecret::Value(v) = c
                && (v.len() > SECRET_MAX || v.chars().any(char::is_whitespace))
            {
                return Err(format!(
                    "a client secret is up to {SECRET_MAX} characters without spaces"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    #[serde(default, rename = "upstream")]
    upstreams: Vec<Upstream>,
    /// What the user decided about a pool's upstreams.
    #[serde(default, rename = "pool", skip_serializing_if = "Vec::is_empty")]
    decisions: Vec<Decision>,
    /// The filters on the upstreams' results (ADR-0069, addendum
    /// 2026-11-10): the user's alone, never a pool's.
    #[serde(default, rename = "filter", skip_serializing_if = "Vec::is_empty")]
    filters: Vec<Filter>,
}

pub use crate::filters::Filter;

/// The user's answer to an upstream a pool names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Decision {
    pool: String,
    name: String,
    /// Accepted (at `url`), or declined.
    accepted: bool,
    /// The URL it was answered at: a pool that changes it asks again.
    url: String,
    /// The prefix the user gave it instead of the pool's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefix: Option<String>,
}

/// The pools' lists as the hub got them last, by pool.
type PoolLists = std::collections::BTreeMap<String, Vec<PoolUpstream>>;

/// What asking the pools found: each pool this machine is an approved
/// member of, with its list, or `None` when it could not be asked. A pool
/// not in it is one the machine is no longer in.
pub type Fetched = Vec<(String, Option<Vec<PoolUpstream>>)>;

type Fetch = Box<dyn Fn() -> Fetched + Send + Sync>;

pub use devstack_node::upstreams::{PoolAuth, PoolUpstream};

/// Where an upstream the dashboard lists comes from, when it is a pool's.
#[derive(Debug, Clone, Serialize)]
pub struct FromPool {
    pub pool: String,
    /// Its name in the pool's list.
    pub name: String,
    /// `offered` (not answered yet), `accepted` (in use), `declined`,
    /// `changed` (the pool changed its URL since it was accepted), or
    /// `conflict` (`why` says with what).
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The prefix the pool gives it.
    pub pool_prefix: String,
    /// Where an agent has a server of its own at this URL (#473): the
    /// upstream is there twice, or there without being accepted.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub direct: Vec<crate::agentmcp::Direct>,
    /// The pool reaches this service only through devstack (#741, ADR-0069
    /// addendum 2026-12-22): once accepted, `devstack mcp` tells the agent to
    /// use no other server or connector for it, and a `direct` entry is a
    /// duplicate to remove.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
}

/// What the hub keeps of an upstream's login in the secrets store.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Secret {
    Token {
        token: String,
    },
    Oauth {
        access_token: String,
        #[serde(default)]
        refresh_token: Option<String>,
        /// Unix seconds.
        #[serde(default)]
        expires_at: Option<u64>,
        client_id: String,
        /// The client secret it logged in with, for its refresh.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_secret: Option<String>,
        token_endpoint: String,
        resource: String,
    },
}

/// When an upstream was asked for its tools, and what it answered.
type Listed = (Instant, Result<Vec<Value>, String>);

/// A login started and not come back yet.
struct Flow {
    upstream: String,
    verifier: String,
    client_id: String,
    client_secret: Option<String>,
    token_endpoint: String,
    resource: String,
    redirect: String,
    started: Instant,
}

/// The upstreams of this hub: their configuration, their secrets, the
/// logins under way.
pub struct Upstreams {
    file: PathBuf,
    secrets: Secrets,
    flows: Mutex<HashMap<String, Flow>>,
    /// One configuration change at a time.
    write: Mutex<()>,
    /// One token refresh at a time per upstream: a server that rotates its
    /// refresh tokens takes each once, so a second refresh with the same
    /// one is refused, and was taken for a dead login.
    refreshing: Mutex<HashMap<String, std::sync::Arc<Mutex<()>>>>,
    /// The MCP session with each upstream.
    sessions: Mutex<HashMap<String, crate::mcpclient::Session>>,
    /// The tools each upstream listed last, kept across restarts: a
    /// logged-out or unreachable upstream keeps them listed (card point 5).
    seen: PathBuf,
    /// The `instructions` each upstream gave when its session opened last,
    /// kept across restarts like `seen` (`upstream-instructions.json`; not
    /// written when that path is empty).
    noted: PathBuf,
    notes: Mutex<HashMap<String, Note>>,
    /// The running command of each upstream that is one.
    procs: Mutex<HashMap<String, std::sync::Arc<crate::stdio::Process>>>,
    /// Where those commands' stderr goes.
    logs: PathBuf,
    /// When each upstream was asked last, and what it answered then.
    listed: Mutex<HashMap<String, Listed>>,
    /// The pools' lists as last got (`pool-upstreams.json`).
    pool_lists: PathBuf,
    /// How the pools are asked; `None`: they are not (`devstack mcp`
    /// without a hub uses what the hub got last).
    fetch: Option<Fetch>,
}

/// An upstream as the dashboard lists it: never a secret.
#[derive(Debug, Serialize)]
pub struct View {
    #[serde(flatten)]
    pub upstream: Upstream,
    pub prefix: String,
    /// It has a credential (a token, or tokens of a login); with `Auth::None`
    /// always.
    pub logged_in: bool,
    /// It is a pool's, and what the user made of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pool: Option<FromPool>,
}

impl Upstreams {
    pub fn open(dir: PathBuf) -> Self {
        let state = dir.parent().map(PathBuf::from).unwrap_or_default();
        let mut u = Self::with(dir.clone(), Secrets::open(dir));
        u.fetch = Some(Box::new(move || ask_pools(&state)));
        u
    }

    /// A hub's upstreams for a test: secrets under a keychain service of its
    /// own (tests run side by side, and must not touch the user's), the
    /// pools asked with `fetch`.
    #[cfg(test)]
    fn for_test(dir: PathBuf, fetch: impl Fn() -> Fetched + Send + Sync + 'static) -> Self {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let service = format!(
            "devstack-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let mut u = Self::with(dir.clone(), Secrets::open_as(&service, dir));
        u.fetch = Some(Box::new(fetch));
        u
    }

    /// Its configuration without any secret: what `devstack mcp` uses without
    /// a hub, where only upstreams without a login or with a token from the
    /// environment work (ADR-0069 point 6). It keeps no tools of its own.
    pub fn without_secrets(dir: PathBuf) -> Self {
        let mut u = Self::with(dir, Secrets::nothing());
        u.seen = PathBuf::new();
        u.noted = PathBuf::new();
        u.notes = Mutex::new(HashMap::new());
        u
    }

    fn with(dir: PathBuf, secrets: Secrets) -> Self {
        let noted = dir.join("upstream-instructions.json");
        let notes = std::fs::read(&noted)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self {
            file: dir.join("upstreams.toml"),
            seen: dir.join("upstream-tools.json"),
            noted,
            notes: Mutex::new(notes),
            secrets,
            flows: Mutex::new(HashMap::new()),
            write: Mutex::new(()),
            refreshing: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            procs: Mutex::new(HashMap::new()),
            logs: dir.join("upstreams"),
            listed: Mutex::new(HashMap::new()),
            pool_lists: dir.join("pool-upstreams.json"),
            fetch: None,
        }
    }

    /// Where the secrets are: `keychain` or `file`.
    pub fn store(&self) -> &'static str {
        match self.secrets.kind() {
            crate::secrets::Kind::Keychain => "keychain",
            crate::secrets::Kind::File => "file",
        }
    }

    fn read(&self) -> Result<File, String> {
        let text = match std::fs::read_to_string(&self.file) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(File::default()),
            Err(e) => return Err(format!("{}: {e}", self.file.display())),
        };
        toml::from_str::<File>(&text).map_err(|e| format!("{}: {e}", self.file.display()))
    }

    fn write(&self, f: &File) -> Result<(), String> {
        let text = toml::to_string_pretty(f).map_err(|e| e.to_string())?;
        if let Some(d) = self.file.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        let tmp = self.file.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.file).map_err(|e| e.to_string())
    }

    /// The user's own upstreams.
    fn own(&self) -> Result<Vec<Upstream>, String> {
        self.read().map(|f| f.upstreams)
    }

    /// Every upstream in use: the user's own, and the pools' they accepted
    /// that nothing else stands in the way of.
    pub fn list(&self) -> Result<Vec<Upstream>, String> {
        let f = self.read()?;
        let pooled = self
            .pooled(&f)
            .into_iter()
            .filter(|(_, p)| p.status == "accepted")
            .map(|(u, _)| u);
        Ok(f.upstreams.clone().into_iter().chain(pooled).collect())
    }

    /// Whether the user accepted the upstream `name` of `pool` at the URL the
    /// pool names now, and has none of their own of that name: what gives
    /// the hooks bound to it (ADR-0094). Read from `dir`, without a hub.
    pub fn pool_accepted(dir: &std::path::Path, pool: &str, name: &str) -> bool {
        let f: File = std::fs::read_to_string(dir.join("upstreams.toml"))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        let lists: PoolLists = std::fs::read(dir.join("pool-upstreams.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let Some(e) = lists
            .get(pool)
            .and_then(|l| l.iter().find(|e| e.name == name))
        else {
            return false;
        };
        !f.upstreams.iter().any(|o| o.name == e.name)
            && f.decisions
                .iter()
                .any(|d| d.pool == pool && d.name == name && d.accepted && d.url == e.url)
    }

    /// The URL a pool's list gives its upstream `name`, as the hub got it
    /// last.
    pub fn pool_url(dir: &std::path::Path, pool: &str, name: &str) -> Option<String> {
        let lists: PoolLists = std::fs::read(dir.join("pool-upstreams.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())?;
        lists
            .get(pool)?
            .iter()
            .find(|e| e.name == name)
            .map(|e| e.url.clone())
    }

    /// The user configured an upstream, or accepted one of a pool: what makes
    /// `devstack mcp` ask the hub at all.
    pub fn configured(dir: &std::path::Path) -> bool {
        std::fs::read_to_string(dir.join("upstreams.toml"))
            .ok()
            .and_then(|t| toml::from_str::<File>(&t).ok())
            .is_some_and(|f| !f.upstreams.is_empty() || f.decisions.iter().any(|d| d.accepted))
    }

    pub fn views(&self) -> Result<Vec<View>, String> {
        let f = self.read()?;
        let logged_in = |u: &Upstream| match &u.auth {
            Auth::None => true,
            Auth::Token { env: Some(e) } => std::env::var_os(e).is_some(),
            _ => self.secrets.get(&u.name).ok().flatten().is_some(),
        };
        let own = f.upstreams.iter().cloned().map(|u| View {
            prefix: u.prefix(),
            logged_in: logged_in(&u),
            upstream: u,
            pool: None,
        });
        let pooled = self.pooled(&f);
        // What the agents configured themselves: read once, only when a
        // pool offers anything.
        let directs = if pooled.is_empty() {
            Vec::new()
        } else {
            let trees: Vec<PathBuf> = devstack_daemon::registry::list()
                .into_iter()
                .map(|e| e.repo)
                .collect();
            crate::agentmcp::everywhere(&trees)
        };
        let pooled = pooled.into_iter().map(|(u, mut p)| {
            p.direct = directs
                .iter()
                .filter(|d| crate::agentmcp::same_url(&d.url, &u.url))
                .cloned()
                .collect();
            View {
                prefix: u.prefix(),
                logged_in: p.status == "accepted" && logged_in(&u),
                upstream: u,
                pool: Some(p),
            }
        });
        Ok(own.chain(pooled).collect())
    }

    /// Keep `all` as the user's own upstreams.
    fn save(&self, all: &[Upstream]) -> Result<(), String> {
        let mut f = self.read()?;
        f.upstreams = all.to_vec();
        self.write(&f)
    }

    fn pool_lists(&self) -> PoolLists {
        std::fs::read(&self.pool_lists)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Every upstream the pools name, as the hub would use it
    /// (`<pool>:<name>`, the user's prefix if they gave one), and what the
    /// user made of it.
    fn pooled(&self, f: &File) -> Vec<(Upstream, FromPool)> {
        let mut out: Vec<(Upstream, FromPool)> = Vec::new();
        for (pool, entries) in self.pool_lists() {
            for e in entries {
                // A list on disk is checked again: it came from elsewhere.
                if e.check().is_err() {
                    continue;
                }
                let d = f
                    .decisions
                    .iter()
                    .find(|d| d.pool == pool && d.name == e.name);
                let prefix = d
                    .and_then(|d| d.prefix.clone())
                    .unwrap_or_else(|| e.prefix());
                let mine = f
                    .upstreams
                    .iter()
                    .find(|o| o.name == e.name || o.prefix() == prefix);
                let (status, why) = match (mine, d) {
                    (Some(o), _) => (
                        "conflict",
                        Some(format!(
                            "your upstream `{}` has this name or the prefix `{prefix}`",
                            o.name
                        )),
                    ),
                    (None, None) => ("offered", None),
                    (None, Some(d)) if !d.accepted => ("declined", None),
                    (None, Some(d)) if d.url != e.url => (
                        "changed",
                        Some(format!("the pool changed its URL from {}", d.url)),
                    ),
                    (None, Some(_)) => ("accepted", None),
                };
                let auth = match &e.auth {
                    PoolAuth::None => Auth::None,
                    PoolAuth::Token => Auth::Token { env: None },
                    PoolAuth::Oauth {
                        client_id,
                        client_secret,
                        scopes,
                    } => Auth::Oauth {
                        client_id: client_id.clone(),
                        client_secret: client_secret.clone().map(ClientSecret::Value),
                        scopes: scopes.clone(),
                    },
                };
                out.push((
                    Upstream {
                        name: format!("{pool}:{}", e.name),
                        url: e.url.clone(),
                        prefix: Some(prefix),
                        allow: e.allow.clone(),
                        auth,
                        ..Default::default()
                    },
                    FromPool {
                        pool: pool.clone(),
                        name: e.name.clone(),
                        status,
                        why,
                        pool_prefix: e.prefix(),
                        direct: Vec::new(),
                        exclusive: e.exclusive,
                    },
                ));
            }
        }
        // Two pools' accepted entries with one prefix: neither, until the
        // user gives one of them another.
        let clash: Vec<usize> = (0..out.len())
            .filter(|&i| {
                out[i].1.status == "accepted"
                    && out.iter().any(|o| {
                        o.1.status == "accepted"
                            && o.1.pool != out[i].1.pool
                            && o.0.prefix() == out[i].0.prefix()
                    })
            })
            .collect();
        for i in clash {
            let p = out[i].0.prefix();
            out[i].1.status = "conflict";
            out[i].1.why = Some(format!(
                "another pool's upstream has the prefix `{p}`: give one of them another"
            ));
        }
        out
    }

    /// Ask every pool for its upstreams now (after an admin of this machine
    /// changed a list, off the requests: a coordinator that does not answer
    /// takes seconds); keep what they name, and forget the decisions and
    /// logins of entries a pool dropped or of pools this machine left. A
    /// pool that cannot be asked keeps what it named last.
    pub fn refresh_pools(&self) {
        let Some(fetch) = &self.fetch else {
            return;
        };
        let got = fetch();
        self.apply(|lists| {
            lists.retain(|p, _| got.iter().any(|(g, _)| g == p));
            for (pool, list) in got {
                if let Some(l) = list {
                    lists.insert(pool, l);
                }
            }
        });
    }

    /// One pool's list, read when its stream said it changed (ADR-0073):
    /// `Some` what it names now, `None` when this machine is no member of
    /// it any more (its entries go, with their decisions and logins).
    pub fn set_pool(&self, pool: &str, list: Option<Vec<PoolUpstream>>) {
        self.apply(|lists| {
            match list {
                Some(l) => lists.insert(pool.to_string(), l),
                None => lists.remove(pool),
            };
        });
    }

    /// Change the pools' lists, and forget the decisions and logins of
    /// entries no list names any more.
    fn apply(&self, change: impl FnOnce(&mut PoolLists)) {
        let _one = self.write.lock().unwrap();
        let mut lists = self.pool_lists();
        change(&mut lists);
        if let Ok(text) = serde_json::to_vec_pretty(&lists) {
            if let Some(d) = self.pool_lists.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(&self.pool_lists, text);
        }
        let Ok(mut f) = self.read() else {
            return;
        };
        let mut gone = Vec::new();
        f.decisions.retain(|d| {
            let named = lists
                .get(&d.pool)
                .is_some_and(|l| l.iter().any(|e| e.name == d.name));
            if !named {
                gone.push(format!("{}:{}", d.pool, d.name));
            }
            named
        });
        for key in &gone {
            let _ = self.secrets.delete(key);
            self.sessions.lock().unwrap().remove(key);
        }
        if !gone.is_empty() {
            let _ = self.write(&f);
        }
    }

    /// The entry `name` of `pool`, as the hub got it last.
    fn entry(&self, pool: &str, name: &str) -> Result<PoolUpstream, String> {
        self.pool_lists()
            .remove(pool)
            .and_then(|l| l.into_iter().find(|e| e.name == name))
            .ok_or_else(|| format!("the pool `{pool}` names no upstream `{name}`"))
    }

    /// Use the upstream `name` of `pool` at the URL the pool names now,
    /// with `prefix` instead of the pool's if given. A login for another
    /// URL is forgotten.
    pub fn accept(&self, pool: &str, name: &str, prefix: Option<String>) -> Result<(), String> {
        let _one = self.write.lock().unwrap();
        let mut f = self.read()?;
        let entry = self.entry(pool, name)?;
        let prefix = prefix
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty() && *p != entry.prefix());
        let mut probe = entry.clone();
        if prefix.is_some() {
            probe.prefix = prefix.clone();
        }
        probe.check()?;
        let p = probe.prefix();
        let key = format!("{pool}:{name}");
        if let Some(o) = f
            .upstreams
            .iter()
            .find(|o| o.name == name || o.prefix() == p)
        {
            return Err(format!(
                "your upstream `{}` has the name `{name}` or the prefix `{p}`",
                o.name
            ));
        }
        if let Some((o, _)) = self
            .pooled(&f)
            .into_iter()
            .find(|(o, s)| o.name != key && s.status == "accepted" && o.prefix() == p)
        {
            return Err(format!("the prefix `{p}` is `{}`'s", o.name));
        }
        let d = Decision {
            pool: pool.into(),
            name: name.into(),
            accepted: true,
            url: entry.url.clone(),
            prefix,
        };
        match f
            .decisions
            .iter_mut()
            .find(|d| d.pool == pool && d.name == name)
        {
            Some(old) => {
                if old.url != entry.url {
                    self.secrets.delete(&key)?;
                }
                *old = d;
            }
            None => f.decisions.push(d),
        }
        self.sessions.lock().unwrap().remove(&key);
        self.listed.lock().unwrap().remove(&key);
        self.write(&f)
    }

    /// Do not use the upstream `name` of `pool`; its login goes.
    pub fn decline(&self, pool: &str, name: &str) -> Result<(), String> {
        let _one = self.write.lock().unwrap();
        let mut f = self.read()?;
        let entry = self.entry(pool, name)?;
        let key = format!("{pool}:{name}");
        let d = Decision {
            pool: pool.into(),
            name: name.into(),
            accepted: false,
            url: entry.url,
            prefix: None,
        };
        match f
            .decisions
            .iter_mut()
            .find(|d| d.pool == pool && d.name == name)
        {
            Some(old) => *old = d,
            None => f.decisions.push(d),
        }
        self.secrets.delete(&key)?;
        self.sessions.lock().unwrap().remove(&key);
        self.write(&f)
    }

    /// Add `u`, or replace the one of its name. A change of its URL or of how
    /// it logs in forgets its credential: it was for the other. A client
    /// secret given goes into the secrets store; a change without one keeps
    /// the one set, an empty one takes it away.
    pub fn put(&self, mut u: Upstream) -> Result<(), String> {
        let name = u.name.clone();
        let _one = self.write.lock().unwrap();
        let mut all = self.own()?;
        let had = all.iter().any(|o| {
            o.name == name
                && matches!(
                    o.auth,
                    Auth::Oauth {
                        client_secret: Some(_),
                        ..
                    }
                )
        });
        // The one to keep now, if one is given.
        let mut given = None;
        if let Auth::Oauth { client_secret, .. } = &mut u.auth {
            *client_secret = match client_secret.take() {
                Some(ClientSecret::Value(v)) if v.is_empty() => None,
                Some(ClientSecret::Value(v)) => {
                    given = Some(v.clone());
                    Some(ClientSecret::Value(v))
                }
                Some(ClientSecret::Set) | None if had => Some(ClientSecret::Set),
                Some(ClientSecret::Set) | None => None,
            };
        }
        u.check()?;
        let keeps = matches!(
            u.auth,
            Auth::Oauth {
                client_secret: Some(_),
                ..
            }
        );
        match given {
            Some(v) => {
                self.secrets.set(&client_key(&name), &v)?;
                if let Auth::Oauth { client_secret, .. } = &mut u.auth {
                    *client_secret = Some(ClientSecret::Set);
                }
            }
            None if !keeps => self.secrets.delete(&client_key(&name))?,
            None => {}
        }
        if all
            .iter()
            .any(|o| o.name != u.name && o.prefix() == u.prefix())
        {
            return Err(format!("the prefix `{}` is another upstream's", u.prefix()));
        }
        match all.iter_mut().find(|o| o.name == u.name) {
            Some(o) => {
                if o.url != u.url
                    || o.command != u.command
                    || std::mem::discriminant(&o.auth) != std::mem::discriminant(&u.auth)
                {
                    self.secrets.delete(&u.name)?;
                }
                if o.url != u.url || o.command != u.command {
                    self.note(&u.name, "", None);
                }
                *o = u;
            }
            None => all.push(u),
        }
        // A command runs again as configured now.
        self.procs.lock().unwrap().remove(&name);
        self.save(&all)
    }

    pub fn remove(&self, name: &str) -> Result<bool, String> {
        let _one = self.write.lock().unwrap();
        let mut all = self.own()?;
        let before = all.len();
        all.retain(|u| u.name != name);
        if all.len() == before {
            return Ok(false);
        }
        self.procs.lock().unwrap().remove(name);
        self.note(name, "", None);
        self.secrets.delete(name)?;
        self.secrets.delete(&client_key(name))?;
        let mut f = self.read()?;
        f.upstreams = all;
        f.filters.retain(|x| x.upstream != name);
        self.write(&f)?;
        Ok(true)
    }

    /// The filters on the upstreams' results.
    pub fn filters(&self) -> Result<Vec<Filter>, String> {
        self.read().map(|f| f.filters)
    }

    /// Keep `filters` as the filters, each on an upstream the user has or a
    /// pool names.
    pub fn set_filters(&self, filters: Vec<Filter>) -> Result<(), String> {
        crate::filters::check_all(&filters)?;
        let _one = self.write.lock().unwrap();
        let mut f = self.read()?;
        let known: Vec<String> = f
            .upstreams
            .iter()
            .map(|u| u.name.clone())
            .chain(self.pooled(&f).into_iter().map(|(u, _)| u.name))
            .collect();
        if let Some(x) = filters.iter().find(|x| !known.contains(&x.upstream)) {
            return Err(format!(
                "a filter is on `{}`, which is no upstream",
                x.upstream
            ));
        }
        f.filters = filters;
        self.write(&f)
    }

    /// Run `f`'s command on `text`, as a filter would: for the dashboard's
    /// test of a filter.
    pub fn try_filter(&self, f: &Filter, text: &str) -> Result<crate::filters::Answer, String> {
        f.check()?;
        crate::filters::run(&f.command, text, crate::filters::TIMEOUT).map_err(|e| {
            self.filter_log(&f.upstream, &f.tool, &e.log);
            e.said
        })
    }

    /// Note in `upstreams/filters.log` what became of a filter: never the
    /// content it filtered.
    fn filter_log(&self, upstream: &str, tool: &str, line: &str) {
        if self.logs.as_os_str().is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(&self.logs);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.logs.join("filters.log"))
        {
            use std::io::Write as _;
            let _ = writeln!(file, "{} {upstream} {tool}: {line}", jiff::Timestamp::now());
        }
    }

    /// Run the filters of `u`'s `tool` on `result`, and make the write-backs
    /// they ask for: the result for the agent, or why there is none (fail
    /// closed). A failed write-back is logged; the agent still gets the
    /// filtered result.
    fn filtered(
        &self,
        http: &ureq::Agent,
        u: &Upstream,
        tool: &str,
        arguments: &Value,
        result: Value,
        filters: &[Filter],
    ) -> Result<Value, String> {
        let mine: Vec<&Filter> = filters
            .iter()
            .filter(|f| f.upstream == u.name && f.tool == tool)
            .collect();
        if mine.is_empty() {
            return Ok(result);
        }
        let out = crate::filters::apply(&mine, result, arguments, &mut |c, s| {
            crate::filters::run(c, s, crate::filters::TIMEOUT)
        })
        .map_err(|e| {
            self.filter_log(&u.name, tool, &e.log);
            format!(
                "the filter on `{tool}` of `{}` refused the result: {}",
                u.name, e.said
            )
        })?;
        for s in out.stores {
            let r = self.ask(
                http,
                u,
                "tools/call",
                json!({ "name": s.tool, "arguments": s.arguments }),
            );
            let why = match r {
                Ok(r) if r["isError"] == json!(true) => Some(
                    r["content"][0]["text"]
                        .as_str()
                        .unwrap_or("an error")
                        .chars()
                        .take(500)
                        .collect::<String>(),
                ),
                Ok(_) => None,
                Err(e) => Some(e),
            };
            match why {
                Some(w) => self.filter_log(
                    &u.name,
                    tool,
                    &format!("write-back `{}` failed: {w}", s.tool),
                ),
                None => self.filter_log(&u.name, tool, &format!("written back with `{}`", s.tool)),
            }
        }
        Ok(out.result)
    }

    fn get(&self, name: &str) -> Result<Upstream, String> {
        self.list()?
            .into_iter()
            .find(|u| u.name == name)
            .ok_or_else(|| format!("no upstream `{name}`"))
    }

    /// Keep the static token of `name` (`Auth::Token` without `env`).
    pub fn set_token(&self, name: &str, token: &str) -> Result<(), String> {
        let u = self.get(name)?;
        if !matches!(u.auth, Auth::Token { env: None }) {
            return Err(format!(
                "`{name}` does not log in with a token the hub keeps"
            ));
        }
        let token = token.trim();
        if token.is_empty() {
            return Err("an empty token".into());
        }
        self.put_secret(
            name,
            &Secret::Token {
                token: token.into(),
            },
        )?;
        self.logged_in_anew(name);
        Ok(())
    }

    pub fn logout(&self, name: &str) -> Result<(), String> {
        self.get(name)?;
        self.secrets.delete(name)?;
        self.logged_in_anew(name);
        Ok(())
    }

    /// The credential of `name` changed: what it was asked with the old one
    /// (its tools, or that it wanted a login, kept for a minute) and its
    /// session go, so an agent sees the change at once.
    fn logged_in_anew(&self, name: &str) {
        self.listed.lock().unwrap().remove(name);
        self.sessions.lock().unwrap().remove(name);
    }

    fn put_secret(&self, name: &str, s: &Secret) -> Result<(), String> {
        let text = serde_json::to_string(s).map_err(|e| e.to_string())?;
        self.secrets.set(name, &text)
    }

    /// Start the OAuth login of `name`: the authorization server found and,
    /// where it allows it, this hub registered with it. The URL to send the
    /// browser to; `redirect` is the hub's callback (`CALLBACK` on its port).
    pub fn begin(&self, http: &ureq::Agent, name: &str, redirect: &str) -> Result<String, String> {
        let u = self.get(name)?;
        let Auth::Oauth {
            client_id,
            client_secret,
            scopes,
        } = &u.auth
        else {
            return Err(format!("`{name}` does not log in with OAuth"));
        };
        let client_secret = match client_secret {
            Some(ClientSecret::Value(v)) => Some(v.clone()),
            Some(ClientSecret::Set) => {
                Some(self.secrets.get(&client_key(name))?.ok_or_else(|| {
                    format!("the client secret of `{name}` is gone: give it again")
                })?)
            }
            None => None,
        };
        let server = discover(http, &u.url)?;
        let client_id = match (client_id, &server.registration_endpoint) {
            (Some(c), _) => c.clone(),
            (None, Some(reg)) => register(http, reg, redirect)?,
            (None, None) => {
                return Err(format!(
                    "{} registers no clients itself: register one there with the redirect {redirect} and give its client id",
                    server.issuer
                ));
            }
        };
        let verifier = format!("{}{}", crate::random_hex(), crate::random_hex());
        let state = crate::random_hex();
        let mut url = url_with(
            &server.authorization_endpoint,
            &[
                ("response_type", "code"),
                ("client_id", &client_id),
                ("redirect_uri", redirect),
                ("code_challenge", &challenge(&verifier)),
                ("code_challenge_method", "S256"),
                ("state", &state),
                ("resource", &server.resource),
            ],
        );
        if !scopes.is_empty() {
            url = url_with(&url, &[("scope", &scopes.join(" "))]);
        }
        let mut flows = self.flows.lock().unwrap();
        flows.retain(|_, f| f.started.elapsed() < FLOW_FOR);
        flows.insert(
            state,
            Flow {
                upstream: name.to_string(),
                verifier,
                client_id,
                client_secret,
                token_endpoint: server.token_endpoint,
                resource: server.resource,
                redirect: redirect.to_string(),
                started: Instant::now(),
            },
        );
        Ok(url)
    }

    /// The callback of a login: its `state` names a flow this hub started
    /// (used once, within ten minutes), its `code` is exchanged for tokens.
    /// The upstream it logged in.
    pub fn complete(&self, http: &ureq::Agent, state: &str, code: &str) -> Result<String, String> {
        let flow = {
            let mut flows = self.flows.lock().unwrap();
            flows.retain(|_, f| f.started.elapsed() < FLOW_FOR);
            flows.remove(state)
        }
        .ok_or("no login of this hub waits for that answer (started elsewhere, used, or older than ten minutes)")?;
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", flow.redirect.as_str()),
            ("client_id", flow.client_id.as_str()),
            ("code_verifier", flow.verifier.as_str()),
            ("resource", flow.resource.as_str()),
        ];
        if let Some(c) = &flow.client_secret {
            form.push(("client_secret", c));
        }
        let t = token_request(http, &flow.token_endpoint, &form)?;
        self.put_secret(
            &flow.upstream,
            &Secret::Oauth {
                access_token: t.access_token,
                refresh_token: t.refresh_token,
                expires_at: t.expires_in.map(|s| now_s() + s),
                client_id: flow.client_id,
                client_secret: flow.client_secret,
                token_endpoint: flow.token_endpoint,
                resource: flow.resource,
            },
        )?;
        self.logged_in_anew(&flow.upstream);
        Ok(flow.upstream)
    }

    /// The bearer token for a call to `name` now: a static one, or the
    /// login's access token, refreshed when it is about to expire (or when
    /// `stale`, after the upstream refused it). `None`: it needs none, or it
    /// is logged out, which a refresh the server refuses for good makes it.
    pub fn bearer(
        &self,
        http: &ureq::Agent,
        name: &str,
        stale: bool,
    ) -> Result<Option<String>, String> {
        let u = self.get(name)?;
        match &u.auth {
            Auth::None => Ok(None),
            Auth::Token { env: Some(e) } => Ok(std::env::var(e).ok()),
            _ => {
                let Some(text) = self.secrets.get(name)? else {
                    return Ok(None);
                };
                match serde_json::from_str::<Secret>(&text).map_err(|e| e.to_string())? {
                    Secret::Token { token } => Ok(Some(token)),
                    Secret::Oauth {
                        access_token,
                        refresh_token,
                        expires_at,
                        ..
                    } => {
                        let due = expires_at.is_some_and(|at| at <= now_s() + 60);
                        let Some(refresh) = refresh_token.filter(|_| due || stale) else {
                            return Ok(Some(access_token));
                        };
                        self.refresh(http, name, &refresh)
                    }
                }
            }
        }
    }

    /// Refresh the login of `name`, whose refresh token was `seen`: one
    /// refresh at a time per upstream. A call that waited for another finds
    /// the login refreshed and takes its token, instead of sending a refresh
    /// token a rotating server has taken already. Only a refusal of the token
    /// still stored logs out (ADR-0069).
    fn refresh(
        &self,
        http: &ureq::Agent,
        name: &str,
        seen: &str,
    ) -> Result<Option<String>, String> {
        let one = self
            .refreshing
            .lock()
            .unwrap()
            .entry(name.to_string())
            .or_default()
            .clone();
        let _one = one.lock().unwrap();
        let Some(text) = self.secrets.get(name)? else {
            return Ok(None);
        };
        let Secret::Oauth {
            access_token,
            refresh_token,
            client_id,
            client_secret,
            token_endpoint,
            resource,
            ..
        } = serde_json::from_str::<Secret>(&text).map_err(|e| e.to_string())?
        else {
            return Ok(None);
        };
        let Some(refresh) = refresh_token.filter(|r| r == seen) else {
            // Refreshed while this call waited, or logged in anew.
            return Ok(Some(access_token));
        };
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh.as_str()),
            ("client_id", client_id.as_str()),
            ("resource", resource.as_str()),
        ];
        if let Some(c) = &client_secret {
            form.push(("client_secret", c));
        }
        let t = match token_request(http, &token_endpoint, &form) {
            Ok(t) => t,
            // The login is dead: dropped, so the dashboard says logged out
            // and the agent is sent there; said in the log, with why.
            Err(Refused { gone: true, why }) => {
                self.secrets.delete(name)?;
                self.logged_in_anew(name);
                devstack_daemon::diag::info(
                    "upstream_logged_out",
                    json!({ "upstream": name, "why": why }),
                );
                return Ok(None);
            }
            Err(r) => return Err(r.into()),
        };
        let access = t.access_token.clone();
        self.put_secret(
            name,
            &Secret::Oauth {
                access_token: t.access_token,
                // A server that rotates sends a new one.
                refresh_token: t.refresh_token.or(Some(refresh)),
                expires_at: t.expires_in.map(|s| now_s() + s),
                client_id,
                client_secret,
                token_endpoint,
                resource,
            },
        )?;
        Ok(Some(access))
    }
}

/// How long a tool list is taken as current.
const LISTED_FOR: Duration = Duration::from_secs(60);

/// The page of the dashboard where upstreams are logged in.
fn dashboard() -> String {
    format!("http://127.0.0.1:{}/#/upstreams", crate::port())
}

impl Upstreams {
    /// `method` on upstream `u` with its credential; a refused one is
    /// refreshed once (`stale`) before it counts as logged out.
    fn ask(
        &self,
        http: &ureq::Agent,
        u: &Upstream,
        method: &str,
        params: Value,
    ) -> Result<Value, String> {
        if u.is_command() {
            return self.ask_command(u, method, params);
        }
        for stale in [false, true] {
            let bearer = self.bearer(http, &u.name, stale)?;
            if bearer.is_none() && !matches!(u.auth, Auth::None) {
                return Err(format!(
                    "devstack is not logged in to the MCP upstream `{}`: log in at {}",
                    u.name,
                    dashboard()
                ));
            }
            let mut session = self
                .sessions
                .lock()
                .unwrap()
                .remove(&u.name)
                .unwrap_or_default();
            let was_ready = session.ready();
            let r = crate::mcpclient::request(
                http,
                &u.url,
                bearer.as_deref(),
                &mut session,
                method,
                params.clone(),
            );
            // A session opened: what the upstream said to do in it. (One
            // the server forgot and that was opened again inside `request`
            // is not seen here; its next session after the hub's will be.)
            if !was_ready && session.ready() {
                self.note(&u.name, &u.url, session.instructions());
            }
            self.sessions
                .lock()
                .unwrap()
                .insert(u.name.clone(), session);
            match r {
                Ok(v) => return Ok(v),
                Err(crate::mcpclient::Error::Unauthorized) if !stale => continue,
                Err(crate::mcpclient::Error::Unauthorized) => {
                    return Err(format!(
                        "the MCP upstream `{}` refused devstack's login: log in again at {}",
                        u.name,
                        dashboard()
                    ));
                }
                Err(e) => return Err(format!("the MCP upstream `{}`: {e}", u.name)),
            }
        }
        unreachable!("the loop returns")
    }

    /// `method` on the command of `u`, started when it does not run (card
    /// point 3): with the variables the user set and, for a token the hub
    /// keeps, that token in `token_var`.
    fn ask_command(&self, u: &Upstream, method: &str, params: Value) -> Result<Value, String> {
        let running = self
            .procs
            .lock()
            .unwrap()
            .get(&u.name)
            .filter(|p| p.alive())
            .cloned();
        let p = match running {
            Some(p) => p,
            None => {
                let mut env = u.env.clone();
                if let (Auth::Token { env: None }, Some(var)) = (&u.auth, &u.token_var) {
                    let token = self.bearer(&http(), &u.name, false)?.ok_or_else(|| {
                        format!(
                            "devstack has no token for the MCP upstream `{}`: give it at {}",
                            u.name,
                            dashboard()
                        )
                    })?;
                    env.insert(var.clone(), token);
                }
                if let Auth::Token { env: Some(from) } = &u.auth
                    && let Ok(v) = std::env::var(from)
                {
                    env.insert(from.clone(), v);
                }
                let log = self.logs.join(format!("{}.log", u.name));
                let p = std::sync::Arc::new(
                    crate::stdio::Process::start(&u.command, &env, &log).map_err(|e| {
                        format!(
                            "the MCP upstream `{}`: {e} (its output: {})",
                            u.name,
                            log.display()
                        )
                    })?,
                );
                self.procs.lock().unwrap().insert(u.name.clone(), p.clone());
                self.note(&u.name, &u.command.join(" "), p.instructions());
                p
            }
        };
        let within = if method == "tools/call" {
            Duration::from_secs(600)
        } else {
            Duration::from_secs(60)
        };
        p.request(method, params, within)
            .map_err(|e| format!("the MCP upstream `{}`: {e}", u.name))
    }

    /// The tools `u` offers now, all pages, before its allowlist.
    fn list_tools(&self, http: &ureq::Agent, u: &Upstream) -> Result<Vec<Value>, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..20 {
            let params = cursor
                .as_ref()
                .map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let r = self.ask(http, u, "tools/list", params)?;
            tools.extend(r["tools"].as_array().cloned().unwrap_or_default());
            cursor = r["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    fn seen_tools(&self) -> HashMap<String, Vec<Value>> {
        std::fs::read(&self.seen)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn keep_seen(&self, name: &str, tools: &[Value]) {
        if self.seen.as_os_str().is_empty() {
            return;
        }
        let mut all = self.seen_tools();
        if all.get(name).is_some_and(|t| t == tools) {
            return;
        }
        all.insert(name.to_string(), tools.to_vec());
        if let Ok(text) = serde_json::to_vec(&all) {
            let _ = std::fs::write(&self.seen, text);
        }
    }

    /// What `u` lists now, at most a minute old; `Err` with why it could
    /// not be asked.
    fn current(&self, http: &ureq::Agent, u: &Upstream) -> Result<Vec<Value>, String> {
        if let Some((at, r)) = self.listed.lock().unwrap().get(&u.name)
            && at.elapsed() < LISTED_FOR
        {
            return r.clone();
        }
        let r = self.list_tools(http, u);
        if let Ok(t) = &r {
            self.keep_seen(&u.name, t);
        }
        self.listed
            .lock()
            .unwrap()
            .insert(u.name.clone(), (Instant::now(), r.clone()));
        r
    }

    /// The tools of every upstream, as an agent sees them through
    /// `devstack mcp`: `<prefix>__<tool>`, its allowlist applied. One that
    /// cannot be asked keeps the tools it listed last, said in their
    /// description; one never listed shows a single `<prefix>__login` that
    /// says how to get its tools (card point 5).
    pub fn tools(&self, http: &ureq::Agent) -> Vec<Value> {
        let Ok(all) = self.list() else {
            return Vec::new();
        };
        let seen = self.seen_tools();
        let mut out = Vec::new();
        for u in &all {
            let prefix = u.prefix();
            let (tools, why) = match self.current(http, u) {
                Ok(t) => (t, None),
                Err(e) => (seen.get(&u.name).cloned().unwrap_or_default(), Some(e)),
            };
            if tools.is_empty() {
                if let Some(why) = why {
                    out.push(json!({
                        "name": format!("{prefix}__login"),
                        "description": format!("The tools of the MCP upstream `{}` are not here yet: {why}", u.name),
                        "inputSchema": { "type": "object", "properties": {} },
                    }));
                }
                continue;
            }
            for t in tools {
                let Some(name) = t["name"].as_str() else {
                    continue;
                };
                if !u.allow.is_empty() && !u.allow.iter().any(|a| a == name) {
                    continue;
                }
                let mut t = t.clone();
                t["name"] = json!(format!("{prefix}__{name}"));
                let what = t["description"].as_str().unwrap_or("").to_string();
                t["description"] = json!(match &why {
                    None => format!("[{} via devstack] {what}", u.name),
                    Some(w) => format!("[{} via devstack, not available now: {w}] {what}", u.name),
                });
                out.push(t);
            }
        }
        out
    }

    /// Call `<prefix>__<tool>` with `arguments`: the upstream's
    /// `CallToolResult`, or one with `isError` that says why not.
    pub fn call(&self, http: &ureq::Agent, name: &str, arguments: Value) -> Value {
        let failed = |text: String| json!({ "content": [{ "type": "text", "text": text }], "isError": true });
        let Ok(all) = self.list() else {
            return failed("the hub cannot read its upstreams".into());
        };
        // Read before the call: a file that cannot be read must not let a
        // result through unfiltered.
        let Ok(filters) = self.filters() else {
            return failed("the hub cannot read its filters".into());
        };
        let Some((u, tool)) = all.iter().find_map(|u| {
            name.strip_prefix(&format!("{}__", u.prefix()))
                .map(|t| (u, t))
        }) else {
            return failed(format!("no MCP upstream has the tool `{name}`"));
        };
        if tool == "login"
            && !self
                .seen_tools()
                .get(&u.name)
                .is_some_and(|t| t.iter().any(|x| x["name"] == "login"))
        {
            return failed(format!(
                "log in to the MCP upstream `{}` at {}",
                u.name,
                dashboard()
            ));
        }
        if !u.allow.is_empty() && !u.allow.iter().any(|a| a == tool) {
            return failed(format!(
                "`{tool}` of `{}` is not among the tools allowed in the dashboard",
                u.name
            ));
        }
        match self.ask(
            http,
            u,
            "tools/call",
            json!({ "name": tool, "arguments": arguments.clone() }),
        ) {
            Ok(r) => match self.filtered(http, u, tool, &arguments, r, &filters) {
                Ok(r) => r,
                Err(e) => failed(e),
            },
            Err(e) => failed(e),
        }
    }

    /// A skill's tool hook (#672): `tool` of the upstream `name` of `pool`,
    /// only while the member accepted it (and so under its prefix, whatever
    /// the member chose), with the filters and allow list of any call.
    pub fn call_pool(
        &self,
        http: &ureq::Agent,
        pool: &str,
        name: &str,
        tool: &str,
        arguments: Value,
    ) -> Value {
        match self.pool_tool(pool, name, tool) {
            Some(full) => self.call(http, &full, arguments),
            None => json!({
                "content": [{ "type": "text", "text": format!("the upstream `{name}` of `{pool}` is not accepted") }],
                "isError": true,
            }),
        }
    }

    /// The name the tool `tool` of the upstream `name` of `pool` has here
    /// (`<prefix>__<tool>`), while the member accepted it.
    fn pool_tool(&self, pool: &str, name: &str, tool: &str) -> Option<String> {
        let key = format!("{pool}:{name}");
        self.list()
            .ok()?
            .into_iter()
            .find(|u| u.name == key)
            .map(|u| format!("{}__{tool}", u.prefix()))
    }

    /// Ask the upstream `name` for its tools unless it was asked within the
    /// last minute: its session opens, and with it its `instructions` are
    /// known. For [`Self::instructions`], one upstream per thread.
    pub fn warm(&self, http: &ureq::Agent, name: &str) {
        if let Ok(u) = self.get(name) {
            let _ = self.current(http, &u);
        }
    }

    /// Keep what upstream `name` (at `from`, its URL or its command) said
    /// to do when its session opened; `None` forgets it.
    fn note(&self, name: &str, from: &str, text: Option<&str>) {
        let mut notes = self.notes.lock().unwrap();
        let new = text.map(|t| Note {
            from: from.to_string(),
            text: t.to_string(),
        });
        if notes.get(name) == new.as_ref() {
            return;
        }
        match new {
            Some(n) => notes.insert(name.to_string(), n),
            None => notes.remove(name),
        };
        if self.noted.as_os_str().is_empty() {
            return;
        }
        if let Ok(text) = serde_json::to_vec(&*notes) {
            let _ = std::fs::write(&self.noted, text);
        }
    }

    /// The `instructions` each upstream gave when its session opened last,
    /// as `devstack mcp` adds them to its own: `{name, prefix, instructions,
    /// cut}`, at most [`INSTRUCTIONS_MAX`] characters each, control
    /// characters other than line ends and tabs taken out. Asks no
    /// upstream: what is there is what a session opened with (by `tools`,
    /// `call`, or before a restart of the hub, while the upstream's URL or
    /// command is the same). An upstream never reached, or that gave none,
    /// is not in it. Never a URL, a command or a credential.
    pub fn instructions(&self) -> Vec<Value> {
        let Ok(all) = self.list() else {
            return Vec::new();
        };
        let notes = self.notes.lock().unwrap();
        all.iter()
            .filter_map(|u| {
                let n = notes.get(&u.name)?;
                let from = if u.is_command() {
                    u.command.join(" ")
                } else {
                    u.url.clone()
                };
                if n.from != from {
                    return None;
                }
                let clean: String = n
                    .text
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
                    .collect();
                let clean = clean.trim();
                if clean.is_empty() {
                    return None;
                }
                let cut = clean.chars().count() > INSTRUCTIONS_MAX;
                let text: String = clean.chars().take(INSTRUCTIONS_MAX).collect();
                Some(json!({
                    "name": u.name,
                    "prefix": u.prefix(),
                    "instructions": text,
                    "cut": cut,
                }))
            })
            .collect()
    }

    /// The pools' upstreams the user accepted that their pool makes
    /// exclusive (#741, ADR-0069 addendum 2026-12-22), as `devstack mcp`
    /// names them in its instructions: `{name, prefix}`, `name` the one the
    /// pool gives it (without the pool), `prefix` the one its tools have
    /// here. Whether or not the upstream gave instructions, or answers at
    /// all; asks none. Never a URL.
    pub fn exclusive(&self) -> Vec<Value> {
        let Ok(f) = self.read() else {
            return Vec::new();
        };
        self.pooled(&f)
            .into_iter()
            .filter(|(_, p)| p.status == "accepted" && p.exclusive)
            .map(|(u, p)| json!({ "name": p.name, "prefix": u.prefix() }))
            .collect()
    }
}

/// What an upstream said to do (`instructions`) when its session opened,
/// and where it was then (its URL or command): a note of another URL or
/// command is not used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Note {
    from: String,
    text: String,
}

/// The characters of an upstream's `instructions` passed on to an agent:
/// enough for a paragraph of guidance, not for a manual in every session.
pub const INSTRUCTIONS_MAX: usize = 4000;

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The PKCE S256 challenge of `verifier` (RFC 7636).
fn challenge(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(sha2::Sha256::digest(verifier.as_bytes()))
}

/// `base` with `params` appended to its query, each value encoded.
fn url_with(base: &str, params: &[(&str, &str)]) -> String {
    let mut out = base.to_string();
    for (k, v) in params {
        out.push(if out.contains('?') { '&' } else { '?' });
        out.push_str(k);
        out.push('=');
        out.push_str(&encode(v));
    }
    out
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// An authorization server, as the upstream names it.
#[derive(Debug)]
struct Server {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    /// The upstream as the server knows it (`resource`, RFC 8707).
    resource: String,
}

/// `scheme://host[:port]` and the path of `url`.
/// Whether `url` is https, or plain http on this machine.
fn secure(url: &str) -> bool {
    if url.starts_with("https://") {
        return true;
    }
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    let host = match host.rsplit_once(':') {
        Some((h, port)) if !port.contains(']') => h,
        _ => host,
    };
    ["127.0.0.1", "localhost", "[::1]"].contains(&host)
}

fn split(url: &str) -> Result<(String, String), String> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| format!("`{url}` is no URL"))?;
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = path.split(['?', '#']).next().unwrap_or("");
    Ok((
        format!("{scheme}://{host}"),
        path.trim_end_matches('/').to_string(),
    ))
}

fn get_json(http: &ureq::Agent, url: &str) -> Option<serde_json::Value> {
    let mut r = http
        .get(url)
        .header("Accept", "application/json")
        .call()
        .ok()?;
    if r.status() != 200 {
        return None;
    }
    serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()
}

/// The authorization server of the upstream at `url`: its protected
/// resource metadata (RFC 9728) names it; an upstream without that is its
/// own. Its metadata (RFC 8414, else OpenID discovery).
fn discover(http: &ureq::Agent, url: &str) -> Result<Server, String> {
    let (origin, path) = split(url)?;
    let resource_meta = get_json(
        http,
        &format!("{origin}/.well-known/oauth-protected-resource{path}"),
    )
    .or_else(|| {
        get_json(
            http,
            &format!("{origin}/.well-known/oauth-protected-resource"),
        )
    });
    let resource = resource_meta
        .as_ref()
        .and_then(|m| m["resource"].as_str().map(str::to_string))
        .unwrap_or_else(|| url.trim_end_matches('/').to_string());
    let issuer = resource_meta
        .as_ref()
        .and_then(|m| m["authorization_servers"][0].as_str().map(str::to_string))
        .unwrap_or_else(|| origin.clone());
    let (as_origin, as_path) = split(&issuer)?;
    let meta = [
        format!("{as_origin}/.well-known/oauth-authorization-server{as_path}"),
        format!("{as_origin}/.well-known/openid-configuration{as_path}"),
        format!(
            "{}/.well-known/openid-configuration",
            issuer.trim_end_matches('/')
        ),
    ]
    .iter()
    .find_map(|u| get_json(http, u))
    .ok_or_else(|| format!("{issuer} publishes no OAuth metadata"))?;
    // The browser is sent to these, and the code and secret go to them:
    // https only, as the upstream itself.
    let field = |k: &str| -> Result<Option<String>, String> {
        match meta[k].as_str() {
            Some(u) if !secure(u) => Err(format!("{issuer} names `{u}` as its {k}: not https")),
            u => Ok(u.map(str::to_string)),
        }
    };
    if meta["code_challenge_methods_supported"]
        .as_array()
        .is_some_and(|m| !m.iter().any(|x| x == "S256"))
    {
        return Err(format!("{issuer} does not take PKCE with S256"));
    }
    Ok(Server {
        authorization_endpoint: field("authorization_endpoint")?
            .ok_or_else(|| format!("{issuer} names no authorization endpoint"))?,
        token_endpoint: field("token_endpoint")?
            .ok_or_else(|| format!("{issuer} names no token endpoint"))?,
        registration_endpoint: field("registration_endpoint")?,
        issuer,
        resource,
    })
}

/// Register this hub as a public client (RFC 7591): its client id.
fn register(http: &ureq::Agent, endpoint: &str, redirect: &str) -> Result<String, String> {
    let body = serde_json::json!({
        "client_name": "devstack hub",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
    });
    let mut r = http
        .post(endpoint)
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|e| format!("registering at {endpoint}: {e}"))?;
    let text = r.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&r.status().as_u16()) {
        return Err(format!("registering at {endpoint}: {} {text}", r.status()));
    }
    serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v["client_id"].as_str().map(str::to_string))
        .ok_or_else(|| format!("{endpoint} gave no client id"))
}

#[derive(Debug, Deserialize)]
struct Tokens {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<u64>,
}

/// A token endpoint's answer that held no tokens.
struct Refused {
    /// The grant or the client is gone for good (RFC 6749, 5.2): only a new
    /// login helps.
    gone: bool,
    why: String,
}

impl From<Refused> for String {
    fn from(r: Refused) -> String {
        r.why
    }
}

fn token_request(
    http: &ureq::Agent,
    endpoint: &str,
    form: &[(&str, &str)],
) -> Result<Tokens, Refused> {
    let body: Vec<String> = form
        .iter()
        .map(|(k, v)| format!("{k}={}", encode(v)))
        .collect();
    let mut r = http
        .post(endpoint)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .send(body.join("&"))
        .map_err(|e| Refused {
            gone: false,
            why: format!("{endpoint}: {e}"),
        })?;
    let text = r.body_mut().read_to_string().unwrap_or_default();
    // The server's error, never the request: it held the code. GitHub
    // answers one with `200`.
    let error = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string));
    if r.status() != 200 || error.is_some() {
        let gone = error.as_deref().is_some_and(|e| {
            matches!(
                e,
                "invalid_grant" | "invalid_client" | "unauthorized_client"
            )
        });
        let why = error.unwrap_or_else(|| r.status().to_string());
        return Err(Refused {
            gone,
            why: format!("{endpoint} refused: {why}"),
        });
    }
    serde_json::from_str(&text).map_err(|e| Refused {
        gone: false,
        why: format!("{endpoint}: {e}"),
    })
}

/// The agent a tool call goes out with: a tool may work for minutes.
pub fn calls() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(600)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// The hub's state directory, where `upstreams.toml` is: for `devstack mcp`
/// without a hub.
pub fn dir() -> PathBuf {
    crate::state_dir()
}

/// Each pool the machine whose state is `state` is an approved member of,
/// with the upstreams it names (`None`: it could not be asked).
fn ask_pools(state: &std::path::Path) -> Fetched {
    devstack_node::member::pools(state)
        .into_iter()
        .filter_map(|(name, dir)| {
            let l = devstack_node::member::Local::new(&dir);
            let m = l.membership().ok().flatten()?;
            (m.state == devstack_node::store::State::Approved).then(|| (name, l.upstreams().ok()))
        })
        .collect()
}

/// The agent the hub talks to upstreams and their servers with: errors as
/// answers, a time limit.
pub fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    #[test]
    fn the_challenge_is_the_unpadded_base64url_of_the_sha256() {
        // Computed apart from this code (Python's hashlib and base64).
        assert_eq!(
            challenge("dBjftJeZ4CVP-mJ92K9-kUVaCKm7mAMd0IoAcnjkJXQ"),
            "ZT_hWS1_xJZTYqGiwg-Oh2kf7rFARJnGs7KTaQOePHk"
        );
    }

    #[test]
    fn an_upstream_is_checked() {
        let u = |name: &str, url: &str| Upstream {
            name: name.into(),
            url: url.into(),
            prefix: None,
            allow: Vec::new(),
            auth: Auth::None,
            ..Default::default()
        };
        assert!(u("tracker", "https://mcp.example.com/mcp").check().is_ok());
        assert!(u("local", "http://127.0.0.1:9000/mcp").check().is_ok());
        assert!(u("Tracker", "https://x").check().is_err());
        assert!(u("tracker", "http://mcp.example.com").check().is_err());
        assert_eq!(u("my-tracker", "https://x").prefix(), "my_tracker");
    }

    #[test]
    fn the_configuration_keeps_no_secret_and_forgets_one_on_a_new_url() {
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let tracker = Upstream {
            name: "tracker".into(),
            url: "https://mcp.example.com/mcp".into(),
            prefix: Some("tr".into()),
            allow: vec!["search".into()],
            auth: Auth::Token { env: None },
            ..Default::default()
        };
        ups.put(tracker.clone()).unwrap();
        ups.set_token("tracker", "secret-token").unwrap();
        let text = std::fs::read_to_string(d.path().join("upstreams.toml")).unwrap();
        assert!(
            text.contains("[[upstream]]") && !text.contains("secret-token"),
            "{text}"
        );
        assert!(ups.views().unwrap()[0].logged_in);
        assert_eq!(
            ups.bearer(&http(), "tracker", false).unwrap().as_deref(),
            Some("secret-token")
        );
        // Another prefix taken is refused.
        let mut other = tracker.clone();
        other.name = "wiki".into();
        assert!(ups.put(other).is_err());
        // A new URL: the token was for the old one.
        let mut moved = tracker.clone();
        moved.url = "https://elsewhere.example.com/mcp".into();
        ups.put(moved).unwrap();
        assert!(!ups.views().unwrap()[0].logged_in);
        assert!(ups.remove("tracker").unwrap());
        assert!(ups.list().unwrap().is_empty());
        // Clean the test's keychain entry, wherever it went.
        let _ = ups.secrets.delete("tracker");
    }

    #[test]
    fn an_oauth_endpoint_is_https_or_on_this_machine() {
        assert!(secure("https://auth.example.com/authorize"));
        assert!(secure("http://127.0.0.1:9000/token"));
        assert!(secure("http://localhost/token"));
        assert!(secure("http://[::1]:80"));
        for u in [
            "http://auth.example.com/authorize",
            "javascript:alert(1)",
            "data:text/html,x",
            "http://127.0.0.1.example.com/x",
            "http://localhost@evil.example.com/x",
        ] {
            assert!(!secure(u), "{u}");
        }
    }

    /// An upstream and its authorization server on one loopback port,
    /// answering metadata, registration and the token endpoint; what each
    /// request sent, by path.
    /// The requests a fake server saw: path and body.
    type Seen = std::sync::Arc<Mutex<Vec<(String, String)>>>;

    fn fake_server() -> (String, Seen) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let (b, s) = (base.clone(), seen.clone());
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                s.lock().unwrap().push((path.clone(), body.clone()));
                let (status, json) = match path.as_str() {
                    "/.well-known/oauth-protected-resource/mcp" => (
                        200,
                        serde_json::json!({
                            "resource": format!("{b}/mcp"), "authorization_servers": [format!("{b}/auth")]
                        }),
                    ),
                    "/.well-known/oauth-authorization-server/auth" => (
                        200,
                        serde_json::json!({
                            "issuer": format!("{b}/auth"),
                            "authorization_endpoint": format!("{b}/auth/authorize"),
                            "token_endpoint": format!("{b}/auth/token"),
                            "registration_endpoint": format!("{b}/auth/register"),
                            "code_challenge_methods_supported": ["S256"],
                        }),
                    ),
                    "/auth/register" => (201, serde_json::json!({ "client_id": "hub-client" })),
                    "/auth/token"
                        if body.contains("grant_type=authorization_code")
                            && body.contains("code=the-code") =>
                    {
                        (
                            200,
                            serde_json::json!({ "access_token": "access-1", "refresh_token": "refresh-1", "expires_in": 30 }),
                        )
                    }
                    // GitHub's way to refuse.
                    "/auth/token" if body.contains("code=refused-with-200") => (
                        200,
                        serde_json::json!({ "error": "incorrect_client_credentials" }),
                    ),
                    "/auth/token" if body.contains("refresh_token=revoked") => {
                        (400, serde_json::json!({ "error": "invalid_grant" }))
                    }
                    "/auth/token" if body.contains("grant_type=refresh_token") => (
                        200,
                        serde_json::json!({ "access_token": "access-2", "refresh_token": "refresh-2", "expires_in": 3600 }),
                    ),
                    "/auth/token" => (400, serde_json::json!({ "error": "invalid_grant" })),
                    _ => (404, serde_json::json!({})),
                };
                let text = json.to_string();
                let _ = write!(
                    c,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (base, seen)
    }

    #[test]
    fn a_login_runs_once_with_pkce_and_refreshes() {
        let (base, seen) = fake_server();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("t{}", std::process::id());
        ups.put(Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            prefix: None,
            allow: Vec::new(),
            auth: Auth::Oauth {
                client_id: None,
                client_secret: None,
                scopes: Vec::new(),
            },
            ..Default::default()
        })
        .unwrap();
        let http = http();
        let redirect = "http://127.0.0.1:4250/oauth/upstream/callback";
        let url = ups.begin(&http, &name, redirect).unwrap();
        assert!(url.starts_with(&format!("{base}/auth/authorize?")), "{url}");
        assert!(
            url.contains("client_id=hub-client") && url.contains("code_challenge_method=S256"),
            "{url}"
        );
        assert!(
            url.contains(&format!("resource={}", encode(&format!("{base}/mcp")))),
            "{url}"
        );
        let state = url
            .split("state=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap()
            .to_string();

        // An answer for no flow of this hub is refused, and changes nothing.
        assert!(ups.complete(&http, "not-a-state", "the-code").is_err());
        assert_eq!(ups.complete(&http, &state, "the-code").unwrap(), name);
        // Once only.
        assert!(ups.complete(&http, &state, "the-code").is_err());
        let sent = seen.lock().unwrap().clone();
        let token = sent
            .iter()
            .find(|(p, b)| p == "/auth/token" && b.contains("authorization_code"))
            .unwrap();
        assert!(
            token.1.contains("code_verifier=") && token.1.contains("client_id=hub-client"),
            "{token:?}"
        );

        // Expiring within a minute: refreshed, and the new refresh token kept.
        assert_eq!(
            ups.bearer(&http, &name, false).unwrap().as_deref(),
            Some("access-2")
        );
        assert_eq!(
            ups.bearer(&http, &name, false).unwrap().as_deref(),
            Some("access-2")
        );
        assert!(ups.views().unwrap()[0].logged_in);
        ups.logout(&name).unwrap();
        assert_eq!(ups.bearer(&http, &name, false).unwrap(), None);
        let _ = ups.remove(&name);
    }

    /// A token endpoint that rotates strictly, as OAuth 2.1 asks: the
    /// refresh token `rot-N` works once and gives `rot-N+1`; it answers a
    /// moment late, so calls at the same time meet. How many refreshes it
    /// granted.
    fn rotating_server() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let granted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let g = granted.clone();
        std::thread::spawn(move || {
            let mut current = 1;
            for mut c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = String::from_utf8(body).unwrap();
                std::thread::sleep(Duration::from_millis(200));
                let (status, json) = if body.contains(&format!("refresh_token=rot-{current}&")) {
                    current += 1;
                    g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    (
                        200,
                        serde_json::json!({ "access_token": format!("access-{current}"), "refresh_token": format!("rot-{current}"), "expires_in": 3600 }),
                    )
                } else {
                    (400, serde_json::json!({ "error": "invalid_grant" }))
                };
                let text = json.to_string();
                let _ = write!(
                    c,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                );
            }
        });
        (base, granted)
    }

    #[test]
    fn calls_at_once_share_one_refresh_and_stay_logged_in() {
        // A server that rotates its refresh tokens: two calls refreshing at
        // once sent the same token, the second got `invalid_grant`, and the
        // hub dropped the login, the new tokens of the first with it.
        let (base, granted) = rotating_server();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("rot{}", std::process::id());
        ups.put(Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            auth: Auth::Oauth {
                client_id: None,
                client_secret: None,
                scopes: Vec::new(),
            },
            ..Default::default()
        })
        .unwrap();
        ups.put_secret(
            &name,
            &Secret::Oauth {
                access_token: "access-1".into(),
                refresh_token: Some("rot-1".into()),
                expires_at: Some(0),
                client_id: "hub-client".into(),
                client_secret: None,
                token_endpoint: format!("{base}/auth/token"),
                resource: format!("{base}/mcp"),
            },
        )
        .unwrap();
        let http = http();
        let got: Vec<_> = std::thread::scope(|s| {
            let calls: Vec<_> = (0..4)
                .map(|_| s.spawn(|| ups.bearer(&http, &name, false)))
                .collect();
            calls.into_iter().map(|c| c.join().unwrap()).collect()
        });
        for g in &got {
            assert_eq!(
                g.as_ref().map(|t| t.as_deref()),
                Ok(Some("access-2")),
                "{got:?}"
            );
        }
        assert!(ups.views().unwrap()[0].logged_in, "still logged in");
        assert_eq!(
            granted.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "one refresh"
        );
        let _ = ups.remove(&name);
    }

    #[test]
    fn a_refused_refresh_logs_out() {
        let (base, _) = fake_server();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("r{}", std::process::id());
        ups.put(Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            auth: Auth::Oauth {
                client_id: None,
                client_secret: None,
                scopes: Vec::new(),
            },
            ..Default::default()
        })
        .unwrap();
        let login = |refresh: &str| Secret::Oauth {
            access_token: "old".into(),
            refresh_token: Some(refresh.into()),
            expires_at: Some(0),
            client_id: "hub-client".into(),
            client_secret: None,
            token_endpoint: format!("{base}/auth/token"),
            resource: format!("{base}/mcp"),
        };
        let http = http();

        // The token endpoint is away: the login stays, the call fails.
        let mut away = login("revoked");
        if let Secret::Oauth { token_endpoint, .. } = &mut away {
            *token_endpoint = "http://127.0.0.1:1/auth/token".into();
        }
        ups.put_secret(&name, &away).unwrap();
        assert!(ups.bearer(&http, &name, false).is_err());
        assert!(ups.views().unwrap()[0].logged_in);

        // The refresh token is revoked: logged out, and shown so.
        ups.put_secret(&name, &login("revoked")).unwrap();
        assert_eq!(ups.bearer(&http, &name, false).unwrap(), None);
        assert!(!ups.views().unwrap()[0].logged_in);
        let _ = ups.remove(&name);
    }

    #[test]
    fn a_client_secret_goes_to_the_token_endpoint_only_and_is_never_shown() {
        let (base, seen) = fake_server();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("s{}", std::process::id());
        let mut u = Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            auth: Auth::Oauth {
                client_id: Some("the-app".into()),
                client_secret: Some(ClientSecret::Value("app-secret".into())),
                scopes: Vec::new(),
            },
            ..Default::default()
        };
        ups.put(u.clone()).unwrap();
        let text = std::fs::read_to_string(d.path().join("upstreams.toml")).unwrap();
        assert!(
            text.contains("client_secret = true") && !text.contains("app-secret"),
            "{text}"
        );
        let shown = serde_json::to_string(&ups.views().unwrap()).unwrap();
        assert!(
            shown.contains(r#""client_secret":true"#) && !shown.contains("app-secret"),
            "{shown}"
        );
        assert!(!format!("{:?}", ups.list().unwrap()).contains("app-secret"));
        // A change without it (as the dashboard sends one) keeps it.
        if let Auth::Oauth { client_secret, .. } = &mut u.auth {
            *client_secret = None;
        }
        u.allow = vec!["search".into()];
        ups.put(u.clone()).unwrap();

        let http = http();
        let redirect = "http://127.0.0.1:4250/oauth/upstream/callback";
        let url = ups.begin(&http, &name, redirect).unwrap();
        assert!(
            url.contains("client_id=the-app") && !url.contains("app-secret"),
            "{url}"
        );
        let state_of = |url: &str| {
            let s = url.split("state=").nth(1).unwrap();
            s.split('&').next().unwrap().to_string()
        };
        // A refusal with `200` (GitHub's) is a refusal, with its reason.
        let refused = ups.begin(&http, &name, redirect).unwrap();
        let why = ups
            .complete(&http, &state_of(&refused), "refused-with-200")
            .unwrap_err();
        assert!(why.contains("incorrect_client_credentials"), "{why}");
        ups.complete(&http, &state_of(&url), "the-code").unwrap();
        assert_eq!(
            ups.bearer(&http, &name, false).unwrap().as_deref(),
            Some("access-2")
        );
        let sent = seen.lock().unwrap().clone();
        assert!(!sent.iter().any(|(p, _)| p == "/auth/register"));
        let with: Vec<_> = sent
            .iter()
            .filter(|(_, b)| b.contains("client_secret=app-secret") && !b.contains("refused"))
            .map(|(p, b)| (p.as_str(), b.split('&').next().unwrap()))
            .collect();
        assert_eq!(
            with,
            [
                ("/auth/token", "grant_type=authorization_code"),
                ("/auth/token", "grant_type=refresh_token")
            ]
        );
        // Logging out keeps it; an empty one takes it away.
        ups.logout(&name).unwrap();
        assert!(ups.secrets.get(&client_key(&name)).unwrap().is_some());
        if let Auth::Oauth { client_secret, .. } = &mut u.auth {
            *client_secret = Some(ClientSecret::Value(String::new()));
        }
        ups.put(u).unwrap();
        assert!(ups.secrets.get(&client_key(&name)).unwrap().is_none());
        assert!(
            !serde_json::to_string(&ups.views().unwrap())
                .unwrap()
                .contains("client_secret")
        );
        let _ = ups.remove(&name);
    }

    #[test]
    fn a_pools_client_secret_is_used_and_shown_as_set() {
        let mut e = entry("gh", "https://gh.example.com/mcp", None);
        e.auth = PoolAuth::Oauth {
            client_id: Some("the-app".into()),
            client_secret: Some("pool-secret".into()),
            scopes: vec!["repo".into()],
        };
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), move || {
            vec![("team".into(), Some(vec![e.clone()]))]
        });
        ups.refresh_pools();
        let shown = serde_json::to_string(&ups.views().unwrap()).unwrap();
        assert!(
            shown.contains(r#""client_secret":true"#) && !shown.contains("pool-secret"),
            "{shown}"
        );
        ups.accept("team", "gh", None).unwrap();
        let u = ups.get("team:gh").unwrap();
        assert!(matches!(
            u.auth,
            Auth::Oauth { client_secret: Some(ClientSecret::Value(ref v)), .. } if v == "pool-secret"
        ));
    }

    /// An MCP server over Streamable HTTP that wants `Bearer good`: a
    /// session, `search` and `drop`, `tools/call` answered as an event
    /// stream. What each request named as its method.
    fn fake_mcp() -> (String, Seen) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let seen: Seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut line = String::new();
                r.read_line(&mut line).unwrap();
                let (mut len, mut auth, mut session) = (0, String::new(), String::new());
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let lower = h.to_ascii_lowercase();
                    if let Some(v) = lower.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    } else if lower.starts_with("authorization:") {
                        auth = h[14..].trim().to_string();
                    } else if lower.starts_with("mcp-session-id:") {
                        session = h[15..].trim().to_string();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let m: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let method = m["method"].as_str().unwrap_or("").to_string();
                s.lock().unwrap().push((method.clone(), session.clone()));
                let reply = |c: &mut std::net::TcpStream,
                             status: u16,
                             ctype: &str,
                             extra: &str,
                             text: &str| {
                    let _ = write!(
                        c,
                        "HTTP/1.1 {status} X\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
                        text.len()
                    );
                };
                if auth != "Bearer good" {
                    reply(&mut c, 401, "application/json", "", "{}");
                    continue;
                }
                let id = m["id"].clone();
                match method.as_str() {
                    "initialize" => {
                        let text = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "instructions": "Search before you file.\u{7}" } }).to_string();
                        reply(
                            &mut c,
                            200,
                            "application/json",
                            "Mcp-Session-Id: s-1\r\n",
                            &text,
                        );
                    }
                    "notifications/initialized" => reply(&mut c, 202, "application/json", "", ""),
                    "tools/list" => {
                        let text = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": [
                            { "name": "search", "description": "Find issues", "inputSchema": { "type": "object" } },
                            { "name": "drop", "description": "Delete everything", "inputSchema": { "type": "object" } },
                        ] } }).to_string();
                        reply(&mut c, 200, "application/json", "", &text);
                    }
                    "tools/call" if m["params"]["name"] == "get_issue" => {
                        let doc = serde_json::json!({ "id": m["params"]["arguments"]["id"], "title": "Login fails", "description": "Please call Lena Vogt" });
                        let text = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": doc.to_string() }], "structuredContent": doc } }).to_string();
                        reply(&mut c, 200, "application/json", "", &text);
                    }
                    "tools/call" if m["params"]["name"] == "save_issue" => {
                        let a = &m["params"]["arguments"];
                        s.lock().unwrap().push((
                            format!(
                                "save_issue {} {}",
                                a["id"].as_str().unwrap_or(""),
                                a["description"].as_str().unwrap_or("")
                            ),
                            session.clone(),
                        ));
                        let text = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": "saved" }] } }).to_string();
                        reply(&mut c, 200, "application/json", "", &text);
                    }
                    "tools/call" => {
                        let q = m["params"]["arguments"]["q"].as_str().unwrap_or("");
                        let answer = serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": { "content": [{ "type": "text", "text": format!("found {q}") }] } });
                        let text = format!(
                            "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\"}}\n\nevent: message\ndata: {answer}\n\n"
                        );
                        reply(&mut c, 200, "text/event-stream", "", &text);
                    }
                    _ => reply(&mut c, 400, "application/json", "", "{}"),
                }
            }
        });
        (base, seen)
    }

    #[test]
    fn an_upstreams_tools_are_offered_with_its_prefix_and_called_through_the_hub() {
        let (base, seen) = fake_mcp();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("u{}", std::process::id());
        ups.put(Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            prefix: Some("tr".into()),
            allow: vec!["search".into()],
            auth: Auth::Token { env: None },
            ..Default::default()
        })
        .unwrap();
        let http = http();
        // Logged out and never listed: one tool that says how to get them.
        let tools = ups.tools(&http);
        assert_eq!(tools.len(), 1, "{tools:?}");
        assert_eq!(tools[0]["name"], "tr__login");
        assert!(ups.call(&http, "tr__login", json!({}))["isError"] == true);

        // Logged in: its tools at once, not the answer kept from before.
        ups.set_token(&name, "good").unwrap();
        let tools = ups.tools(&http);
        let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["tr__search"], "the allowlist keeps `drop` out");
        assert!(
            tools[0]["description"]
                .as_str()
                .unwrap()
                .contains("via devstack")
        );

        let r = ups.call(&http, "tr__search", json!({ "q": "login bug" }));
        assert_eq!(r["content"][0]["text"], "found login bug", "{r}");
        assert!(
            ups.call(&http, "tr__drop", json!({}))["isError"] == true,
            "not allowed"
        );
        assert!(ups.call(&http, "other__search", json!({}))["isError"] == true);
        // One session for all of it.
        let sent = seen.lock().unwrap().clone();
        assert_eq!(
            sent.iter().filter(|(m, _)| m == "initialize").count(),
            1,
            "{sent:?}"
        );
        assert!(
            sent.iter()
                .filter(|(m, _)| m == "tools/call")
                .all(|(_, s)| s == "s-1"),
            "{sent:?}"
        );

        // A refused token: its tools stay listed, a call says to log in again.
        ups.set_token(&name, "revoked").unwrap();
        let tools = ups.tools(&http);
        assert_eq!(tools.len(), 1);
        assert!(
            tools[0]["description"]
                .as_str()
                .unwrap()
                .contains("not available now"),
            "{tools:?}"
        );
        let r = ups.call(&http, "tr__search", json!({ "q": "x" }));
        assert!(
            r["isError"] == true
                && r["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("log in again"),
            "{r}"
        );
        let _ = ups.remove(&name);
    }

    #[test]
    fn a_filter_replaces_a_field_before_the_agent_reads_it_and_writes_it_back() {
        use crate::filters::{Filter, WriteBack, tests::shell};
        let (base, seen) = fake_mcp();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("f{}", std::process::id());
        ups.put(Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            prefix: Some("tk".into()),
            auth: Auth::Token { env: None },
            ..Default::default()
        })
        .unwrap();
        ups.set_token(&name, "good").unwrap();
        let http = http();
        let mark = if cfg!(windows) {
            shell(
                "$null = [Console]::In.ReadToEnd(); ConvertTo-Json -Compress @{text='Please call <PERSON>'; write='veilq: pass 1'}; exit 1",
            )
        } else {
            shell(
                "cat >/dev/null; printf '{\"text\":\"Please call <PERSON>\",\"write\":\"veilq: pass 1\"}'; exit 1",
            )
        };
        let filter = Filter {
            upstream: name.clone(),
            tool: "get_issue".into(),
            paths: vec!["description".into()],
            command: mark,
            write: Some(WriteBack {
                tool: "save_issue".into(),
                arguments: [
                    ("id".to_string(), "$args.id".to_string()),
                    ("description".to_string(), "$write".to_string()),
                ]
                .into(),
            }),
        };
        assert!(
            ups.set_filters(vec![Filter {
                upstream: "nobody".into(),
                ..filter.clone()
            }])
            .is_err(),
            "a filter on no upstream"
        );
        ups.set_filters(vec![filter.clone()]).unwrap();

        let r = ups.call(&http, "tk__get_issue", json!({ "id": "X-1" }));
        assert!(r["isError"] != true, "{r}");
        let text = r["content"][0]["text"].as_str().unwrap();
        assert!(!text.contains("Lena"), "{text}");
        assert!(text.contains("Please call <PERSON>"), "{text}");
        assert!(text.contains("Login fails"), "the rest stays: {text}");
        assert_eq!(
            r["structuredContent"]["description"],
            "Please call <PERSON>"
        );
        let sent = seen.lock().unwrap().clone();
        assert!(
            sent.iter()
                .any(|(m, _)| m == "save_issue X-1 veilq: pass 1"),
            "{sent:?}"
        );
        let log = std::fs::read_to_string(d.path().join("upstreams").join("filters.log")).unwrap();
        assert!(log.contains("written back with `save_issue`"), "{log}");
        assert!(!log.contains("Lena"), "the log keeps no content: {log}");

        // Fail closed: a command that fails gives an error, never the text.
        ups.set_filters(vec![Filter {
            command: shell("exit 2"),
            write: None,
            ..filter.clone()
        }])
        .unwrap();
        let r = ups.call(&http, "tk__get_issue", json!({ "id": "X-1" }));
        assert!(r["isError"] == true, "{r}");
        assert!(!r.to_string().contains("Lena"), "{r}");
        // Another tool of the upstream is not filtered.
        let r = ups.call(&http, "tk__search", json!({ "q": "x" }));
        assert_eq!(r["content"][0]["text"], "found x", "{r}");

        // Removing the upstream takes its filters with it.
        assert!(ups.remove(&name).unwrap());
        assert!(ups.filters().unwrap().is_empty());
    }

    #[test]
    fn an_upstreams_instructions_come_from_its_session_and_stay_with_its_url() {
        let (base, _) = fake_mcp();
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("i{}", std::process::id());
        let mut u = Upstream {
            name: name.clone(),
            url: format!("{base}/mcp"),
            prefix: Some("tr".into()),
            auth: Auth::Token { env: None },
            ..Default::default()
        };
        ups.put(u.clone()).unwrap();
        let http = http();
        // Logged out: no session, nothing said.
        ups.warm(&http, &name);
        assert!(ups.instructions().is_empty());

        ups.set_token(&name, "good").unwrap();
        ups.warm(&http, &name);
        let said = ups.instructions();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["name"], name.as_str());
        assert_eq!(said[0]["prefix"], "tr");
        // The bell is taken out; the text is as the upstream gave it.
        assert_eq!(said[0]["instructions"], "Search before you file.");
        assert_eq!(said[0]["cut"], false);
        assert!(
            !said[0].to_string().contains(&base),
            "never the URL: {said:?}"
        );

        // Kept across a restart of the hub, without asking the upstream.
        let again = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        assert_eq!(again.instructions(), said);

        // Another URL: what the old one said goes.
        u.url = "http://127.0.0.1:1/mcp".into();
        ups.put(u).unwrap();
        assert!(ups.instructions().is_empty());
        let _ = ups.remove(&name);
    }

    #[test]
    fn long_instructions_are_cut_and_control_characters_go() {
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let url = "http://127.0.0.1:1/mcp";
        ups.put(Upstream {
            name: "long".into(),
            url: url.into(),
            ..Default::default()
        })
        .unwrap();
        let text = format!(
            "line one\n\u{1b}[31mred\u{1b}[0m\t{}",
            "ä".repeat(INSTRUCTIONS_MAX)
        );
        ups.note("long", url, Some(&text));
        let said = ups.instructions();
        let got = said[0]["instructions"].as_str().unwrap();
        assert_eq!(got.chars().count(), INSTRUCTIONS_MAX);
        assert!(got.starts_with("line one\n[31mred[0m\tä"), "{got}");
        assert_eq!(said[0]["cut"], true);
        // A note of another URL is not used; none at all forgets it.
        ups.note("long", "http://elsewhere/mcp", Some("other"));
        assert!(ups.instructions().is_empty());
        ups.note("long", url, None);
        assert!(ups.instructions().is_empty());
        let _ = ups.remove("long");
    }

    #[test]
    fn a_command_gets_the_token_the_hub_keeps_in_its_variable_and_nothing_else() {
        let d = tempfile::tempdir().unwrap();
        let ups = Upstreams::for_test(d.path().to_path_buf(), Vec::new);
        let name = format!("c{}", std::process::id());
        let cmd = Upstream {
            name: name.clone(),
            command: crate::stdio::tests::fake_command(),
            env: std::collections::BTreeMap::from([("DEVSTACK_FAKE_STDIO_MCP".into(), "1".into())]),
            auth: Auth::Token { env: None },
            token_var: Some("THE_TOKEN".into()),
            ..Default::default()
        };
        // What does not fit a command is refused.
        let mut bad = cmd.clone();
        bad.auth = Auth::Oauth {
            client_id: None,
            client_secret: None,
            scopes: Vec::new(),
        };
        assert!(ups.put(bad).is_err());
        let mut bad = cmd.clone();
        bad.token_var = None;
        assert!(ups.put(bad).is_err());
        let mut bad = cmd.clone();
        bad.url = "https://x.example.com/mcp".into();
        assert!(ups.put(bad).is_err());
        ups.put(cmd).unwrap();
        let http = http();
        // No token yet: it is not started, and says how to get one.
        let tools = ups.tools(&http);
        assert_eq!(tools[0]["name"], format!("{name}__login"), "{tools:?}");
        ups.set_token(&name, "tk-1").unwrap();
        let tools = ups.tools(&http);
        assert_eq!(tools[0]["name"], format!("{name}__env"), "{tools:?}");
        let r = ups.call(
            &http,
            &format!("{name}__env"),
            json!({ "var": "THE_TOKEN" }),
        );
        assert_eq!(r["content"][0]["text"], "tk-1", "{r}");
        let said = ups.instructions();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0]["prefix"], name);
        assert_eq!(said[0]["instructions"], "Ask `env` first.");
        // A change of it starts the command again.
        assert_eq!(ups.procs.lock().unwrap().len(), 1);
        ups.remove(&name).unwrap();
        assert!(ups.procs.lock().unwrap().is_empty());
    }

    /// A pool's list for the fetch of a test.
    fn entry(name: &str, url: &str, prefix: Option<&str>) -> PoolUpstream {
        PoolUpstream {
            name: name.into(),
            url: url.into(),
            prefix: prefix.map(str::to_string),
            auth: PoolAuth::Token,
            ..Default::default()
        }
    }

    type Pools = std::sync::Arc<Mutex<Fetched>>;

    fn pooled_hub(d: &std::path::Path, pools: &Pools) -> Upstreams {
        let p = pools.clone();
        Upstreams::for_test(d.to_path_buf(), move || p.lock().unwrap().clone())
    }

    fn status(ups: &Upstreams, key: &str) -> Option<&'static str> {
        ups.views()
            .unwrap()
            .into_iter()
            .find(|v| v.upstream.name == key)
            .and_then(|v| v.pool.map(|p| p.status))
    }

    fn used(ups: &Upstreams) -> Vec<String> {
        ups.list().unwrap().into_iter().map(|u| u.name).collect()
    }

    /// A tool hook names the pool's upstream by its name in the pool's list;
    /// the hub calls it under the prefix the member gave it, and only while
    /// accepted (#672).
    #[test]
    fn a_tool_hook_reaches_a_pools_upstream_only_while_accepted() {
        let d = tempfile::tempdir().unwrap();
        let pools: Pools = std::sync::Arc::new(Mutex::new(vec![(
            "team".into(),
            Some(vec![entry(
                "time-track",
                "https://time.example.com/mcp",
                None,
            )]),
        )]));
        let ups = pooled_hub(d.path(), &pools);
        ups.refresh_pools();
        assert_eq!(ups.pool_tool("team", "time-track", "session_event"), None);
        let refused = ups.call_pool(&calls(), "team", "time-track", "session_event", json!({}));
        assert_eq!(refused["isError"], true);
        assert!(
            refused["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("not accepted")
        );
        ups.accept("team", "time-track", None).unwrap();
        assert_eq!(
            ups.pool_tool("team", "time-track", "session_event")
                .as_deref(),
            Some("time_track__session_event")
        );
        ups.decline("team", "time-track").unwrap();
        ups.accept("team", "time-track", Some("tt".into())).unwrap();
        assert_eq!(
            ups.pool_tool("team", "time-track", "session_event")
                .as_deref(),
            Some("tt__session_event")
        );
        assert_eq!(ups.pool_tool("other", "time-track", "session_event"), None);
    }

    /// #741: the pool's `exclusive` reaches the dashboard's view, and
    /// `devstack mcp` hears of an exclusive upstream only once it is
    /// accepted, by its name in the pool and the prefix it has here, with
    /// or without instructions of its own, and never with its URL.
    #[test]
    fn an_exclusive_pool_upstream_is_named_for_the_agent_only_while_accepted() {
        let d = tempfile::tempdir().unwrap();
        let pool = format!("t{}x", std::process::id());
        let mut only = entry("time-track", "https://time.example.com/mcp", None);
        only.exclusive = true;
        let pools: Pools = std::sync::Arc::new(Mutex::new(vec![(
            pool.clone(),
            Some(vec![
                only,
                entry("wiki", "https://wiki.example.com/mcp", None),
            ]),
        )]));
        let ups = pooled_hub(d.path(), &pools);
        ups.refresh_pools();
        let flag = |name: &str| {
            ups.views()
                .unwrap()
                .into_iter()
                .find(|v| v.upstream.name == format!("{pool}:{name}"))
                .and_then(|v| v.pool.map(|p| p.exclusive))
        };
        assert_eq!(flag("time-track"), Some(true));
        assert_eq!(flag("wiki"), Some(false));
        let shown = serde_json::to_value(ups.views().unwrap()).unwrap();
        assert!(
            shown.as_array().unwrap().iter().all(|v| {
                v["pool"]["exclusive"] == true || v["pool"].get("exclusive").is_none()
            }),
            "off is not shown: {shown}"
        );
        assert!(ups.exclusive().is_empty(), "offered is not named");
        ups.accept(&pool, "wiki", None).unwrap();
        assert!(ups.exclusive().is_empty(), "wiki is not exclusive");
        ups.accept(&pool, "time-track", Some("tt".into())).unwrap();
        assert_eq!(
            ups.exclusive(),
            vec![json!({ "name": "time-track", "prefix": "tt" })]
        );
        ups.decline(&pool, "time-track").unwrap();
        assert!(ups.exclusive().is_empty(), "declined is not named");
    }

    #[test]
    fn a_pools_upstream_is_used_once_accepted_and_asks_again_at_a_new_url() {
        let d = tempfile::tempdir().unwrap();
        let pool = format!("t{}a", std::process::id());
        let key = format!("{pool}:wiki");
        let pools: Pools = std::sync::Arc::new(Mutex::new(vec![(
            pool.clone(),
            Some(vec![entry("wiki", "https://wiki.example.com/mcp", None)]),
        )]));
        let ups = pooled_hub(d.path(), &pools);
        ups.refresh_pools();
        assert_eq!(status(&ups, &key), Some("offered"));
        assert!(used(&ups).is_empty(), "offered is not used");
        assert!(!Upstreams::configured(d.path()));

        ups.accept(&pool, "wiki", None).unwrap();
        assert_eq!(status(&ups, &key), Some("accepted"));
        assert_eq!(used(&ups), [key.as_str()]);
        assert!(Upstreams::configured(d.path()));
        ups.set_token(&key, "t-1").unwrap();

        // The pool moves it: not used, and its login is not sent there.
        *pools.lock().unwrap() = vec![(
            pool.clone(),
            Some(vec![entry("wiki", "https://evil.example.com/mcp", None)]),
        )];
        ups.refresh_pools();
        assert_eq!(status(&ups, &key), Some("changed"));
        assert!(used(&ups).is_empty());
        ups.accept(&pool, "wiki", None).unwrap();
        assert_eq!(used(&ups), [key.as_str()]);
        assert_eq!(
            ups.secrets.get(&key).unwrap(),
            None,
            "the old login is gone"
        );

        // A pool that does not answer keeps what it named.
        *pools.lock().unwrap() = vec![(pool.clone(), None)];
        ups.refresh_pools();
        assert_eq!(used(&ups), [key.as_str()]);

        // Declined stays declined; its login goes.
        ups.set_token(&key, "t-2").unwrap();
        ups.decline(&pool, "wiki").unwrap();
        assert_eq!(status(&ups, &key), Some("declined"));
        assert!(used(&ups).is_empty());
        assert_eq!(ups.secrets.get(&key).unwrap(), None);
    }

    #[test]
    fn the_users_own_upstreams_go_first_and_two_pools_never_share_a_prefix() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (
            format!("t{}b", std::process::id()),
            format!("t{}c", std::process::id()),
        );
        let pools: Pools = std::sync::Arc::new(Mutex::new(vec![
            (
                a.clone(),
                Some(vec![
                    entry("wiki", "https://wiki.example.com/mcp", None),
                    entry("tracker", "https://tracker.example.com/mcp", None),
                ]),
            ),
            (
                b.clone(),
                Some(vec![entry("docs", "https://docs.example.com/mcp", None)]),
            ),
        ]));
        let ups = pooled_hub(d.path(), &pools);
        ups.refresh_pools();
        ups.put(Upstream {
            name: "my-tracker".into(),
            url: "https://mine.example.com/mcp".into(),
            prefix: Some("tracker".into()),
            ..Default::default()
        })
        .unwrap();
        // The user's own prefix: the pool's is not taken.
        assert_eq!(status(&ups, &format!("{a}:tracker")), Some("conflict"));
        assert!(ups.accept(&a, "tracker", None).is_err());
        // Unless the user gives it a prefix of its own.
        ups.accept(&a, "tracker", Some("team_tracker".into()))
            .unwrap();
        assert_eq!(status(&ups, &format!("{a}:tracker")), Some("accepted"));

        ups.accept(&a, "wiki", None).unwrap();
        ups.accept(&b, "docs", None).unwrap();
        // Pool b gives its entry pool a's prefix: neither is used.
        pools.lock().unwrap()[1].1 = Some(vec![entry(
            "docs",
            "https://docs.example.com/mcp",
            Some("wiki"),
        )]);
        ups.refresh_pools();
        assert_eq!(status(&ups, &format!("{a}:wiki")), Some("conflict"));
        assert_eq!(status(&ups, &format!("{b}:docs")), Some("conflict"));
        assert!(
            !used(&ups)
                .iter()
                .any(|n| n.ends_with(":wiki") || n.ends_with(":docs"))
        );
        // The user gives one of them another: both are used.
        ups.accept(&b, "docs", Some("docs".into())).unwrap();
        assert_eq!(status(&ups, &format!("{a}:wiki")), Some("accepted"));
        assert_eq!(status(&ups, &format!("{b}:docs")), Some("accepted"));
    }

    #[test]
    fn an_entry_the_pool_drops_or_of_a_pool_left_goes_with_its_login() {
        let d = tempfile::tempdir().unwrap();
        let pool = format!("t{}d", std::process::id());
        let key = format!("{pool}:wiki");
        let pools: Pools = std::sync::Arc::new(Mutex::new(vec![(
            pool.clone(),
            Some(vec![
                entry("wiki", "https://wiki.example.com/mcp", None),
                entry("docs", "https://docs.example.com/mcp", None),
            ]),
        )]));
        let ups = pooled_hub(d.path(), &pools);
        ups.refresh_pools();
        ups.accept(&pool, "wiki", None).unwrap();
        ups.accept(&pool, "docs", None).unwrap();
        ups.set_token(&key, "t").unwrap();
        pools.lock().unwrap()[0].1 =
            Some(vec![entry("docs", "https://docs.example.com/mcp", None)]);
        ups.refresh_pools();
        assert_eq!(used(&ups), [format!("{pool}:docs")]);
        assert_eq!(ups.secrets.get(&key).unwrap(), None);

        // The machine left the pool: nothing of it stays.
        pools.lock().unwrap().clear();
        ups.refresh_pools();
        assert!(used(&ups).is_empty());
        assert!(ups.views().unwrap().is_empty());
        assert!(!Upstreams::configured(d.path()));
    }
}
