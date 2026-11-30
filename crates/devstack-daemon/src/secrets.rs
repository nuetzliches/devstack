//! Secret references of a service's `env`, resolved when it starts
//! (ADR-0121). A value goes into the process's environment only: never into
//! a file, the journal, a log, a view or the MCP. What the daemon keeps is
//! whether each reference resolved, and from which provider.
//!
//! Providers:
//! - `keychain`: the OS's keychain, account `secret:<path>` under the
//!   service `devstack` (beside the hub's `upstream:<name>`, ADR-0069). A
//!   Linux machine without a Secret Service keeps them in a file only the
//!   user may read, `secrets.json` beside the registry of stacks.
//! - `env`: the daemon's environment, `DEVSTACK_SECRET_<PATH>` (upper case,
//!   `/ - .` as `_`).
//! - `exec:<name>`: the helper `devstack-secret-<name> get` on `PATH`, JSON
//!   `{"refs": [...], "project": "..."}` on stdin, `{"values": {...},
//!   "errors": {...}}` on stdout; a nonzero exit is the provider down.

use serde::Deserialize;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// The keychain's service name, the hub's too (ADR-0069).
const SERVICE: &str = "devstack";
/// How long an `exec:` helper may take for all of a start's references.
const HELPER_TIMEOUT: Duration = Duration::from_secs(10);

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
/// helper (the repository's origin, or its folder's name).
pub fn resolve(wanted: &[Wanted], project: &str) -> Result<BTreeMap<String, String>, String> {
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
                .map(|w| (w.path.clone(), env_get(&w.path)))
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

// ------------------------------------------------------------------ keychain

fn account(path: &str) -> String {
    format!("secret:{path}")
}

/// Whether this machine has a keychain that keeps a secret (Linux needs a
/// Secret Service; the others always have one).
fn has_keychain() -> bool {
    if !cfg!(target_os = "linux") {
        return true;
    }
    let Ok(e) = keyring::Entry::new(SERVICE, "secret-probe") else {
        return false;
    };
    let ok = e.set_password("probe").is_ok() && e.get_password().is_ok_and(|p| p == "probe");
    let _ = e.delete_credential();
    ok
}

/// The file a machine without a keychain keeps secrets in.
fn file() -> PathBuf {
    crate::registry::dir()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("secrets.json")
}

fn read_file() -> Result<BTreeMap<String, String>, String> {
    let path = file();
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

fn write_file(all: &BTreeMap<String, String>) -> Result<(), String> {
    let path = file();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let text = serde_json::to_string_pretty(all).map_err(|e| e.to_string())?;
    devstack_node::pki::write_private(&path, &text).map_err(|e| format!("{}: {e}", path.display()))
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

/// Keep `value` as the secret `path` in this machine's keychain.
pub fn keychain_set(path: &str, value: &str) -> Result<(), String> {
    if !has_keychain() {
        let mut all = read_file()?;
        all.insert(account(path), value.to_string());
        return write_file(&all);
    }
    keyring::Entry::new(SERVICE, &account(path))
        .and_then(|e| e.set_password(value))
        .map_err(|e| e.to_string())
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

/// The variable the `env` provider reads for `path`.
pub fn env_name(path: &str) -> String {
    let mut n = String::from("DEVSTACK_SECRET_");
    for c in path.chars() {
        n.push(if c.is_ascii_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        });
    }
    n
}

fn env_get(path: &str) -> Result<String, String> {
    let name = env_name(path);
    std::env::var(&name).map_err(|_| format!("`{name}` is not set in the daemon's environment"))
}

// ------------------------------------------------------------------ exec

#[derive(Deserialize)]
struct HelperAnswer {
    #[serde(default)]
    values: BTreeMap<String, String>,
    #[serde(default)]
    errors: BTreeMap<String, String>,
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
    c.arg("get")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    devstack_compose::no_window(&mut c);
    let mut child = c
        .spawn()
        .map_err(|e| format!("cannot run `{program}` ({e}): is it on PATH?"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(request.as_bytes());
    }
    let out = within(child, HELPER_TIMEOUT)
        .map_err(|e| format!("`{program}`: {e}"))?
        .ok_or_else(|| {
            format!(
                "`{program}` did not answer within {} s",
                HELPER_TIMEOUT.as_secs()
            )
        })?;
    if !out.status.success() {
        // Its first line of stderr only: a helper may print more than it should.
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "`{program}` failed ({}): {}",
            out.status,
            why.lines().next().unwrap_or("")
        ));
    }
    let a: HelperAnswer = serde_json::from_slice(&out.stdout)
        .map_err(|_| format!("`{program}` did not answer `{{\"values\": …}}`"))?;
    let mut got = BTreeMap::new();
    for p in paths {
        let r = match (a.values.get(*p), a.errors.get(*p)) {
            (Some(v), _) => Ok(v.clone()),
            (None, Some(e)) => Err(e.clone()),
            (None, None) => Err("the helper did not answer for it".into()),
        };
        got.insert(p.to_string(), r);
    }
    Ok(got)
}

/// `child`'s output once it ended, at most `budget` (`None`: killed then).
/// Its pipes are read while it runs, so a chatty helper cannot block.
fn within(
    mut child: std::process::Child,
    budget: Duration,
) -> std::io::Result<Option<std::process::Output>> {
    use std::io::Read;
    fn reader(pipe: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    }
    let out = reader(child.stdout.take());
    let err = reader(child.stderr.take());
    let t0 = std::time::Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if t0.elapsed() >= budget {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(Some(std::process::Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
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
        // SAFETY: this test alone uses this variable.
        unsafe { std::env::set_var("DEVSTACK_SECRET_TEST_ADR0121_SET", "s3cret") };
        let got = resolve(&[w("KEY", "test/adr0121-set", "env")], "p").unwrap();
        assert_eq!(got["KEY"], "s3cret");
        let e = resolve(&[w("KEY", "test/adr0121-missing", "env")], "p").unwrap_err();
        assert!(
            e.contains("`KEY`") && e.contains("test/adr0121-missing") && e.contains("(env)"),
            "{e}"
        );
    }

    #[test]
    fn a_missing_helper_is_a_clear_error() {
        let e = resolve(&[w("KEY", "a/b", "exec:no-such-helper-adr0121")], "p").unwrap_err();
        assert!(
            e.contains("devstack-secret-no-such-helper-adr0121") && e.contains("PATH"),
            "{e}"
        );
    }
}
