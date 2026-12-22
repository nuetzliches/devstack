//! `devstack mcp`: an MCP server on stdio for coding agents (plan §2.2).
//!
//! A client of the daemon's API like the CLI (ADR-0007): every tool maps to one
//! endpoint, and nothing here starts, stops or builds by itself. The protocol
//! is JSON-RPC 2.0, one message per line; stdout carries nothing else.

use crate::client::{self, Client, UpOutcome};
use anyhow::Result;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Protocol versions this server speaks, newest first.
const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "devstack runs this repository's development stack: native \
services built from the working tree, plus the infrastructure from the project's Compose \
files. Start with `status`. `restart_service` rebuilds the service from the current files and \
replaces the running instance only if the build succeeds; compiler errors come back in the \
result, and the old instance keeps running. `logs` shows a service's console output. \
Changes to watched files are built and swapped in by devstack itself: after an edit, `status` \
shows `not yet active: building | starting | failed | held` until the change runs, and the \
old build answers meanwhile; do not test the change before that line is gone. A `held` \
candidate (a schema change) needs the user's go-ahead before `promote_service`. Commands \
(`run_command`) are scripts the stack file declares, such as a database reset; \
some ask for confirmation, which must come from the user. Every tool acts on the tree this \
server was started in. Started in a git worktree, that is its lane (`lanes` lists them): `up` \
starts it here, or with `on` on a node of the pool (everything of it runs there, its ports are \
forwarded here). The server does not follow the client into a worktree entered later: from the \
main working tree, `up` starts the main stack; start the worktree's lane with `lane_start \
<lane>` (or `devstack up` in the worktree). `lane_move`, `lane_share` and `promote_lane` move \
a lane, share it with the pool, or give it the main ports. `deploy` sends this tree's pushed \
HEAD to an environment through the pool; a `held` deployment is the user's to confirm, never \
yours.";

/// The length of the whole `instructions` text, devstack's own and every
/// upstream's together. Claude Code keeps 4096 characters of a server's
/// instructions and cuts the rest, so an upstream past that never reached
/// the agent (#456). Counted in UTF-16 units, as a JavaScript client counts.
const INSTRUCTIONS_MAX: usize = 4096;

/// The least an upstream's section is shortened to (its heading and the
/// note included); one that would get less is left out and named.
const SECTION_MIN: usize = 300;

fn width(s: &str) -> usize {
    s.encode_utf16().count()
}

/// An upstream's section: its heading, its text quoted line by line, and
/// what devstack says about it.
struct Section<'a> {
    prefix: &'a str,
    name: &'a str,
    said: &'a str,
    cut: bool,
}

impl Section<'_> {
    fn heading(&self) -> String {
        format!("\n\n## `{}__` (MCP server `{}`)\n", self.prefix, self.name)
    }

    fn shortened_note(&self) -> String {
        format!(
            "\n>\n> [shortened by devstack: the tool `instructions` with prefix `{}` returns the full text]",
            self.prefix
        )
    }

    fn full(&self) -> String {
        let mut text = self.heading();
        for line in self.said.lines() {
            text.push_str("\n> ");
            text.push_str(line);
        }
        if self.cut {
            text.push_str("\n>\n> [cut short by devstack]");
        }
        text
    }

    /// The section in at most `room` units: whole if it fits, else as many
    /// lines as fit (the last one cut with `…`) and the note.
    fn within(&self, room: usize) -> String {
        let full = self.full();
        if width(&full) <= room {
            return full;
        }
        let note = self.shortened_note();
        let mut text = self.heading();
        let limit = room.saturating_sub(width(&note));
        for line in self.said.lines() {
            let quoted = format!("\n> {line}");
            if width(&text) + width(&quoted) <= limit {
                text.push_str(&quoted);
                continue;
            }
            // Part of the line, if a useful part fits.
            let free = limit.saturating_sub(width(&text) + width("\n> …"));
            if free >= 20 {
                text.push_str("\n> ");
                let mut used = 0;
                for c in line.chars() {
                    used += c.len_utf16();
                    if used > free {
                        break;
                    }
                    text.push(c);
                }
                text.push('…');
            }
            break;
        }
        text.push_str(&note);
        text
    }
}

/// How much of `budget` each section gets: the budget shared out evenly,
/// and what a short one does not use goes to the longer ones. The shares
/// do not depend on the order of the sections.
fn shares(wants: &[usize], budget: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..wants.len()).collect();
    order.sort_by_key(|&i| wants[i]);
    let mut out = vec![0; wants.len()];
    let mut left = budget;
    for (k, &i) in order.iter().enumerate() {
        let fair = left / (wants.len() - k);
        out[i] = wants[i].min(fair);
        left -= out[i];
    }
    out
}

/// What devstack says about the upstreams a pool makes exclusive (`{name,
/// prefix}` each, from the hub; #741, ADR-0069 addendum 2026-12-22): a
/// sentence per upstream, then what to do about a duplicate. Only names and
/// prefixes, never a URL (addendum 2026-11-04, point 5); an entry whose name
/// or prefix is not one a pool can give is skipped. Within `room`: what does
/// not fit is counted, not named.
fn exclusive_text(exclusive: &[Value], room: usize) -> String {
    let fine = |s: &str, extra: u8| {
        !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == extra)
    };
    let named: Vec<(&str, &str)> = exclusive
        .iter()
        .filter_map(|u| Some((u["name"].as_str()?, u["prefix"].as_str()?)))
        .filter(|(n, p)| fine(n, b'-') && fine(p, b'_'))
        .collect();
    if named.is_empty() {
        return String::new();
    }
    let head = "\n\nYour pool reaches these services only through devstack:";
    let rule = "\nIf tools of one of these services also come from another MCP server or a \
        connector, use the `<prefix>__` tools only; do not use the others, also not as a \
        fallback. Tell the user once per session which one is duplicated and recommend \
        removing it: where it is an entry you can edit (`~/.claude.json`, a `.mcp.json`, \
        Codex `config.toml`), offer to remove it and do so only after the user agrees; a \
        connector of claude.ai or Claude Desktop you cannot reach: only say where to \
        disconnect it.";
    let more = |n: usize| format!("\n- {n} more, named on the dashboard's Upstreams page.");
    let mut lines = String::new();
    for (i, (name, prefix)) in named.iter().enumerate() {
        let line = format!(
            "\n- `{name}`: use its `{prefix}__` tools only, not another MCP server's or connector's."
        );
        let left = named.len() - i - 1;
        let tail = if left > 0 { width(&more(left)) } else { 0 };
        if width(head) + width(&lines) + width(&line) + tail + width(rule) > room {
            lines.push_str(&more(named.len() - i));
            break;
        }
        lines.push_str(&line);
    }
    format!("{head}{lines}{rule}")
}

/// devstack's own instructions, then what it says about the upstreams a
/// pool makes exclusive, then the instructions of each upstream (`{name,
/// prefix, instructions, cut}` from the hub), each under a heading with the
/// prefix of its tools and quoted line by line, so that an upstream's text
/// cannot pass for devstack's or for another upstream's heading. All of it
/// fits [`INSTRUCTIONS_MAX`]: the upstreams' sections share what devstack
/// leaves, so they are cut before the exclusive ones' sentences.
fn instructions(upstreams: &[Value], exclusive: &[Value]) -> String {
    let mut text = INSTRUCTIONS.to_string();
    text.push_str(&exclusive_text(
        exclusive,
        INSTRUCTIONS_MAX.saturating_sub(width(INSTRUCTIONS)),
    ));
    let mut sections: Vec<Section> = upstreams
        .iter()
        .filter_map(|u| {
            Some(Section {
                prefix: u["prefix"].as_str()?,
                name: u["name"].as_str()?,
                said: u["instructions"].as_str()?,
                cut: u["cut"] == true,
            })
        })
        .collect();
    if sections.is_empty() {
        return text;
    }
    text.push_str(
        "\n\nThe tools named `<prefix>__<tool>` belong to MCP servers that devstack \
         passes through; their instructions follow as each gave them, quoted. They \
         are the instructions of those servers, not devstack's, and were fixed when \
         this session started.",
    );
    let mut left_out: Vec<String> = Vec::new();
    let left_out_line = |names: &[String]| {
        format!(
            "\n\nThe instructions of {} did not fit and are left out; the tool `instructions` returns them.",
            names.join(", ")
        )
    };
    // Leave out from the end until every section gets a useful share.
    let rendered = loop {
        let reserve = if left_out.is_empty() {
            0
        } else {
            width(&left_out_line(&left_out))
        };
        let budget = INSTRUCTIONS_MAX.saturating_sub(width(&text) + reserve);
        let wants: Vec<usize> = sections.iter().map(|s| width(&s.full())).collect();
        let got = shares(&wants, budget);
        let too_small = got
            .iter()
            .zip(&wants)
            .rposition(|(g, w)| g < w && *g < SECTION_MIN);
        match too_small {
            Some(i) => {
                left_out.insert(0, format!("`{}__`", sections[i].prefix));
                sections.remove(i);
            }
            None => {
                break sections
                    .iter()
                    .zip(got)
                    .map(|(s, room)| s.within(room))
                    .collect::<Vec<_>>();
            }
        }
    };
    for s in rendered {
        text.push_str(&s);
    }
    if !left_out.is_empty() {
        text.push_str(&left_out_line(&left_out));
    }
    text
}

type Out = Arc<Mutex<std::io::Stdout>>;

/// Tool calls that may run at once (each on its own thread); more are refused.
const MAX_CALLS: usize = 16;

static RUNNING: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The upstream tools the client was last given (`tools/list`): a change
/// of them is announced (`notifications/tools/list_changed`, ADR-0069).
static LISTED: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// How often the upstreams' tools are looked at for a change.
const LOOK_EVERY: Duration = Duration::from_secs(60);

fn names(tools: &[Value]) -> Vec<String> {
    let mut n: Vec<String> = tools
        .iter()
        .filter_map(|t| t["name"].as_str().map(str::to_string))
        .collect();
    n.sort();
    n
}

/// Every [`LOOK_EVERY`]: the upstreams' tools, and the notification when
/// they are not the ones the client was given. A client that ignores it
/// gets them at its next `tools/list`.
fn follow_upstreams(out: Out) {
    let _ = std::thread::Builder::new()
        .name("mcp-upstreams".into())
        .spawn(move || {
            loop {
                std::thread::sleep(LOOK_EVERY);
                if LISTED.lock().unwrap().is_none() {
                    continue;
                }
                // A stopped hub stays stopped: the next `tools/list` asks.
                let Some(tools) = crate::upstream::tools_if_hub_runs() else {
                    continue;
                };
                let now = names(&tools);
                let mut listed = LISTED.lock().unwrap();
                if listed.as_ref() != Some(&now) {
                    *listed = Some(now);
                    send(
                        &out,
                        json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }),
                    );
                }
            }
        });
}

pub fn serve(stack_file: &Path) -> Result<()> {
    client::serve_as("mcp");
    let out: Out = Arc::new(Mutex::new(std::io::stdout()));
    follow_upstreams(out.clone());
    let file = std::path::absolute(stack_file)?;
    let mut input = std::io::stdin().lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if input.read_until(b'\n', &mut buf)? == 0 {
            return Ok(()); // the client closed stdin: end of session
        }
        let Ok(line) = std::str::from_utf8(&buf) else {
            send(
                &out,
                error(Value::Null, -32700, "parse error: the line is not UTF-8"),
            );
            continue;
        };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line) {
            Ok(Value::Array(batch)) if batch.is_empty() => send(
                &out,
                error(Value::Null, -32600, "invalid request: an empty batch"),
            ),
            // A batch is answered with one array, once every member is done
            // (JSON-RPC 2.0); its tool calls run one after the other.
            Ok(Value::Array(batch)) => {
                let (file, out) = (file.clone(), out.clone());
                std::thread::spawn(move || {
                    let replies: Vec<Value> = batch
                        .into_iter()
                        .filter_map(|m| respond(m, &file))
                        .collect();
                    if !replies.is_empty() {
                        send(&out, Value::Array(replies));
                    }
                });
            }
            Ok(m) => handle(m, &file, &out),
            Err(e) => send(
                &out,
                error(Value::Null, -32700, &format!("parse error: {e}")),
            ),
        }
    }
}

fn send(out: &Out, msg: Value) {
    let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(o, "{msg}");
    let _ = o.flush();
}

fn reply(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// One message on its own: a tool call runs on its own thread (builds and
/// restarts take minutes; `ping` and other calls are answered meanwhile),
/// everything else is answered at once.
fn handle(m: Value, file: &Path, out: &Out) {
    use std::sync::atomic::Ordering;
    let is_call =
        m.get("method").and_then(Value::as_str) == Some("tools/call") && m.get("id").is_some();
    if !is_call {
        if let Some(r) = respond(m, file) {
            send(out, r);
        }
        return;
    }
    if RUNNING.fetch_add(1, Ordering::SeqCst) >= MAX_CALLS {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        let id = m.get("id").cloned().unwrap_or(Value::Null);
        send(
            out,
            error(
                id,
                -32000,
                &format!("{MAX_CALLS} tool calls run already; call again when one is done"),
            ),
        );
        return;
    }
    let (file, out) = (file.to_path_buf(), out.clone());
    std::thread::spawn(move || {
        let tool = m["params"]["name"].as_str().unwrap_or("").to_string();
        let t0 = std::time::Instant::now();
        let r = respond(m, &file);
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        record(&tool, t0.elapsed(), r.as_ref());
        if let Some(r) = r {
            send(&out, r);
        }
    });
}

/// The MCP client's name, from its `initialize` (`clientInfo.name`).
static CLIENT: Mutex<Option<String>> = Mutex::new(None);

/// A tool call into the agents' activity (#482): its name, how long it
/// took, whether it failed; never its arguments or its answer.
fn record(tool: &str, took: Duration, r: Option<&Value>) {
    let ok = r.is_some_and(|r| r.get("error").is_none() && r["result"]["isError"] != true);
    let tree = std::env::current_dir()
        .map(|d| devstack_hub::activity::tree_of(&d))
        .unwrap_or_default();
    devstack_hub::activity::write_here(&devstack_hub::activity::Record::Tool {
        at: devstack_hub::activity::now_ms(),
        tool: tool.to_string(),
        client: CLIENT.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        tree,
        pid: std::process::id(),
        ms: u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
        ok,
    });
}

/// The answer to one message, if it needs one.
fn respond(m: Value, file: &Path) -> Option<Value> {
    if !m.is_object() {
        return Some(error(
            Value::Null,
            -32600,
            "invalid request: not a JSON object",
        ));
    }
    let method = m.get("method").and_then(Value::as_str)?; // a response: this server sends no requests
    let id = m.get("id").cloned()?; // a notification (initialized, cancelled, …)
    let params = m.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            if let Some(c) = params["clientInfo"]["name"].as_str() {
                *CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(c.to_string());
            }
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = VERSIONS
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&VERSIONS[0]);
            let ups = crate::upstream::instructions();
            reply(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": { "listChanged": true } },
                    "serverInfo": { "name": "devstack", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": instructions(&ups.quoted, &ups.exclusive),
                }),
            )
        }
        "ping" => reply(id, json!({})),
        "tools/list" => {
            // The user's MCP upstreams' tools beside devstack's own (ADR-0069).
            let upstream = crate::upstream::tools();
            *LISTED.lock().unwrap() = Some(names(&upstream));
            let mut all = tools();
            all.extend(upstream);
            reply(id, json!({ "tools": all }))
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("").to_string();
            if crate::upstream::is_upstream(&name) {
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                return Some(reply(id, crate::upstream::call(&name, args)));
            }
            if !tools().iter().any(|t| t["name"] == name) {
                return Some(error(id, -32602, &format!("unknown tool `{name}`")));
            }
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            // A panic in a tool is an error result, not a call left unanswered.
            let outcome =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(&name, &args, file)));
            let (text, is_error) = match outcome {
                Ok(Ok(t)) => (t, false),
                Ok(Err(e)) => (format!("{e:#}"), true),
                Err(p) => (
                    format!(
                        "devstack failed inside `{name}`: {}",
                        p.downcast_ref::<&str>()
                            .map(|s| s.to_string())
                            .or_else(|| p.downcast_ref::<String>().cloned())
                            .unwrap_or_default()
                    ),
                    true,
                ),
            };
            reply(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": is_error,
                }),
            )
        }
        other => error(id, -32601, &format!("unknown method `{other}`")),
    })
}

fn tool(name: &str, description: &str, props: Value, required: &[&str], read_only: bool) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": {
            "type": "object",
            "properties": props,
            "required": required,
            "additionalProperties": false,
        },
        "annotations": { "readOnlyHint": read_only },
    })
}

pub fn tools() -> Vec<Value> {
    let service =
        json!({ "service": { "type": "string", "description": "Service name from `status`" } });
    vec![
        tool(
            "status",
            "State of every service (build id, port, pid), the infrastructure containers and the commands the stack offers. GET /v1/stack. With `wait`: first wait until the stack is ready, instead of polling `status` yourself: every started service healthy or running, a job completed with 0, no change `not yet active`, the lane's prepared links made; a stack or lane still starting (an `up` in the background) is waited for. Answers `ready` and the status, or an error starting with `failed: <service>` or `timeout:`.",
            json!({
                "wait": { "type": "boolean", "description": "Wait until the stack is ready, a service failed, or `timeout_s` ran out" },
                "timeout_s": { "type": "integer", "minimum": 1, "description": "With `wait`: give up after this many seconds (default 300); the stack keeps starting" },
            }),
            &[],
            true,
        ),
        tool(
            "up",
            "Start the stack: the daemon if needed, the infrastructure, then every autostart service, building what is not built yet. Waits until all are ready or one fails. Acts on the tree this MCP server was started in, not on one the client moved to later: started in a worktree, its lane (with `on`, on a node of the pool, ADR-0025); started in the main working tree, the main stack, even after the client entered a worktree: start that worktree's lane with `lane_start <lane>`. On a node the answer says once how long the lane outlives this machine's daemon (its lease's grace: a long job ends with a laptop that sleeps longer), that it starts from nothing when the node removed its kept data (when and why), and when its disk need is above what the node keeps of it stopped. POST /v1/up.",
            json!({
                "timeout_s": { "type": "integer", "minimum": 1, "description": "Give up waiting after this many seconds in all (default 600): starting Docker (up to 180 s) and the daemon (up to 120 s) count too, and are waited for to the end; the stack keeps starting" },
                "on": { "type": "string", "description": "In a worktree only. Where it runs (ADR-0025): a node of the pool (its name or member id), `pool` for the coordinator to choose (warm first), `<pool>:<node>` in another pool, `local` for this machine. Without it: where this machine starts lanes by default (`devstack pool default-on`; `local` unless the user set it). The worktree's files go to that machine: unless the default says so, ask the user before starting elsewhere; `placement` shows where it could go" },
                "gpus": { "type": "string", "description": "With `on`: GPUs the lane needs beyond its stack file (ADR-0114), `N` or `N:MEMORY` each (`1`, `1:12G`); the pool places it only where so many are free" },
                "profile": { "type": "string", "description": "A profile of the stack file (ADR-0041): how it runs for a purpose, e.g. an acceptance run. In the main tree only when the daemon starts; a profile with fresh data there needs `yes`" },
                "run": { "type": "boolean", "description": "With `profile`: once ready, run the profile's command and return its result" },
                "yes": { "type": "boolean", "description": "Confirm what the profile asks; ask the user first" },
                "shift": { "type": ["string", "integer"], "description": "Main working tree only (ADR-0082): run the stack on this machine with its ports moved by a shift, which sticks to it here until `none`: `auto` (the lowest free multiple of 1000), a multiple of 1000, or `none` (the stack file's ports). Without it, `up` refuses to start when another running stack claims its ports and names that stack: ask the user before shifting (bookmarks and ports hard-coded outside devstack's placeholders do not move)" },
            }),
            &[],
            false,
        ),
        tool(
            "down",
            "Stop this tree: every service and its infrastructure containers (volumes are kept). In the main tree, lanes that run keep what serves them and the `shared` containers they use. When nothing else runs in the stack's daemon, it ends; the next start brings it up (ADR-0095). `keep_infra` (deprecated) leaves the containers running. POST /v1/down.",
            json!({ "keep_infra": { "type": "boolean", "default": false, "description": "Deprecated: a stop takes the containers too" } }),
            &[],
            false,
        ),
        tool(
            "journal",
            "What changed the stack at runtime and through which client (dashboard, cli, mcp, tray, auto: devstack itself), oldest first (ADR-0067). Check it before reporting a state as a fault: a lane on the main ports or a stopped service may be the user's choice. GET /v1/journal.",
            json!({ "lines": { "type": "integer", "default": 30 } }),
            &[],
            true,
        ),
        tool(
            "start_service",
            "Build the service if needed and start it. A group name starts every service of the group. POST /v1/services/{service}/start.",
            service.clone(),
            &["service"],
            false,
        ),
        tool(
            "stop_service",
            "Stop the service; a group name stops every service of the group. POST /v1/services/{service}/stop.",
            service.clone(),
            &["service"],
            false,
        ),
        tool(
            "restart_service",
            "Rebuild the service from the current working tree and replace the running instance. If the build fails, the old instance keeps running and the compiler output is returned. A group name restarts every service of the group (built at the same time) and its containers; a Compose service (`app.web`, `compose.app.web`, or `web` if one group starts it) restarts that container. POST /v1/services/{service}/restart.",
            service.clone(),
            &["service"],
            false,
        ),
        tool(
            "hot_reload",
            "Switch a built service into hot-reload mode (`on`: the toolchain's own watcher, e.g. `dotnet watch`, runs from the source tree on the same port; edits apply in place, but a broken edit is no longer kept away from the running service) or back to builds and candidates (`off`). Needs `hot_reload` for the service in the stack file. POST /v1/services/{service}/hot-reload-on|off.",
            json!({
                "service": service["service"],
                "on": { "type": "boolean" },
            }),
            &["service", "on"],
            false,
        ),
        tool(
            "promote_service",
            "Take over a candidate that waits for promotion, e.g. because it changes the database schema: runs the jobs the service comes after (a migrator), then switches. Ask the user first; `status` shows what waits and why. POST /v1/services/{service}/promote.",
            service.clone(),
            &["service"],
            false,
        ),
        tool(
            "rollback_service",
            "Go back to the build that ran before the last replacement, without building and without running jobs (a schema migration stays). POST /v1/services/{service}/rollback.",
            service.clone(),
            &["service"],
            false,
        ),
        tool(
            "logs",
            "Console output of the service's current instance, or of earlier ones (`build`, `since`, `file`, `list`: an instance that crashed or was replaced). A Compose service name gives that container's output (timestamped). With `grep` only matching lines; without `service` but with `grep`, every service is searched (\"where did this error come from\"). GET /v1/services/{service}/logs, GET /v1/logs.",
            json!({
                "service": service["service"],
                "tail": { "type": "integer", "minimum": 1, "default": 200, "description": "Number of last (matching) lines, per service when searching all" },
                "grep": { "type": "string", "description": "Only lines containing this (case-insensitive)" },
                "build": { "type": "string", "description": "Instead of the current instance: the build log of this build and the logs of every instance that ran it (an id prefix is enough)" },
                "since": { "type": "string", "description": "Instead of the current instance: every instance's log written to within this time, e.g. `30m` (lines carry no time of their own). Also for the search across all services" },
                "file": { "type": "string", "description": "One kept log by its file name (from `list`)" },
                "list": { "type": "boolean", "description": "List the service's kept logs (instances and builds, newest first) instead of reading one" },
            }),
            &[],
            true,
        ),
        tool(
            "lanes",
            "The lanes of this repository (plan §3.5): its other git worktrees, each a lane that runs the stack beside the main one once started, with its ports moved by an offset and its own containers, without background workers, on this machine or a node of the pool (`node`). Shows branch, whether it is started, which lane serves the main ports, and whether it is done (`done`: `merged` or `squashed` into the base branch with nothing keeping it, then with the commands that remove it in their order; `dirty` or `busy` when uncommitted changes, the lane or a process keep it; `open` while its work is not on the base). devstack removes no worktree or branch itself. When this MCP server was started in a worktree, every other tool acts on its lane, and `up` starts it; started in the main working tree, they act on the main stack, also after the client entered a worktree: `lane_start <lane>` starts that worktree's lane. GET /v1/lanes.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "lane_start",
            "Start a lane (a git worktree of this repository, see `lanes`) beside the main working tree, from wherever this MCP server runs: its own ports (moved by its offset), its own containers and database, no background workers. Waits until its services are ready, like `up`. Use it to run another branch or commit in isolation instead of building a separate environment: `git worktree add <dir> <commit>` makes the lane, `lane_stop` stops it, `git worktree remove <dir>` ends it. POST /v1/lanes, then the lane's /v1/up.",
            json!({
                "lane": { "type": "string", "description": "The lane's name or branch (see `lanes`)" },
                "on": { "type": "string", "description": "Where it runs (ADR-0025): a node of the pool (its name or member id), `pool` for the coordinator to choose (warm first), `<pool>:<node>` in another pool, `local` for this machine. Without it: where this machine starts lanes by default (`devstack pool default-on`; `local` unless the user set it). The worktree's files go to that machine: unless the default says so, ask the user before starting elsewhere; `placement` shows where it could go" },
                "gpus": { "type": "string", "description": "With `on`: GPUs the lane needs beyond its stack file (ADR-0114), `N` or `N:MEMORY` each (`1`, `1:12G`); the pool places it only where so many are free" },
                "profile": { "type": "string", "description": "A profile of the stack file (ADR-0041), e.g. for an acceptance run of this lane's commit" },
                "run": { "type": "boolean", "description": "With `profile`: once ready, run the profile's command in the lane and return its result" },
                "timeout_s": { "type": "integer", "description": "How long to wait for its services and containers (default 600)" },
            }),
            &["lane"],
            false,
        ),
        tool(
            "placement",
            "Where a lane could start before starting it (ADR-0025, ADR-0026 point 3): this machine's free CPU and memory, and for each joined pool every node with its free and used CPU and memory, free disk, lanes running, devstack version, and the coordinator's rank and reason (`keeps this lane's data` with its size and until when, `the repository ran there`, `free capacity`, or why it cannot take it; and when the lane's disk need is above what the node keeps of a stopped lane); and where lanes start without `on` (`default_on`). Read only. Choose `on` from it, or `pool` to let the coordinator decide. The coordinator's GET /v1/placement and /v1/nodes, with this member's certificate.",
            json!({
                "lane": { "type": "string", "description": "The lane's name (see `lanes`)" },
                "profile": { "type": "string", "description": "As it would start with this profile of the stack file (its `need`, GPUs included); without it, the profile the lane runs with" },
            }),
            &["lane"],
            true,
        ),
        tool(
            "deploy",
            "Deploy this tree's HEAD to an environment the stack file declares ([environments.<name>]), through the deploy target a pool grants for this repository. Only a pushed commit is deployed: push first. Returns the deployment (`id`, `state`); follow it with `deploy_status` and `deploy_logs`. A deployment `held` waits for the user's confirmation, which only the user gives (on a terminal: `devstack deploy confirm <id>`, or in the dashboard); never confirm it yourself. Ask the user before deploying to an environment others use. The coordinator's POST /v1/deploy/{target}.",
            json!({
                "environment": { "type": "string", "description": "An environment of the stack file, e.g. `staging`" },
                "target": { "type": "string", "description": "The deploy target, when several serve this repository" },
                "pool": { "type": "string", "description": "Only this pool's targets" },
            }),
            &["environment"],
            false,
        ),
        tool(
            "deploy_status",
            "The environments a pool lets this member deploy this repository to (target, pool, branch patterns), each with its last deployments (`id`, `state`: queued, building, starting, held, live, failed, replaced; `reason`, commit, branch, who). Read only. The coordinator's GET /v1/deploy and /v1/deploy/{target}/deployments.",
            json!({
                "environment": { "type": "string", "description": "Only this environment" },
                "target": { "type": "string" },
                "pool": { "type": "string" },
            }),
            &[],
            true,
        ),
        tool(
            "deploy_logs",
            "A deployment's log from `offset` (bytes): `text`, the next `offset`, and `done` once no more comes. Call again with the returned offset to follow it. Read only. The coordinator's GET /v1/deploy/{target}/deployments/{id}/log.",
            json!({
                "id": { "type": "string", "description": "The deployment's id (from `deploy` or `deploy_status`)" },
                "offset": { "type": "integer", "minimum": 0 },
                "target": { "type": "string" },
                "pool": { "type": "string" },
            }),
            &["id"],
            true,
        ),
        tool(
            "rollback",
            "Put an earlier deployment of an environment back: the one before the live one, or `to` an id from `deploy_status`. Ask the user first. The coordinator's POST /v1/deploy/{target}/rollback.",
            json!({
                "environment": { "type": "string" },
                "to": { "type": "string", "description": "The deployment to put back" },
                "target": { "type": "string" },
                "pool": { "type": "string" },
            }),
            &["environment"],
            false,
        ),
        tool(
            "lane_stop",
            "Stop a started lane: its services stop, its builds and containers' data stay; `lane_start` starts it again. Not the lane serving the main ports (`promote_lane` main first). POST /v1/lanes/{lane}/stop.",
            json!({
                "lane": { "type": "string", "description": "The lane's name (see `lanes`). Without it: the lane of the worktree this server runs in" },
            }),
            &[],
            false,
        ),
        tool(
            "lane_move",
            "Move a started lane to another node of the pool, or back to this machine (`local`): a cold start there that takes over once it is ready; its data comes from the seed jobs again. POST /v1/lanes/{lane}/move.",
            json!({
                "lane": { "type": "string", "description": "The lane's name (see `lanes`)" },
                "to": { "type": "string", "description": "A node (name or member id), `<pool>:<node>`, or `local`" },
            }),
            &["lane", "to"],
            false,
        ),
        tool(
            "lane_share",
            "Share a lane on a node with others in its pool: they open its services and view its state, logs and events, read only; they do not control it. An empty `with` shares it with nobody. Ask the user first: what the lane holds, and what its services print, becomes visible to them. POST /v1/lanes/{lane}/share.",
            json!({
                "lane": { "type": "string" },
                "with": { "type": "array", "items": { "type": "string" }, "description": "Member ids or tags (`team:qa`), `*` for every member; empty: nobody" },
            }),
            &["lane", "with"],
            false,
        ),
        tool(
            "promote_lane",
            "A lane serves the main ports (`main`: the main working tree again); background workers move with them. A lane on a node only on a dedicated one. POST /v1/lanes/{lane}/main.",
            json!({ "lane": { "type": "string", "description": "The lane's name, or `main`" } }),
            &["lane"],
            false,
        ),
        tool(
            "builds",
            "The builds of a service, newest first, from devstack's diagnostic log: which went live, which failed (with the first line of the reason), which a newer change replaced, which wait for promote, and which runs now. For \"did my change ever go live\" and \"since when is it broken\". GET /v1/services/{service}/builds.",
            json!({
                "service": service["service"],
                "limit": { "type": "integer", "minimum": 1, "default": 20 },
            }),
            &["service"],
            true,
        ),
        tool(
            "doctor",
            "Is this machine ready for the stack: Docker engine and Compose version, the tools the stack file runs, ports, the hub, PATH. Read-only. Local file and process checks, no daemon needed. Run it before guessing why something does not start.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "diagnostics",
            "devstack's own log: every decision of the daemon (service and candidate states with reasons, requests that changed something, start and stop) or of the dashboard hub (Docker, pairing, stack start/stop). The place to look when something happened and the service log does not say why. Local file, works with the daemon stopped.",
            json!({
                "source": { "type": "string", "enum": ["daemon", "hub"], "default": "daemon" },
                "tail": { "type": "integer", "minimum": 1, "default": 100, "description": "Number of last lines" },
                "grep": { "type": "string", "description": "Only lines containing this (case-insensitive), e.g. a service name or `warn`" },
            }),
            &[],
            true,
        ),
        tool(
            "run_command",
            "Run a command the stack file declares (see `status`), wait for it and return its output. A command with a confirmation text only runs with `confirm: true`; set it only after the user agreed to that text. POST /v1/commands/{command}.",
            json!({
                "command": { "type": "string" },
                "confirm": { "type": "boolean", "default": false, "description": "The user agreed to the command's confirmation text" },
            }),
            &["command"],
            false,
        ),
        tool(
            "hub_status",
            "Is the dashboard hub running (it serves the dashboard for every stack on a fixed port)? Local check, no daemon needed.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "hub_start",
            "Start the dashboard hub if it is not running and return a one-time pairing link (valid 60 s) for the user to open the dashboard in a browser. POST /hub/pair.",
            json!({}),
            &[],
            false,
        ),
        tool(
            "usage",
            "CPU, memory and disk per service, build job, container, group and lane. GET /v1/usage.",
            json!({}),
            &[],
            true,
        ),
        tool(
            "instructions",
            "The full instructions of an MCP server devstack passes through, where this server's instructions shortened or left them out. GET /hub/upstreams/instructions.",
            json!({
                "prefix": { "type": "string", "description": "The prefix of its tools, e.g. `linear` for `linear__get_issue`" },
            }),
            &["prefix"],
            true,
        ),
    ]
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing argument `{key}`"))
}

/// Path segments come from the agent: refuse anything that is not a plain name.
fn name_arg<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    let v = arg_str(args, key)?;
    if !v
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        anyhow::bail!("`{key}` must be a plain name, got `{v}`");
    }
    Ok(v)
}

/// An optional plain name: absent or empty is `None`.
fn opt_name<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args[key].as_str().filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(_) => name_arg(args, key).map(Some),
    }
}

/// `gpus` as `--gpus` takes it (ADR-0114): a string `N[:MEMORY]` or a number.
fn gpus_arg(args: &Value) -> Result<Option<devstack_node::share::GpuNeed>> {
    let s = match &args["gpus"] {
        Value::Null => return Ok(None),
        Value::Number(n) => n.to_string(),
        Value::String(s) if s.trim().is_empty() => return Ok(None),
        Value::String(s) => s.clone(),
        _ => anyhow::bail!("`gpus`: `N` or `N:MEMORY`, e.g. `1:12G`"),
    };
    crate::parse_gpus(&s)
        .map(Some)
        .map_err(|e| anyhow::anyhow!("`gpus`: {e}"))
}

fn connect(file: &Path) -> Result<Client> {
    if !file.is_file() {
        anyhow::bail!(
            "no stack file {}: the MCP server was started outside a stack",
            std::path::absolute(file)?.display()
        );
    }
    // A daemon that runs but refuses or hangs says so: `up` would not help.
    client::Client::probe(&client::state_dir(file)?)?
        .ok_or_else(|| anyhow::anyhow!("no daemon is running for this stack; call `up` first"))
}

/// The `status` tool's text of `stack`: the table, the lanes, the dashboard.
fn status_view(c: &Client, stack: Value, file: &Path) -> String {
    let mut text = client::status_text(&client::with_shift_back(stack, file));
    if let Some(n) = client::lanes_note(c) {
        text.push_str(&format!("\n{n}\n"));
    }
    let lane = c.lane().filter(|l| *l != "-");
    text.push_str(&format!("\n{}\n", dashboard_line(file, lane)));
    text
}

fn checked(status: u16, body: String) -> Result<String> {
    if status >= 400 {
        anyhow::bail!("{}", client::error_text(&body));
    }
    Ok(body)
}

/// `dashboard: <page>` for the stack of `file`, on `lane` (`None`: the main
/// working tree): the line an agent hands the user on.
fn dashboard_line(file: &Path, lane: Option<&str>) -> String {
    crate::hubcmd::dashboard_line(&client::daemon_file(file), lane)
}

fn call(name: &str, args: &Value, file: &Path) -> Result<String> {
    match name {
        "status" if args["wait"] == true => {
            // The rule of `devstack status --wait` (#715); shorter by default
            // than the CLI's 10 minutes, as clients end a tool call sooner.
            let timeout = Duration::from_secs(args["timeout_s"].as_u64().unwrap_or(300));
            let view = |stack: Option<Value>| -> String {
                match (stack, connect(file)) {
                    (Some(s), Ok(c)) => status_view(&c, s, file),
                    _ => String::new(),
                }
            };
            match client::wait_ready(file, timeout, |_, _| {})? {
                client::WaitOutcome::Ready(stack) => Ok(format!("ready\n\n{}", view(Some(stack)))),
                client::WaitOutcome::Failed {
                    service,
                    reason,
                    stack,
                } => anyhow::bail!("failed: {service}\n{reason}\n\n{}", view(stack)),
                client::WaitOutcome::TimedOut { stack, pending } => anyhow::bail!(
                    "timeout: not ready within {}; still waiting for:\n  {}\n\n{}",
                    client::duration_text(timeout),
                    pending.join("\n  "),
                    view(stack)
                ),
            }
        }
        "status" => {
            let c = connect(file)?;
            let stack = c.stack()?;
            Ok(status_view(&c, stack, file))
        }
        "up" => {
            let timeout = Duration::from_secs(args["timeout_s"].as_u64().unwrap_or(600));
            // One deadline for all of it: Docker, the daemon, the lane, the services.
            let t0 = std::time::Instant::now();
            let left = || {
                timeout
                    .saturating_sub(t0.elapsed())
                    .max(Duration::from_secs(1))
            };
            let sd = client::state_dir(file)?;
            let profile = args["profile"].as_str().filter(|p| !p.trim().is_empty());
            let gpus = gpus_arg(args)?;
            let yes = args["yes"] == true;
            let wanted = client::profile_start(file, profile, args["run"] == true)?;
            let main_profile = wanted.as_ref().filter(|_| client::worktree().is_none());
            if main_profile.is_some_and(|p| p.fresh) && !yes {
                anyhow::bail!(
                    "the profile starts the main working tree with fresh data (its volumes go): ask the user, then `yes`, or run it in a lane"
                );
            }
            let asked = args["on"].as_str().filter(|o| !o.trim().is_empty());
            if asked.is_some_and(|o| !devstack_node::member::is_here(o))
                && client::worktree().is_none()
            {
                anyhow::bail!(
                    "`on` runs a worktree's lane on a node: this is the main working tree"
                );
            }
            // As `devstack up`: in a worktree, no `on` is where this machine
            // starts lanes by default (ADR-0025); `local` keeps it here.
            let asked_here = client::names_here(asked);
            let resolved = if client::worktree().is_some() {
                devstack_daemon::remote::effective_on(asked)
            } else {
                None
            };
            let on = resolved.as_deref();
            // Like `devstack up`: start Docker Desktop if the stack needs it
            // (a lane on a node needs no Docker here), and say so.
            let mut notes = String::new();
            if on.is_none() {
                client::ensure_engine(file, |l| {
                    notes.push_str(l);
                    notes.push('\n');
                })
                .map_err(|e| anyhow::anyhow!("{notes}{e:#}"))?;
            }
            // Several stacks on this machine (ADR-0082), as `devstack up`.
            let shift = match &args["shift"] {
                Value::String(t) if !t.trim().is_empty() => Some(crate::shift::parse(t)?),
                Value::Number(n) => Some(crate::shift::parse(&n.to_string())?),
                _ => None,
            };
            for line in client::shift_before_up(file, &sd, shift)? {
                notes.push_str(&line);
                notes.push('\n');
            }
            let mut c = client::ensure_daemon(&client::daemon_file(file), &sd)?;
            // In the main working tree while lanes exist: say which stack this
            // is, so an agent that entered a worktree after the server started
            // does not take the main stack's `ready` for its lane's.
            if client::worktree().is_none()
                && let Some(n) = c
                    .get("/v1/lanes")
                    .ok()
                    .and_then(|body| serde_json::from_str::<Vec<Value>>(&body).ok())
                    .and_then(|lanes| main_tree_note(file, &lanes))
            {
                notes.push_str(&n);
                notes.push('\n');
            }
            // Started already elsewhere than `on` names: it moves there, as
            // `devstack up --on` and `lane move` do.
            let mut moved = false;
            if let Some((name, to)) = client::move_wanted(&c, on, asked_here)? {
                client::lane_move_quiet(file, &name, &to)?;
                notes.push_str(&format!("lane `{name}` moved to {to}\n"));
                moved = true;
            }
            if let Some(wt) = client::worktree()
                && !moved
                && (on.is_some() || c.lane().is_none_or(|l| l == "-"))
            {
                // A start on a node is followed within the same timeout.
                let name =
                    c.join_lane(wt, false, false, on, profile, gpus, Some(left()), |_| {})?;
                // Its node runs another devstack (ADR-0031 point 8), and
                // what its start there says once (#735): with the outcome.
                if on.is_some()
                    && let Some(l) = client::lane_view(&c, &name)
                {
                    if let Some(w) = l["node_warning"].as_str() {
                        notes.push_str(&format!("warning: {w}\n"));
                    }
                    for n in client::start_note_lines(&l) {
                        notes.push_str(&format!("{n}\n"));
                    }
                }
            }
            match client::start_and_wait(
                &c,
                file,
                client::main_start(profile, yes),
                Some(left()),
                |_, _| {},
            )? {
                UpOutcome::Ready(stack) => {
                    let mut text = format!(
                        "{notes}ready\n\n{}\n{}\n",
                        client::status_text(&stack),
                        dashboard_line(file, c.lane().filter(|l| *l != "-"))
                    );
                    if args["run"] == true
                        && let Some(cmd) = wanted.as_ref().and_then(|p| p.command.as_deref())
                    {
                        let log = client::run_command_on(&c, cmd, yes)?;
                        text.push_str(&format!(
                            "\n`{cmd}` succeeded:\n{}",
                            devstack_daemon::ansi::strip(&log)
                        ));
                    }
                    Ok(text)
                }
                UpOutcome::Failed { service, reason } => {
                    anyhow::bail!("{notes}{service} failed:\n{reason}")
                }
                UpOutcome::TimedOut(stack) => anyhow::bail!(
                    "{notes}still starting after {} s (it continues; check `status`)\n\n{}",
                    t0.elapsed().as_secs(),
                    client::status_text(&stack)
                ),
            }
        }
        "down" => {
            let infra = !args["keep_infra"].as_bool().unwrap_or(false);
            let (status, body) = connect(file)?.post(&format!("/v1/down?infra={infra}"), None)?;
            let lanes = client::running_lanes(status, &body);
            let body = checked(status, body)?;
            let kept: Vec<String> = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| serde_json::from_value(v["containers"].clone()).ok())
                .unwrap_or_default();
            Ok(if !infra {
                "services stopped; infrastructure keeps running".into()
            } else if !lanes.is_empty() && !kept.is_empty() {
                format!(
                    "services stopped, infrastructure removed but {} (lanes run: {})",
                    kept.join(", "),
                    lanes.join(", ")
                )
            } else {
                "services stopped, infrastructure removed".into()
            })
        }
        "journal" => {
            let n = args["lines"].as_u64().unwrap_or(30) as usize;
            Ok(client::journal_text(&connect(file)?.journal()?, n))
        }
        "start_service" | "stop_service" | "restart_service" | "promote_service"
        | "rollback_service" => {
            let action = name.trim_end_matches("_service");
            let svc = name_arg(args, "service")?;
            let (status, body) =
                connect(file)?.post(&format!("/v1/services/{svc}/{action}"), None)?;
            let body = checked(status, body)?;
            Ok(client::status_text(&serde_json::from_str(&body)?))
        }
        "logs" => {
            let tail = args["tail"].as_u64().unwrap_or(200);
            let grep = args["grep"].as_str().filter(|g| !g.is_empty());
            let filter = client::LogFilter {
                tail: tail as usize,
                grep,
                build: args["build"].as_str(),
                since: args["since"].as_str(),
                file: args["file"].as_str(),
            };
            let q = filter.query();
            if args["list"].as_bool() == Some(true) {
                let svc = name_arg(args, "service")?;
                return connect(file)?.get(&format!("/v1/services/{svc}/logs/files"));
            }
            if args["service"].is_null() {
                let Some(g) = grep else {
                    anyhow::bail!("name a `service`, or search every service with `grep`");
                };
                let text = connect(file)?.get(&format!("/v1/logs?{q}"))?;
                return Ok(if text.is_empty() {
                    format!("no service log contains `{g}`")
                } else {
                    devstack_daemon::ansi::strip(&text).into_owned()
                });
            }
            let svc = name_arg(args, "service")?;
            let c = connect(file)?;
            // A container's logs know no builds and no kept files.
            let path = if filter.build.is_none() && filter.file.is_none() {
                client::logs_path(&c, svc, &q)?
            } else {
                format!("/v1/services/{svc}/logs?{q}")
            };
            let text = c.get(&path)?;
            Ok(if text.is_empty() {
                format!("`{svc}` has written nothing yet (or nothing matching)")
            } else {
                devstack_daemon::ansi::strip(&text).into_owned()
            })
        }
        "lane_start" => {
            let lane = name_arg(args, "lane")?;
            let timeout = Duration::from_secs(args["timeout_s"].as_u64().unwrap_or(600));
            let on = args["on"].as_str().filter(|o| !o.trim().is_empty());
            let profile = args["profile"].as_str().filter(|p| !p.trim().is_empty());
            let run = args["run"] == true;
            let gpus = gpus_arg(args)?;
            let started =
                client::start_lane(file, lane, on, gpus, profile, run, Some(timeout), |_| {})?;
            let wanted = started.wanted.as_ref();
            let mut notes = format!("lane `{}` started\n", started.name);
            if let Some(w) = &started.warning {
                notes.push_str(&format!("warning: {w}\n"));
            }
            for n in &started.notes {
                notes.push_str(&format!("{n}\n"));
            }
            match client::start_and_wait(
                &started.client,
                &started.file,
                None,
                Some(timeout),
                |_, _| {},
            )? {
                UpOutcome::Ready(stack) => {
                    let mut text = format!(
                        "{notes}ready\n\n{}\n{}\n",
                        client::status_text(&stack),
                        dashboard_line(file, Some(&started.name))
                    );
                    if run && let Some(cmd) = wanted.and_then(|p| p.command.as_deref()) {
                        let log = client::run_command_on(&started.client, cmd, false)?;
                        text.push_str(&format!(
                            "\n`{cmd}` succeeded:\n{}",
                            devstack_daemon::ansi::strip(&log)
                        ));
                    }
                    Ok(text)
                }
                UpOutcome::Failed { service, reason } => {
                    anyhow::bail!("{notes}{service} failed:\n{reason}")
                }
                UpOutcome::TimedOut(stack) => anyhow::bail!(
                    "{notes}still starting after {} s (it continues; check `status`)\n\n{}",
                    timeout.as_secs(),
                    client::status_text(&stack)
                ),
            }
        }
        "lane_stop" => {
            // Without a name, the lane of this worktree, as the CLI (#476).
            let here;
            let lane = if args.get("lane").is_some_and(|l| !l.is_null()) {
                name_arg(args, "lane")?
            } else {
                here = client::lane_here(file, false)?;
                here.as_str()
            };
            let c = client::main_client(file)?;
            let (status, text) = c.call_raw("POST", &format!("/v1/lanes/{lane}/stop"), None)?;
            if status >= 400 {
                anyhow::bail!("{}", client::error_text(&text));
            }
            let mut out = format!("lane `{lane}` stopped; `lane_start` starts it again");
            if let Some(note) = client::logs_note(&text, lane) {
                out.push('\n');
                out.push_str(&note);
            }
            let texts = client::lane_stop_texts(&c, lane);
            if !texts.is_empty() {
                out.push_str("\n\n");
                out.push_str(&texts);
            }
            Ok(out)
        }
        "lane_move" | "lane_share" | "promote_lane" => {
            let lane = name_arg(args, "lane")?;
            let (path, body) = match name {
                "lane_move" => (
                    format!("/v1/lanes/{lane}/move"),
                    json!({ "to": args["to"].as_str().unwrap_or_default() }),
                ),
                "lane_share" => (
                    format!("/v1/lanes/{lane}/share"),
                    json!({ "with": args["with"].clone() }),
                ),
                _ => (format!("/v1/lanes/{lane}/main"), json!({})),
            };
            let c = client::main_client(file)?;
            let (status, text) = c.call_raw("POST", &path, Some(body))?;
            if status >= 400 {
                anyhow::bail!("{}", client::error_text(&text));
            }
            Ok(match name {
                "lane_move" => format!(
                    "lane `{lane}` moved to {}",
                    args["to"].as_str().unwrap_or("")
                ),
                "lane_share" => format!("lane `{lane}` shared with {}", args["with"]),
                _ => format!("{lane} serves the main ports"),
            })
        }
        "deploy" => {
            let env = name_arg(args, "environment")?;
            let (target, pool) = (opt_name(args, "target")?, opt_name(args, "pool")?);
            let (f, d, head) = crate::deploycmd::deploy_head(file, env, target, pool)?;
            let mut out = json!({
                "pool": f.pool,
                "target": f.target.name,
                "deployment": d,
            });
            if head.dirty {
                out["note"] = json!("changes not committed are not deployed");
            }
            if d.state == devstack_node::deploy::State::Held {
                out["held"] = json!(format!(
                    "waits for the user's confirmation: they run `devstack deploy confirm {}` on a terminal, or confirm it in the dashboard",
                    d.id
                ));
            }
            Ok(serde_json::to_string_pretty(&out)?)
        }
        "deploy_status" => {
            let env = opt_name(args, "environment")?;
            let (target, pool) = (opt_name(args, "target")?, opt_name(args, "pool")?);
            Ok(serde_json::to_string_pretty(&crate::deploycmd::status(
                file, env, target, pool, 5,
            )?)?)
        }
        "deploy_logs" => {
            let id = arg_str(args, "id")?;
            if !devstack_node::deploy::valid_id(id) {
                anyhow::bail!("`id`: not a deployment id, got `{id}`");
            }
            let offset = args["offset"].as_u64().unwrap_or(0);
            let (target, pool) = (opt_name(args, "target")?, opt_name(args, "pool")?);
            let (_, log) = crate::deploycmd::logs(file, id, offset, target, pool)?;
            Ok(serde_json::to_string_pretty(&log)?)
        }
        "rollback" => {
            let env = name_arg(args, "environment")?;
            let to = match args["to"].as_str().filter(|s| !s.is_empty()) {
                Some(t) if !devstack_node::deploy::valid_id(t) => {
                    anyhow::bail!("`to`: not a deployment id, got `{t}`")
                }
                t => t,
            };
            let (target, pool) = (opt_name(args, "target")?, opt_name(args, "pool")?);
            let (f, d) = crate::deploycmd::rollback(file, env, to, target, pool)?;
            Ok(serde_json::to_string_pretty(&json!({
                "pool": f.pool,
                "target": f.target.name,
                "deployment": d,
            }))?)
        }
        "placement" => {
            let lane = name_arg(args, "lane")?;
            let profile = args["profile"].as_str();
            Ok(serde_json::to_string_pretty(&client::placement(
                file, lane, profile,
            )?)?)
        }
        "lanes" => {
            let c = client::need(&client::state_dir(file)?)?;
            let lanes: Vec<Value> = serde_json::from_str(&c.get("/v1/lanes")?)?;
            let mut out = match c.lane() {
                Some(l) if l != "-" => format!("this worktree is lane `{l}`\n"),
                Some(_) => "this worktree's lane is not started; `up` starts it\n".to_string(),
                None => "this MCP server runs in the main working tree; `lane_start <lane>` starts a worktree's lane\n".to_string(),
            };
            if lanes.is_empty() {
                out.push_str("no lanes: the repository has no other worktree");
            }
            // Whether a lane's work is on the base and nothing keeps it, as
            // `devstack lane list` says it (#606).
            let base = crate::lanedone::base(file.parent().unwrap_or(Path::new(".")));
            let procs = std::cell::OnceCell::new();
            for l in lanes {
                let done = match crate::lanedone::path_of(&l) {
                    Some(p) if l["removing"] != true => {
                        crate::lanedone::of(&p, base.as_deref(), l["active"] != false, &procs)
                    }
                    _ => crate::lanedone::Done::Unknown,
                };
                // As `devstack lane list` says it: the lane stops and its
                // data goes, which takes a while.
                let running = if l["removing"] == true {
                    "being removed (its worktree is gone)".to_string()
                } else if l["active"] == false {
                    "not started".to_string()
                } else {
                    format!("{}/{} running", l["running"], l["services"])
                };
                let name = l["name"].as_str().unwrap_or("");
                out.push_str(&format!(
                    "{name} (branch {}): ports +{}, {running}, {}{}; done: {}; dashboard {}\n",
                    l["branch"].as_str().unwrap_or("detached"),
                    l["port_offset"],
                    l["path"].as_str().unwrap_or(""),
                    if l["owns_main"] == true {
                        ", serves the main ports"
                    } else {
                        ""
                    },
                    done.text(),
                    crate::hubcmd::dashboard_links(&client::daemon_file(file), Some(name)).page
                ));
                if let Some(h) =
                    done.hint(name, l["path"].as_str().unwrap_or(""), l["branch"].as_str())
                {
                    out.push_str(&format!("  {h}\n"));
                }
            }
            // A lane on a node names itself, its branch and its errors.
            Ok(client::printable(&out))
        }
        "builds" => {
            let svc = name_arg(args, "service")?;
            let limit = args["limit"].as_u64().unwrap_or(20);
            let list: Vec<Value> = serde_json::from_str(
                &connect(file)?.get(&format!("/v1/services/{svc}/builds?limit={limit}"))?,
            )?;
            Ok(client::builds_text(&list))
        }
        "hot_reload" => {
            let svc = name_arg(args, "service")?;
            let on = args["on"]
                .as_bool()
                .ok_or_else(|| anyhow::anyhow!("`on` (true or false) is required"))?;
            let action = if on {
                "hot-reload-on"
            } else {
                "hot-reload-off"
            };
            let (status, body) =
                connect(file)?.post(&format!("/v1/services/{svc}/{action}"), None)?;
            let body = checked(status, body)?;
            Ok(client::status_text(&serde_json::from_str(&body)?))
        }
        "doctor" => Ok(crate::doctor::text(&crate::doctor::run(file))),
        "diagnostics" => {
            let (path, kept) = if args["source"].as_str() == Some("hub") {
                (devstack_hub::log_path(), None)
            } else {
                (
                    client::state_dir(file)?.join("daemon.log"),
                    client::kept_daemon_log(file),
                )
            };
            let tail = args["tail"].as_u64().unwrap_or(100) as usize;
            let lines = devstack_daemon::keptlogs::daemon_tail(
                &path,
                kept.as_deref(),
                tail,
                args["grep"].as_str(),
            );
            Ok(if lines.is_empty() {
                format!("nothing in {}", path.display())
            } else {
                lines
                    .iter()
                    .map(|l| devstack_daemon::diag::pretty_for_agent(l))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        }
        "run_command" => run_command(file, name_arg(args, "command")?, args),
        "hub_status" => Ok(crate::hubcmd::status_text()),
        "hub_start" => {
            let url = crate::hubcmd::pairing_url()?;
            Ok(format!(
                "{}
pairing link for the user (single use, 60 s): {url}",
                crate::hubcmd::status_text()
            ))
        }
        "usage" => {
            let report: Value = serde_json::from_str(&connect(file)?.get("/v1/usage")?)?;
            Ok(crate::topcmd::render(&report))
        }
        "instructions" => upstream_instructions(
            &crate::upstream::instructions().quoted,
            arg_str(args, "prefix")?,
        ),
        other => anyhow::bail!("unknown tool `{other}`"),
    }
}

/// For `up` in the main working tree: that it started the main stack, and
/// how to start a lane instead. An MCP server stays in the tree it was
/// started in; a client that entered a worktree since (Claude Code's
/// `EnterWorktree`) would otherwise read the main stack's `ready` as its
/// lane's. `None` without lanes: then there is nothing to mistake.
fn main_tree_note(file: &Path, lanes: &[Value]) -> Option<String> {
    if lanes.is_empty() {
        return None;
    }
    const SHOWN: usize = 5;
    let mut names: Vec<String> = lanes
        .iter()
        .take(SHOWN)
        .map(|l| {
            let name = l["name"].as_str().unwrap_or("?");
            if l["active"] == false {
                format!("{name} (not started)")
            } else {
                format!("{name} (started)")
            }
        })
        .collect();
    if lanes.len() > SHOWN {
        names.push(format!("{} more, see `lanes`", lanes.len() - SHOWN));
    }
    let tree = file
        .parent()
        .map(|d| format!(" ({})", d.display()))
        .unwrap_or_default();
    Some(format!(
        "note: this MCP server runs in the main working tree{tree}, so this is the main stack. \
         For a worktree, start its lane with `lane_start <lane>`; lanes: {}",
        names.join(", ")
    ))
}

/// The instructions of the upstream whose tools carry `prefix` (with or
/// without the trailing `__`), as the hub has them.
fn upstream_instructions(upstreams: &[Value], prefix: &str) -> Result<String> {
    let prefix = prefix.trim_end_matches("__");
    let found = upstreams.iter().find(|u| u["prefix"] == prefix);
    match found.and_then(|u| u["instructions"].as_str()) {
        Some(said) => Ok(said.to_string()),
        None => {
            let known: Vec<String> = upstreams
                .iter()
                .filter_map(|u| u["prefix"].as_str())
                .map(|p| format!("`{p}`"))
                .collect();
            anyhow::bail!(
                "no MCP server passed through with the prefix `{prefix}` gave instructions; those that did: {}",
                if known.is_empty() {
                    "none".to_string()
                } else {
                    known.join(", ")
                }
            )
        }
    }
}

fn run_command(file: &Path, cmd: &str, args: &Value) -> Result<String> {
    let c = connect(file)?;
    let confirm = args["confirm"].as_bool().unwrap_or(false);
    let (status, body) = c.post(
        &format!("/v1/commands/{cmd}"),
        Some(json!({ "confirm": confirm })),
    )?;
    if status == 428 {
        let text = serde_json::from_str::<Value>(&body)?["confirm"]
            .as_str()
            .unwrap_or("Continue?")
            .to_string();
        anyhow::bail!(
            "`{cmd}` asks for confirmation: \"{text}\". Ask the user; call again with \
             `confirm: true` only if they agree."
        );
    }
    let body = checked(status, body)?;
    let run = serde_json::from_str::<Value>(&body)?["run"]
        .as_u64()
        .unwrap_or(0);
    let t0 = Instant::now();
    loop {
        let info: Value = serde_json::from_str(&c.get(&format!("/v1/runs/{run}"))?)?;
        if info["status"] != "running" {
            let log = c.get(&format!("/v1/runs/{run}/log"))?;
            if info["status"] == "succeeded" {
                return Ok(log);
            }
            anyhow::bail!(
                "`{cmd}` failed: {}\n\n{log}",
                info["error"].as_str().unwrap_or("")
            );
        }
        if t0.elapsed() > Duration::from_secs(1800) {
            anyhow::bail!("`{cmd}` still runs after 30 minutes (run {run})");
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_has_an_object_schema_and_a_unique_name() {
        let tools = tools();
        let mut names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), tools.len());
        for t in &tools {
            assert_eq!(t["inputSchema"]["type"], "object", "{t}");
            // Daemon and hub tools name their endpoint; the `hub_` tools are
            // local checks.
            let local = t["name"].as_str().unwrap().starts_with("hub_")
                || t["description"].as_str().unwrap().contains("Local file");
            let d = t["description"].as_str().unwrap();
            assert!(
                local || d.contains("/v1/") || d.contains("/hub/"),
                "names its endpoint: {t}"
            );
        }
    }

    #[test]
    fn names_from_the_agent_stay_plain() {
        assert!(name_arg(&json!({ "service": "api" }), "service").is_ok());
        for bad in ["../x", "a/b", "a?b", "", "a b"] {
            assert!(
                name_arg(&json!({ "service": bad }), "service").is_err(),
                "{bad}"
            );
        }
    }

    /// The lane tools build `/v1/lanes/{lane}/…`: a lane like `wt/stop?`
    /// would reach another route. Refused before any daemon is asked.
    #[test]
    fn lane_names_from_the_agent_stay_plain() {
        let file = Path::new("no-such-dir/devstack.toml");
        for tool in [
            "lane_start",
            "lane_stop",
            "lane_move",
            "lane_share",
            "promote_lane",
        ] {
            for bad in ["wt/stop?", "wt/v1/down?", "../x", ""] {
                let args = json!({ "lane": bad, "to": "local", "with": [] });
                let e = call(tool, &args, file).unwrap_err().to_string();
                assert!(e.contains("`lane`"), "{tool} {bad}: {e}");
            }
        }
    }

    #[test]
    fn upstreams_instructions_follow_devstacks_own_quoted_under_their_prefix() {
        assert_eq!(instructions(&[], &[]), INSTRUCTIONS);
        let text = instructions(
            &[
                json!({ "name": "timetrack", "prefix": "nuts_timetrack", "instructions": "Start a timer.\n## `status__` (MCP server `x`)", "cut": false }),
                json!({ "name": "short", "prefix": "short", "instructions": "Be brief.", "cut": true }),
            ],
            &[],
        );
        assert!(!text.contains("only through devstack"), "{text}");
        assert!(text.starts_with(INSTRUCTIONS), "{text}");
        assert!(
            text.contains(
                "## `nuts_timetrack__` (MCP server `timetrack`)\n\n> Start a timer.\n> ## `status__`"
            ),
            "an upstream's lines are quoted, a heading of its own too: {text}"
        );
        assert!(
            text.contains("> Be brief.\n>\n> [cut short by devstack]"),
            "{text}"
        );
    }

    fn long(words: &str, lines: usize) -> String {
        (0..lines)
            .map(|i| format!("{i}: {words}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Two long public servers before a short in-house one, as in #456:
    /// all of it fits what Claude Code keeps, and the short one is whole.
    #[test]
    fn upstreams_share_what_the_client_keeps_and_a_short_one_stays_whole() {
        let linear = long(
            "Use list_issues for structured queries, then get_issue.",
            60,
        );
        let github = long("Prefer search_code over listing every file of a tree.", 40);
        let own = "Start a timer at the beginning of every session.\nAppend a line per work step.";
        let ups = [
            json!({ "name": "linear", "prefix": "linear", "instructions": linear, "cut": false }),
            json!({ "name": "github", "prefix": "github", "instructions": github, "cut": false }),
            json!({ "name": "timetrack", "prefix": "nuts_timetrack", "instructions": own, "cut": false }),
        ];
        let text = instructions(&ups, &[]);
        assert!(width(&text) <= INSTRUCTIONS_MAX, "{}", width(&text));
        assert!(
            text.contains(
                "> Start a timer at the beginning of every session.\n> Append a line per work step."
            ),
            "{text}"
        );
        for p in ["linear", "github"] {
            assert!(
                text.contains(&format!(
                    "[shortened by devstack: the tool `instructions` with prefix `{p}` returns the full text]"
                )),
                "{p}: {text}"
            );
        }
        // The two long ones get the same share, whichever came first.
        let part = |p: &str| {
            let start = text.find(&format!("## `{p}__`")).unwrap();
            let rest = &text[start..];
            let end = rest[3..]
                .find("\n\n## ")
                .map(|e| e + 3)
                .unwrap_or(rest.len());
            width(&rest[..end]) as i64
        };
        assert!((part("linear") - part("github")).abs() < 80, "{text}");
        let mut turned = ups.to_vec();
        turned.reverse();
        let other = instructions(&turned, &[]);
        assert_eq!(width(&other), width(&text));
    }

    #[test]
    fn shares_are_fair_and_what_one_leaves_goes_to_the_others() {
        assert_eq!(shares(&[100, 5000, 5000], 2100), vec![100, 1000, 1000]);
        assert_eq!(shares(&[5000, 100], 2100), vec![2000, 100]);
        assert_eq!(shares(&[10, 20], 2100), vec![10, 20]);
    }

    /// Too many to give each a useful share: the last ones are named.
    #[test]
    fn upstreams_that_cannot_get_a_useful_share_are_named() {
        let ups: Vec<Value> = (0..12)
            .map(|i| json!({ "name": format!("s{i}"), "prefix": format!("s{i}"), "instructions": long("Some words that make a long line here.", 30), "cut": false }))
            .collect();
        let text = instructions(&ups, &[]);
        assert!(width(&text) <= INSTRUCTIONS_MAX, "{}", width(&text));
        assert!(text.contains("## `s0__`"), "{text}");
        assert!(text.contains("`s11__` did not fit"), "{text}");
        assert!(
            text.contains("the tool `instructions` returns them"),
            "{text}"
        );
    }

    /// #741: an upstream the pool makes exclusive gets its sentence, before
    /// the quoted sections, with its name and prefix and never a URL.
    #[test]
    fn an_exclusive_upstream_gets_its_sentence_before_the_quoted_sections() {
        let ex = [json!({ "name": "nuts-timetrack", "prefix": "nuts_timetrack" })];
        // Without instructions of any upstream, the sentence still comes.
        let alone = instructions(&[], &ex);
        assert!(alone.starts_with(INSTRUCTIONS), "{alone}");
        assert!(
            alone.contains(
                "\n- `nuts-timetrack`: use its `nuts_timetrack__` tools only, not another MCP server's or connector's."
            ),
            "{alone}"
        );
        for needed in [
            "also not as a fallback",
            "once per session",
            "`~/.claude.json`, a `.mcp.json`, Codex `config.toml`",
            "only after the user agrees",
            "claude.ai or Claude Desktop",
        ] {
            assert!(alone.contains(needed), "{needed}: {alone}");
        }
        assert!(!alone.contains("http"), "no URL: {alone}");
        assert!(!alone.contains("ADR"), "{alone}");
        // Before the quoted sections, which are cut first.
        let ups: Vec<Value> = (0..4)
            .map(|i| json!({ "name": format!("s{i}"), "prefix": format!("s{i}"), "instructions": long("Some words that make a long line here.", 40), "cut": false }))
            .collect();
        let text = instructions(&ups, &ex);
        assert!(width(&text) <= INSTRUCTIONS_MAX, "{}", width(&text));
        let said = text.find("only through devstack").unwrap();
        let quoted = text.find("## `s0__`").unwrap();
        assert!(said < quoted, "{text}");
        assert!(text.contains("disconnect it."), "{text}");
        // What a pool cannot name is not passed on.
        let odd = instructions(
            &[],
            &[
                json!({ "name": "x`\n## y", "prefix": "x" }),
                json!({ "name": "ok", "prefix": "a b" }),
            ],
        );
        assert_eq!(odd, INSTRUCTIONS);
    }

    /// Many exclusive upstreams: what does not fit is counted, the rule
    /// stays, and all of it within what the client keeps.
    #[test]
    fn many_exclusive_upstreams_stay_within_the_budget() {
        let ex: Vec<Value> = (0..64)
            .map(|i| json!({ "name": format!("service-with-a-long-name-{i:02}"), "prefix": format!("service_with_a_long_prefix_{i:02}") }))
            .collect();
        let text = instructions(&[], &ex);
        assert!(width(&text) <= INSTRUCTIONS_MAX, "{}", width(&text));
        assert!(text.contains("`service-with-a-long-name-00`"), "{text}");
        assert!(
            text.contains(" more, named on the dashboard's Upstreams page."),
            "{text}"
        );
        assert!(text.ends_with("disconnect it."), "{text}");
    }

    #[test]
    fn the_instructions_tool_gives_an_upstreams_full_text() {
        let ups = [
            json!({ "name": "linear", "prefix": "linear", "instructions": "All of it.", "cut": false }),
        ];
        assert_eq!(upstream_instructions(&ups, "linear").unwrap(), "All of it.");
        assert_eq!(
            upstream_instructions(&ups, "linear__").unwrap(),
            "All of it."
        );
        let e = upstream_instructions(&ups, "github")
            .unwrap_err()
            .to_string();
        assert!(e.contains("`linear`"), "{e}");
        assert!(tools().iter().any(|t| t["name"] == "instructions"));
    }

    /// The server stays in the tree it was started in (nuts-timetrack,
    /// 2026-11-18: after `EnterWorktree`, `up` reported the main stack
    /// `ready`). The texts say so, and point to `lane_start`.
    #[test]
    fn the_texts_say_the_server_stays_in_its_tree() {
        assert!(
            INSTRUCTIONS.contains("does not follow the client into a worktree entered later"),
            "{INSTRUCTIONS}"
        );
        assert!(
            INSTRUCTIONS.contains("`lane_start <lane>`"),
            "{INSTRUCTIONS}"
        );
        assert!(
            !INSTRUCTIONS.contains("In a git worktree, every tool acts"),
            "the old promise is gone"
        );
        let tools = tools();
        let desc = |n: &str| {
            tools.iter().find(|t| t["name"] == n).unwrap()["description"]
                .as_str()
                .unwrap()
                .to_string()
        };
        for n in ["up", "lanes"] {
            let d = desc(n);
            assert!(d.contains("started in"), "{n}: {d}");
            assert!(d.contains("`lane_start <lane>`"), "{n}: {d}");
        }
    }

    #[test]
    fn up_in_the_main_tree_names_the_main_stack_while_lanes_exist() {
        let file = Path::new("repo").join("devstack.toml");
        assert_eq!(main_tree_note(&file, &[]), None);
        let note = main_tree_note(
            &file,
            &[
                json!({ "name": "calendar-today-button", "active": false }),
                json!({ "name": "fix", "active": true }),
            ],
        )
        .unwrap();
        assert!(note.contains("main working tree (repo)"), "{note}");
        assert!(note.contains("`lane_start <lane>`"), "{note}");
        assert!(
            note.contains("calendar-today-button (not started), fix (started)"),
            "{note}"
        );
        let many: Vec<Value> = (0..7)
            .map(|i| json!({ "name": format!("l{i}"), "active": false }))
            .collect();
        let note = main_tree_note(&file, &many).unwrap();
        assert!(
            note.contains("l4 (not started), 2 more, see `lanes`"),
            "{note}"
        );
        assert!(!note.contains("l5"), "{note}");
    }

    #[test]
    fn requests_that_are_no_object_are_refused() {
        let file = Path::new("devstack.toml");
        let r = respond(json!(42), file).unwrap();
        assert_eq!(r["error"]["code"], -32600, "{r}");
        assert!(respond(json!({ "method": "notifications/initialized" }), file).is_none());
        let r = respond(json!({ "id": 1, "method": "ping" }), file).unwrap();
        assert_eq!(r["result"], json!({}));
    }
}
