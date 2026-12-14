//! A stopped lane's logs (ADR-0132): what it kept in its state
//! (`lane-<name>/`) stays readable until `lane reset` or `lane prune` removes
//! it. A lane on this machine kept its services' logs there while it ran
//! (`logs/<service>/`); a lane on a node gets the same at its stop, copied
//! from the node through its daemon's log API before the lease goes, with
//! that daemon's diagnostic lines in `daemon.log` beside them.

use serde_json::Value;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The most a copy at a lane's stop takes: a node that does not answer
/// never holds the stop up for longer.
pub const COPY_WITHIN: Duration = Duration::from_secs(30);
/// The newest diagnostic lines of the node's lane daemon a copy takes.
pub const DAEMON_LINES: usize = 5000;
/// The most lines of one log a copy takes (as many as the API returns).
const FILE_LINES: usize = 20_000;
/// Where a lane on a node keeps its daemon's diagnostic lines here.
pub const DAEMON_LOG: &str = "daemon.log";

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
}

/// Copy a lane's logs from its daemon into `into` (its state here), with
/// `read` reading a path of that daemon's API (`/v1/...`): its diagnostic
/// lines first (why a request failed, #722, is there), then each service's
/// kept logs, newest first, in the layout a lane here keeps them in, with
/// the times the node wrote them (`--since` selects by them). At most
/// `within`; what it got by then stays.
pub async fn copy<F, Fut>(read: F, into: &Path, lane: &str, node: &str, within: Duration) -> Copied
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    let mut out = Copied::default();
    let done = tokio::time::timeout(within, copy_all(&read, into, lane, node, &mut out)).await;
    if done.is_err() {
        out.errors.push(format!(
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

async fn copy_all<F, Fut>(read: &F, into: &Path, lane: &str, node: &str, out: &mut Copied)
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, String>>,
{
    match read(format!("/v1/logs/daemon?tail={DAEMON_LINES}")).await {
        Ok(b) => match append_daemon_lines(into, &String::from_utf8_lossy(&b), lane, node) {
            Ok(n) => out.lines += n,
            Err(e) => out.errors.push(format!("its daemon's log: {e}")),
        },
        Err(e) => out.errors.push(format!("its daemon's log: {e}")),
    }
    let stack = match read("/v1/stack".into()).await.and_then(|b| {
        serde_json::from_slice::<Value>(&b).map_err(|e| format!("not the lane's state: {e}"))
    }) {
        Ok(v) => v,
        Err(e) => {
            out.errors.push(format!("its services: {e}"));
            return;
        }
    };
    let services: Vec<String> = stack["services"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["name"].as_str().map(str::to_string))
        .filter(|s| plain(s))
        .collect();
    for svc in services {
        let listed = read(format!("/v1/services/{svc}/logs/files"))
            .await
            .and_then(|b| serde_json::from_slice::<Vec<Listed>>(&b).map_err(|e| e.to_string()));
        let files = match listed {
            Ok(f) => f,
            Err(e) => {
                out.errors.push(format!("the logs of `{svc}`: {e}"));
                continue;
            }
        };
        let dir = into.join("logs").join(&svc);
        for f in files.iter().filter(|f| crate::logfiles::is_log(&f.file)) {
            let path = dir.join(&f.file);
            if modified_ms(&path) == Some(f.modified_ms) {
                continue; // copied before, unchanged since
            }
            let got = read(format!(
                "/v1/services/{svc}/logs?file={}&tail={FILE_LINES}",
                f.file
            ))
            .await
            .and_then(|b| write_log(&path, &b, f.modified_ms).map_err(|e| e.to_string()));
            match got {
                Ok(()) => out.files += 1,
                Err(e) => out.errors.push(format!("{svc}/{}: {e}", f.file)),
            }
        }
        // As many as a lane here keeps (plan §11).
        crate::diag::prune(&dir, "run-", crate::supervisor::KEEP_RUN_LOGS);
        crate::diag::prune(&dir, "build-", crate::supervisor::KEEP_BUILD_LOGS);
    }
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

/// Add the node daemon's diagnostic lines (`text`, JSON lines) to the
/// lane's `daemon.log` here, each with the lane's name and its node; those
/// an earlier copy has (not newer than its last line) are left out. Rotated
/// as a daemon's log is. The lines added.
fn append_daemon_lines(into: &Path, text: &str, lane: &str, node: &str) -> std::io::Result<usize> {
    use std::io::Write;
    let path = into.join(DAEMON_LOG);
    let last = crate::diag::tail(&path, 1, None)
        .pop()
        .and_then(|l| at_of(&l));
    let mut add = String::new();
    let mut n = 0;
    for line in text.lines() {
        let Ok(Value::Object(mut m)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let at = m
            .get("at")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<jiff::Timestamp>().ok());
        if let (Some(last), Some(at)) = (last, at)
            && at <= last
        {
            continue;
        }
        m.insert("lane".into(), lane.into());
        m.entry("node").or_insert_with(|| node.into());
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
    use std::collections::BTreeMap;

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

    /// A lane daemon's API as a map of paths to answers.
    fn node(
        answers: BTreeMap<String, Vec<u8>>,
    ) -> impl Fn(String) -> std::future::Ready<Result<Vec<u8>, String>> {
        move |path: String| {
            std::future::ready(
                answers
                    .get(&path)
                    .cloned()
                    .ok_or_else(|| format!("{path}: 404")),
            )
        }
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn a_lane_on_a_node_leaves_its_logs_here_at_its_stop() {
        let d = tempfile::tempdir().unwrap();
        let state = d.path().join("lane-wt");
        let old = 1_700_000_000_000u64;
        let mut a = BTreeMap::new();
        a.insert(
            format!("/v1/logs/daemon?tail={DAEMON_LINES}"),
            format!(
                "{}\n{}\nnot json\n",
                line("2026-12-14T10:00:00.000+01:00", "lane_up"),
                line("2026-12-14T10:05:00.000+01:00", "upstream_error")
            )
            .into_bytes(),
        );
        a.insert(
            "/v1/stack".into(),
            br#"{"services":[{"name":"api"},{"name":"../x"}]}"#.to_vec(),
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
        let got = rt().block_on(copy(node(a.clone()), &state, "wt", "n1", COPY_WITHIN));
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
        let diag = crate::diag::tail(&state.join(DAEMON_LOG), 10, None);
        assert_eq!(diag.len(), 2);
        let v: Value = serde_json::from_str(&diag[1]).unwrap();
        assert_eq!(
            (v["event"].as_str(), v["lane"].as_str(), v["node"].as_str()),
            (Some("upstream_error"), Some("wt"), Some("n1"))
        );
        // A second stop copies what is new only.
        let again = rt().block_on(copy(node(a), &state, "wt", "n1", COPY_WITHIN));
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
        let gone = |_: String| std::future::ready(Err::<Vec<u8>, _>("connection refused".into()));
        let got = rt().block_on(copy(gone, &state, "wt", "n1", COPY_WITHIN));
        assert_eq!(got.files + got.lines, 0);
        let note = got.note("n1").unwrap();
        assert!(
            note.contains("n1") && note.contains("connection refused") && note.contains("1 more"),
            "{note}"
        );
        // One that hangs is cut off at the bound.
        let hangs = |_: String| std::future::pending::<Result<Vec<u8>, String>>();
        let t0 = std::time::Instant::now();
        let got = rt().block_on(copy(hangs, &state, "wt", "n1", Duration::from_millis(200)));
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert!(got.note("n1").unwrap().contains("not done within"));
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
