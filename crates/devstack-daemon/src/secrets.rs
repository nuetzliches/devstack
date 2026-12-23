//! Secret references of a service's `env`, resolved when it starts
//! (ADR-0121). A value goes into the process's environment only: never into
//! a file, the journal, a log, a view or the MCP. What the daemon keeps is
//! whether each reference resolved, and from which provider.
//!
//! Providers:
//! - `keychain`: the OS's keychain, account `secret:<path>` under the
//!   service `devstack` (beside the hub's `upstream:<name>`, ADR-0069). A
//!   Linux machine without a Secret Service keeps them in a file only the
//!   user may read, `secrets.json` in devstack's profile directory. A
//!   secret there is bound to the projects that may use it (#653): the item
//!   holds the value and its binding together ([`Scope`]), so who could
//!   change the binding could read the value anyway, and a stack file of
//!   another repository does not get it.
//! - `env`: `DEVSTACK_SECRET_<PATH>` (upper case, every other character as
//!   `_`) of the environment the daemon started with. The daemon takes them
//!   out of its own environment at once ([`take_env_secrets`]), so no child
//!   inherits one and no `${VAR}` reads one.
//! - `exec:<name>`: the helper `devstack-secret-<name> get` on `PATH`, JSON
//!   `{"refs": [...], "project": "..."}` on stdin, `{"values": {...},
//!   "errors": {...}}` on stdout; a nonzero exit is the provider down.

use crate::keychain;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// The keychain's service name, the hub's too (ADR-0069).
const SERVICE: &str = "devstack";
/// How long an `exec:` helper may take for all of a start's references.
const HELPER_TIMEOUT: Duration = Duration::from_secs(10);
/// The prefix of the `env` provider's variables.
const ENV_PREFIX: &str = "DEVSTACK_SECRET_";
/// What a helper's own words may take in a failure (#ADR-0121 review): a
/// line, no control characters.
const HELPER_TEXT_MAX: usize = 160;
/// The longest secret the Windows Credential Manager keeps (2560 bytes of
/// UTF-16).
const WINDOWS_MAX_CHARS: usize = 1280;

/// The provider a reference without one uses.
pub const DEFAULT_PROVIDER: &str = "keychain";

/// One reference a start needs: the variable, the secret's path, its
/// provider (the stack's default filled in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wanted {
    pub var: String,
    pub path: String,
    pub provider: String,
}

/// The project a start resolves its secrets for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// What a keychain secret is bound to ([`project_of`]).
    pub key: String,
    /// What an `exec:` helper is told: the repository's origin without
    /// credentials, or the stack's name.
    pub helper: String,
}

impl Project {
    /// The project for `wanted`: `key` and `helper` asked only of the
    /// providers that use them (the keychain the key, an `exec:` helper its
    /// project), empty otherwise: each is a git call.
    pub fn for_wanted(
        wanted: &[Wanted],
        key: impl FnOnce() -> String,
        helper: impl FnOnce() -> String,
    ) -> Self {
        let uses = |f: &dyn Fn(&str) -> bool| wanted.iter().any(|w| f(&w.provider));
        Project {
            key: if uses(&|p| p == "keychain") {
                key()
            } else {
                String::new()
            },
            helper: if uses(&|p| p.starts_with("exec:")) {
                helper()
            } else {
                String::new()
            },
        }
    }
}

/// Why a reference did not resolve: its message names the variable, the
/// path and the provider, never a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    /// The secret is there, but not for this project (#653).
    pub refused: bool,
    pub message: String,
}

/// What a start's references resolved to.
#[derive(Debug, Default)]
pub struct Resolved {
    /// The values, by variable.
    pub values: BTreeMap<String, String>,
    /// Each reference that did not resolve, by variable.
    pub failed: BTreeMap<String, Failed>,
}

impl Resolved {
    /// Every failure in one line, `None` when all resolved.
    pub fn error(&self) -> Option<String> {
        (!self.failed.is_empty()).then(|| {
            self.failed
                .values()
                .map(|f| f.message.as_str())
                .collect::<Vec<_>>()
                .join("; ")
        })
    }
}

/// Why a provider gave no value for one path.
enum Fail {
    Missing(String),
    Refused(String),
}

impl From<String> for Fail {
    fn from(e: String) -> Self {
        Fail::Missing(e)
    }
}

/// The values of `wanted` for `project`.
pub fn resolve(wanted: &[Wanted], project: &Project) -> Resolved {
    resolve_with(wanted, project, env_secrets(), &|path| keychain_get(path))
}

fn resolve_with(
    wanted: &[Wanted],
    project: &Project,
    env: &BTreeMap<String, String>,
    keychain: &dyn Fn(&str) -> Result<String, String>,
) -> Resolved {
    let mut r = Resolved::default();
    let mut by_provider: BTreeMap<&str, Vec<&Wanted>> = BTreeMap::new();
    for w in wanted {
        by_provider.entry(&w.provider).or_default().push(w);
    }
    for (provider, ws) in by_provider {
        let got: BTreeMap<String, Result<String, Fail>> = match provider {
            "keychain" => ws
                .iter()
                .map(|w| {
                    let v = keychain(&w.path)
                        .map_err(Fail::Missing)
                        .and_then(|item| allowed(&item, &w.path, &project.key));
                    (w.path.clone(), v)
                })
                .collect(),
            "env" => ws
                .iter()
                .map(|w| (w.path.clone(), env_get(env, &w.path).map_err(Fail::from)))
                .collect(),
            p => match p.strip_prefix("exec:") {
                Some(name) => {
                    let paths: Vec<&str> = ws.iter().map(|w| w.path.as_str()).collect();
                    match helper_get(name, &paths, &project.helper) {
                        Ok(m) => m
                            .into_iter()
                            .map(|(k, v)| (k, v.map_err(Fail::from)))
                            .collect(),
                        Err(e) => paths
                            .iter()
                            .map(|p| (p.to_string(), Err(Fail::Missing(e.clone()))))
                            .collect(),
                    }
                }
                None => ws
                    .iter()
                    .map(|w| {
                        (
                            w.path.clone(),
                            Err(Fail::Missing(format!("unknown provider `{p}`"))),
                        )
                    })
                    .collect(),
            },
        };
        for w in ws {
            let (refused, why) = match got.get(&w.path) {
                Some(Ok(v)) => {
                    r.values.insert(w.var.clone(), v.clone());
                    continue;
                }
                Some(Err(Fail::Missing(e))) => (false, e.clone()),
                Some(Err(Fail::Refused(e))) => (true, e.clone()),
                None => (false, "the provider did not answer for it".to_string()),
            };
            r.failed.insert(
                w.var.clone(),
                Failed {
                    refused,
                    message: format!("`{}`: secret `{}` ({provider}): {why}", w.var, w.path),
                },
            );
        }
    }
    r
}

// ------------------------------------------------------------------ projects

/// The project of the directory `dir` (#653): its repository's `origin` as
/// [`origin_key`] compares it, else the path of the repository's main
/// working tree, so every worktree and lane of a repository is one project;
/// a directory outside git is its own path.
pub fn project_of(dir: &Path) -> String {
    if let Some(key) = git_out(dir, &["remote", "get-url", "origin"])
        .as_deref()
        .and_then(origin_key)
    {
        return key;
    }
    let main = git_out(
        dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .map(PathBuf::from)
    .map(|common| match common.file_name() {
        Some(n) if n == ".git" => common.parent().map_or(common.clone(), Path::to_path_buf),
        _ => common,
    })
    .unwrap_or_else(|| std::path::absolute(dir).unwrap_or_else(|_| dir.to_path_buf()));
    path_key(&main)
}

/// Whether `dir` is inside a git repository.
pub fn in_repository(dir: &Path) -> bool {
    git_out(dir, &["rev-parse", "--git-dir"]).is_some()
}

/// A project named on the command line (`devstack secret set --for`): a
/// directory is the project of its repository, anything else an origin
/// (`https://host/owner/name`, `git@host:owner/name.git`, `host/owner/name`).
/// `owner/name` without its host is refused with what was likely meant: it
/// would bind to a project no repository is.
pub fn project_arg(arg: &str) -> Result<String, String> {
    let p = Path::new(arg);
    if p.is_dir() {
        return Ok(project_of(p));
    }
    origin_key(arg).ok_or_else(|| {
        let hint = match arg.trim().trim_matches('/').split_once('/') {
            Some((first, rest)) if !first.is_empty() && !rest.is_empty() => {
                format!(
                    " (no host: did you mean `github.com/{}`?)",
                    arg.trim().trim_matches('/')
                )
            }
            _ => String::new(),
        };
        format!(
            "`--for {arg}`: neither a directory nor an origin like `https://github.com/owner/name`{hint}"
        )
    })
}

/// An origin as projects compare it: `host/owner/name` in lower case, without
/// scheme, user, password, port and `.git`, so the HTTPS and the SSH URL of a
/// repository are one project. `None` for a local path.
pub fn origin_key(url: &str) -> Option<String> {
    let url = without_credentials(url.trim());
    let (host, path) = match url.split_once("://") {
        Some((scheme, _)) if scheme.eq_ignore_ascii_case("file") => return None,
        Some((_, rest)) => rest.split_once('/')?,
        None => {
            let b = url.as_bytes();
            let drive = b.len() > 1 && b[0].is_ascii_alphabetic() && b[1] == b':';
            if drive || url.starts_with(['/', '\\', '.', '~']) {
                return None;
            }
            // `git@host:owner/name.git`, or `host/owner/name` as typed. Typed,
            // the host has a dot (or is `localhost`): `owner/name` alone is
            // no origin (git never gives this form; an SSH alias has `:`).
            match url.split_once(':') {
                Some((h, p)) => (h.rsplit_once('@').map_or(h, |(_, h)| h), p),
                None => {
                    let (h, p) = url.split_once('/')?;
                    if !h.contains('.') && !h.eq_ignore_ascii_case("localhost") {
                        return None;
                    }
                    (h, p)
                }
            }
        }
    };
    let host = host.split(':').next().unwrap_or(host);
    let path = path.trim_matches('/');
    let path = path
        .strip_suffix(".git")
        .unwrap_or(path)
        .trim_end_matches('/');
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("{host}/{path}").to_ascii_lowercase())
}

/// A repository without an origin, by its main working tree's path.
fn path_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.trim_end_matches('/');
    if cfg!(windows) {
        format!("path:{}", s.to_lowercase())
    } else {
        format!("path:{s}")
    }
}

fn git_out(dir: &Path, args: &[&str]) -> Option<String> {
    let mut c = std::process::Command::new("git");
    c.arg("-C").arg(dir).args(args);
    devstack_compose::no_window(&mut c);
    devstack_compose::output_within(c, Duration::from_secs(3))
        .ok()
        .flatten()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `url` without what must not go to a helper: the user and password of
/// `https://user:token@host/…`, a query and a fragment.
pub fn without_credentials(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or(url);
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            if path.is_empty() && !rest.contains('/') {
                format!("{scheme}://{host}")
            } else {
                format!("{scheme}://{host}/{path}")
            }
        }
        // `git@host:owner/name.git` names a user, never a secret.
        None => url.to_string(),
    }
}

// ------------------------------------------------------------------ keychain

fn account(path: &str) -> String {
    format!("secret:{path}")
}

/// What a keychain item starts with since a secret is bound to projects
/// (#653). An item without it was set before, and is bound to none.
const ITEM_MARK: &str = "devstack-secret/1\n";

/// The projects a keychain secret is for (#653).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// Every project (`devstack secret set --any`).
    Any,
    /// These projects ([`project_of`], [`project_arg`]).
    For(Vec<String>),
}

/// A keychain item: the value and its binding, together.
#[derive(Serialize, Deserialize)]
struct Item {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    any: bool,
    #[serde(default, rename = "for", skip_serializing_if = "Vec::is_empty")]
    projects: Vec<String>,
    value: String,
}

fn encode(value: &str, scope: &Scope) -> String {
    let item = match scope {
        Scope::Any => Item {
            any: true,
            projects: Vec::new(),
            value: value.to_string(),
        },
        Scope::For(p) => Item {
            any: false,
            projects: p.clone(),
            value: value.to_string(),
        },
    };
    format!(
        "{ITEM_MARK}{}",
        serde_json::to_string(&item).expect("an item serializes")
    )
}

/// The item kept for a secret; `None` for one set before secrets were bound.
fn decode(stored: &str) -> Option<Item> {
    serde_json::from_str(stored.strip_prefix(ITEM_MARK)?).ok()
}

/// Whether a secret is for a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    NotSet,
    /// Set, and this project may use it.
    Allowed,
    /// Set, for other projects only.
    OtherProjects,
    /// Set before secrets were bound to projects: set it again.
    Unbound,
}

fn access(item: &Item, project: &str) -> Access {
    if item.any || item.projects.iter().any(|p| p == project) {
        Access::Allowed
    } else {
        Access::OtherProjects
    }
}

/// The value of the stored item `stored` if `project` may use it. A refusal
/// names this project, never the ones the secret is for.
fn allowed(stored: &str, path: &str, project: &str) -> Result<String, Fail> {
    let Some(item) = decode(stored) else {
        return Err(Fail::Refused(format!(
            "set before secrets were bound to projects: set it again with `devstack secret set {path}`, which binds it to this project"
        )));
    };
    match access(&item, project) {
        Access::Allowed => Ok(item.value),
        _ => Err(Fail::Refused(format!(
            "not bound to this project ({project}): set it again with `devstack secret set {path}`, with `--for` for each other project that may use it"
        ))),
    }
}

/// Whether the keychain holds the secret `path` for `project` (its value is
/// not read out).
pub fn keychain_access(path: &str, project: &str) -> Access {
    match keychain_get(path) {
        Err(_) => Access::NotSet,
        Ok(stored) => decode(&stored).map_or(Access::Unbound, |i| access(&i, project)),
    }
}

/// Whether this machine has a keychain that keeps a secret (Linux needs a
/// Secret Service; the others always have one). Asked once per process,
/// with a probe account of this process alone: two processes probing at
/// once must not fail each other's probe.
fn has_keychain() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        if !cfg!(target_os = "linux") {
            return true;
        }
        let probe = format!("secret-probe-{}", std::process::id());
        let Ok(e) = keychain::entry(SERVICE, &probe) else {
            return false;
        };
        let ok = e.set_password("probe").is_ok() && e.get_password().is_ok_and(|p| p == "probe");
        let _ = e.delete_credential();
        ok
    })
}

/// The file a machine without a keychain keeps secrets in: in devstack's
/// profile directory, never in a shared temporary one.
fn file() -> Result<PathBuf, String> {
    crate::token::profile_dir()
        .map(|d| d.join("secrets.json"))
        .ok_or_else(|| {
            "no keychain, and no profile directory (XDG_STATE_HOME or HOME) for a file only you may read".to_string()
        })
}

fn read_file() -> Result<BTreeMap<String, String>, String> {
    let path = file()?;
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write_file(all: &BTreeMap<String, String>) -> Result<PathBuf, String> {
    let path = file()?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(all).map_err(|e| e.to_string())?;
    devstack_node::pki::write_private(&path, &text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn keychain_get(path: &str) -> Result<String, String> {
    if !has_keychain() {
        return read_file()?
            .remove(&account(path))
            .ok_or_else(|| format!("not set (`devstack secret set {path}`)"));
    }
    let e = keychain::entry(SERVICE, &account(path)).map_err(|e| e.to_string())?;
    match e.get_password() {
        Ok(v) => Ok(v),
        Err(keychain::Error::NoEntry) => Err(format!("not set (`devstack secret set {path}`)")),
        Err(e) => Err(e.to_string()),
    }
}

/// Keep `value` as the secret `path`, for the projects of `scope` (a
/// binding before is replaced); says where it went (the keychain, or the
/// file of a Linux without one).
pub fn keychain_set(path: &str, value: &str, scope: &Scope) -> Result<String, String> {
    if matches!(scope, Scope::For(p) if p.is_empty()) {
        return Err("a secret is for at least one project".into());
    }
    let value = &encode(value, scope);
    if cfg!(windows) && value.encode_utf16().count() > WINDOWS_MAX_CHARS {
        return Err(format!(
            "the Windows Credential Manager keeps at most {WINDOWS_MAX_CHARS} characters, the projects it is for included; keep a longer secret with an `exec:` helper"
        ));
    }
    if !has_keychain() {
        let mut all = read_file()?;
        all.insert(account(path), value.to_string());
        let file = write_file(&all)?;
        return Ok(format!(
            "{} (no keychain here; readable by you only)",
            file.display()
        ));
    }
    keychain::entry(SERVICE, &account(path))
        .and_then(|e| e.set_password(value))
        .map_err(|e| e.to_string())?;
    Ok("this machine's keychain".into())
}

/// Forget the secret `path`; `false` when there was none.
pub fn keychain_remove(path: &str) -> Result<bool, String> {
    if !has_keychain() {
        let mut all = read_file()?;
        let had = all.remove(&account(path)).is_some();
        write_file(&all)?;
        return Ok(had);
    }
    let e = keychain::entry(SERVICE, &account(path)).map_err(|e| e.to_string())?;
    match e.delete_credential() {
        Ok(()) => Ok(true),
        Err(keychain::Error::NoEntry) => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

// ------------------------------------------------------------------ env

/// The variable the `env` provider reads for `path`. Paths that differ
/// only in `/ - . _` read the same variable.
pub fn env_name(path: &str) -> String {
    let mut n = String::from(ENV_PREFIX);
    for c in path.chars() {
        n.push(if c.is_ascii_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        });
    }
    n
}

/// Whether `name` is a variable of the `env` provider.
pub fn is_env_secret(name: &str) -> bool {
    name.to_ascii_uppercase().starts_with(ENV_PREFIX)
}

static ENV_SECRETS: OnceLock<BTreeMap<String, String>> = OnceLock::new();

/// Take the `env` provider's variables out of this process's environment
/// into a map of its own: no child inherits them, no `${VAR}` reads them.
/// The daemon calls it first thing, before it starts a thread.
pub fn take_env_secrets() {
    let taken: BTreeMap<String, String> =
        std::env::vars().filter(|(k, _)| is_env_secret(k)).collect();
    for k in taken.keys() {
        // SAFETY: called by `serve` before the daemon starts any thread, so
        // nothing reads the environment at the same time.
        unsafe { std::env::remove_var(k) };
    }
    let _ = ENV_SECRETS.set(taken);
}

fn env_secrets() -> &'static BTreeMap<String, String> {
    ENV_SECRETS.get_or_init(BTreeMap::new)
}

fn env_get(env: &BTreeMap<String, String>, path: &str) -> Result<String, String> {
    let name = env_name(path);
    env.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(&name))
        .map(|(_, v)| v.clone())
        .ok_or_else(|| format!("`{name}` was not set where the daemon started"))
}

// ------------------------------------------------------------------ exec

#[derive(Deserialize)]
struct HelperAnswer {
    #[serde(default)]
    values: BTreeMap<String, String>,
    #[serde(default)]
    errors: BTreeMap<String, String>,
}

/// A helper's own words as a failure may carry them: its first line, without
/// control characters, cut short. A careless helper may echo a value.
fn helper_text(s: &str) -> String {
    let line: String = s
        .lines()
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    if line.chars().count() > HELPER_TEXT_MAX {
        format!(
            "{}…",
            line.chars().take(HELPER_TEXT_MAX).collect::<String>()
        )
    } else {
        line
    }
}

/// Ask `devstack-secret-<name> get` for `paths`; `Err` when the helper is
/// missing, fails, takes too long or answers what is not its protocol.
fn helper_get(
    name: &str,
    paths: &[&str],
    project: &str,
) -> Result<BTreeMap<String, Result<String, String>>, String> {
    let program = format!("devstack-secret-{name}");
    let request = serde_json::json!({ "refs": paths, "project": project }).to_string();
    // A helper is often a script: `.cmd` on Windows (PATHEXT).
    let mut c = std::process::Command::new(devstack_proc::find_program(&program));
    c.arg("get");
    devstack_compose::no_window(&mut c);
    let out = run_within(c, request.into_bytes(), HELPER_TIMEOUT)
        .map_err(|e| format!("cannot run `{program}` ({e}): is it on PATH?"))?
        .ok_or_else(|| {
            format!(
                "`{program}` did not answer within {} s",
                HELPER_TIMEOUT.as_secs()
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "`{program}` failed ({}): {}",
            out.status,
            helper_text(&String::from_utf8_lossy(&out.stderr))
        ));
    }
    let a: HelperAnswer = serde_json::from_slice(&out.stdout)
        .map_err(|_| format!("`{program}` did not answer `{{\"values\": …}}`"))?;
    let mut got = BTreeMap::new();
    for p in paths {
        let r = match (a.values.get(*p), a.errors.get(*p)) {
            (Some(v), _) => Ok(v.clone()),
            (None, Some(e)) => Err(helper_text(e)),
            (None, None) => Err("the helper did not answer for it".into()),
        };
        got.insert(p.to_string(), r);
    }
    Ok(got)
}

/// Run `cmd` as a tree of its own with `input` on stdin, at most `budget`
/// in all: past it, the tree ends and `None`. A helper that leaves a process
/// behind which holds its output open does not hold the start: its output
/// is read only as long as the budget lasts.
fn run_within(
    mut cmd: std::process::Command,
    input: Vec<u8>,
    budget: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    use std::process::Stdio;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let t0 = Instant::now();
    let mut call = devstack_proc::Call::spawn(&mut cmd)?;
    fn reader(pipe: Option<impl Read + Send + 'static>) -> std::sync::mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            let _ = tx.send(buf);
        });
        rx
    }
    let out = reader(call.child().stdout.take());
    let err = reader(call.child().stderr.take());
    if let Some(mut stdin) = call.child().stdin.take() {
        // From a thread: a helper that does not read its stdin must not
        // block the start.
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let left = |t0: Instant| budget.saturating_sub(t0.elapsed());
    let status = loop {
        if let Some(s) = call.child().try_wait()? {
            break s;
        }
        if t0.elapsed() >= budget {
            call.kill();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let (Ok(stdout), Ok(stderr)) = (out.recv_timeout(left(t0)), err.recv_timeout(left(t0))) else {
        call.kill();
        return Ok(None);
    };
    Ok(Some(std::process::Output {
        status,
        stdout,
        stderr,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(var: &str, path: &str, provider: &str) -> Wanted {
        Wanted {
            var: var.into(),
            path: path.into(),
            provider: provider.into(),
        }
    }

    fn project(key: &str) -> Project {
        Project {
            key: key.into(),
            helper: "p".into(),
        }
    }

    fn no_keychain(_: &str) -> Result<String, String> {
        Err("not set".into())
    }

    #[test]
    fn the_env_provider_reads_its_variable_and_names_a_missing_one() {
        assert_eq!(
            env_name("partner/sandbox/api-key"),
            "DEVSTACK_SECRET_PARTNER_SANDBOX_API_KEY"
        );
        let env = BTreeMap::from([("DEVSTACK_SECRET_TEST_SET".to_string(), "s3cret".to_string())]);
        let got = resolve_with(
            &[w("KEY", "test/set", "env")],
            &project("p"),
            &env,
            &no_keychain,
        );
        assert_eq!(got.values["KEY"], "s3cret");
        let e = resolve_with(
            &[w("KEY", "test/missing", "env")],
            &project("p"),
            &env,
            &no_keychain,
        )
        .error()
        .unwrap();
        assert!(
            e.contains("`KEY`") && e.contains("test/missing") && e.contains("(env)"),
            "{e}"
        );
        assert!(!e.contains("s3cret"), "{e}");
    }

    #[test]
    fn a_keychain_secret_resolves_only_for_the_projects_it_is_bound_to() {
        let mine = "github.com/o/mine";
        let items = BTreeMap::from([
            (
                "bound",
                encode("s3cret", &Scope::For(vec![mine.into(), "path:/x".into()])),
            ),
            ("any", encode("s3cret", &Scope::Any)),
            (
                "other",
                encode("s3cret", &Scope::For(vec!["github.com/o/b".into()])),
            ),
            // Set before secrets were bound (#653): the bare value.
            ("old", "s3cret".to_string()),
        ]);
        let keychain = |p: &str| items.get(p).cloned().ok_or_else(|| "not set".to_string());
        let wanted = [
            w("BOUND", "bound", "keychain"),
            w("ANY", "any", "keychain"),
            w("OTHER", "other", "keychain"),
            w("OLD", "old", "keychain"),
            w("NONE", "none", "keychain"),
        ];
        let r = resolve_with(&wanted, &project(mine), &BTreeMap::new(), &keychain);
        assert_eq!(r.values.keys().collect::<Vec<_>>(), ["ANY", "BOUND"]);
        assert!(r.failed["OTHER"].refused && r.failed["OLD"].refused);
        assert!(!r.failed["NONE"].refused);
        let other = &r.failed["OTHER"].message;
        assert!(
            other.contains(mine) && other.contains("devstack secret set other"),
            "{other}"
        );
        assert!(
            !other.contains("o/b"),
            "names the projects it is for: {other}"
        );
        assert!(r.failed["OLD"].message.contains("set it again"));
        let all = r.error().unwrap();
        assert!(!all.contains("s3cret"), "{all}");
    }

    #[test]
    fn an_origin_is_one_project_over_https_and_ssh() {
        let k = Some("github.com/owner/name".to_string());
        for url in [
            "https://github.com/owner/name.git",
            "https://user:ghp_abc@github.com/Owner/Name/",
            "http://github.com:8080/owner/name?x#y",
            "ssh://git@github.com:22/owner/name.git",
            "git@github.com:owner/name.git",
            "github.com/owner/name",
        ] {
            assert_eq!(origin_key(url), k, "{url}");
        }
        assert_ne!(origin_key("https://github.com/owner/other"), k);
        for local in [
            "C:\\repos\\name",
            "D:/repos/name",
            "/srv/git/name.git",
            "../name",
            "file:///srv/git/name.git",
        ] {
            assert_eq!(origin_key(local), None, "{local}");
        }
    }

    #[test]
    fn a_start_asks_for_the_project_only_when_a_provider_needs_it() {
        // Review before 0.60.0: every start with any reference ran git for
        // the project, also for `env` alone.
        let asked = |wanted: &[Wanted]| {
            let (k, h) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
            let p = Project::for_wanted(
                wanted,
                || {
                    k.set(k.get() + 1);
                    "github.com/o/r".into()
                },
                || {
                    h.set(h.get() + 1);
                    "https://github.com/o/r".into()
                },
            );
            (k.get(), h.get(), p)
        };
        let (k, h, _) = asked(&[w("A", "a", "env")]);
        assert_eq!((k, h), (0, 0), "env needs no project");
        let (k, h, p) = asked(&[w("A", "a", "keychain"), w("B", "b", "env")]);
        assert_eq!((k, h, p.key.as_str()), (1, 0, "github.com/o/r"));
        let (k, h, p) = asked(&[w("A", "a", "exec:vault")]);
        assert_eq!((k, h, p.helper.as_str()), (0, 1, "https://github.com/o/r"));
    }

    #[test]
    fn a_project_on_the_command_line_has_a_host() {
        // Review before 0.60.0: `--for owner/name` bound to a project
        // `owner/name` that no repository ever is.
        let e = project_arg("owner/name").unwrap_err();
        assert!(e.contains("did you mean `github.com/owner/name`"), "{e}");
        assert!(project_arg("group/sub/name").is_err());
        for (arg, key) in [
            ("github.com/owner/name", "github.com/owner/name"),
            ("localhost/o/r", "localhost/o/r"),
            ("git.example:o/r", "git.example/o/r"),
            ("work-alias:o/r", "work-alias/o/r"),
        ] {
            assert_eq!(project_arg(arg).as_deref(), Ok(key), "{arg}");
        }
    }

    #[test]
    fn every_worktree_of_a_repository_is_one_project() {
        let git = |dir: &Path, args: &[&str]| {
            let ok = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("main");
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q"]);
        git(
            &main,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        git(&main, &["worktree", "add", "-q", "../wt"]);
        let wt = tmp.path().join("wt");
        // Without an origin: the main working tree's path.
        let key = project_of(&main);
        assert!(key.starts_with("path:") && key.ends_with("/main"), "{key}");
        assert_eq!(project_of(&wt), key);
        git(
            &main,
            &["remote", "add", "origin", "git@github.com:o/r.git"],
        );
        assert_eq!(project_of(&wt), "github.com/o/r");
        assert_eq!(
            project_arg(&main.to_string_lossy()).unwrap(),
            "github.com/o/r"
        );
    }

    #[test]
    fn an_item_keeps_the_value_and_its_binding() {
        let s = encode("a\nb", &Scope::For(vec!["github.com/o/r".into()]));
        let i = decode(&s).unwrap();
        assert_eq!((i.value.as_str(), i.any), ("a\nb", false));
        assert_eq!(i.projects, ["github.com/o/r"]);
        assert!(decode(&encode("v", &Scope::Any)).unwrap().any);
        assert!(
            decode("{\"any\":true,\"value\":\"v\"}").is_none(),
            "no mark: set before"
        );
    }

    #[test]
    fn a_missing_helper_is_a_clear_error() {
        let e = resolve(
            &[w("KEY", "a/b", "exec:no-such-helper-adr0121")],
            &project("p"),
        )
        .error()
        .unwrap();
        assert!(
            e.contains("devstack-secret-no-such-helper-adr0121") && e.contains("PATH"),
            "{e}"
        );
    }

    #[test]
    fn a_helper_gets_no_credentials_and_its_words_are_one_short_line() {
        assert_eq!(
            without_credentials("https://user:ghp_abc@github.com/o/r.git?x=1#f"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            without_credentials("https://github.com/o/r"),
            "https://github.com/o/r"
        );
        assert_eq!(
            without_credentials("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
        let long = "x".repeat(500);
        assert_eq!(
            helper_text(&format!("first\x1b[31m red\nsecond {long}")),
            "first[31m red"
        );
        assert!(helper_text(&long).chars().count() <= HELPER_TEXT_MAX + 1);
    }

    #[test]
    fn a_helper_that_keeps_its_output_open_does_not_hold_the_start() {
        // A child that outlives the helper holds stdout: the budget ends it.
        let mut c = if cfg!(windows) {
            let mut c = std::process::Command::new("powershell");
            c.args(["-NoProfile", "-Command", "Start-Process -NoNewWindow powershell -ArgumentList '-NoProfile','-Command','Start-Sleep 30'; exit 0"]);
            c
        } else {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "sleep 30 & exit 0"]);
            c
        };
        devstack_compose::no_window(&mut c);
        let t0 = Instant::now();
        let r = run_within(c, Vec::new(), Duration::from_secs(3)).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
        assert!(
            r.is_none(),
            "the output stayed open: no answer within the budget"
        );
    }
}
