//! A session's token count for the tool hooks (#744, #752; ADR-0094,
//! addendum 2026-12-22): read from the agent's transcript on this machine,
//! sent as counts only, never the transcript or a path.
//!
//! - **Claude Code.** Every answer carries `message.usage`; the same answer
//!   is written several times while it streams, so the last one per
//!   `message.id` counts. A session's count is its transcript plus its
//!   sub-agents' (`<session>/subagents/**/agent-*.jsonl`); lines of another
//!   session (a fork carries its origin's history) do not count.
//! - **Codex.** The last `token_count` event of the rollout carries the
//!   session's sum (no 1 h part, no split per model).
//!
//! Each file is read from where the last report stopped: what was counted
//! up to there is kept in the hub's state, so a long session costs only its
//! new lines. When the time runs out, the count goes without this time (the
//! next report makes up for it: it is the whole count, not a delta).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The folder of what was counted per transcript.
pub const FOLDER: &str = "hook-tokens";
/// The most tags one report carries (the upstream refuses more than 25).
const MAX_TAGS: usize = 25;
/// How many answers back a repeated `message.id` is looked for.
const RECENT: usize = 32;
/// How much is read at once.
const CHUNK: usize = 1 << 20;

/// The tokens of some answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    #[serde(rename = "in")]
    pub input: u64,
    pub out: u64,
    pub cache_read: u64,
    /// 5 min and 1 h together.
    pub cache_write: u64,
    /// The 1 h part of `cache_write`.
    pub cache_write_1h: u64,
    /// An answer wrote to the cache without saying how much of it for 1 h:
    /// the 1 h part is unknown.
    #[serde(default)]
    pub split_unknown: bool,
}

impl Tokens {
    fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.out += o.out;
        self.cache_read += o.cache_read;
        self.cache_write += o.cache_write;
        self.cache_write_1h += o.cache_write_1h;
        self.split_unknown |= o.split_unknown;
    }

    fn sub(&mut self, o: &Tokens) {
        self.input = self.input.saturating_sub(o.input);
        self.out = self.out.saturating_sub(o.out);
        self.cache_read = self.cache_read.saturating_sub(o.cache_read);
        self.cache_write = self.cache_write.saturating_sub(o.cache_write);
        self.cache_write_1h = self.cache_write_1h.saturating_sub(o.cache_write_1h);
    }

    fn is_zero(&self) -> bool {
        self.input == 0
            && self.out == 0
            && self.cache_read == 0
            && self.cache_write == 0
            && self.cache_write_1h == 0
    }

    /// `tokens-<kind>[@<model>]:<n>`; with a model only the kinds that are
    /// not 0 (the upstream counts a missing one as 0).
    fn tags(&self, model: Option<&str>, with_1h: bool) -> Vec<String> {
        let mut kinds = vec![
            ("in", self.input),
            ("out", self.out),
            ("cache-read", self.cache_read),
            ("cache-write", self.cache_write),
        ];
        if with_1h && !self.split_unknown {
            kinds.push(("cache-write-1h", self.cache_write_1h));
        }
        let suffix = model.map(|m| format!("@{m}")).unwrap_or_default();
        kinds
            .into_iter()
            .filter(|(_, n)| model.is_none() || *n != 0)
            .map(|(k, n)| format!("tokens-{k}{suffix}:{n}"))
            .collect()
    }
}

/// `message.usage` of an answer.
#[derive(Debug, Default, Deserialize)]
struct Usage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_creation: Option<CacheCreation>,
}

#[derive(Debug, Default, Deserialize)]
struct CacheCreation {
    #[serde(default)]
    ephemeral_1h_input_tokens: u64,
}

impl From<&Usage> for Tokens {
    fn from(u: &Usage) -> Self {
        Tokens {
            input: u.input_tokens,
            out: u.output_tokens,
            cache_read: u.cache_read_input_tokens,
            cache_write: u.cache_creation_input_tokens,
            cache_write_1h: u
                .cache_creation
                .as_ref()
                .map_or(0, |c| c.ephemeral_1h_input_tokens),
            split_unknown: u.cache_creation.is_none() && u.cache_creation_input_tokens != 0,
        }
    }
}

/// A line of a Claude Code transcript, as far as it is read here.
#[derive(Deserialize)]
struct ClaudeLine {
    #[serde(default, rename = "sessionId")]
    session_id: Option<String>,
    #[serde(default)]
    message: Option<ClaudeMessage>,
}

#[derive(Deserialize)]
struct ClaudeMessage {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    usage: Option<Usage>,
}

/// A line of a Codex rollout, as far as it is read here.
#[derive(Deserialize)]
struct CodexLine {
    #[serde(default)]
    payload: Option<CodexPayload>,
}

#[derive(Deserialize)]
struct CodexPayload {
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    info: Option<CodexInfo>,
}

#[derive(Deserialize)]
struct CodexInfo {
    #[serde(default)]
    total_token_usage: Option<CodexUsage>,
}

#[derive(Debug, Deserialize)]
struct CodexUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_write_input_tokens: u64,
}

/// What was counted of one transcript up to `offset`.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Counted {
    /// The bytes read (to the end of the last whole line).
    offset: u64,
    /// The session it was counted for: another one starts again.
    #[serde(default)]
    session: Option<String>,
    /// Per model ("" for answers without a real model).
    #[serde(default)]
    models: BTreeMap<String, Tokens>,
    /// The first real model (the session's).
    #[serde(default)]
    first: Option<String>,
    /// The last answers: their id, model and count, so a repeat replaces it.
    #[serde(default)]
    recent: Vec<(String, String, Tokens)>,
    /// Codex: the last sum.
    #[serde(default)]
    codex: Option<Tokens>,
}

/// Which agent wrote the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Claude,
    Codex,
}

/// The tags of a session's count: its transcript at `transcript` and, for
/// Claude Code, its sub-agents'; `None` when there is nothing to count or
/// the time ran out (`until`).
pub fn session(
    state: &Path,
    kind: Kind,
    transcript: &Path,
    session: Option<&str>,
    until: Instant,
) -> Option<Vec<String>> {
    let main = count(state, kind, transcript, session, until)?;
    let mut models = main.models;
    // A session that changed its model names every one: what no tag names
    // the reader gives to the session's model, and it may have kept the
    // first or the last (review before 0.62.0, finding 4).
    let changed = models.keys().filter(|m| !m.is_empty()).count() > 1;
    let first = main.first.filter(|_| !changed);
    if kind == Kind::Claude {
        for f in subagent_files(transcript, session) {
            let c = count(state, kind, &f, session, until)?;
            for (m, t) in c.models {
                models.entry(m).or_default().add(&t);
            }
        }
    }
    tags(kind, &models, first.as_deref(), main.codex)
}

/// The tags of one sub-agent's count: its transcript at `transcript` alone;
/// a model other than the session's (`session_model`) gets its own tags.
pub fn subagent(
    state: &Path,
    kind: Kind,
    transcript: &Path,
    session: Option<&str>,
    session_model: Option<&str>,
    until: Instant,
) -> Option<Vec<String>> {
    let c = count(state, kind, transcript, session, until)?;
    tags(kind, &c.models, session_model, c.codex)
}

/// The tags: the sum, then per model other than `first` (none: every
/// model), as long as they fit (the sum always does).
fn tags(
    kind: Kind,
    models: &BTreeMap<String, Tokens>,
    first: Option<&str>,
    codex: Option<Tokens>,
) -> Option<Vec<String>> {
    if kind == Kind::Codex {
        return codex.map(|t| t.tags(None, false));
    }
    if models.is_empty() {
        return None;
    }
    let mut sum = Tokens::default();
    for t in models.values() {
        sum.add(t);
    }
    let mut out = sum.tags(None, true);
    let first = first.map(str::to_ascii_lowercase);
    for (m, t) in models {
        if m.is_empty() || first.as_deref() == Some(m.as_str()) || t.is_zero() {
            continue;
        }
        let more = t.tags(Some(m), true);
        if out.len() + more.len() > MAX_TAGS {
            break;
        }
        out.extend(more);
    }
    Some(out)
}

/// The sub-agents' transcripts of the session whose transcript is `main`.
fn subagent_files(main: &Path, session: Option<&str>) -> Vec<PathBuf> {
    let stem = session
        .map(str::to_string)
        .or_else(|| main.file_stem().map(|s| s.to_string_lossy().into_owned()));
    let (Some(dir), Some(stem)) = (main.parent(), stem) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut stack = vec![dir.join(stem).join("subagents")];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            let p = e.path();
            if t.is_dir() {
                stack.push(p);
            } else if t.is_file() {
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with("agent-") && name.ends_with(".jsonl") {
                    out.push(p);
                }
            }
        }
    }
    out.sort();
    out
}

/// The file in the state that keeps what was counted of `path`.
fn counted_file(state: &Path, path: &Path) -> PathBuf {
    let h = Sha256::digest(path.to_string_lossy().as_bytes());
    let hex: String = h[..16].iter().map(|b| format!("{b:02x}")).collect();
    state.join(FOLDER).join(format!("{hex}.json"))
}

/// Count `path` on from where the last count stopped, and keep it. `None`
/// when the file cannot be read or the time ran out before its end (what
/// was read is kept all the same).
fn count(
    state: &Path,
    kind: Kind,
    path: &Path,
    session: Option<&str>,
    until: Instant,
) -> Option<Counted> {
    let keep = counted_file(state, path);
    let mut c: Counted = std::fs::read(&keep)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    // A shorter file (written anew), or another session: count again.
    if len < c.offset || c.session.as_deref() != session {
        c = Counted {
            session: session.map(str::to_string),
            ..Default::default()
        };
    }
    let start = c.offset;
    f.seek(SeekFrom::Start(c.offset)).ok()?;
    let mut buf = Vec::with_capacity(CHUNK.min((len - c.offset) as usize + 1));
    let mut done = true;
    loop {
        if Instant::now() >= until {
            done = false;
            break;
        }
        let mut chunk = vec![0u8; CHUNK];
        let n = f.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        // Whole lines only: the last one may still be being written.
        let Some(end) = buf.iter().rposition(|&b| b == b'\n') else {
            continue;
        };
        for line in buf[..end].split(|&b| b == b'\n') {
            take(&mut c, kind, line, session);
        }
        c.offset += end as u64 + 1;
        buf.drain(..=end);
    }
    if c.offset != start || !keep.exists() {
        let _ = std::fs::create_dir_all(keep.parent().expect("in the folder"));
        let _ = std::fs::write(&keep, serde_json::to_vec(&c).expect("serialises"));
    }
    done.then_some(c)
}

/// Count one line.
fn take(c: &mut Counted, kind: Kind, line: &[u8], session: Option<&str>) {
    match kind {
        Kind::Claude => {
            // Only an answer's line carries a usage: the others are not parsed.
            if !contains(line, b"\"usage\"") {
                return;
            }
            let Ok(l) = serde_json::from_slice::<ClaudeLine>(line) else {
                return;
            };
            if let (Some(s), Some(own)) = (&l.session_id, session)
                && s != own
            {
                return;
            }
            let Some(m) = l.message else { return };
            let Some(u) = &m.usage else { return };
            let t = Tokens::from(u);
            let model = m
                .model
                .filter(|m| is_model_id(m))
                .map(|m| m.to_ascii_lowercase())
                .unwrap_or_default();
            if !model.is_empty() && c.first.is_none() {
                c.first = Some(model.clone());
            }
            if let Some(id) = m.id.filter(|i| !i.is_empty()) {
                if let Some(i) = c.recent.iter().position(|(r, _, _)| *r == id) {
                    let (_, m0, t0) = c.recent.remove(i);
                    if let Some(old) = c.models.get_mut(&m0) {
                        old.sub(&t0);
                    }
                }
                c.recent.push((id, model.clone(), t));
                if c.recent.len() > RECENT {
                    c.recent.remove(0);
                }
            }
            c.models.entry(model).or_default().add(&t);
        }
        Kind::Codex => {
            if !contains(line, b"token_count") {
                return;
            }
            let Ok(l) = serde_json::from_slice::<CodexLine>(line) else {
                return;
            };
            let Some(p) = l.payload else { return };
            if p.kind.as_deref() != Some("token_count") {
                return;
            }
            if let Some(u) = p.info.and_then(|i| i.total_token_usage) {
                c.codex = Some(Tokens {
                    input: u.input_tokens.saturating_sub(u.cached_input_tokens),
                    out: u.output_tokens,
                    cache_read: u.cached_input_tokens,
                    cache_write: u.cache_write_input_tokens,
                    ..Default::default()
                });
            }
        }
    }
}

/// Whether `m` looks like a model's id, as it may leave this machine:
/// `<synthetic>` is no model, and a gateway for a local model may name it by
/// its path (security review before 0.62.0, finding 1). An id may hold `/`,
/// `:` and `@` (`vendor/model`, `arn:…`, `model@version`).
pub fn is_model_id(m: &str) -> bool {
    let b = m.as_bytes();
    let drive = b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/';
    m.len() <= 100
        && !drive
        && b.first().is_some_and(u8::is_ascii_alphanumeric)
        && b.iter()
            .all(|c| c.is_ascii_alphanumeric() || b"._:/@[]-".contains(c))
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::time::Duration;

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(10)
    }

    fn answer(
        session: &str,
        id: &str,
        model: &str,
        out: u64,
        write: u64,
        h1: Option<u64>,
    ) -> String {
        let split = h1
            .map(|h| format!(r#","cache_creation":{{"ephemeral_5m_input_tokens":{},"ephemeral_1h_input_tokens":{h}}}"#, write - h))
            .unwrap_or_default();
        format!(
            r#"{{"type":"assistant","sessionId":"{session}","message":{{"id":"{id}","model":"{model}","content":[{{"type":"text","text":"usage of x"}}],"usage":{{"input_tokens":3,"output_tokens":{out},"cache_read_input_tokens":100,"cache_creation_input_tokens":{write}{split}}}}}}}"#
        ) + "\n"
    }

    fn append(path: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    /// The count of `session-usage.py`: the last usage per answer, the
    /// sub-agents' with their own model, a fork's lines left out.
    #[test]
    fn a_sessions_count_is_its_answers_and_its_subagents() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let main = dir.path().join("s1.jsonl");
        // The same answer streamed twice: only the last counts.
        append(&main, &answer("s1", "a", "claude-opus-5-5", 5, 10, Some(4)));
        append(
            &main,
            &answer("s1", "a", "claude-opus-5-5", 50, 10, Some(4)),
        );
        append(
            &main,
            r#"{"type":"user","sessionId":"s1","message":{"role":"user","content":"hi"}}"#,
        );
        append(&main, "\n");
        // A fork's history (another session) does not count.
        append(&main, &answer("s0", "z", "claude-opus-5-5", 999, 0, None));
        append(&main, &answer("s1", "b", "<synthetic>", 0, 0, None));
        let sub = dir.path().join("s1").join("subagents");
        std::fs::create_dir_all(&sub).unwrap();
        append(
            &sub.join("agent-x.jsonl"),
            &answer("s1", "c", "claude-haiku-5-5", 7, 20, Some(5)),
        );
        append(
            &sub.join("journal.jsonl"),
            &answer("s1", "d", "x", 1000, 0, None),
        );

        let tags = session(&state, Kind::Claude, &main, Some("s1"), later()).unwrap();
        assert_eq!(
            tags,
            [
                "tokens-in:9",
                "tokens-out:57",
                "tokens-cache-read:300",
                "tokens-cache-write:30",
                "tokens-cache-write-1h:9",
                "tokens-in@claude-haiku-5-5:3",
                "tokens-out@claude-haiku-5-5:7",
                "tokens-cache-read@claude-haiku-5-5:100",
                "tokens-cache-write@claude-haiku-5-5:20",
                "tokens-cache-write-1h@claude-haiku-5-5:5",
            ]
        );

        // Read on from where it stopped: a repeat of the last answer replaces it.
        append(&main, &answer("s1", "b", "<synthetic>", 0, 0, None));
        append(&main, &answer("s1", "e", "claude-opus-5-5", 1, 0, None));
        let again = session(&state, Kind::Claude, &main, Some("s1"), later()).unwrap();
        assert_eq!(again[0], "tokens-in:12");
        assert_eq!(again[1], "tokens-out:58");

        // One sub-agent alone, another model than the session's.
        let one = subagent(
            &state,
            Kind::Claude,
            &sub.join("agent-x.jsonl"),
            Some("s1"),
            Some("claude-opus-5-5"),
            later(),
        )
        .unwrap();
        assert_eq!(one[1], "tokens-out:7");
        assert!(one.contains(&"tokens-out@claude-haiku-5-5:7".to_string()));
    }

    /// A session that changed its model names each of its models: the reader
    /// gives what no tag names to one model of the session, and which one it
    /// kept, the first or the last, is not known here (review before 0.62.0,
    /// finding 4).
    #[test]
    fn a_session_that_changed_its_model_names_both() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("s.jsonl");
        append(&main, &answer("s", "a", "m-1", 2, 0, None));
        append(&main, &answer("s", "b", "m-2", 3, 0, None));
        let tags = session(dir.path(), Kind::Claude, &main, Some("s"), later()).unwrap();
        assert_eq!(tags[1], "tokens-out:5");
        for t in ["tokens-out@m-1:2", "tokens-out@m-2:3"] {
            assert!(tags.contains(&t.to_string()), "{t}: {tags:?}");
        }
    }

    /// Only what looks like a model's id leaves the machine: a gateway for a
    /// local model may name it by its path (security review before 0.62.0,
    /// finding 1). Its tokens stay in the sum.
    #[test]
    fn a_model_that_is_a_path_is_counted_and_not_named() {
        let dir = tempfile::tempdir().unwrap();
        for (i, odd) in ["/home/me/x.gguf", "C:/Users/me/x.gguf", &"m".repeat(200)]
            .into_iter()
            .enumerate()
        {
            let main = dir.path().join(format!("s{i}.jsonl"));
            append(&main, &answer("s", "a", "m-1", 2, 0, None));
            append(&main, &answer("s", "b", odd, 3, 0, None));
            let tags = session(dir.path(), Kind::Claude, &main, Some("s"), later()).unwrap();
            assert_eq!(tags[1], "tokens-out:5");
            assert!(tags.iter().all(|t| !t.contains('@')), "{tags:?}");
        }
    }

    /// A line still being written is read when it is whole; a cache write
    /// without its split leaves the 1 h tag out.
    #[test]
    fn a_half_line_waits_and_an_unknown_split_drops_the_1h_tag() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state");
        let main = dir.path().join("s.jsonl");
        let a = answer("s", "a", "m-1", 2, 8, None);
        append(&main, &a[..a.len() / 2]);
        assert_eq!(
            session(&state, Kind::Claude, &main, Some("s"), later()),
            None
        );
        append(&main, &a[a.len() / 2..]);
        let tags = session(&state, Kind::Claude, &main, Some("s"), later()).unwrap();
        assert_eq!(tags.len(), 4, "{tags:?}");
        assert_eq!(tags[1], "tokens-out:2");
    }

    /// Out of time: no count this time, what was read is kept.
    #[test]
    fn no_time_gives_no_count() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("s.jsonl");
        append(&main, &answer("s", "a", "m", 2, 0, None));
        let past = Instant::now() - Duration::from_millis(1);
        assert_eq!(
            session(dir.path(), Kind::Claude, &main, Some("s"), past),
            None
        );
        assert!(session(dir.path(), Kind::Claude, &main, Some("s"), later()).is_some());
    }

    /// Codex: the last `token_count` is the session's sum.
    #[test]
    fn codex_takes_the_last_token_count() {
        let dir = tempfile::tempdir().unwrap();
        let rollout = dir.path().join("rollout-1.jsonl");
        let tc = |i: u64, c: u64, o: u64| {
            format!(
                r#"{{"type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{i},"cached_input_tokens":{c},"output_tokens":{o}}}}}}}}}"#
            ) + "\n"
        };
        append(&rollout, &tc(100, 40, 5));
        append(&rollout, &tc(300, 200, 9));
        let tags = session(dir.path(), Kind::Codex, &rollout, None, later()).unwrap();
        assert_eq!(
            tags,
            [
                "tokens-in:100",
                "tokens-out:9",
                "tokens-cache-read:200",
                "tokens-cache-write:0"
            ]
        );
    }
}
