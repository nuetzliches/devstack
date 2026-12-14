//! A stopped lane's logs (ADR-0132): what it kept in its state
//! (`lane-<name>/`) stays readable until `lane reset` or `lane prune` removes
//! it. A lane on this machine kept its services' logs there while it ran
//! (`logs/<service>/`); a lane on a node gets the same at its stop, copied
//! from the node through its daemon's log API before the lease goes, with
//! that daemon's diagnostic lines in `daemon.log` beside them.
//!
//! What a copy takes is this machine's choice, not the node's: the services
//! the lane's stack file here names, as many logs of each as a lane here
//! keeps, each cut to its end, all of them within [`COPY_MAX`]; the copied
//! diagnostic lines carry this machine's names for the lane and the node.

use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most a copy at a lane's stop takes: a node that does not answer
/// never holds the stop up for longer.
pub const COPY_WITHIN: Duration = Duration::from_secs(30);
/// The most one copy writes here, all its logs together: a node does not
/// fill this machine's disk.
pub const COPY_MAX: u64 = 128 << 20;
/// The newest diagnostic lines of the node's lane daemon a copy takes.
pub const DAEMON_LINES: usize = 5000;
/// The most lines of one log a copy takes (as many as the API returns).
const FILE_LINES: usize = 20_000;
/// The most bytes of one log a copy keeps: its end.
const FILE_MAX: usize = 8 << 20;
/// A copied diagnostic line longer than this is left out.
const LINE_MAX: usize = 64 << 10;
/// The most characters of a node's error text a note takes.
pub const ERROR_MAX: usize = 300;
/// Where a lane on a node keeps its daemon's diagnostic lines here.
pub const DAEMON_LOG: &str = "daemon.log";
/// In a copied diagnostic line: it came from the node (`devstack logs
/// --daemon` shows `copied=true`).
const COPIED: &str = "copied";
/// In a copied diagnostic line whose time the node gave from the future (or
/// not at all): that time, as the node gave it; `at` is when it was copied.
const NODE_AT: &str = "node_at";

/// A read of a lane's logs its kept files answer, by the path in the lane's
/// API (`/v1/<rest>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Read {
    /// `/v1/logs?grep=`: every service's.
    All,
    /// `/v1/services/{name}/logs`: one service's.
    Service(String),
    /// `/v1/services/{name}/logs/files`: one service's kept logs listed.
    Files(String),
}

/// The read `rest` (the lane API's path after `/v1/`) asks for, if the kept
/// files answer it; following a log (`…/logs/stream`) needs the lane to run.
pub fn read_of(rest: &str) -> Option<Read> {
    let rest = rest.split('?').next().unwrap_or_default();
    let p: Vec<&str> = rest.split('/').collect();
    match p.as_slice() {
        ["logs"] => Some(Read::All),
        ["services", s, "logs"] if plain(s) => Some(Read::Service(s.to_string())),
        ["services", s, "logs", "files"] if plain(s) => Some(Read::Files(s.to_string())),
        _ => None,
    }
}

/// A service's name that is one path component and nothing else.
pub fn plain(s: &str) -> bool {
    s.bytes().next().is_some_and(|b| b.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// `s`, text a node sent, as one line to show here: without escape
/// sequences (colours) and control characters, at most `max` characters.
pub fn clean(s: &str, max: usize) -> String {
    let s = crate::ansi::strip(s);
    let mut out = String::new();
    for (i, c) in s.trim().chars().enumerate() {
        if i == max {
            out.push('…');
            break;
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out
}

/// What a copy at a lane's stop got, and what not.
#[derive(Debug, Default)]
pub struct Copied {
    /// Service logs written (unchanged ones are not copied again).
    pub files: usize,
    /// Diagnostic lines added.
    pub lines: usize,
    /// What could not be copied, and why.
    pub errors: Vec<String>,
}

impl Copied {
    /// What the stop says when not all was copied (`None`: all was).
    pub fn note(&self, node: &str) -> Option<String> {
        let first = self.errors.first()?;
        let more = match self.errors.len() {
            1 => String::new(),
            n => format!(" (and {} more)", n - 1),
        };
        Some(format!(
            "its logs on {node} were not all kept here: {first}{more}; `devstack logs` shows what was"
        ))
    }

    /// Something not copied: the node's part of `why` is its text, shortened.
    fn fail(&mut self, why: String) {
        self.errors.push(clean(&why, ERROR_MAX));
    }
}

/// Copy a lane's logs from its daemon into `into` (its state here), with
/// `read` reading a path of that daemon's API (`/v1/...`; `Ok(None)`: the
/// node answered 404): its diagnostic lines first (why a request failed,
/// #722, is there), then the kept logs of each of `services` (the lane's
/// stack file here names them), newest first, in the layout a lane here
/// keeps them in, with the times the node wrote them (`--since` selects by
/// them). At most `within`; what it got by then stays.
pub async fn copy<F, Fut>(
    read: F,
    into: &Path,
    lane: &str,
    node: &str,
    services: &[String],
    within: Duration,
) -> Copied
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Option<Vec<u8>>, String>>,
{
    copy_bounded(read, into, (lane, node), services, within, COPY_MAX).await
}

async fn copy_bounded<F, Fut>(
    read: F,
    into: &Path,
    (lane, node): (&str, &str),
    services: &[String],
    within: Duration,
    bytes: u64,
) -> Copied
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Option<Vec<u8>>, String>>,
{
    let mut out = Copied::default();
    let all = copy_all(&read, into, (lane, node), services, bytes, &mut out);
    if tokio::time::timeout(within, all).await.is_err() {
        out.fail(format!(
            "the copy was not done within {} s",
            within.as_secs()
        ));
    }
    out
}

#[derive(serde::Deserialize)]
struct Listed {
    file: String,
    #[serde(default)]
    modified_ms: u64,
}

async fn copy_all<F, Fut>(
    read: &F,
    into: &Path,
    (lane, node): (&str, &str),
    services: &[String],
    mut budget: u64,
    out: &mut Copied,
) where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Option<Vec<u8>>, String>>,
{
    match read(format!("/v1/logs/daemon?tail={DAEMON_LINES}")).await {
        // A node before 0.60.0 has no such read: it keeps no lines for this.
        Ok(None) => {}
        Ok(Some(b)) => match append_daemon_lines(into, &String::from_utf8_lossy(&b), lane, node) {
            Ok(n) => out.lines += n,
            Err(e) => out.fail(format!("its daemon's log: {e}")),
        },
        Err(e) => out.fail(format!("its daemon's log: {e}")),
    }
    let (now, limit) = (now_ms(), budget);
    for svc in services.iter().filter(|s| plain(s)) {
        let listed = match read(format!("/v1/services/{svc}/logs/files")).await {
            // The lane there has no such service: nothing of it to keep.
            Ok(None) => continue,
            Ok(Some(b)) => serde_json::from_slice::<Vec<Listed>>(&b).map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        let listed = match listed {
            Ok(f) => f,
            Err(e) => {
                out.fail(format!("the logs of `{svc}`: {e}"));
                continue;
            }
        };
        let dir = into.join("logs").join(svc);
        for (file, modified_ms) in to_fetch(&dir, &listed, now) {
            let got = match read(format!(
                "/v1/services/{svc}/logs?file={file}&tail={FILE_LINES}"
            ))
            .await
            {
                Ok(Some(b)) => Ok(b),
                Ok(None) => Err("the node has it no more".to_string()),
                Err(e) => Err(e),
            };
            let body = match got {
                Ok(b) => b,
                Err(e) => {
                    out.fail(format!("{svc}/{file}: {e}"));
                    continue;
                }
            };
            let body = tail_of(&body, FILE_LINES, FILE_MAX);
            let Some(left) = budget.checked_sub(body.len() as u64) else {
                out.fail(format!(
                    "the copy stopped at its limit of {} MiB",
                    limit >> 20
                ));
                return;
            };
            budget = left;
            match write_log(&dir.join(&file), body, modified_ms) {
                Ok(()) => out.files += 1,
                Err(e) => out.fail(format!("{svc}/{file}: {e}")),
            }
        }
        // As many as a lane here keeps (plan §11).
        crate::diag::prune(&dir, "run-", crate::supervisor::KEEP_RUN_LOGS);
        crate::diag::prune(&dir, "build-", crate::supervisor::KEEP_BUILD_LOGS);
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Of the logs a node lists for a service (`listed`), those a copy into
/// `dir` fetches, by name, with the time to give them, newest first: of each
/// kind as many as a lane here keeps (plan §11), counting those kept here
/// already, so none is fetched that the rotation here deletes again; none
/// kept here unchanged. A time from the future (past `now`) is taken as now.
fn to_fetch(dir: &Path, listed: &[Listed], now: u64) -> Vec<(String, u64)> {
    let here: BTreeMap<String, u64> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let m = modified_ms(&e.path())?;
            Some((name, m))
        })
        .collect();
    let mut out = Vec::new();
    for (prefix, keep) in [
        ("run-", crate::supervisor::KEEP_RUN_LOGS),
        ("build-", crate::supervisor::KEEP_BUILD_LOGS),
    ] {
        // Name: its time, and whether it is the node's.
        let mut all: BTreeMap<&str, (u64, bool)> = here
            .iter()
            .filter(|(n, _)| n.starts_with(prefix))
            .map(|(n, m)| (n.as_str(), (*m, false)))
            .collect();
        for f in listed.iter().filter(|f| {
            f.file.starts_with(prefix) && crate::logfiles::is_log(&f.file) && plain(&f.file)
        }) {
            all.insert(&f.file, (f.modified_ms.min(now), true));
        }
        let mut all: Vec<(&str, (u64, bool))> = all.into_iter().collect();
        all.sort_by_key(|(_, (m, _))| std::cmp::Reverse(*m));
        out.extend(
            all.into_iter()
                .take(keep)
                .filter(|(n, (m, node))| *node && here.get(*n) != Some(m))
                .map(|(n, (m, _))| (n.to_string(), m)),
        );
    }
    out.sort_by_key(|(_, m)| std::cmp::Reverse(*m));
    out
}

/// The end of a log: its last `lines` lines, at most `max` bytes of them
/// (from the start of a line, unless one line is longer).
fn tail_of(b: &[u8], lines: usize, max: usize) -> &[u8] {
    let mut from = b.len().saturating_sub(max);
    if from > 0 && b[from - 1] != b'\n' {
        from = b[from..]
            .iter()
            .position(|&c| c == b'\n')
            .map_or(from, |i| from + i + 1);
    }
    let b = &b[from..];
    let body = b.strip_suffix(b"\n").unwrap_or(b);
    let start = body
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, c)| **c == b'\n')
        .nth(lines.saturating_sub(1))
        .map_or(0, |(i, _)| i + 1);
    &b[start..]
}

fn modified_ms(path: &Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(t.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// Write a copied log whole (a temporary file renamed into place: a reader
/// never sees half of it), with the time the node last wrote it.
fn write_log(path: &Path, body: &[u8], modified_ms: u64) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(body)?;
        if !body.is_empty() && !body.ends_with(b"\n") {
            f.write_all(b"\n")?;
        }
        if modified_ms > 0 {
            f.set_modified(UNIX_EPOCH + Duration::from_millis(modified_ms))?;
        }
    }
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// When a diagnostic line was written.
fn at_of(line: &str) -> Option<jiff::Timestamp> {
    serde_json::from_str::<Value>(line).ok()?["at"]
        .as_str()?
        .parse()
        .ok()
}

fn at_in(m: &Map<String, Value>) -> Option<jiff::Timestamp> {
    m.get("at")?.as_str()?.parse().ok()
}

/// A copied line as the node sent it (with this machine's `lane` and
/// `node`): what tells it from the node's other lines.
fn as_sent(mut m: Map<String, Value>) -> Map<String, Value> {
    m.remove(COPIED);
    match m.remove(NODE_AT) {
        Some(Value::Null) => {
            m.remove("at");
        }
        Some(at) => {
            m.insert("at".into(), at);
        }
        None => {}
    }
    m
}

/// Add the node daemon's diagnostic lines (`text`, JSON lines, the newest
/// [`DAEMON_LINES`]) to the lane's `daemon.log` here, each with the lane's
/// name and its node as this machine knows them and marked as copied; a
/// time from the future (or none) becomes the time of the copy. A line an
/// earlier copy from the same node kept is left out: the same whole line,
/// or one older than every line kept of that node (those kept went with a
/// rotation here). By node: each node's clock is its own. Rotated as a
/// daemon's log is. The lines added.
fn append_daemon_lines(into: &Path, text: &str, lane: &str, node: &str) -> std::io::Result<usize> {
    use std::io::Write;
    let path = into.join(DAEMON_LOG);
    let mut seen = HashSet::new();
    let mut oldest: Option<jiff::Timestamp> = None;
    for l in crate::diag::tail(&path, usize::MAX, None) {
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(&l) else {
            continue;
        };
        if m.get("node").and_then(Value::as_str) != Some(node) {
            continue;
        }
        let m = as_sent(m);
        if let Some(at) = at_in(&m) {
            oldest = Some(oldest.map_or(at, |o| o.min(at)));
        }
        seen.insert(Value::Object(m).to_string());
    }
    let now = jiff::Timestamp::now();
    let all: Vec<&str> = text.lines().collect();
    let mut add = String::new();
    let mut n = 0;
    for line in &all[all.len().saturating_sub(DAEMON_LINES)..] {
        if line.len() > LINE_MAX {
            continue;
        }
        let Ok(Value::Object(m)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Its text as a line to show; the names this machine's.
        let mut m: Map<String, Value> = m
            .into_iter()
            .filter(|(k, _)| k != COPIED && k != NODE_AT)
            .map(|(k, v)| match v {
                Value::String(s) => (k, Value::String(clean(&s, usize::MAX))),
                v => (k, v),
            })
            .collect();
        m.insert("lane".into(), lane.into());
        m.insert("node".into(), node.into());
        let at = at_in(&m);
        if seen.contains(&Value::Object(m.clone()).to_string())
            || at.zip(oldest).is_some_and(|(a, o)| a < o)
        {
            continue;
        }
        if at.is_none_or(|a| a > now) {
            let sent = m.remove("at").unwrap_or(Value::Null);
            m.insert(NODE_AT.into(), sent);
            m.insert("at".into(), crate::diag::now().into());
        }
        m.insert(COPIED.into(), true.into());
        add.push_str(&Value::Object(m).to_string());
        add.push('\n');
        n += 1;
    }
    if n == 0 {
        return Ok(0);
    }
    std::fs::create_dir_all(into)?;
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > crate::diag::MAX_BYTES) {
        std::fs::rename(&path, crate::diag::rotated(&path))?;
    }
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?
        .write_all(add.as_bytes())?;
    Ok(n)
}

/// The kept logs in a lane's state `state`: its services' and the copied
/// diagnostic lines.
fn kept_files(state: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(state.join("logs"))
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|svc| {
            std::fs::read_dir(svc.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .map(|f| f.path())
        .filter(|p| p.is_file())
        .collect();
    let log = state.join(DAEMON_LOG);
    out.extend(
        [crate::diag::rotated(&log), log]
            .into_iter()
            .filter(|p| p.is_file()),
    );
    out
}

/// How long ago the kept logs in `state` were last written, and their
/// size; `None` when there are none.
pub fn age(state: &Path) -> Option<(Duration, u64)> {
    let files = kept_files(state);
    let newest = files
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok()?.modified().ok())
        .max()?;
    let bytes = files
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.len())
        .sum();
    Some((
        SystemTime::now().duration_since(newest).unwrap_or_default(),
        bytes,
    ))
}

/// Remove the kept logs in a stopped lane's state `state` (`lane reset`,
/// `lane prune`). A file held open (Windows) is said; nothing else is left.
pub fn remove(state: &Path) -> Result<(), String> {
    let gone = |r: std::io::Result<()>| match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    };
    let log = state.join(DAEMON_LOG);
    gone(std::fs::remove_dir_all(state.join("logs")))
        .and_then(|()| gone(std::fs::remove_file(crate::diag::rotated(&log))))
        .and_then(|()| gone(std::fs::remove_file(&log)))
        .map_err(|e| format!("its kept logs: {e}"))
}

/// The last `n` lines of the daemon's diagnostic log `main`, with those
/// `kept` (a lane's copy from its node) holds among them by time, oldest
/// first; with `grep` only those that contain it.
pub fn daemon_tail(main: &Path, kept: Option<&Path>, n: usize, grep: Option<&str>) -> Vec<String> {
    let mut lines = crate::diag::tail(main, n, grep);
    let Some(kept) = kept else {
        return lines;
    };
    lines.extend(crate::diag::tail(kept, n, grep));
    // By the instant, whatever offset each was written with; stable, so
    // lines of the same instant keep their order.
    lines.sort_by_key(|l| at_of(l));
    let skip = lines.len().saturating_sub(n);
    lines.split_off(skip)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Answer = std::future::Ready<Result<Option<Vec<u8>>, String>>;

    #[test]
    fn reads_the_kept_files_answer() {
        assert_eq!(read_of("logs"), Some(Read::All));
        assert_eq!(
            read_of("services/api/logs"),
            Some(Read::Service("api".into()))
        );
        assert_eq!(
            read_of("services/api/logs/files"),
            Some(Read::Files("api".into()))
        );
        assert_eq!(read_of("services/api/logs/stream"), None, "follow");
        assert_eq!(read_of("services/../logs"), None);
        assert_eq!(read_of("services/api/restart"), None);
        assert_eq!(read_of("stack"), None);
    }

    fn line(at: &str, event: &str) -> String {
        serde_json::json!({ "at": at, "level": "info", "event": event, "lane": "main" }).to_string()
    }

    /// A lane daemon's API as a map of paths to answers (404 for any
    /// other), and the paths it was asked for.
    fn node(
        answers: BTreeMap<String, Vec<u8>>,
    ) -> (impl Fn(String) -> Answer, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let log = asked.clone();
        let read = move |path: String| {
            log.lock().unwrap().push(path.clone());
            std::future::ready(Ok(answers.get(&path).cloned()))
        };
        (read, asked)
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    fn services(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn daemon_path() -> String {
        format!("/v1/logs/daemon?tail={DAEMON_LINES}")
    }

    fn kept_lines(state: &Path) -> Vec<Value> {
        crate::diag::tail(&state.join(DAEMON_LOG), usize::MAX, None)
            .iter()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn a_lane_on_a_node_leaves_its_logs_here_at_its_stop() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let old = 1_700_000_000_000u64;
        let mut a = BTreeMap::new();
        a.insert(
            daemon_path(),
            format!(
                "{}\n{}\nnot json\n",
                line("2026-12-14T10:00:00.000+01:00", "lane_up"),
                line("2026-12-14T10:05:00.000+01:00", "upstream_error")
            )
            .into_bytes(),
        );
        a.insert(
            "/v1/services/api/logs/files".into(),
            serde_json::to_vec(&serde_json::json!([
                { "file": "run-1000-5000-abc.log", "modified_ms": old },
                { "file": "build-abc.log", "modified_ms": old },
                { "file": "../evil.log", "modified_ms": old },
            ]))
            .unwrap(),
        );
        a.insert(
            "/v1/services/api/logs?file=run-1000-5000-abc.log&tail=20000".into(),
            b"started\n502 from upstream".to_vec(),
        );
        a.insert(
            "/v1/services/api/logs?file=build-abc.log&tail=20000".into(),
            b"built".to_vec(),
        );
        let svcs = services(&["api", "../x"]);
        let (read, _) = node(a.clone());
        let got = rt().block_on(copy(read, &state, "wt", "n1", &svcs, COPY_WITHIN));
        assert!(got.errors.is_empty(), "{:?}", got.errors);
        assert_eq!((got.files, got.lines), (2, 2));
        assert_eq!(got.note("n1"), None);
        let run = state.join("logs/api/run-1000-5000-abc.log");
        assert_eq!(
            std::fs::read_to_string(&run).unwrap(),
            "started\n502 from upstream\n"
        );
        assert_eq!(modified_ms(&run), Some(old), "the node's time, for --since");
        assert!(!d.path().join("evil.log").exists());
        let diag = kept_lines(&state);
        assert_eq!(diag.len(), 2);
        assert_eq!(
            (
                diag[1]["event"].as_str(),
                diag[1]["lane"].as_str(),
                diag[1]["node"].as_str()
            ),
            (Some("upstream_error"), Some("wt"), Some("n1"))
        );
        // A second stop copies what is new only.
        let (read, _) = node(a);
        let again = rt().block_on(copy(read, &state, "wt", "n1", &svcs, COPY_WITHIN));
        assert_eq!((again.files, again.lines), (0, 0), "{:?}", again.errors);
        // The kept logs go with `lane reset`.
        assert!(age(&state).is_some_and(|(_, bytes)| bytes > 0));
        remove(&state).unwrap();
        assert!(!state.join("logs").exists() && !state.join(DAEMON_LOG).exists());
        assert!(age(&state).is_none());
        remove(&state).unwrap();
    }

    #[test]
    fn a_node_that_does_not_answer_leaves_a_note_and_no_hang() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let svcs = services(&["api"]);
        let gone =
            |_: String| std::future::ready(Err::<Option<Vec<u8>>, _>("connection refused".into()));
        let got = rt().block_on(copy(gone, &state, "wt", "n1", &svcs, COPY_WITHIN));
        assert_eq!(got.files + got.lines, 0);
        let note = got.note("n1").unwrap();
        assert!(
            note.contains("n1") && note.contains("connection refused") && note.contains("1 more"),
            "{note}"
        );
        // One that hangs is cut off at the bound.
        let hangs = |_: String| std::future::pending::<Result<Option<Vec<u8>>, String>>();
        let t0 = std::time::Instant::now();
        let got = rt().block_on(copy(
            hangs,
            &state,
            "wt",
            "n1",
            &svcs,
            Duration::from_millis(200),
        ));
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert!(got.note("n1").unwrap().contains("not done within"));
    }

    /// Code review before 0.60.0, finding 7: a node of an earlier release
    /// has no `/v1/logs/daemon` (404); its service logs are all there is,
    /// and that is no note.
    #[test]
    fn a_node_without_the_daemon_read_keeps_no_lines_and_says_nothing() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let mut a = BTreeMap::new();
        a.insert(
            "/v1/services/api/logs/files".into(),
            br#"[{ "file": "run-1-0.log", "modified_ms": 1700000000000 }]"#.to_vec(),
        );
        a.insert(
            "/v1/services/api/logs?file=run-1-0.log&tail=20000".into(),
            b"ran".to_vec(),
        );
        let (read, _) = node(a);
        let got = rt().block_on(copy(
            read,
            &state,
            "wt",
            "n1",
            &services(&["api"]),
            COPY_WITHIN,
        ));
        assert_eq!((got.files, got.lines), (1, 0));
        assert_eq!(got.note("n1"), None, "{:?}", got.errors);
    }

    /// Code review before 0.60.0, finding 5: kept lines are told apart by
    /// node and by the whole line, not by one time for all.
    #[test]
    fn copied_lines_are_told_apart_by_node_and_whole_line() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let no_at = serde_json::json!({ "level": "info", "event": "no_time" }).to_string();
        let copy_from = |on: &str, lines: &[&str]| {
            let mut a = BTreeMap::new();
            a.insert(daemon_path(), lines.join("\n").into_bytes());
            let (read, _) = node(a);
            rt().block_on(copy(read, &state, "wt", on, &[], COPY_WITHIN))
                .lines
        };
        let a = line("2026-12-14T10:00:00.000Z", "a");
        let b = line("2026-12-14T10:05:00.000Z", "b");
        assert_eq!(copy_from("n1", &[&a, &b, &no_at]), 3);
        // Another node, whose clock is behind, or a later run there.
        let c = line("2026-12-14T09:00:00.000Z", "c");
        assert_eq!(copy_from("n2", &[&c]), 1, "a node's clock is its own");
        // The first node again: a line of the same instant as its last
        // kept one is new; the kept ones (with a time or without) are not.
        let b2 = line("2026-12-14T10:05:00.000Z", "b2");
        assert_eq!(copy_from("n1", &[&a, &b, &b2, &no_at]), 1);
        let events: Vec<String> = kept_lines(&state)
            .iter()
            .map(|v| v["event"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(events, ["a", "b", "no_time", "c", "b2"]);
        // One older than every line kept of that node went with a
        // rotation here: not copied again.
        let older = line("2026-12-14T08:00:00.000Z", "older");
        assert_eq!(copy_from("n1", &[&older]), 0);
    }

    /// Code review before 0.60.0, finding 8, and security review S1: what a
    /// copy fetches is this machine's choice: the services its stack file
    /// names, as many logs of each as the rotation here keeps, counting
    /// those kept here already; a time from the future is now.
    #[test]
    fn a_copy_takes_what_the_rotation_here_keeps_of_known_services() {
        use crate::supervisor::KEEP_RUN_LOGS;
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let dir = state.join("logs/api");
        std::fs::create_dir_all(&dir).unwrap();
        let base = 1_700_000_000_000u64;
        // Kept here from an earlier run on another node: newer than the
        // node's oldest.
        for i in 0..KEEP_RUN_LOGS as u64 - 2 {
            write_log(
                &dir.join(format!("run-{}-0.log", 500 + i)),
                b"here",
                base + 500_000 + i,
            )
            .unwrap();
        }
        let future = now_ms() + 365 * 24 * 3600 * 1000;
        let mut listed: Vec<Value> = (0..30u64)
            .map(|i| serde_json::json!({ "file": format!("run-{i}-0.log"), "modified_ms": base + i }))
            .collect();
        listed.push(serde_json::json!({ "file": "run-999-0.log", "modified_ms": future }));
        listed.push(serde_json::json!({ "file": "run-9-0-a&b.log", "modified_ms": future }));
        let mut a = BTreeMap::new();
        a.insert(
            "/v1/services/api/logs/files".into(),
            serde_json::to_vec(&listed).unwrap(),
        );
        a.insert(
            "/v1/services/evil/logs/files".into(),
            serde_json::to_vec(&listed).unwrap(),
        );
        for i in [29, 999] {
            a.insert(
                format!("/v1/services/api/logs?file=run-{i}-0.log&tail=20000"),
                b"there".to_vec(),
            );
        }
        let (read, asked) = node(a);
        let got = rt().block_on(copy(
            read,
            &state,
            "wt",
            "n1",
            &services(&["api"]),
            COPY_WITHIN,
        ));
        assert!(got.errors.is_empty(), "{:?}", got.errors);
        let fetched: Vec<String> = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|p| p.contains("?file="))
            .cloned()
            .collect();
        // The newest two of the node's fill the rotation; the future one
        // first, as now.
        assert_eq!(
            fetched,
            [
                "/v1/services/api/logs?file=run-999-0.log&tail=20000",
                "/v1/services/api/logs?file=run-29-0.log&tail=20000",
            ]
        );
        assert!(!asked.lock().unwrap().iter().any(|p| p.contains("evil")));
        let kept = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(kept, KEEP_RUN_LOGS);
        let t = modified_ms(&dir.join("run-999-0.log")).unwrap();
        assert!(t <= now_ms(), "not in the future, or prune never takes it");
    }

    /// Security review S1: one log is cut to its end, all of a copy to its
    /// limit.
    #[test]
    fn a_copy_keeps_to_its_limits() {
        assert_eq!(tail_of(b"a\nb\nc\n", 2, 100), b"b\nc\n");
        assert_eq!(tail_of(b"a\nb\nc", 2, 100), b"b\nc");
        assert_eq!(tail_of(b"aaaa\nbb\ncc\n", 10, 6), b"bb\ncc\n");
        assert_eq!(
            tail_of(b"aaaa\nbb\ncc\n", 10, 5),
            b"cc\n",
            "from a line's start"
        );
        assert_eq!(tail_of(b"abcdef", 10, 3), b"def", "one long line");
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let mut a = BTreeMap::new();
        a.insert(
            "/v1/services/api/logs/files".into(),
            br#"[{ "file": "run-1-0.log", "modified_ms": 1700000000002 },
                 { "file": "run-2-0.log", "modified_ms": 1700000000001 }]"#
                .to_vec(),
        );
        for f in ["run-1-0.log", "run-2-0.log"] {
            a.insert(
                format!("/v1/services/api/logs?file={f}&tail=20000"),
                vec![b'x'; 600],
            );
        }
        let (read, _) = node(a);
        let got = rt().block_on(copy_bounded(
            read,
            &state,
            ("wt", "n1"),
            &services(&["api"]),
            COPY_WITHIN,
            1000,
        ));
        assert_eq!(got.files, 1);
        assert!(
            got.note("n1").unwrap().contains("limit"),
            "{:?}",
            got.errors
        );
    }

    /// Security review S3: a copied line names the lane and node as this
    /// machine knows them, says it was copied, is not dated in the future
    /// and has no escape sequences; a node's error text in a note is short
    /// and plain.
    #[test]
    fn the_node_does_not_choose_what_a_copied_line_says() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let sent = serde_json::json!({ "at": "2099-01-01T00:00:00.000Z", "level": "info",
            "event": "x", "lane": "main", "node": "elsewhere", "msg": "\u{1b}[31mred\u{1b}[0m" })
        .to_string();
        let mut a = BTreeMap::new();
        a.insert(daemon_path(), sent.clone().into_bytes());
        let (read, _) = node(a.clone());
        rt().block_on(copy(read, &state, "wt", "n1", &[], COPY_WITHIN));
        let v = &kept_lines(&state)[0];
        assert_eq!(
            (
                v["lane"].as_str(),
                v["node"].as_str(),
                v["copied"].as_bool()
            ),
            (Some("wt"), Some("n1"), Some(true))
        );
        assert_eq!(v["msg"].as_str(), Some("red"));
        assert_eq!(v["node_at"].as_str(), Some("2099-01-01T00:00:00.000Z"));
        let at: jiff::Timestamp = v["at"].as_str().unwrap().parse().unwrap();
        assert!(at <= jiff::Timestamp::now());
        assert!(crate::diag::pretty(&v.to_string()).contains("copied=true"));
        // Copied again: the same line, not a second time.
        let (read, _) = node(a);
        assert_eq!(
            rt().block_on(copy(read, &state, "wt", "n1", &[], COPY_WITHIN))
                .lines,
            0
        );
        // A note takes a node's error short and plain.
        let long = format!("\u{1b}[31m{}\u{1b}[0m\r\nmore", "e".repeat(5000));
        let gone = move |_: String| std::future::ready(Err::<Option<Vec<u8>>, _>(long.clone()));
        let got = rt().block_on(copy(gone, &state, "wt", "n1", &[], COPY_WITHIN));
        let note = got.note("n1").unwrap();
        assert!(!note.contains('\u{1b}') && !note.contains('\n'), "{note:?}");
        assert!(note.chars().count() < ERROR_MAX + 120, "{}", note.len());
    }

    #[test]
    fn the_daemon_log_shows_the_kept_lines_among_its_own() {
        let d = tempfile::tempdir().unwrap();
        let main = d.path().join("daemon.log");
        let kept = d.path().join("lane-wt").join(DAEMON_LOG);
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(
            &main,
            format!(
                "{}\n{}\n",
                line("2026-12-14T10:00:00.000+01:00", "a"),
                line("2026-12-14T10:10:00.000+01:00", "c")
            ),
        )
        .unwrap();
        std::fs::write(
            &kept,
            format!("{}\n", line("2026-12-14T09:05:00.000Z", "b")),
        )
        .unwrap();
        let events = |lines: Vec<String>| -> Vec<String> {
            lines
                .iter()
                .map(|l| {
                    serde_json::from_str::<Value>(l).unwrap()["event"]
                        .as_str()
                        .unwrap()
                        .to_string()
                })
                .collect()
        };
        assert_eq!(
            events(daemon_tail(&main, Some(&kept), 10, None)),
            ["a", "b", "c"]
        );
        assert_eq!(events(daemon_tail(&main, Some(&kept), 2, None)), ["b", "c"]);
        assert_eq!(events(daemon_tail(&main, None, 10, None)), ["a", "c"]);
    }
}
