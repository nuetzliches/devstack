//! Secret references of a service's `env`, resolved when it starts
//! (ADR-0121). A value goes into the process's environment only: never into
//! a file, the journal, a log, a view or the MCP. What the daemon keeps is
//! whether each reference resolved, and from which provider.
//!
//! Providers:
//! - `keychain`: the OS's keychain, account `secret:<path>` under the
//!   service `devstack` (beside the hub's `upstream:<name>`, ADR-0069). A
//!   Linux machine without a Secret Service keeps them in a file only the
//!   user may read, `secrets.json` in devstack's profile directory.
//! - `env`: `DEVSTACK_SECRET_<PATH>` (upper case, every other character as
//!   `_`) of the environment the daemon started with. The daemon takes them
//!   out of its own environment at once ([`take_env_secrets`]), so no child
//!   inherits one and no `${VAR}` reads one.
//! - `exec:<name>`: the helper `devstack-secret-<name> get` on `PATH`, JSON
//!   `{"refs": [...], "project": "..."}` on stdin, `{"values": {...},
//!   "errors": {...}}` on stdout; a nonzero exit is the provider down.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;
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

/// The values of `wanted`, by variable; an error names each reference that
/// did not resolve and why, never a value. `project` goes to an `exec:`
/// helper (the repository's origin without credentials, or the stack's name).
pub fn resolve(wanted: &[Wanted], project: &str) -> Result<BTreeMap<String, String>, String> {
    resolve_with(wanted, project, env_secrets())
}

fn resolve_with(
    wanted: &[Wanted],
    project: &str,
    env: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut values = BTreeMap::new();
    let mut failed = Vec::new();
    let mut by_provider: BTreeMap<&str, Vec<&Wanted>> = BTreeMap::new();
    for w in wanted {
        by_provider.entry(&w.provider).or_default().push(w);
    }
    for (provider, ws) in by_provider {
        let got: BTreeMap<String, Result<String, String>> = match provider {
            "keychain" => ws
                .iter()
                .map(|w| (w.path.clone(), keychain_get(&w.path)))
                .collect(),
            "env" => ws
                .iter()
                .map(|w| (w.path.clone(), env_get(env, &w.path)))
                .collect(),
            p => match p.strip_prefix("exec:") {
                Some(name) => {
                    let paths: Vec<&str> = ws.iter().map(|w| w.path.as_str()).collect();
                    match helper_get(name, &paths, project) {
                        Ok(m) => m,
                        Err(e) => paths
                            .iter()
                            .map(|p| (p.to_string(), Err(e.clone())))
                            .collect(),
                    }
                }
                None => ws
                    .iter()
                    .map(|w| (w.path.clone(), Err(format!("unknown provider `{p}`"))))
                    .collect(),
            },
        };
        for w in ws {
            match got.get(&w.path) {
                Some(Ok(v)) => {
                    values.insert(w.var.clone(), v.clone());
                }
                Some(Err(e)) => failed.push(format!(
                    "`{}`: secret `{}` ({provider}): {e}",
                    w.var, w.path
                )),
                None => failed.push(format!(
                    "`{}`: secret `{}` ({provider}): the provider did not answer for it",
                    w.var, w.path
                )),
            }
        }
    }
    if failed.is_empty() {
        Ok(values)
    } else {
        Err(failed.join("; "))
    }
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
        let Ok(e) = keyring::Entry::new(SERVICE, &probe) else {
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
    let e = keyring::Entry::new(SERVICE, &account(path)).map_err(|e| e.to_string())?;
    match e.get_password() {
        Ok(v) => Ok(v),
        Err(keyring::Error::NoEntry) => Err(format!("not set (`devstack secret set {path}`)")),
        Err(e) => Err(e.to_string()),
    }
}

/// Keep `value` as the secret `path`; says where it went (the keychain, or
/// the file of a Linux without one).
pub fn keychain_set(path: &str, value: &str) -> Result<String, String> {
    if cfg!(windows) && value.encode_utf16().count() > WINDOWS_MAX_CHARS {
        return Err(format!(
            "the Windows Credential Manager keeps at most {WINDOWS_MAX_CHARS} characters; keep a longer secret with an `exec:` helper"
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
    keyring::Entry::new(SERVICE, &account(path))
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
    let e = keyring::Entry::new(SERVICE, &account(path)).map_err(|e| e.to_string())?;
    match e.delete_credential() {
        Ok(()) => Ok(true),
        Err(keyring::Error::NoEntry) => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

/// Whether the keychain holds the secret `path` (its value is not read out).
pub fn keychain_has(path: &str) -> bool {
    keychain_get(path).is_ok()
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

    #[test]
    fn the_env_provider_reads_its_variable_and_names_a_missing_one() {
        assert_eq!(
            env_name("partner/sandbox/api-key"),
            "DEVSTACK_SECRET_PARTNER_SANDBOX_API_KEY"
        );
        let env = BTreeMap::from([("DEVSTACK_SECRET_TEST_SET".to_string(), "s3cret".to_string())]);
        let got = resolve_with(&[w("KEY", "test/set", "env")], "p", &env).unwrap();
        assert_eq!(got["KEY"], "s3cret");
        let e = resolve_with(&[w("KEY", "test/missing", "env")], "p", &env).unwrap_err();
        assert!(
            e.contains("`KEY`") && e.contains("test/missing") && e.contains("(env)"),
            "{e}"
        );
        assert!(!e.contains("s3cret"), "{e}");
    }

    #[test]
    fn a_missing_helper_is_a_clear_error() {
        let e = resolve(&[w("KEY", "a/b", "exec:no-such-helper-adr0121")], "p").unwrap_err();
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
