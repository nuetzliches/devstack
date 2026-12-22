//! The hooks of the pools' skills (ADR-0094), given to the coding agents.
//!
//! - **The index.** Each sync of the pools' skills writes `agent-hooks.json`
//!   in the hub's state: every hook of a skill the user accepted and has
//!   switched on, as the version they agreed to has it, with the
//!   repositories the skill is bound to, and the agents that get them.
//! - **One entry per agent and event.** Into the hook configuration of each
//!   agent switched on that has `[agent.hooks]` in the agent table, the hub
//!   writes one entry per event that has hooks: `devstack hook <event>
//!   --agent <id>`. The entry stays the same whatever the hooks say (Codex
//!   asks the user to trust a hook again when it changes); the user's own
//!   entries and the file's other keys stay as they are. An agent switched
//!   off, or an event without hooks, loses the entry.
//! - **The dispatcher** ([`run`]) is what that entry starts. It reads the
//!   index and the hub's state from disk (no hub needs to run), picks the
//!   hooks that apply (the working tree is of a bound repository, the bound
//!   upstream is accepted or the agent has it as a server of its own, the
//!   pattern matches the prompt, not given yet in
//!   this session) and prints their texts. It never blocks a prompt: on
//!   any error it prints nothing.

use crate::activity::{HookRef, Record, tree_of};
use devstack_node::hooks::{Event, Hook, MAX_CONTEXT, Once};
use devstack_skills::agents::{Agent, HookFormat};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The index in the hub's state.
pub const INDEX: &str = "agent-hooks.json";
/// What the hub's entries start with: how it knows its own.
const COMMAND: &str = "devstack hook ";
/// The seconds an agent gives the dispatcher.
const TIMEOUT: u64 = 5;
/// The folder of what each session was given.
const SESSIONS: &str = "hook-sessions";
/// The folder of the sessions that ended, kept for the next start.
const ENDED: &str = "hook-ended";
/// What a session was given is forgotten after this long.
const KEEP: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// A hook of an installed skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub pool: String,
    pub set: String,
    pub skill: String,
    /// Its place in the skill's `hooks.toml`.
    pub index: usize,
    /// The repositories its skill is bound to; none: every one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<String>,
    #[serde(flatten)]
    pub hook: Hook,
}

impl Entry {
    fn key(&self) -> String {
        format!("{}/{}/{}#{}", self.pool, self.set, self.skill, self.index)
    }

    fn reference(&self) -> HookRef {
        HookRef {
            pool: self.pool.clone(),
            set: self.set.clone(),
            skill: self.skill.clone(),
            index: self.index,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub hooks: Vec<Entry>,
    /// The agents (ids) whose configuration has the hub's entries.
    #[serde(default)]
    pub agents: Vec<String>,
    /// The agents switched on that get no hooks (no `[agent.hooks]`), by
    /// name: what `devstack doctor` and the Skills page tell.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<String>,
}

pub fn read_index(state: &Path) -> Index {
    std::fs::read(state.join(INDEX))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The events an agent's configuration can carry an entry for.
const AGENT_EVENTS: [Event; 6] = [
    Event::SessionStart,
    Event::PromptSubmit,
    Event::SessionEnd,
    Event::Stop,
    Event::SubagentStart,
    Event::SubagentStop,
];

/// An event's name in an agent's configuration; `None`: the agent has no
/// such event. `lane-stop` is no agent's: its texts follow `devstack lane
/// stop`'s output. Codex documented no end of a session (#462). Both call
/// `Stop` at the end of each answer (#672), and `SubagentStart` and
/// `SubagentStop` around a sub-agent (#752); Codex wants JSON or nothing on
/// stdout there, and the dispatcher prints nothing.
fn event_name(format: HookFormat, e: Event) -> Option<&'static str> {
    match (format, e) {
        (HookFormat::Claude | HookFormat::Codex, Event::SessionStart) => Some("SessionStart"),
        (HookFormat::Claude | HookFormat::Codex, Event::PromptSubmit) => Some("UserPromptSubmit"),
        (HookFormat::Claude | HookFormat::Codex, Event::Stop) => Some("Stop"),
        (HookFormat::Claude | HookFormat::Codex, Event::SubagentStart) => Some("SubagentStart"),
        (HookFormat::Claude | HookFormat::Codex, Event::SubagentStop) => Some("SubagentStop"),
        (HookFormat::Claude, Event::SessionEnd) => Some("SessionEnd"),
        (HookFormat::Codex, Event::SessionEnd) | (_, Event::LaneStop) => None,
    }
}

/// Whether the agent `id` reports the end of each answer (`stop`).
pub fn has_stop(id: &str) -> bool {
    devstack_skills::agents::get(id)
        .and_then(|a| a.hooks.as_ref())
        .is_some_and(|h| event_name(h.format, Event::Stop).is_some())
}

/// Whether the agent `id` reports the end of a session (`session-end`).
pub fn has_session_end(id: &str) -> bool {
    devstack_skills::agents::get(id)
        .and_then(|a| a.hooks.as_ref())
        .is_some_and(|h| event_name(h.format, Event::SessionEnd).is_some())
}

/// The hub's entry for `agent` on `event`.
fn command(event: Event, agent: &str) -> String {
    format!("{COMMAND}{} --agent {agent}", event.as_str())
}

fn is_ours(handler: &Value) -> bool {
    handler
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|c| c.starts_with(COMMAND) && c.contains(" --agent "))
}

/// Bring the hook configuration `file` of `agent` to the hub's entries for
/// `events` (none: take them out). Written only when that changes it;
/// a file that is not a JSON object is left alone, with why.
pub fn configure(
    file: &Path,
    format: HookFormat,
    agent: &str,
    events: &[Event],
) -> Result<(), String> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    if text.is_none() && events.is_empty() {
        return Ok(());
    }
    let src = text.as_deref().map(|t| t.trim_start_matches('\u{feff}'));
    let mut doc: IndexMap<String, Box<RawValue>> = match src {
        Some(t) if !t.trim().is_empty() => serde_json::from_str(t).map_err(|e| {
            format!(
                "{}: not a JSON object ({e}): hooks not written",
                file.display()
            )
        })?,
        _ => IndexMap::new(),
    };
    let mut hooks: IndexMap<String, Box<RawValue>> = match doc.get("hooks") {
        Some(h) => serde_json::from_str(h.get()).map_err(|e| {
            format!(
                "{}: `hooks` is not an object ({e}): hooks not written",
                file.display()
            )
        })?,
        None => IndexMap::new(),
    };
    let mut changed = false;
    for e in AGENT_EVENTS {
        let Some(name) = event_name(format, e) else {
            continue;
        };
        let before: Value = match hooks.get(name) {
            Some(r) => serde_json::from_str(r.get()).map_err(|e| e.to_string())?,
            None => Value::Null,
        };
        let mut groups: Vec<Value> = match &before {
            Value::Array(a) => a.clone(),
            Value::Null => Vec::new(),
            _ => {
                return Err(format!(
                    "{}: `hooks.{name}` is not a list: hooks not written",
                    file.display()
                ));
            }
        };
        // The hub's entries out, and the groups that held only them.
        groups.retain_mut(|g| {
            let Some(list) = g.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let had = list.len();
            list.retain(|h| !is_ours(h));
            !(list.is_empty() && had > 0)
        });
        if events.contains(&e) {
            groups.push(serde_json::json!({
                "hooks": [{ "type": "command", "command": command(e, agent), "timeout": TIMEOUT }]
            }));
        }
        let after = if groups.is_empty() {
            Value::Null
        } else {
            Value::Array(groups)
        };
        if after == before {
            continue;
        }
        changed = true;
        if after.is_null() {
            hooks.shift_remove(name);
        } else {
            let raw = serde_json::to_string_pretty(&after).expect("serialises");
            hooks.insert(
                name.to_string(),
                RawValue::from_string(raw).expect("valid JSON"),
            );
        }
    }
    if !changed {
        return Ok(());
    }
    if hooks.is_empty() {
        doc.shift_remove("hooks");
    } else {
        let raw = serde_json::to_string_pretty(&hooks).expect("serialises");
        doc.insert(
            "hooks".into(),
            RawValue::from_string(raw).expect("valid JSON"),
        );
    }
    let mut out = serde_json::to_string_pretty(&doc).expect("serialises");
    out.push('\n');
    write(file, out.as_bytes())
}

/// Write `bytes` to `path` through a file beside it.
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension(format!("devstack-{:08x}.tmp", rand::random::<u32>()));
    std::fs::write(&tmp, bytes)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("{}: {e}", path.display())
        })
}

/// Write the index, and bring each agent's configuration to it: the
/// agents switched on (`on`) with `[agent.hooks]` get an entry per event
/// that has hooks, every other one of the table loses the hub's. `file`
/// says where an agent's configuration is (the table's; tests: another).
/// Why a file could not be written.
pub fn apply(
    state: &Path,
    hooks: Vec<Entry>,
    on: &dyn Fn(&Agent) -> bool,
    file: &dyn Fn(&Agent) -> Option<PathBuf>,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut events: Vec<Event> = Vec::new();
    for h in &hooks {
        if AGENT_EVENTS.contains(&h.hook.event) && !events.contains(&h.hook.event) {
            events.push(h.hook.event);
        }
    }
    let mut index = Index {
        hooks,
        ..Default::default()
    };
    for a in devstack_skills::agents::all() {
        let enabled = on(a);
        let Some(adapter) = &a.hooks else {
            if enabled && !index.hooks.is_empty() {
                index.without.push(a.name.clone());
            }
            continue;
        };
        let Some(path) = file(a) else { continue };
        let want: &[Event] = if enabled { &events } else { &[] };
        // An agent's folder that is not there: the agent is not either.
        if !want.is_empty() && !path.parent().is_some_and(Path::is_dir) {
            continue;
        }
        match configure(&path, adapter.format, &a.id, want) {
            Ok(()) if !want.is_empty() => index.agents.push(a.id.clone()),
            Ok(()) => {}
            Err(e) if !want.is_empty() => errors.push(e),
            // Nothing to write there: a file the hub cannot read is not
            // the user's concern on the Skills page.
            Err(_) => {}
        }
    }
    if read_index(state) != index
        && let Err(e) = write(
            &state.join(INDEX),
            &serde_json::to_vec_pretty(&index).expect("serialises"),
        )
    {
        errors.push(e);
    }
    errors
}

// -------------------------------------------------------------- dispatcher

/// What an agent hands a hook on stdin, as far as the dispatcher reads it.
#[derive(Debug, Default, Deserialize)]
struct Input {
    #[serde(default, alias = "sessionId")]
    session_id: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    /// Why a session starts: `startup`, `resume`, `clear`, `compact`.
    #[serde(default)]
    source: Option<String>,
    /// The session's transcript: named at the next start (`session-end`),
    /// and recorded for the timeline (its path only).
    #[serde(default, alias = "transcriptPath")]
    transcript_path: Option<String>,
    /// The model, where the agent says it (Codex on every event, Claude
    /// Code on some session starts): a string, or an object with an `id`.
    #[serde(default)]
    model: Option<Value>,
    #[serde(default)]
    effort: Option<Value>,
    /// The sub-agent (`subagent-start`, `subagent-stop`): its id, …
    #[serde(default, alias = "agentId")]
    agent_id: Option<String>,
    /// … its type (`Explore`, or the name of an agent of one's own) …
    #[serde(default, alias = "agentType")]
    agent_type: Option<String>,
    /// … and its transcript (`subagent-stop`), read here for its count.
    #[serde(default, alias = "agentTranscriptPath")]
    agent_transcript_path: Option<String>,
}

/// The end of a session, kept for the next start in its working tree.
#[derive(Debug, Serialize, Deserialize)]
struct Ended {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transcript_path: Option<String>,
    at: String,
}

/// Where the dispatcher looks things up: the hub's state and git.
pub struct Lookup<'a> {
    pub state: &'a Path,
    /// The `origin` of the working tree at a path.
    pub origin: &'a dyn Fn(&Path) -> Option<String>,
    /// Whether a pool's upstream (pool, name) is there for the agent in
    /// the working tree (`cwd`): accepted in the hub, or configured in the
    /// agent itself at the same URL (#473).
    pub accepted: &'a dyn Fn(&str, &str, Option<&Path>) -> bool,
    /// Where an error goes (the hub's diagnostic log).
    pub warn: &'a dyn Fn(String),
    /// Call the tool of a pool's upstream (pool, name, tool, arguments)
    /// through a hub that runs: the text of its answer, or why not (#672).
    pub call: &'a CallTool<'a>,
}

/// Calls a pool upstream's tool: (pool, name, tool, arguments) → its text.
/// Within the given time at most, the hub's proof included.
pub type CallTool<'a> =
    dyn Fn(&str, &str, &str, Value, std::time::Duration) -> Result<String, String> + 'a;

/// The texts of the hooks of `event` that apply to the agent `agent` in
/// the session `input` describes, joined; empty when none (or on any
/// error: a hook never stands in a prompt's way).
pub fn run(event: Event, agent: &str, input: &str, at: &Lookup<'_>) -> String {
    let input: Input = serde_json::from_str(input).unwrap_or_default();
    let index = match std::fs::read(at.state.join(INDEX)) {
        Ok(b) => match serde_json::from_slice::<Index>(&b) {
            Ok(i) => i,
            Err(e) => {
                (at.warn)(format!("{INDEX}: {e}"));
                return String::new();
            }
        },
        Err(_) => return String::new(),
    };
    if !index.agents.iter().any(|a| a == agent) {
        return String::new();
    }
    let cwd = input.cwd.as_deref().map(PathBuf::from);
    let mut origin: Option<Option<String>> = None;
    // No text reaches the agent at these: the tools are told, and the end
    // is kept for the next start.
    if event == Event::SessionEnd || event.tools_only() {
        if event == Event::SessionEnd
            && let Some(refs) = end(agent, &input, &index, cwd.as_deref(), at)
        {
            record(at, event, agent, &input, cwd.as_deref(), refs, true);
        }
        call_tools(
            event,
            agent,
            &input,
            &index,
            cwd.as_deref(),
            &mut origin,
            at,
        );
        return String::new();
    }
    let session = input
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|s| at.state.join(SESSIONS).join(session_file(agent, s)));
    let mut given: Vec<String> = session
        .as_ref()
        .and_then(|p| std::fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if event == Event::SessionStart {
        prune(&at.state.join(SESSIONS));
        prune(&at.state.join(crate::tokens::FOLDER));
        // The context was emptied: what it was given is gone with it.
        if matches!(input.source.as_deref(), Some("clear" | "compact")) {
            given.clear();
        }
    }
    let prompt = input.prompt.as_deref().unwrap_or("");
    let mut out: Vec<String> = Vec::new();
    let mut refs: Vec<HookRef> = Vec::new();
    let before = given.len();
    for h in index
        .hooks
        .iter()
        .filter(|h| h.hook.event == event && h.hook.tool.is_none())
    {
        if !applies(h, cwd.as_deref(), &mut origin, at) {
            continue;
        }
        let matched = match &h.hook.pattern {
            Some(p) => match regex::Regex::new(p).ok().and_then(|r| r.find(prompt)) {
                Some(m) => Some(m.as_str().trim().to_string()),
                None => continue,
            },
            None => None,
        };
        let key = match (h.hook.once, matched) {
            (Once::Match, Some(m)) => format!("{}\0{m}", h.key()),
            _ => h.key(),
        };
        if given.contains(&key) {
            continue;
        }
        given.push(key);
        out.push(h.hook.context.clone());
        refs.push(h.reference());
    }
    if event == Event::SessionStart
        && let Some(cwd) = &cwd
        && let Some(texts) = ended(agent, &index, cwd, &mut origin, at, &mut refs)
    {
        out.push(texts);
    }
    // The tools after the skills' texts: what they answer is a hook's text.
    for (h, text) in call_tools(
        event,
        agent,
        &input,
        &index,
        cwd.as_deref(),
        &mut origin,
        at,
    ) {
        out.push(text);
        refs.push(h.reference());
    }
    // A session's start always, to know the session; a prompt only when it
    // was given something.
    if event == Event::SessionStart || !refs.is_empty() {
        record(at, event, agent, &input, cwd.as_deref(), refs, false);
    }
    if let Some(p) = &session
        && (given.len() != before || event == Event::SessionStart)
    {
        let _ = std::fs::create_dir_all(p.parent().expect("in the sessions folder"));
        if let Err(e) = write(p, &serde_json::to_vec(&given).expect("serialises")) {
            (at.warn)(e);
        }
    }
    out.join("\n\n")
}

/// Whether a hook applies in the working tree at `cwd`: its upstream
/// accepted, its skill's repositories matching the tree's `origin` (asked
/// once, kept in `origin`).
fn applies(
    h: &Entry,
    cwd: Option<&Path>,
    origin: &mut Option<Option<String>>,
    at: &Lookup<'_>,
) -> bool {
    if let Some(u) = &h.hook.upstream
        && !(at.accepted)(&h.pool, u, cwd)
    {
        return false;
    }
    repo_applies(h, cwd, origin, at)
}

/// Whether the working tree at `cwd` is of a repository `h`'s skill is
/// bound to (any, when it is bound to none).
fn repo_applies(
    h: &Entry,
    cwd: Option<&Path>,
    origin: &mut Option<Option<String>>,
    at: &Lookup<'_>,
) -> bool {
    if !h.repos.is_empty() {
        let o = origin.get_or_insert_with(|| cwd.and_then(|c| (at.origin)(c)));
        if !o
            .as_deref()
            .is_some_and(|o| devstack_node::skills::repo_matches(&h.repos, o))
        {
            return false;
        }
    }
    true
}

/// Call the tool of each tool hook of `event` that applies (#672), in the
/// order of the index; the hooks whose tool answered with a text, and the
/// text, trimmed and cut to [`MAX_CONTEXT`]. A failed call gives nothing
/// and goes to the diagnostic log.
///
/// What the upstream is told is only this: the event, the session, the
/// agent, the working tree's `origin`, the model and the effort; for a
/// sub-agent its id and type; at the end of an answer, of a session or of a
/// sub-agent the token count, read from the transcript here. Never the
/// prompt, the transcript or a local path (review cards on #672, point 2,
/// and on #752, points 2 and 3).
fn call_tools<'i>(
    event: Event,
    agent: &str,
    input: &Input,
    index: &'i Index,
    cwd: Option<&Path>,
    origin: &mut Option<Option<String>>,
    at: &Lookup<'_>,
) -> Vec<(&'i Entry, String)> {
    let mut out = Vec::new();
    let mut args: Option<Value> = None;
    // One budget for all calls of this event, inside the agent's limit for
    // the whole dispatcher, so the skills' texts are still printed when an
    // upstream hangs (review before 0.57.0, finding 4).
    let until = std::time::Instant::now() + TOOLS_WITHIN;
    for h in &index.hooks {
        let (Some(tool), Some(upstream)) = (&h.hook.tool, &h.hook.upstream) else {
            continue;
        };
        // The hub calls only an upstream the member accepted there: one the
        // agent set up of its own (#473) has a login the hub does not hold.
        if h.hook.event != event
            || !crate::upstreams::Upstreams::pool_accepted(at.state, &h.pool, upstream)
            || !repo_applies(h, cwd, origin, at)
        {
            continue;
        }
        let args = args
            .get_or_insert_with(|| {
                let repo = origin
                    .get_or_insert_with(|| cwd.and_then(|c| (at.origin)(c)))
                    .clone();
                let mut a = tool_args(event, agent, input, repo);
                if let Some(t) = tokens_of(event, agent, input, &a, at.state) {
                    a["tokens"] = t.into();
                }
                a
            })
            .clone();
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left < CALL_AT_LEAST {
            (at.warn)(format!("{upstream}__{tool}: no time left for it"));
            continue;
        }
        match (at.call)(&h.pool, upstream, tool, args, left.min(CALL_WITHIN)) {
            Ok(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    out.push((h, text.chars().take(MAX_CONTEXT).collect()));
                }
            }
            Err(e) => (at.warn)(format!("{upstream}__{tool}: {e}")),
        }
    }
    out
}

/// The arguments of a tool hook's call.
fn tool_args(event: Event, agent: &str, input: &Input, repo: Option<String>) -> Value {
    let mut a = serde_json::Map::new();
    a.insert("event".into(), event.as_str().into());
    a.insert("agent".into(), agent.into());
    if let Some(s) = input.session_id.as_deref().filter(|s| !s.is_empty()) {
        a.insert("session".into(), s.into());
    }
    if let Some(r) = repo.as_deref().and_then(public_repo) {
        a.insert("repo".into(), r.into());
    }
    let model = input
        .model
        .as_ref()
        .and_then(|m| m.as_str().or_else(|| m["id"].as_str()))
        .map(str::to_string)
        .or_else(|| input.transcript_path.as_deref().and_then(transcript_model));
    if let Some(m) = model {
        a.insert("model".into(), m.into());
    }
    let effort = input
        .effort
        .as_ref()
        .and_then(|e| e.as_str().or_else(|| e["level"].as_str()))
        .map(str::to_string)
        .or_else(|| std::env::var("CLAUDE_EFFORT").ok())
        .filter(|e| !e.is_empty());
    if let Some(e) = effort {
        a.insert("effort".into(), e.into());
    }
    if matches!(event, Event::SubagentStart | Event::SubagentStop) {
        let name = regex::Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:@/-]{0,99}$").expect("valid");
        for (key, v) in [
            ("subagent", &input.agent_id),
            ("subagent_type", &input.agent_type),
        ] {
            if let Some(v) = v.as_deref().filter(|v| name.is_match(v)) {
                a.insert(key.into(), v.into());
            }
        }
    }
    Value::Object(a)
}

/// How long the token count may take: the rest of the event's budget is
/// the calls' (review card on #752, point 4).
const TOKENS_WITHIN: std::time::Duration = std::time::Duration::from_secs(1);

/// The token count for the tool hooks of `event` (#744): the session's at
/// the end of an answer or of the session, the sub-agent's at its end;
/// `None` on other events, without a transcript, or out of time.
fn tokens_of(
    event: Event,
    agent: &str,
    input: &Input,
    args: &Value,
    state: &Path,
) -> Option<Vec<String>> {
    let kind = match devstack_skills::agents::get(agent)?.hooks.as_ref()?.format {
        HookFormat::Claude => crate::tokens::Kind::Claude,
        HookFormat::Codex => crate::tokens::Kind::Codex,
    };
    let session = input.session_id.as_deref().filter(|s| !s.is_empty());
    let until = std::time::Instant::now() + TOKENS_WITHIN;
    match event {
        Event::Stop | Event::SessionEnd => {
            let t = input.transcript_path.as_deref().filter(|s| !s.is_empty())?;
            crate::tokens::session(state, kind, Path::new(t), session, until)
        }
        Event::SubagentStop => {
            let t = input
                .agent_transcript_path
                .as_deref()
                .filter(|s| !s.is_empty())?;
            let model = args["model"].as_str();
            crate::tokens::subagent(state, kind, Path::new(t), session, model, until)
        }
        _ => None,
    }
}

/// How much of a transcript's end is read for its model.
const TRANSCRIPT_TAIL: u64 = 256 * 1024;

/// The model of the last answer in the transcript at `path` (JSON lines):
/// `message.model` of the last line of `"type": "assistant"` in its tail,
/// never a key of that name in a tool's input or result (security review
/// before 0.57.0, finding 4). Only what looks like a model's id is taken;
/// `<synthetic>` is no model.
fn transcript_model(path: &str) -> Option<String> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TRANSCRIPT_TAIL)))
        .ok()?;
    let mut buf = Vec::new();
    f.take(TRANSCRIPT_TAIL).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let id = regex::Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:/\[\]-]{0,99}$").expect("valid");
    text.lines().rev().find_map(|line| {
        let v: Value = serde_json::from_str(line).ok()?;
        if v["type"] != "assistant" {
            return None;
        }
        let m = v["message"]["model"].as_str()?;
        id.is_match(m).then(|| m.to_string())
    })
}

/// An `origin` as it may leave this machine: a remote's address without
/// the credentials or the query a URL can carry; `None` for a path of this
/// machine (`D:\…`, `/…`, `file://`, a relative or UNC path), which says
/// nothing about the repository elsewhere (security review before 0.57.0,
/// finding 2).
fn public_repo(origin: &str) -> Option<String> {
    let o = origin.trim();
    if let Some((scheme, rest)) = o.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "https" | "http" | "ssh" | "git" | "git+ssh" | "ssh+git"
        ) {
            return None;
        }
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if host.is_empty() {
            return None;
        }
        return Some(format!("{scheme}://{host}/{path}"));
    }
    // scp-like `user@host:path`: a user name, no password, and a host.
    let (user_host, path) = o.split_once(':')?;
    let host = user_host.rsplit_once('@').map_or(user_host, |(_, h)| h);
    let local = host.len() <= 1
        || host.contains(['/', '\\'])
        || o.starts_with(['/', '\\', '.'])
        || path.starts_with('\\');
    (!local && !path.is_empty()).then(|| o.to_string())
}

/// The file that keeps the end of `agent`'s last session in `tree`.
fn ended_file(state: &Path, agent: &str, tree: &str) -> PathBuf {
    let h = Sha256::digest(format!("{agent}\0{tree}").as_bytes());
    state
        .join(ENDED)
        .join(format!("{}.json", &devstack_node::skills::hex(&h)[..32]))
}

/// What happened, into the activity (#482): never the prompt or a text.
fn record(
    at: &Lookup<'_>,
    event: Event,
    agent: &str,
    input: &Input,
    cwd: Option<&Path>,
    hooks: Vec<HookRef>,
    recorded: bool,
) {
    let r = Record::Hook {
        at: crate::activity::now_ms(),
        event: event.as_str().into(),
        agent: agent.into(),
        session: input.session_id.clone().filter(|s| !s.is_empty()),
        tree: cwd.map(tree_of).unwrap_or_default(),
        hooks,
        recorded,
        transcript: input.transcript_path.clone().filter(|s| !s.is_empty()),
    };
    if let Err(e) = crate::activity::write(at.state, &r) {
        (at.warn)(e);
    }
}

/// `session-end`: the session can be told nothing any more. Where a
/// `session-end` hook applies in its working tree, keep that it ended, for
/// the next start of the same agent there ([`ended`]). The hooks it was
/// kept for; `None` when none applies.
fn end(
    agent: &str,
    input: &Input,
    index: &Index,
    cwd: Option<&Path>,
    at: &Lookup<'_>,
) -> Option<Vec<HookRef>> {
    let cwd = cwd?;
    let mut origin = None;
    let refs: Vec<HookRef> = index
        .hooks
        .iter()
        .filter(|h| h.hook.event == Event::SessionEnd && h.hook.tool.is_none())
        .filter(|h| applies(h, Some(cwd), &mut origin, at))
        .map(Entry::reference)
        .collect();
    if refs.is_empty() {
        return None;
    }
    let file = ended_file(at.state, agent, &tree_of(cwd));
    let record = Ended {
        session_id: input.session_id.clone().filter(|s| !s.is_empty()),
        transcript_path: input.transcript_path.clone().filter(|s| !s.is_empty()),
        at: jiff::ZonedDateTime::now()
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string(),
    };
    let _ = std::fs::create_dir_all(file.parent().expect("in the folder of ends"));
    if let Err(e) = write(&file, &serde_json::to_vec(&record).expect("serialises")) {
        (at.warn)(e);
    }
    Some(refs)
}

/// At a session's start: the texts of the `session-end` hooks for the
/// previous session of `agent` in this working tree, if one ended there
/// since, with a line that names it. Given once: the record goes.
fn ended(
    agent: &str,
    index: &Index,
    cwd: &Path,
    origin: &mut Option<Option<String>>,
    at: &Lookup<'_>,
    refs: &mut Vec<HookRef>,
) -> Option<String> {
    prune(&at.state.join(ENDED));
    let file = ended_file(at.state, agent, &tree_of(cwd));
    let record: Ended = serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
    let _ = std::fs::remove_file(&file);
    let given: Vec<&Entry> = index
        .hooks
        .iter()
        .filter(|h| h.hook.event == Event::SessionEnd && h.hook.tool.is_none())
        .filter(|h| applies(h, Some(cwd), origin, at))
        .collect();
    if given.is_empty() {
        return None;
    }
    refs.extend(given.iter().map(|h| h.reference()));
    let texts: Vec<&str> = given.iter().map(|h| h.hook.context.as_str()).collect();
    let mut which = Vec::new();
    if let Some(id) = &record.session_id {
        which.push(format!("session `{id}`"));
    }
    if let Some(t) = &record.transcript_path {
        which.push(format!("transcript `{t}`"));
    }
    let which = if which.is_empty() {
        String::new()
    } else {
        format!(" ({})", which.join(", "))
    };
    Some(format!(
        "The previous session in this working tree{which} ended at {}. What follows was meant for its end:\n\n{}",
        record.at,
        texts.join("\n\n")
    ))
}

/// The texts of the hooks of `event` that apply in the working tree at
/// `cwd`, for every agent: `lane-stop`, whose texts follow `devstack lane
/// stop`'s output. Empty when none, or on any error.
pub fn texts_for(event: Event, cwd: &Path, at: &Lookup<'_>) -> String {
    let index = read_index(at.state);
    let mut origin = None;
    let given: Vec<&Entry> = index
        .hooks
        .iter()
        .filter(|h| h.hook.event == event && h.hook.tool.is_none())
        .filter(|h| applies(h, Some(cwd), &mut origin, at))
        .collect();
    if !given.is_empty() {
        let refs = given.iter().map(|h| h.reference()).collect();
        record(at, event, "-", &Input::default(), Some(cwd), refs, false);
    }
    given
        .iter()
        .map(|h| h.hook.context.as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// [`texts_for`] with this machine's hub state, its git, its upstreams.
pub fn texts_here(event: Event, cwd: &Path) -> String {
    here(event, "-", |at| texts_for(event, cwd, at))
}

/// The file of what `agent`'s session `id` was given.
fn session_file(agent: &str, id: &str) -> String {
    let h = Sha256::digest(format!("{agent}\0{id}").as_bytes());
    format!("{}.json", &devstack_node::skills::hex(&h)[..32])
}

/// Forget the sessions not seen for a week.
fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > KEEP);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// A pool's upstream is there for `agent` in `cwd`: accepted in the hub, or,
/// read only then, configured in the agent itself at the pool's URL (#473:
/// a member who added the server by its own setup hint got no hook).
/// `own` reads the agent's servers.
pub(crate) fn upstream_there(
    state: &Path,
    pool: &str,
    name: &str,
    own: &dyn Fn() -> Vec<crate::agentmcp::Direct>,
) -> bool {
    use crate::upstreams::Upstreams;
    Upstreams::pool_accepted(state, pool, name)
        || Upstreams::pool_url(state, pool, name).is_some_and(|url| {
            own()
                .iter()
                .any(|d| crate::agentmcp::same_url(&d.url, &url))
        })
}

/// The dispatcher as `devstack hook` runs it: this machine's hub state,
/// its git, its upstreams.
pub fn run_here(event: Event, agent: &str, input: &str) -> String {
    here(event, agent, |at| run(event, agent, input, at))
}

/// This machine's hub state, its git and its upstreams, for `f`.
fn here<R>(event: Event, agent: &str, f: impl FnOnce(&Lookup<'_>) -> R) -> R {
    let state = crate::state_dir();
    f(&Lookup {
        state: &state,
        origin: &|p| crate::branches::origin(p),
        accepted: &|pool, name, cwd| {
            upstream_there(&state, pool, name, &|| {
                crate::agentmcp::of_agent(agent, cwd)
            })
        },
        warn: &|error| {
            devstack_daemon::diag::DiagLog::open(crate::log_path()).write(
                "warn",
                "agent_hook",
                serde_json::json!({ "event": event.as_str(), "agent": agent, "error": error }),
            );
        },
        call: &call_through_hub,
    })
}

/// How long one tool hook's call may take, the hub's proof included.
const CALL_WITHIN: std::time::Duration = std::time::Duration::from_secs(2);
/// How long all tool calls of an event may take together: the agent gives
/// the whole dispatcher [`TIMEOUT`] seconds, git and the texts included.
const TOOLS_WITHIN: std::time::Duration = std::time::Duration::from_secs(3);
/// Less than this left: the call is not made.
const CALL_AT_LEAST: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether the hub on its port proved to be this user's, asked once a run
/// (the dispatcher is a process per event).
static HUB_IS_OURS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

/// Call `tool` of the upstream `name` of `pool` through the hub, which holds
/// the member's login, if it runs: it is never started for a hook (review
/// card on #672, point 5). Within `within`, the hub's proof included.
fn call_through_hub(
    pool: &str,
    name: &str,
    tool: &str,
    arguments: Value,
    within: std::time::Duration,
) -> Result<String, String> {
    let started = std::time::Instant::now();
    let port = crate::port();
    let ours = *HUB_IS_OURS
        .get_or_init(|| crate::who_answers_within(port, within) == crate::Listener::Ours);
    if !ours {
        return Err("the hub does not run".into());
    }
    let left = within.saturating_sub(started.elapsed());
    if left < CALL_AT_LEAST {
        return Err("no time left after asking the hub".into());
    }
    let token = devstack_daemon::token::load()
        .filter(|t| !t.is_empty())
        .ok_or("no token")?;
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(left))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let body =
        serde_json::json!({ "pool": pool, "name": name, "tool": tool, "arguments": arguments });
    let mut r = agent
        .post(&format!("http://127.0.0.1:{port}/hub/upstreams/hook"))
        .header("Authorization", &format!("Bearer {token}"))
        .header("X-Devstack-Client", "hook")
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|e| e.to_string())?;
    let text = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
    if r.status() != 200 {
        return Err(format!("the hub answered {}: {text}", r.status()));
    }
    let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    result_text(&v)
}

/// The text of a tool's result (`CallToolResult`); its text as the error
/// when the tool says it failed.
fn result_text(v: &Value) -> Result<String, String> {
    let text = v["content"]
        .as_array()
        .map(|c| {
            c.iter()
                .filter(|p| p["type"] == "text")
                .filter_map(|p| p["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    if v["isError"] == true {
        Err(if text.is_empty() {
            "the tool failed".into()
        } else {
            text
        })
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(skill: &str, hook: Hook) -> Entry {
        Entry {
            pool: "default".into(),
            set: "core".into(),
            skill: skill.into(),
            index: 0,
            repos: Vec::new(),
            hook,
        }
    }

    fn hook(event: Event, pattern: Option<&str>, context: &str) -> Hook {
        Hook {
            event,
            pattern: pattern.map(str::to_string),
            once: if pattern.is_some() {
                Once::Match
            } else {
                Once::Session
            },
            upstream: None,
            context: context.into(),
            tool: None,
        }
    }

    #[test]
    fn the_entries_go_in_beside_the_users_own_and_out_again() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("settings.json");
        let user = r#"{
  "model": "opus",
  "permissions": { "allow": ["Bash(ls)"] },
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [ { "type": "command", "command": "~/mine.sh" } ] }
    ]
  },
  "alwaysThinkingEnabled": true
}"#;
        std::fs::write(&f, user).unwrap();
        let both = [Event::SessionStart, Event::PromptSubmit];
        configure(&f, HookFormat::Claude, "claude-code", &both).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(
            v["hooks"]["SessionStart"][0]["hooks"][0]["command"],
            "devstack hook session-start --agent claude-code"
        );
        let prompt = v["hooks"]["UserPromptSubmit"].as_array().unwrap();
        assert_eq!(prompt.len(), 2);
        assert_eq!(prompt[0]["hooks"][0]["command"], "~/mine.sh");
        assert_eq!(v["permissions"]["allow"][0], "Bash(ls)");
        // The file's keys keep their order.
        let text = std::fs::read_to_string(&f).unwrap();
        let (m, a) = (
            text.find("\"model\"").unwrap(),
            text.find("alwaysThinking").unwrap(),
        );
        assert!(m < text.find("\"hooks\"").unwrap() && text.find("\"hooks\"").unwrap() < a);

        // Again: nothing changes, nothing is written.
        let mtime = std::fs::metadata(&f).unwrap().modified().unwrap();
        configure(&f, HookFormat::Claude, "claude-code", &both).unwrap();
        assert_eq!(std::fs::metadata(&f).unwrap().modified().unwrap(), mtime);
        assert_eq!(std::fs::read_to_string(&f).unwrap(), text);

        // Out again: the user's file as it was, but for its layout.
        configure(&f, HookFormat::Claude, "claude-code", &[]).unwrap();
        let back: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(back, serde_json::from_str::<Value>(user).unwrap());

        // A file that is not JSON is left alone.
        std::fs::write(&f, "{ // a comment\n}").unwrap();
        assert!(configure(&f, HookFormat::Claude, "claude-code", &both).is_err());
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "{ // a comment\n}");
        // No file and nothing to write: none made.
        let none = d.path().join("hooks.json");
        configure(&none, HookFormat::Codex, "codex", &[]).unwrap();
        assert!(!none.exists());
    }

    /// `session-end` is Claude Code's `SessionEnd`; Codex documents no end
    /// of a session, and `lane-stop` is no agent's (#462).
    #[test]
    fn the_end_of_a_session_has_an_entry_where_the_agent_has_the_event() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("settings.json");
        let all = [Event::SessionStart, Event::SessionEnd, Event::LaneStop];
        configure(&f, HookFormat::Claude, "claude-code", &all).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(
            v["hooks"]["SessionEnd"][0]["hooks"][0]["command"],
            "devstack hook session-end --agent claude-code"
        );
        let names: Vec<&String> = v["hooks"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["SessionEnd", "SessionStart"]);
        let c = d.path().join("hooks.json");
        configure(&c, HookFormat::Codex, "codex", &all).unwrap();
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&c).unwrap()).unwrap();
        let names: Vec<&String> = v["hooks"].as_object().unwrap().keys().collect();
        assert_eq!(names, ["SessionStart"]);
        // Only `lane-stop` hooks: no entry at all.
        let st = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        let file =
            |a: &Agent| (a.id == "claude-code").then(|| home.path().join(".claude/settings.json"));
        let lane = vec![entry(
            "timer",
            hook(Event::LaneStop, None, "Stop the timer."),
        )];
        assert!(apply(st.path(), lane, &|_| true, &file).is_empty());
        assert!(!home.path().join(".claude/settings.json").exists());
        assert_eq!(read_index(st.path()).hooks.len(), 1);
    }

    /// The end of a session is kept, and its texts are given once at the
    /// next start of the same agent in the same working tree (#462).
    #[test]
    fn the_end_of_a_session_reaches_the_next_start_in_its_tree() {
        let st = tempfile::tempdir().unwrap();
        let src = tempfile::tempdir().unwrap();
        let shop = src.path().join("shop");
        let blog = src.path().join("blog");
        for d in [&shop, &blog] {
            std::fs::create_dir_all(d.join(".git")).unwrap();
        }
        std::fs::create_dir_all(shop.join("apps/web")).unwrap();
        let mut review = entry("work", hook(Event::SessionEnd, None, "Review the session."));
        review.repos = vec!["acme/shop".into()];
        let start = entry("work", hook(Event::SessionStart, None, "Start the timer."));
        let index = Index {
            hooks: vec![start, review],
            agents: vec!["claude-code".into(), "codex".into()],
            without: Vec::new(),
        };
        std::fs::write(st.path().join(INDEX), serde_json::to_vec(&index).unwrap()).unwrap();
        let at = Lookup {
            state: st.path(),
            origin: &|p| {
                p.ancestors()
                    .any(|a| a.ends_with("shop"))
                    .then(|| "https://github.com/acme/shop".into())
            },
            accepted: &|_, _, _| true,
            warn: &|e| panic!("{e}"),
            call: &|_, _, _, _, _| panic!("no tool hook here"),
        };
        let input = |sid: &str, cwd: &Path| {
            serde_json::json!({
                "session_id": sid,
                "cwd": cwd,
                "transcript_path": format!("/t/{sid}.jsonl"),
                "source": "startup",
            })
            .to_string()
        };
        // Ending prints nothing; in a tree where no hook applies, nothing is kept.
        assert_eq!(
            run(Event::SessionEnd, "claude-code", &input("a", &blog), &at),
            ""
        );
        assert!(!st.path().join(ENDED).exists());
        assert_eq!(
            run(
                Event::SessionEnd,
                "claude-code",
                &input("a", &shop.join("apps/web")),
                &at
            ),
            ""
        );
        // Another agent, another tree: not theirs.
        assert_eq!(
            run(Event::SessionStart, "codex", &input("b", &shop), &at),
            "Start the timer."
        );
        assert_eq!(
            run(Event::SessionStart, "claude-code", &input("b", &blog), &at),
            "Start the timer."
        );
        // The same agent in the same tree, from another folder of it.
        let next = run(Event::SessionStart, "claude-code", &input("c", &shop), &at);
        assert!(next.starts_with("Start the timer.\n\nThe previous session in this working tree (session `a`, transcript `/t/a.jsonl`) ended at "), "{next}");
        assert!(
            next.ends_with("was meant for its end:\n\nReview the session."),
            "{next}"
        );
        // Once.
        assert_eq!(
            run(Event::SessionStart, "claude-code", &input("d", &shop), &at),
            "Start the timer."
        );
    }

    /// `lane-stop`: the texts that apply in the lane's worktree, every time.
    #[test]
    fn a_lane_stop_gives_its_texts_every_time() {
        let st = tempfile::tempdir().unwrap();
        let mut timer = entry("timer", hook(Event::LaneStop, None, "Stop the timer."));
        timer.hook.upstream = Some("timetrack".into());
        let mut shop = entry("shop", hook(Event::LaneStop, None, "Shop teardown."));
        shop.repos = vec!["acme/shop".into()];
        let index = Index {
            hooks: vec![
                timer,
                shop,
                entry("x", hook(Event::SessionStart, None, "Start.")),
            ],
            agents: Vec::new(),
            without: Vec::new(),
        };
        std::fs::write(st.path().join(INDEX), serde_json::to_vec(&index).unwrap()).unwrap();
        let accepted = std::cell::Cell::new(true);
        let at = Lookup {
            state: st.path(),
            origin: &|p| {
                p.ends_with("shop")
                    .then(|| "git@github.com:acme/shop.git".into())
            },
            accepted: &|_, name, _| name == "timetrack" && accepted.get(),
            warn: &|e| panic!("{e}"),
            call: &|_, _, _, _, _| panic!("no tool hook here"),
        };
        let shop_tree = Path::new("/src/shop");
        for _ in 0..2 {
            assert_eq!(
                texts_for(Event::LaneStop, shop_tree, &at),
                "Stop the timer.\n\nShop teardown."
            );
        }
        accepted.set(false);
        assert_eq!(texts_for(Event::LaneStop, Path::new("/src/blog"), &at), "");
    }

    #[test]
    fn the_index_reaches_the_agents_switched_on_that_have_hooks() {
        let (st, home) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        for d in [".claude", ".codex"] {
            std::fs::create_dir_all(home.path().join(d)).unwrap();
        }
        let file = |a: &Agent| {
            let rel = match a.id.as_str() {
                "claude-code" => ".claude/settings.json",
                "codex" => ".codex/hooks.json",
                _ => return None,
            };
            Some(home.path().join(rel))
        };
        let hooks = vec![entry("work", hook(Event::SessionStart, None, "Load work."))];
        let on = |a: &Agent| ["claude-code", "cursor"].contains(&a.id.as_str());
        let errors = apply(st.path(), hooks.clone(), &on, &file);
        assert!(errors.is_empty(), "{errors:?}");
        let i = read_index(st.path());
        assert_eq!(i.agents, ["claude-code"]);
        assert_eq!(i.without, ["Cursor"]);
        let claude = std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap();
        assert!(claude.contains("SessionStart") && !claude.contains("UserPromptSubmit"));
        assert!(!home.path().join(".codex/hooks.json").exists());

        // Switched off: the entry goes, and with it the file's `hooks`.
        apply(st.path(), hooks, &|_| false, &file);
        let claude = std::fs::read_to_string(home.path().join(".claude/settings.json")).unwrap();
        assert_eq!(claude.trim(), "{}");
        assert!(read_index(st.path()).agents.is_empty());
    }

    /// A pool's upstream the agent has as a server of its own, at the
    /// pool's URL, is there for its hooks though never accepted (#473); the
    /// agent's configuration is read only when it is not accepted.
    #[test]
    fn an_upstream_the_agent_configured_itself_counts_as_there() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pool-upstreams.json"),
            r#"{"default":[{"name":"timetrack","url":"https://timetrack.example/mcp"}]}"#,
        )
        .unwrap();
        let own = |url: &'static str| {
            move || {
                let cfg = tempfile::NamedTempFile::new().unwrap();
                std::fs::write(
                    cfg.path(),
                    serde_json::json!({ "mcpServers": { "tt": { "type": "http", "url": url } } })
                        .to_string(),
                )
                .unwrap();
                crate::agentmcp::claude(cfg.path(), None)
            }
        };
        let s = dir.path();
        assert!(upstream_there(
            s,
            "default",
            "timetrack",
            &own("https://TimeTrack.example/mcp/")
        ));
        assert!(!upstream_there(
            s,
            "default",
            "timetrack",
            &own("https://other.example/mcp")
        ));
        assert!(!upstream_there(
            s,
            "default",
            "other",
            &own("https://timetrack.example/mcp")
        ));
        assert!(!upstream_there(
            s,
            "elsewhere",
            "timetrack",
            &own("https://timetrack.example/mcp")
        ));
        // Accepted: the agent's configuration is not read at all.
        std::fs::write(
            s.join("upstreams.toml"),
            "[[pool]]\npool = \"default\"\nname = \"timetrack\"\naccepted = true\nurl = \"https://timetrack.example/mcp\"\n",
        )
        .unwrap();
        assert!(upstream_there(s, "default", "timetrack", &|| panic!(
            "read"
        )));
    }

    #[test]
    fn the_dispatcher_gives_each_text_once_where_it_applies() {
        let st = tempfile::tempdir().unwrap();
        let mut bound = entry("shop", hook(Event::SessionStart, None, "Shop rules."));
        bound.repos = vec!["acme/shop".into()];
        let mut timer = entry("timer", hook(Event::SessionStart, None, "Start the timer."));
        timer.hook.upstream = Some("timetrack".into());
        let ticket = entry(
            "ticket",
            hook(
                Event::PromptSubmit,
                Some(r"ABC-[0-9]+"),
                "Ticket checklist.",
            ),
        );
        let index = Index {
            hooks: vec![bound, timer, ticket],
            agents: vec!["claude-code".into()],
            without: Vec::new(),
        };
        std::fs::write(st.path().join(INDEX), serde_json::to_vec(&index).unwrap()).unwrap();
        let accepted = std::cell::Cell::new(false);
        let at = Lookup {
            state: st.path(),
            origin: &|p| {
                p.ends_with("shop")
                    .then(|| "git@github.com:acme/shop.git".into())
            },
            accepted: &|pool, name, _| pool == "default" && name == "timetrack" && accepted.get(),
            warn: &|e| panic!("{e}"),
            call: &|_, _, _, _, _| panic!("no tool hook here"),
        };
        let start = |sid: &str, cwd: &str, source: &str| {
            let input = serde_json::json!({ "session_id": sid, "cwd": cwd, "source": source });
            run(Event::SessionStart, "claude-code", &input.to_string(), &at)
        };
        // Another repository, the upstream not accepted: nothing.
        assert_eq!(start("s1", "/src/blog", "startup"), "");
        accepted.set(true);
        assert_eq!(
            start("s2", "/src/shop", "startup"),
            "Shop rules.\n\nStart the timer."
        );
        // Resumed: given already. Compacted: given again.
        assert_eq!(start("s2", "/src/shop", "resume"), "");
        assert_eq!(
            start("s2", "/src/shop", "compact"),
            "Shop rules.\n\nStart the timer."
        );
        // An agent without the hub's entry gets nothing.
        let input = serde_json::json!({ "session_id": "s3", "cwd": "/src/shop" }).to_string();
        assert_eq!(run(Event::SessionStart, "codex", &input, &at), "");

        let prompt = |text: &str| {
            let input =
                serde_json::json!({ "session_id": "s2", "cwd": "/src/blog", "prompt": text });
            run(Event::PromptSubmit, "claude-code", &input.to_string(), &at)
        };
        assert_eq!(prompt("fix the login"), "");
        assert_eq!(prompt("look at ABC-12 please"), "Ticket checklist.");
        assert_eq!(prompt("ABC-12 again"), "");
        assert_eq!(prompt("now ABC-13"), "Ticket checklist.");
        // Input it cannot read: nothing, no error.
        assert_eq!(run(Event::PromptSubmit, "claude-code", "not json", &at), "");

        // The activity (#482): each start, each prompt that was given
        // something, with the hooks by where they are, never a text.
        let records = crate::activity::read(st.path());
        let hooks: Vec<(String, Vec<String>)> = records
            .iter()
            .map(|r| match r {
                crate::activity::Record::Hook { event, hooks, .. } => (
                    event.clone(),
                    hooks.iter().map(|h| h.skill.clone()).collect(),
                ),
                crate::activity::Record::Tool { .. } => unreachable!(),
            })
            .collect();
        assert_eq!(hooks.len(), 6, "{hooks:?}");
        assert_eq!(hooks[1].1, ["shop", "timer"]);
        assert_eq!(
            hooks[4],
            ("prompt-submit".to_string(), vec!["ticket".to_string()])
        );
        let text = std::fs::read_dir(st.path().join("activity"))
            .unwrap()
            .flatten()
            .map(|e| std::fs::read_to_string(e.path()).unwrap())
            .collect::<String>();
        assert!(
            !text.contains("Ticket checklist") && !text.contains("ABC-12"),
            "{text}"
        );
    }

    /// The member accepted the upstream `name` of `pool` in the hub (state
    /// `dir`), at the URL the pool names.
    fn accept_in(dir: &Path, pool: &str, name: &str) {
        std::fs::write(
            dir.join("pool-upstreams.json"),
            format!(r#"{{"{pool}":[{{"name":"{name}","url":"https://{name}.example/mcp"}}]}}"#),
        )
        .unwrap();
        std::fs::write(
            dir.join("upstreams.toml"),
            format!(
                "[[pool]]\npool = \"{pool}\"\nname = \"{name}\"\naccepted = true\nurl = \"https://{name}.example/mcp\"\n"
            ),
        )
        .unwrap();
    }

    fn tool_hook(event: Event) -> Hook {
        Hook {
            event,
            pattern: None,
            once: Once::Session,
            upstream: Some("timetrack".into()),
            context: String::new(),
            tool: Some("session_event".into()),
        }
    }

    /// A tool hook calls its upstream's tool on every event, with what the
    /// card allows and nothing else; its answer is the text on a prompt,
    /// nothing reaches the agent at `stop` and `session-end`, and a failure
    /// gives nothing (#672).
    #[test]
    fn a_tool_hook_calls_its_upstream_on_every_event() {
        let st = tempfile::tempdir().unwrap();
        let transcript = st.path().join("t.jsonl");
        std::fs::write(
            &transcript,
            concat!(
                r#"{"type":"user","message":{"content":"say \"model\":\"fake\""}}"#,
                "\n",
                r#"{"type":"assistant","message":{"model":"claude-opus-5-5","content":[]}}"#,
                "\n",
                r#"{"type":"assistant","message":{"model":"<synthetic>","content":[]}}"#,
                "\n",
            ),
        )
        .unwrap();
        let text = entry("timer", hook(Event::PromptSubmit, None, "Work in a lane."));
        let index = Index {
            hooks: vec![
                entry("timer", tool_hook(Event::PromptSubmit)),
                text,
                entry("timer", tool_hook(Event::Stop)),
                entry("timer", tool_hook(Event::SessionEnd)),
            ],
            agents: vec!["claude-code".into()],
            without: Vec::new(),
        };
        std::fs::write(st.path().join(INDEX), serde_json::to_vec(&index).unwrap()).unwrap();
        let calls: std::cell::RefCell<Vec<(String, String, String, Value)>> = Default::default();
        let answer: std::cell::RefCell<Result<String, String>> =
            std::cell::RefCell::new(Ok("  Timer 1 runs.  ".into()));
        let warned: std::cell::RefCell<Vec<String>> = Default::default();
        let at = Lookup {
            state: st.path(),
            origin: &|p| {
                p.ends_with("shop")
                    .then(|| "git@github.com:acme/shop.git".into())
            },
            // There for the agent all along (its own setup, #473): what
            // counts for a tool hook is the hub's acceptance.
            accepted: &|_, name, _| name == "timetrack",
            warn: &|e| warned.borrow_mut().push(e),
            call: &|pool, name, tool, args, _| {
                calls
                    .borrow_mut()
                    .push((pool.into(), name.into(), tool.into(), args));
                answer.borrow().clone()
            },
        };
        let input = |prompt: &str| {
            serde_json::json!({
                "session_id": "s1",
                "cwd": "/src/shop",
                "prompt": prompt,
                "transcript_path": transcript,
            })
            .to_string()
        };
        // Set up in the agent only, not accepted in the hub (`accepted`
        // says there, the state does not): the hub could not call it, so
        // it is not asked (review before 0.57.0, finding 5).
        assert_eq!(run(Event::Stop, "claude-code", &input("x"), &at), "");
        assert!(calls.borrow().is_empty(), "{:?}", calls.borrow());
        accept_in(st.path(), "default", "timetrack");
        // Every prompt, after the skills' texts, not once.
        for _ in 0..2 {
            let out = run(
                Event::PromptSubmit,
                "claude-code",
                &input("secret plan"),
                &at,
            );
            assert!(out.ends_with("Timer 1 runs."), "{out}");
        }
        assert_eq!(
            run(Event::PromptSubmit, "claude-code", &input("x"), &at),
            "Timer 1 runs."
        );
        let (pool, name, tool, args) = calls.borrow()[0].clone();
        assert_eq!(
            (pool.as_str(), name.as_str(), tool.as_str()),
            ("default", "timetrack", "session_event")
        );
        assert_eq!(
            args,
            serde_json::json!({
                "event": "prompt-submit",
                "agent": "claude-code",
                "session": "s1",
                "repo": "git@github.com:acme/shop.git",
                "model": "claude-opus-5-5",
            })
            .as_object()
            .map(|o| {
                let mut o = o.clone();
                if let Ok(e) = std::env::var("CLAUDE_EFFORT")
                    && !e.is_empty()
                {
                    o.insert("effort".into(), e.into());
                }
                Value::Object(o)
            })
            .unwrap()
        );
        // Never the prompt, the transcript or a local path.
        let sent = calls
            .borrow()
            .iter()
            .map(|c| c.3.to_string())
            .collect::<String>();
        assert!(
            !sent.contains("secret") && !sent.contains("t.jsonl") && !sent.contains("/src/"),
            "{sent}"
        );

        // `stop` and `session-end`: called, nothing printed.
        calls.borrow_mut().clear();
        let codex = serde_json::json!({ "session_id": "s1", "cwd": "/src/shop", "model": "gpt-5.5", "effort": "high" });
        assert_eq!(run(Event::Stop, "claude-code", &codex.to_string(), &at), "");
        assert_eq!(
            run(Event::SessionEnd, "claude-code", &codex.to_string(), &at),
            ""
        );
        let events: Vec<String> = calls
            .borrow()
            .iter()
            .map(|c| format!("{} {} {}", c.3["event"], c.3["model"], c.3["effort"]))
            .collect();
        assert_eq!(
            events,
            [
                r#""stop" "gpt-5.5" "high""#,
                r#""session-end" "gpt-5.5" "high""#
            ]
        );

        // A long answer is cut; a failed call gives nothing and is logged.
        *answer.borrow_mut() = Ok("y".repeat(MAX_CONTEXT + 50));
        let out = run(Event::PromptSubmit, "claude-code", &input("x"), &at);
        assert_eq!(out.chars().count(), MAX_CONTEXT);
        *answer.borrow_mut() = Err("the hub does not run".into());
        assert_eq!(
            run(Event::PromptSubmit, "claude-code", &input("x"), &at),
            ""
        );
        assert!(
            warned
                .borrow()
                .iter()
                .any(|w| w.contains("the hub does not run"))
        );

        // Declined in the hub (the agent's own setup notwithstanding): not
        // called.
        calls.borrow_mut().clear();
        std::fs::remove_file(st.path().join("upstreams.toml")).unwrap();
        assert_eq!(run(Event::Stop, "claude-code", &input("x"), &at), "");
        assert!(calls.borrow().is_empty());
    }

    /// A sub-agent's start and end reach the upstream with its id and type;
    /// the end of an answer and of a sub-agent carry the token count, read
    /// here, never a path (#752, #744).
    #[test]
    fn subagent_events_and_token_counts_reach_the_tool() {
        let st = tempfile::tempdir().unwrap();
        accept_in(st.path(), "default", "timetrack");
        let projects = st.path().join("projects");
        std::fs::create_dir_all(projects.join("s1").join("subagents")).unwrap();
        let main = projects.join("s1.jsonl");
        let sub = projects.join("s1").join("subagents").join("agent-a1.jsonl");
        let answer = |id: &str, model: &str, out: u64| {
            format!(
                r#"{{"type":"assistant","sessionId":"s1","message":{{"id":"{id}","model":"{model}","usage":{{"input_tokens":1,"output_tokens":{out},"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}}}}"#
            ) + "\n"
        };
        std::fs::write(&main, answer("m1", "claude-opus-5-5", 10)).unwrap();
        std::fs::write(&sub, answer("m2", "claude-haiku-5-5", 4)).unwrap();
        let index = Index {
            hooks: vec![
                entry("timer", tool_hook(Event::SubagentStart)),
                entry("timer", tool_hook(Event::SubagentStop)),
                entry("timer", tool_hook(Event::Stop)),
            ],
            agents: vec!["claude-code".into()],
            without: Vec::new(),
        };
        std::fs::write(st.path().join(INDEX), serde_json::to_vec(&index).unwrap()).unwrap();
        let calls: std::cell::RefCell<Vec<Value>> = Default::default();
        let at = Lookup {
            state: st.path(),
            origin: &|_| None,
            accepted: &|_, _, _| true,
            warn: &|_| {},
            call: &|_, _, _, args, _| {
                calls.borrow_mut().push(args);
                Ok("ignored".into())
            },
        };
        let input = serde_json::json!({
            "session_id": "s1",
            "cwd": "/src/shop",
            "transcript_path": main,
            "agent_id": "a1",
            "agent_type": "Explore",
            "agent_transcript_path": sub,
        })
        .to_string();
        for e in [Event::SubagentStart, Event::SubagentStop, Event::Stop] {
            assert_eq!(run(e, "claude-code", &input, &at), "");
        }
        let calls = calls.borrow();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0]["event"], "subagent-start");
        assert_eq!(calls[0]["subagent"], "a1");
        assert_eq!(calls[0]["subagent_type"], "Explore");
        assert_eq!(calls[0]["model"], "claude-opus-5-5");
        assert!(calls[0].get("tokens").is_none());
        // The sub-agent alone, its model named as not the session's.
        assert_eq!(
            calls[1]["tokens"],
            serde_json::json!([
                "tokens-in:1",
                "tokens-out:4",
                "tokens-cache-read:0",
                "tokens-cache-write:0",
                "tokens-cache-write-1h:0",
                "tokens-in@claude-haiku-5-5:1",
                "tokens-out@claude-haiku-5-5:4",
            ])
        );
        // The session: its own answers and its sub-agent's; no sub-agent fields.
        assert_eq!(calls[2]["tokens"][1], "tokens-out:14");
        assert!(calls[2].get("subagent").is_none());
        let sent = calls.iter().map(Value::to_string).collect::<String>();
        assert!(
            !sent.contains(".jsonl") && !sent.contains("/src/"),
            "{sent}"
        );
        // The hub's entries carry both events.
        let file = st.path().join("settings.json");
        configure(&file, HookFormat::Claude, "claude-code", &AGENT_EVENTS).unwrap();
        let v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            v["hooks"]["SubagentStop"][0]["hooks"][0]["command"],
            "devstack hook subagent-stop --agent claude-code"
        );
    }

    /// Slow upstreams do not take the dispatcher past the agent's limit:
    /// all tool calls of an event share one budget, so the skills' texts
    /// still reach the agent (review before 0.57.0, finding 4).
    #[test]
    fn slow_tool_hooks_share_one_budget_and_the_texts_still_come() {
        let st = tempfile::tempdir().unwrap();
        accept_in(st.path(), "default", "timetrack");
        let mut hooks = vec![entry("text", hook(Event::PromptSubmit, None, "Text."))];
        for i in 0..3 {
            let mut e = entry("timer", tool_hook(Event::PromptSubmit));
            e.index = i + 1;
            hooks.push(e);
        }
        let index = Index {
            hooks,
            agents: vec!["claude-code".into()],
            without: Vec::new(),
        };
        std::fs::write(st.path().join(INDEX), serde_json::to_vec(&index).unwrap()).unwrap();
        let given: std::cell::RefCell<Vec<std::time::Duration>> = Default::default();
        let warned: std::cell::RefCell<Vec<String>> = Default::default();
        let at = Lookup {
            state: st.path(),
            origin: &|_| None,
            accepted: &|_, _, _| true,
            warn: &|e| warned.borrow_mut().push(e),
            // An upstream that never answers: each call takes all it is given.
            call: &|_, _, _, _, within| {
                given.borrow_mut().push(within);
                std::thread::sleep(within);
                Err("timed out".into())
            },
        };
        let input = serde_json::json!({ "session_id": "s", "cwd": "/src/x", "prompt": "p" });
        let started = std::time::Instant::now();
        let out = run(Event::PromptSubmit, "claude-code", &input.to_string(), &at);
        let took = started.elapsed();
        assert_eq!(out, "Text.");
        assert!(
            took < TOOLS_WITHIN + std::time::Duration::from_millis(500),
            "{took:?} for {:?}",
            given.borrow()
        );
        let total: std::time::Duration = given.borrow().iter().sum();
        assert!(total <= TOOLS_WITHIN, "{:?}", given.borrow());
        assert!(
            warned.borrow().iter().any(|w| w.contains("no time left")),
            "{:?}",
            warned.borrow()
        );
    }

    /// What goes out as `repo` is where the repository lives, never a
    /// credential or a path of this machine (security review before 0.57.0,
    /// finding 2).
    #[test]
    fn the_repo_a_tool_hook_sends_has_no_credentials_and_no_local_path() {
        let sent = |origin: &str| {
            tool_args(
                Event::Stop,
                "claude-code",
                &Input::default(),
                Some(origin.into()),
            )
            .get("repo")
            .and_then(Value::as_str)
            .map(str::to_string)
        };
        assert_eq!(
            sent("https://oauth2:glpat-secret@gitlab.example.com/acme/app.git?x=1#y").as_deref(),
            Some("https://gitlab.example.com/acme/app.git")
        );
        assert_eq!(
            sent("ssh://deploy:pw@git.example.com:2222/acme/app.git").as_deref(),
            Some("ssh://git.example.com:2222/acme/app.git")
        );
        assert_eq!(
            sent("git@github.com:acme/shop.git").as_deref(),
            Some("git@github.com:acme/shop.git")
        );
        for local in [
            "D:\\repos\\app",
            "D:/repos/app",
            "/home/me/mirror.git",
            "file:///srv/git/app.git",
            "../app.git",
            "\\\\server\\share\\app.git",
        ] {
            assert_eq!(sent(local), None, "{local}");
        }
    }

    /// The model comes from the answer's own `model`, never from a key of
    /// the same name in a tool's input or result (security review before
    /// 0.57.0, finding 4).
    #[test]
    fn the_model_is_the_answers_never_a_tools_argument() {
        let d = tempfile::tempdir().unwrap();
        let t = d.path().join("t.jsonl");
        std::fs::write(
            &t,
            concat!(
                r#"{"type":"assistant","message":{"model":"claude-opus-5-5","content":[{"type":"tool_use","input":{"model":"the user's secret plan"}}]}}"#,
                "\n",
                r#"{"type":"user","toolUseResult":{"model":"leaked"},"message":{"content":[]}}"#,
                "\n",
            ),
        )
        .unwrap();
        assert_eq!(
            transcript_model(t.to_str().unwrap()).as_deref(),
            Some("claude-opus-5-5")
        );
    }

    /// `stop` is Claude Code's and Codex's `Stop` (#672).
    #[test]
    fn the_end_of_an_answer_has_an_entry_for_both_agents() {
        let d = tempfile::tempdir().unwrap();
        for (file, format, agent) in [
            ("settings.json", HookFormat::Claude, "claude-code"),
            ("hooks.json", HookFormat::Codex, "codex"),
        ] {
            let f = d.path().join(file);
            configure(&f, format, agent, &[Event::Stop]).unwrap();
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
            assert_eq!(
                v["hooks"]["Stop"][0]["hooks"][0]["command"],
                format!("devstack hook stop --agent {agent}")
            );
        }
        assert!(has_stop("claude-code") && has_stop("codex"));
    }

    #[test]
    fn a_tools_result_gives_its_text_or_why_it_failed() {
        let ok = serde_json::json!({ "content": [{ "type": "text", "text": "a" }, { "type": "image" }, { "type": "text", "text": "b" }] });
        assert_eq!(result_text(&ok).unwrap(), "a\nb");
        let bad =
            serde_json::json!({ "content": [{ "type": "text", "text": "no" }], "isError": true });
        assert_eq!(result_text(&bad).unwrap_err(), "no");
        assert_eq!(
            result_text(&serde_json::json!({ "isError": true })).unwrap_err(),
            "the tool failed"
        );
    }
}
