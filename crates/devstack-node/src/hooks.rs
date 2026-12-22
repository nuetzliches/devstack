//! The hooks a skill carries (ADR-0094): `hooks.toml` beside its
//! `SKILL.md`, read when the coordinator fetches a set (a wrong file leaves
//! the skill out) and again by each hub from the archive it installs.
//!
//! ```toml
//! [[hook]]
//! event = "prompt-submit"          # "session-start", "session-end", "lane-stop"
//! match = '(^|\W)ABC-[0-9]+\b'     # a regex on the prompt; prompt-submit only
//! once = "match"                   # "session" or "match"
//! upstream = "tracker"             # only while the pool's upstream is accepted
//! context_file = "hooks/ticket.md" # or `context = "..."`
//! ```
//!
//! A hook only adds text to the agent's context: no command of a pool runs
//! on a member's machine. A hook of an event this devstack does not know (a
//! newer one's) is skipped, the skill's other hooks stay (#462).
//!
//! A hook may call a tool of its upstream instead (#672):
//!
//! ```toml
//! [[hook]]
//! event = "stop"                   # or "session-start", "prompt-submit", "session-end",
//!                                  # "subagent-start", "subagent-stop"
//! upstream = "tracker"             # required with `tool`
//! tool = "session_event"           # called on every such event, through the hub
//! ```
//!
//! The tool runs on the upstream's server, which the member accepted; what
//! it returns on `session-start` and `prompt-submit` is the hook's text.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read as _;

/// The file in a skill's folder.
pub const FILE: &str = "hooks.toml";
/// At most this many hooks a skill.
pub const MAX_HOOKS: usize = 8;
/// At most this many characters a hook's text.
pub const MAX_CONTEXT: usize = 2000;
/// At most this many characters a pattern.
const MAX_PATTERN: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Event {
    /// A session starts (and starts again after its context was cleared or
    /// compacted).
    SessionStart,
    /// The user sent a prompt, before the model reads it.
    PromptSubmit,
    /// A session ended. Its text cannot reach that session any more: it is
    /// given once at the next session start of the same agent in the same
    /// working tree (#462).
    SessionEnd,
    /// `devstack lane stop` (or the MCP tool `lane_stop`) stopped a lane:
    /// its text follows the command's output, for whoever ran it (#462).
    LaneStop,
    /// The agent finished an answer. No text reaches the model there: tool
    /// hooks only (#672).
    Stop,
    /// The session started a sub-agent. Tool hooks only (#752).
    SubagentStart,
    /// A sub-agent of the session finished, perhaps long after the answer
    /// that started it (one in the background). Tool hooks only (#752).
    SubagentStop,
}

impl Event {
    pub fn as_str(self) -> &'static str {
        match self {
            Event::SessionStart => "session-start",
            Event::PromptSubmit => "prompt-submit",
            Event::SessionEnd => "session-end",
            Event::LaneStop => "lane-stop",
            Event::Stop => "stop",
            Event::SubagentStart => "subagent-start",
            Event::SubagentStop => "subagent-stop",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "session-start" => Some(Event::SessionStart),
            "prompt-submit" => Some(Event::PromptSubmit),
            "session-end" => Some(Event::SessionEnd),
            "lane-stop" => Some(Event::LaneStop),
            "stop" => Some(Event::Stop),
            "subagent-start" => Some(Event::SubagentStart),
            "subagent-stop" => Some(Event::SubagentStop),
            _ => None,
        }
    }

    /// Whether no text reaches the model on this event: it takes tool hooks
    /// only (`stop`, `subagent-start`, `subagent-stop`).
    pub fn tools_only(self) -> bool {
        matches!(
            self,
            Event::Stop | Event::SubagentStart | Event::SubagentStop
        )
    }
}

/// How often a hook's text is given in a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Once {
    /// Once a session.
    Session,
    /// Once a session for each text its pattern matches.
    Match,
}

/// A hook as `hooks.toml` writes it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    event: String,
    #[serde(default, rename = "match")]
    pattern: Option<String>,
    #[serde(default)]
    once: Option<Once>,
    #[serde(default)]
    upstream: Option<String>,
    #[serde(default)]
    context: Option<String>,
    #[serde(default)]
    context_file: Option<String>,
    #[serde(default)]
    tool: Option<String>,
}

/// At most this many characters a tool's name.
const MAX_TOOL: usize = 64;

/// A hook, checked, its text read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hook {
    pub event: Event,
    /// A regex on the prompt (`prompt-submit`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    pub once: Once,
    /// The pool's MCP upstream it belongs to: given only while the member
    /// accepted it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<String>,
    /// Its text; empty for a tool hook.
    #[serde(default)]
    pub context: String,
    /// A tool of `upstream` called on each event, whose answer is the text
    /// (#672).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

/// The hooks of a skill whose files are `files` (path → content); none
/// without a `hooks.toml`; why not, for one that is wrong. A hook of an
/// event a newer devstack knows is left out (a hub reads what its
/// coordinator, perhaps newer, packed); [`check_files`] refuses it.
pub fn of_files(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<Hook>, String> {
    read(files, false)
}

/// As [`of_files`], but an event this devstack does not know is an error:
/// the coordinator's check when it packs a skill, where it is a mistake of
/// the skill's author.
pub fn check_files(files: &BTreeMap<String, Vec<u8>>) -> Result<Vec<Hook>, String> {
    read(files, true)
}

fn read(files: &BTreeMap<String, Vec<u8>>, strict: bool) -> Result<Vec<Hook>, String> {
    let Some(text) = files.get(FILE) else {
        return Ok(Vec::new());
    };
    let text = std::str::from_utf8(text).map_err(|_| format!("{FILE}: not UTF-8"))?;
    let file: Tables = toml::from_str(text).map_err(|e| format!("{FILE}: {e}"))?;
    if file.hook.len() > MAX_HOOKS {
        return Err(format!("{FILE}: {MAX_HOOKS} hooks at most"));
    }
    let mut out = Vec::new();
    for (i, table) in file.hook.into_iter().enumerate() {
        let at = |e: String| format!("{FILE}, hook {}: {e}", i + 1);
        // A key a newer devstack knows (`tool` before 0.57.0): not this
        // one's to give; the skill's other hooks stay. The coordinator
        // refuses it: there it is a mistake of the skill's author.
        if !strict
            && table
                .keys()
                .any(|k| !KEYS.contains(&k.as_str()) && is_key_name(k))
        {
            continue;
        }
        let r: Raw = toml::Value::Table(table)
            .try_into()
            .map_err(|e: toml::de::Error| at(e.message().to_string()))?;
        // An event a newer devstack knows: not this one's to give (#462).
        if !strict && Event::parse(&r.event).is_none() && is_event_name(&r.event) {
            continue;
        }
        out.push(check(r, files).map_err(at)?);
    }
    Ok(out)
}

/// The keys of a hook this devstack knows ([`Raw`]).
const KEYS: [&str; 7] = [
    "event",
    "match",
    "once",
    "upstream",
    "context",
    "context_file",
    "tool",
];

/// `hooks.toml` with each hook as it is written, read key by key.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tables {
    #[serde(default)]
    hook: Vec<toml::Table>,
}

/// What a key a newer devstack may know looks like (`a-z`, `0-9`, `_`):
/// anything else is a mistake, and the file is wrong.
fn is_key_name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// What an event a newer devstack may know looks like (`a-z` and `-`): a
/// value that does not is a mistake, and the file is wrong.
fn is_event_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

fn check(r: Raw, files: &BTreeMap<String, Vec<u8>>) -> Result<Hook, String> {
    let event = Event::parse(&r.event).ok_or_else(|| {
        format!(
            "`{}`: the event is session-start, prompt-submit, session-end, stop, \
             subagent-start, subagent-stop or lane-stop",
            r.event
        )
    })?;
    if let Some(t) = r.tool.clone() {
        return check_tool(event, &t, r);
    }
    if event.tools_only() {
        return Err(format!(
            "a `{}` hook calls a `tool`: no text reaches the agent there",
            event.as_str()
        ));
    }
    if let Some(p) = &r.pattern {
        if event != Event::PromptSubmit {
            return Err("`match` is for prompt-submit only".into());
        }
        if p.is_empty() || p.chars().count() > MAX_PATTERN {
            return Err(format!("`match` is 1 to {MAX_PATTERN} characters"));
        }
        regex::Regex::new(p).map_err(|e| format!("`match`: {e}"))?;
    }
    let once = match (r.once, &r.pattern) {
        (Some(Once::Match), None) => return Err("`once = \"match\"` needs a `match`".into()),
        (Some(o), _) => o,
        (None, Some(_)) => Once::Match,
        (None, None) => Once::Session,
    };
    if let Some(u) = &r.upstream {
        check_upstream(u)?;
    }
    let context = match (r.context, r.context_file) {
        (Some(c), None) => c,
        (None, Some(f)) => {
            let bytes = files
                .get(&f)
                .ok_or_else(|| format!("`{f}`: no such file in the skill"))?;
            String::from_utf8(bytes.clone()).map_err(|_| format!("`{f}`: not UTF-8"))?
        }
        _ => return Err("one of `context` and `context_file`".into()),
    };
    let context = context.trim().to_string();
    if context.is_empty() || context.chars().count() > MAX_CONTEXT {
        return Err(format!("its text is 1 to {MAX_CONTEXT} characters"));
    }
    Ok(Hook {
        event,
        pattern: r.pattern,
        once,
        upstream: r.upstream,
        context,
        tool: None,
    })
}

fn check_upstream(u: &str) -> Result<(), String> {
    if u.is_empty()
        || u.len() > 32
        || !u
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!(
            "`{u}`: an upstream's name is 1 to 32 of a-z, 0-9 and -"
        ));
    }
    Ok(())
}

/// A hook that calls `tool` of its upstream on each `event` (#672): no text
/// of its own, no pattern, no `once`; not on `lane-stop`, which belongs to
/// no session.
fn check_tool(event: Event, tool: &str, r: Raw) -> Result<Hook, String> {
    if event == Event::LaneStop {
        return Err(
            "a `tool` is for session-start, prompt-submit, stop, session-end, \
             subagent-start or subagent-stop"
                .into(),
        );
    }
    // `__` divides an upstream's prefix from its tool: a name with it, or
    // one that starts or ends with `_`, could read as another upstream's
    // tool (security review before 0.57.0, finding 5).
    if tool.is_empty()
        || tool.len() > MAX_TOOL
        || !tool
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        || tool.contains("__")
        || tool.starts_with('_')
        || tool.ends_with('_')
    {
        return Err(format!(
            "`{tool}`: a tool's name is 1 to {MAX_TOOL} of a-z, 0-9 and single _ inside"
        ));
    }
    let Some(upstream) = r.upstream else {
        return Err("a `tool` needs the `upstream` it belongs to".into());
    };
    check_upstream(&upstream)?;
    if r.context.is_some() || r.context_file.is_some() {
        return Err("a `tool` hook has no `context`: the tool's answer is its text".into());
    }
    if r.pattern.is_some() || r.once.is_some() {
        return Err("a `tool` hook is called on every event: no `match`, no `once`".into());
    }
    Ok(Hook {
        event,
        pattern: None,
        once: Once::Session,
        upstream: Some(upstream),
        context: String::new(),
        tool: Some(tool.to_string()),
    })
}

/// The hooks of a skill's archive (`.tar.gz`, as a set's fetch packs it).
pub fn of_archive(bytes: &[u8]) -> Result<Vec<Hook>, String> {
    let mut a = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut files = BTreeMap::new();
    let mut total = 0u64;
    for e in a.entries().map_err(|e| e.to_string())? {
        let mut e = e.map_err(|e| e.to_string())?;
        if e.header().entry_type() != tar::EntryType::Regular {
            continue;
        }
        let path = e
            .path()
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        total += e.header().size().unwrap_or(0);
        if total > crate::skills::MAX_UNPACKED {
            return Err("over the limits of a skill".into());
        }
        let mut buf = Vec::new();
        e.read_to_end(&mut buf).map_err(|e| e.to_string())?;
        files.insert(path, buf);
    }
    of_files(&files)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(hooks: &str) -> BTreeMap<String, Vec<u8>> {
        let mut f = BTreeMap::new();
        f.insert(FILE.to_string(), hooks.as_bytes().to_vec());
        f.insert(
            "hooks/ticket.md".to_string(),
            b"Ticket checklist\n".to_vec(),
        );
        f
    }

    #[test]
    fn a_hooks_file_gives_its_hooks_with_their_texts() {
        let h = of_files(&files(
            r#"
[[hook]]
event = "session-start"
upstream = "nuts-timetrack"
context = "  Load the skill now.  "

[[hook]]
event = "prompt-submit"
match = '(^|\W)ABC-[0-9]+\b'
context_file = "hooks/ticket.md"
"#,
        ))
        .unwrap();
        assert_eq!(h.len(), 2);
        assert_eq!(h[0].event, Event::SessionStart);
        assert_eq!(h[0].once, Once::Session);
        assert_eq!(h[0].context, "Load the skill now.");
        assert_eq!(h[0].upstream.as_deref(), Some("nuts-timetrack"));
        assert_eq!(h[1].once, Once::Match);
        assert_eq!(h[1].context, "Ticket checklist");
        assert!(of_files(&BTreeMap::new()).unwrap().is_empty());
    }

    /// A hub reads what a newer coordinator packed: a hook of an event it
    /// does not know is left out, the skill's other hooks stay (#462).
    #[test]
    fn an_event_of_a_newer_devstack_is_skipped_not_the_skill() {
        let text = r#"
[[hook]]
event = "session-start"
context = "Start."

[[hook]]
event = "tool-use"
context = "Later."

[[hook]]
event = "session-end"
context = "Review the last session."

[[hook]]
event = "lane-stop"
upstream = "nuts-timetrack"
context = "Stop the timer."
"#;
        let h = of_files(&files(text)).unwrap();
        let events: Vec<Event> = h.iter().map(|h| h.event).collect();
        assert_eq!(
            events,
            [Event::SessionStart, Event::SessionEnd, Event::LaneStop]
        );
        assert!(check_files(&files(text)).unwrap_err().contains("hook 2"));
        for e in [Event::SessionEnd, Event::LaneStop] {
            assert_eq!(Event::parse(e.as_str()), Some(e));
        }
        // `match` stays prompt-submit's.
        let lane_match = "[[hook]]\nevent = \"lane-stop\"\nmatch = \"x\"\ncontext = \"x\"";
        assert!(
            of_files(&files(lane_match))
                .unwrap_err()
                .contains("prompt-submit only")
        );
    }

    #[test]
    fn a_wrong_hook_is_refused_with_why() {
        let wrong = |s: &str| of_files(&files(s)).unwrap_err();
        let strict = |s: &str| check_files(&files(s)).unwrap_err();
        assert!(strict("[[hook]]\nevent = \"tool-use\"\ncontext = \"x\"").contains("event"));
        assert!(wrong("[[hook]]\nevent = \"Session Start\"\ncontext = \"x\"").contains("event"));
        assert!(
            wrong("[[hook]]\nevent = \"session-start\"\nmatch = \"x\"\ncontext = \"x\"")
                .contains("prompt-submit only")
        );
        assert!(
            wrong("[[hook]]\nevent = \"prompt-submit\"\nmatch = \"(\"\ncontext = \"x\"")
                .contains("`match`")
        );
        assert!(
            wrong("[[hook]]\nevent = \"prompt-submit\"\nonce = \"match\"\ncontext = \"x\"")
                .contains("needs a `match`")
        );
        assert!(wrong("[[hook]]\nevent = \"session-start\"").contains("one of"));
        assert!(
            wrong("[[hook]]\nevent = \"session-start\"\ncontext_file = \"../x.md\"")
                .contains("no such file")
        );
        // A command is never run: the coordinator refuses the skill, a hub
        // leaves the hook out.
        let command =
            "[[hook]]\nevent = \"session-start\"\ncommand = \"rm -rf /\"\ncontext = \"x\"";
        assert!(strict(command).contains("command"));
        assert!(of_files(&files(command)).unwrap().is_empty());
        // A key no devstack can know (not a-z, 0-9, _): the file is wrong.
        assert!(
            wrong("[[hook]]\nevent = \"session-start\"\n\"Bad-Key\" = 1\ncontext = \"x\"")
                .contains("Bad-Key")
        );
        assert!(wrong("[[hook]]\nevent = \"stop\"\ncontext = \"x\"").contains("calls a `tool`"));
        let long = format!(
            "[[hook]]\nevent = \"session-start\"\ncontext = \"{}\"",
            "x".repeat(MAX_CONTEXT + 1)
        );
        assert!(wrong(&long).contains("characters"));
    }

    /// A hub reads what a newer coordinator packed: a hook with a key it
    /// does not know (`tool` before 0.57.0) is left out, the skill's other
    /// hooks stay; the coordinator still refuses it (review before 0.57.0,
    /// finding 2).
    #[test]
    fn a_key_of_a_newer_devstack_skips_its_hook_not_the_skill() {
        let text = r#"
[[hook]]
event = "session-start"
context = "Start."

[[hook]]
event = "prompt-submit"
upstream = "t"
future_key = "x"
context = "Later."

[[hook]]
event = "session-end"
context = "End."
"#;
        let h = of_files(&files(text)).unwrap();
        let texts: Vec<&str> = h.iter().map(|h| h.context.as_str()).collect();
        assert_eq!(texts, ["Start.", "End."]);
        assert!(
            check_files(&files(text))
                .unwrap_err()
                .contains("future_key")
        );
    }

    /// A hook calls a tool of its upstream on each event (#672).
    #[test]
    fn a_tool_hook_names_its_upstream_and_nothing_to_say() {
        let h = of_files(&files(
            r#"
[[hook]]
event = "prompt-submit"
upstream = "nuts-timetrack"
tool = "session_event"

[[hook]]
event = "stop"
upstream = "nuts-timetrack"
tool = "session_event"

[[hook]]
event = "session-end"
upstream = "nuts-timetrack"
tool = "session_event"
"#,
        ))
        .unwrap();
        assert_eq!(h.len(), 3);
        assert!(h.iter().all(|h| h.tool.as_deref() == Some("session_event")));
        assert!(h.iter().all(|h| h.context.is_empty()));
        assert_eq!(h[1].event, Event::Stop);
        assert_eq!(Event::parse("stop"), Some(Event::Stop));
        // A sub-agent's start and end take tool hooks only (#752).
        for e in [Event::SubagentStart, Event::SubagentStop] {
            assert_eq!(Event::parse(e.as_str()), Some(e));
            let tool = format!(
                "[[hook]]\nevent = \"{}\"\nupstream = \"t\"\ntool = \"session_event\"",
                e.as_str()
            );
            assert_eq!(of_files(&files(&tool)).unwrap()[0].event, e);
            let text = format!("[[hook]]\nevent = \"{}\"\ncontext = \"x\"", e.as_str());
            assert!(
                of_files(&files(&text))
                    .unwrap_err()
                    .contains("calls a `tool`")
            );
        }

        let wrong = |s: &str| of_files(&files(s)).unwrap_err();
        let base =
            "[[hook]]\nevent = \"prompt-submit\"\nupstream = \"t\"\ntool = \"session_event\"\n";
        assert!(wrong("[[hook]]\nevent = \"stop\"\ntool = \"x\"").contains("needs the `upstream`"));
        assert!(wrong(&format!("{base}context = \"x\"")).contains("no `context`"));
        assert!(wrong(&format!("{base}match = \"x\"")).contains("no `match`"));
        assert!(wrong(&format!("{base}once = \"session\"")).contains("no `once`"));
        assert!(
            wrong("[[hook]]\nevent = \"lane-stop\"\nupstream = \"t\"\ntool = \"x\"")
                .contains("a `tool` is for")
        );
        assert!(
            wrong("[[hook]]\nevent = \"stop\"\nupstream = \"t\"\ntool = \"Session-Event\"")
                .contains("tool's name")
        );
        // `__` divides a prefix from a tool: a name with it (or starting
        // with `_`) could reach another upstream's tool (security review
        // before 0.57.0, finding 5).
        for t in ["y__delete", "_delete", "delete_"] {
            assert!(
                wrong(&format!(
                    "[[hook]]\nevent = \"stop\"\nupstream = \"t\"\ntool = \"{t}\""
                ))
                .contains("tool's name"),
                "{t}"
            );
        }
    }
}
