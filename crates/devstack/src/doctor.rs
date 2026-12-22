//! `devstack doctor`: is this machine ready for this stack? One line per check,
//! with what to do when it is not. Read-only: it starts and changes nothing.
//! The same report is the MCP tool `doctor`, so an agent can check before it
//! starts guessing.

use devstack_compose::engine::{self, Engine};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Compose features stack files rely on: `!reset`, `!override` and
/// `required: false` in overlays (plan O-9).
const MIN_COMPOSE: (u64, u64, u64) = (2, 24, 4);

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

pub struct Finding {
    pub level: Level,
    pub text: String,
}

fn f(level: Level, text: impl Into<String>) -> Finding {
    Finding {
        level,
        text: text.into(),
    }
}

pub fn run(stack_file: &Path) -> Vec<Finding> {
    let mut out = Vec::new();
    let version = devstack_config::VERSION;
    let stack = if stack_file.exists() {
        match devstack_config::load(stack_file) {
            Ok(s) => {
                for w in std::fs::read_to_string(stack_file)
                    .map(|t| devstack_config::compat::warnings(&t))
                    .unwrap_or_default()
                {
                    out.push(f(Level::Warn, w.to_string()));
                }
                out.push(f(
                    Level::Ok,
                    format!(
                        "devstack {version}; {} is valid ({} compose group(s), {} service(s), {} command(s))",
                        stack_file.display(),
                        s.compose.len(),
                        s.services.len(),
                        s.commands.len()
                    ),
                ));
                Some(s)
            }
            Err(e) => {
                out.push(f(Level::Fail, format!("{}: {e}", stack_file.display())));
                None
            }
        }
    } else {
        out.push(f(
            Level::Info,
            format!(
                "devstack {version}; no {} here, so only the machine is checked",
                stack_file.display()
            ),
        ));
        None
    };

    out.extend(docker(stack.as_ref().map(|s| !s.compose.is_empty())));
    if let Some(s) = &stack {
        out.push(tools(s));
        out.extend(cloudflared(s));
        out.extend(ports(s, stack_file));
    }
    out.extend(overlaps());
    out.push(hub());
    out.extend(preview());
    out.extend(release());
    out.extend(path_entry());
    out.extend(agent_hooks());
    out.extend(upstreams_direct());
    out.extend(mcp_registration(stack_file));
    #[cfg(windows)]
    out.extend(dev_drive(stack_file));
    out
}

/// Docker as this stack needs it: `Some(true)` it has Compose groups, `None`
/// no stack file to tell (most stacks need it: a warning, not a failure).
fn docker(needed: Option<bool>) -> Vec<Finding> {
    let lvl = match needed {
        Some(true) => Level::Fail,
        None => Level::Warn,
        Some(false) => Level::Info,
    };
    match engine::status("docker") {
        Engine::Missing => vec![f(
            lvl,
            format!(
                "Docker: no `docker` on PATH; {}",
                devstack_desktop::docker_install_hint()
            ),
        )],
        Engine::Stopped { hint, starter } => vec![f(
            if needed == Some(true) {
                Level::Warn
            } else {
                Level::Info
            },
            if starter.is_some() {
                format!("Docker: the engine is not running; `devstack up` starts it ({hint})")
            } else {
                format!("Docker: the engine is not running; {hint}")
            },
        )],
        Engine::Running { version } => {
            let mut cmd = Command::new("docker");
            cmd.args(["compose", "version", "--short"]);
            let compose = output_within(&mut cmd, TOOL_TIMEOUT)
                .filter(|o| o.status.success())
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .trim()
                        .trim_start_matches('v')
                        .to_string()
                });
            match compose {
                None => vec![f(
                    lvl,
                    format!("Docker {version}, but no `docker compose` plugin"),
                )],
                Some(c) => match devstack_config::version_triple(&c) {
                    Some(v) if v < MIN_COMPOSE => vec![f(
                        lvl,
                        format!(
                            "Docker {version}, Compose {c}: stack files need Compose {}.{}.{} or newer (`!reset`, `!override`, `required: false`); update Docker",
                            MIN_COMPOSE.0, MIN_COMPOSE.1, MIN_COMPOSE.2
                        ),
                    )],
                    _ => {
                        let mut out = vec![f(Level::Ok, format!("Docker {version}, Compose {c}"))];
                        out.extend(memory());
                        out
                    }
                },
            }
        }
    }
}

/// Where a lane's containers take their memory (#309): Docker Desktop's VM
/// has a limit of its own, which the lane's memory check holds them to.
fn memory() -> Option<Finding> {
    let vm = devstack_compose::Docker::default().engine_memory()?;
    Some(f(
        Level::Info,
        memory_text(vm, devstack_proc::memory_available()),
    ))
}

fn memory_text(vm: devstack_compose::EngineMemory, host_free: Option<u64>) -> String {
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
    format!(
        "Memory: containers run in Docker Desktop's VM, {:.1} GB, {:.1} GB of it used by the containers that run, {:.1} GB free; a lane's containers must fit there{} (raise the limit in Docker Desktop, or in `.wslconfig` for WSL 2)",
        gb(vm.total),
        gb(vm.used),
        gb(vm.total.saturating_sub(vm.used)),
        host_free
            .map(|h| format!(", its services on the host ({:.1} GB free)", gb(h)))
            .unwrap_or_default()
    )
}

/// How long a version query of another tool may take: a hanging Docker CLI
/// must not hang `doctor` (and the MCP tool of the same name).
const TOOL_TIMEOUT: Duration = Duration::from_secs(15);

/// `cmd`'s output, unless it takes longer than `limit` (then it is killed).
/// For short outputs only: stdout is read once the process has exited.
pub(crate) fn output_within(cmd: &mut Command, limit: Duration) -> Option<std::process::Output> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let t0 = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if t0.elapsed() < limit => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// The programs the stack file runs (each command of `build`, `run` and
/// `exec`, the shell's own commands left out), found on PATH or not.
fn tools(stack: &devstack_config::Stack) -> Finding {
    let mut names = BTreeSet::new();
    let shell = if cfg!(windows) { Shell::Cmd } else { Shell::Sh };
    let mut add = |cmd: &str| names.extend(programs(cmd, shell));
    let platform = devstack_config::model::Platform::current();
    for s in stack.services.values() {
        if !s.platforms.is_empty() && !s.platforms.contains(&platform) {
            continue;
        }
        if let Some(b) = &s.build {
            add(b);
        }
        add(&s.run);
    }
    for c in stack.commands.values() {
        for step in &c.steps {
            if let Some(e) = &step.exec {
                add(e);
            }
        }
    }
    let missing: Vec<&String> = names.iter().filter(|n| find_on_path(n).is_none()).collect();
    if missing.is_empty() {
        f(
            Level::Ok,
            format!(
                "tools on PATH: {}",
                names.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        )
    } else {
        f(
            Level::Fail,
            format!(
                "not on PATH, but the stack file runs them: {} (install them, or open a new terminal after installing)",
                missing
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    }
}

/// `cloudflared`, which a public link runs (`devstack tunnel`): optional, so
/// its absence is said, not a failure. Nothing for a stack without a service
/// to open one to.
fn cloudflared(stack: &devstack_config::Stack) -> Option<Finding> {
    if !stack
        .services
        .values()
        .any(|s| s.port.is_some() && s.tunnel != Some(false))
    {
        return None;
    }
    Some(match find_on_path("cloudflared") {
        Some(p) => f(
            Level::Ok,
            format!("cloudflared for public links: {}", p.display()),
        ),
        None => f(
            Level::Info,
            "no cloudflared on PATH: public links (`devstack tunnel`, the dashboard) need it (`winget install Cloudflare.cloudflared`, `brew install cloudflared`)",
        ),
    })
}

/// `dotnet build x.csproj` -> `dotnet`; placeholders and paths are skipped
/// (`dotnet {artifact}/X.dll` -> `dotnet`, `{artifact}/x` -> none).
/// The shell a line runs in: `cmd /d /s /c` on Windows, `sh -c` elsewhere.
#[derive(Debug, Clone, Copy)]
enum Shell {
    Cmd,
    Sh,
}

/// What `cmd` runs itself (case does not matter there).
const CMD_BUILTINS: &[&str] = &[
    "assoc", "break", "call", "cd", "chdir", "cls", "color", "copy", "date", "del", "dir", "echo",
    "endlocal", "erase", "exit", "for", "ftype", "goto", "if", "md", "mkdir", "mklink", "move",
    "path", "pause", "popd", "prompt", "pushd", "rd", "rem", "ren", "rename", "rmdir", "set",
    "setlocal", "shift", "start", "time", "title", "type", "ver", "verify", "vol",
];

/// What `sh` runs itself (POSIX, and `source`, `local` of the common ones).
const SH_BUILTINS: &[&str] = &[
    ".", ":", "[", "alias", "bg", "break", "cd", "command", "continue", "echo", "eval", "exec",
    "exit", "export", "false", "fg", "getopts", "hash", "jobs", "kill", "local", "printf", "pwd",
    "read", "readonly", "return", "set", "shift", "source", "test", "times", "trap", "true",
    "type", "ulimit", "umask", "unalias", "unset", "wait",
];

/// The programs a command line runs: the first word of each command between
/// `&&`, `||`, `;`, `|` and `&` (outside quotes; `2>&1` is a redirection),
/// leaving out what the shell runs itself (`set` of `cmd`, `export` of `sh`,
/// #510) and, in `sh`, the assignments before a command (`X=1 npx …`).
fn programs(line: &str, shell: Shell) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut chars = line.chars().peekable();
    let mut prev = ' ';
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"') => quote = Some('"'),
            (None, '\'') if matches!(shell, Shell::Sh) => quote = Some('\''),
            (None, '&') if prev == '>' || prev == '<' => {}
            (None, '&' | '|' | ';') => {
                if chars.peek() == Some(&c) {
                    chars.next();
                }
                parts.push(std::mem::take(&mut cur));
                prev = ' ';
                continue;
            }
            _ => {}
        }
        cur.push(c);
        prev = c;
    }
    parts.push(cur);
    let mut out = Vec::new();
    for part in parts {
        let mut words = part
            .split_whitespace()
            .map(|w| w.trim_start_matches('(').trim_end_matches(')'))
            .filter(|w| !w.is_empty());
        let first = match shell {
            Shell::Sh => words.find(|w| !is_assignment(w)),
            Shell::Cmd => words.next(),
        };
        let Some(first) = first else { continue };
        let builtin = match shell {
            Shell::Cmd => CMD_BUILTINS.contains(&first.to_ascii_lowercase().as_str()),
            Shell::Sh => SH_BUILTINS.contains(&first),
        };
        if builtin {
            continue;
        }
        if let Some(p) = program(first)
            && !out.contains(&p)
        {
            out.push(p);
        }
    }
    out
}

/// `NAME=value` before a command in `sh`.
fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

fn program(cmd: &str) -> Option<String> {
    let first = cmd.split_whitespace().next()?.trim_matches(['"', '\'']);
    if first.contains(['{', '$', '/', '\\']) || first.is_empty() {
        return None;
    }
    Some(first.to_string())
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".into())
            .split(';')
            .map(str::to_lowercase)
            .chain([String::new()])
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::split_paths(&path).find_map(|dir| {
        exts.iter().find_map(|e| {
            let p = dir.join(format!("{name}{e}"));
            p.is_file().then_some(p)
        })
    })
}

fn ports(stack: &devstack_config::Stack, stack_file: &Path) -> Vec<Finding> {
    // Asked, not read from daemon.json: that file outlives a killed daemon.
    let daemon = match crate::client::state_dir(stack_file) {
        Ok(d) => crate::client::Client::probe(&d),
        Err(e) => Err(e),
    };
    let daemon = match daemon {
        Ok(d) => d,
        Err(e) => return vec![f(Level::Fail, format!("daemon: {e:#}"))],
    };
    // The check `up` makes (ADR-0082, ADR-0096): at the stack's shift
    // while it is down, at shift 0 while it is shifted.
    // A worktree's lane takes its ports, the main tree's moved by its
    // offset, when it starts; `up` checks no shift there.
    let mut out = if crate::client::worktree().is_some() {
        vec![f(
            Level::Ok,
            if daemon.is_some() {
                "ports: the lane runs, its daemon holds them"
            } else {
                "ports: a lane takes its ports when it starts"
            },
        )]
    } else {
        match crate::shift::now(stack, stack_file, daemon.is_some()) {
            Ok(n) => ports_findings(&n, daemon.is_some()),
            Err(e) => vec![f(Level::Warn, format!("ports: not checked: {e:#}"))],
        }
    };
    // Containers healthy inside Docker, but not reachable from here.
    if let Some(c) = daemon
        && let Ok((200, body)) = c.call_raw("POST", "/v1/infra/check", None)
        && let Ok(lost) = serde_json::from_str::<Vec<serde_json::Value>>(&body)
    {
        for l in lost {
            out.push(f(
                Level::Fail,
                format!(
                    "container {}: {} accepts connections from this machine and closes them at once: Docker lost the port forward (restart the container: `docker compose restart {}` or the dashboard, else Docker Desktop), or nothing listens on it inside",
                    l["service"].as_str().unwrap_or(""),
                    l["ports"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).collect::<Vec<_>>().join(", "),
                    l["service"].as_str().unwrap_or("")
                ),
            ));
        }
    }
    out
}

/// What the port check of `up` found, as doctor says it (`runs`: the
/// stack's daemon runs, so its ports at its shift are its own). A shift
/// is named, with what `--shift none` would meet now.
fn ports_findings(n: &crate::shift::Now, runs: bool) -> Vec<Finding> {
    let at = match n.shift {
        0 => String::new(),
        s => format!(" at its shift +{s}"),
    };
    let mut out = vec![if runs {
        f(
            Level::Ok,
            format!("ports: the stack runs{at}, its daemon holds them"),
        )
    } else {
        match &n.refused {
            None => f(Level::Ok, format!("ports: free{at}")),
            Some(who) => {
                let mut text = format!(
                    "ports{at}: `devstack up` would not start now: {}",
                    who.join("; ")
                );
                if let Some(p) = n.program {
                    text.push_str(&format!(
                        " (find the program: `Get-NetTCPConnection -LocalPort {p}` on Windows, `lsof -nP -iTCP:{p} -sTCP:LISTEN` on macOS and Linux)"
                    ));
                }
                f(Level::Warn, text)
            }
        }
    }];
    if let Some(u) = &n.unshifted {
        out.push(f(
            Level::Info,
            format!(
                "ports: shifted +{} on this machine, which sticks to this stack until `--shift none`; {}",
                u.shift,
                crate::shift::shift_back_text(u)
            ),
        ));
    }
    out
}

/// `stacks` with what the running containers of the stopped ones publish
/// (ADR-0096), as the hub's `/hub/ports` has them.
fn with_containers(
    mut stacks: Vec<devstack_daemon::ports::StackPorts>,
) -> Vec<devstack_daemon::ports::StackPorts> {
    use devstack_daemon::leftover;
    if stacks.iter().all(|s| s.running) {
        return stacks;
    }
    let known: Vec<leftover::Project> = devstack_daemon::registry::list()
        .iter()
        .filter_map(|e| {
            Some(leftover::projects(
                &e.id,
                &devstack_config::load(&e.file).ok()?,
            ))
        })
        .flatten()
        .collect();
    let mut held = leftover::entries(&known, &leftover::running());
    for s in stacks.iter_mut().filter(|s| !s.running) {
        if let Some(mine) = held.remove(&s.id) {
            s.containers = true;
            s.ports = devstack_daemon::ports::with_held(std::mem::take(&mut s.ports), mine);
        }
    }
    stacks
}

/// Ports two stacks on this machine both use (ADR-0082): the hub's
/// `/hub/ports` when it runs (it is not started for this), else the same
/// read here, from each running daemon and each stopped stack's file.
fn overlaps() -> Vec<Finding> {
    use devstack_daemon::ports::{StackPorts, overlap_text, overlaps};
    let from_hub = || -> Option<Vec<devstack_daemon::ports::Overlap>> {
        let port = devstack_hub::port();
        if devstack_hub::who_answers(port) != devstack_hub::Listener::Ours {
            return None;
        }
        let v = get_json(port, "/hub/ports")?;
        serde_json::from_value(v.get("overlaps")?.clone()).ok()
    };
    let here = || {
        let stacks: Vec<StackPorts> = devstack_daemon::registry::list()
            .into_iter()
            .filter_map(|e| {
                let daemon = devstack_daemon::read_info(&e.repo.join(".devstack"))
                    .filter(|i| !i.stopping && devstack_proc::pid_alive(i.pid));
                let asked = daemon
                    .and_then(|d| get_json(d.port, "/v1/ports"))
                    .and_then(|v| serde_json::from_value(v.get("ports")?.clone()).ok());
                let running = asked.is_some();
                let ports = match asked {
                    Some(p) => p,
                    None if e.file.is_file() => devstack_config::load(&e.file)
                        .map(|st| {
                            devstack_daemon::ports::shifted(
                                devstack_daemon::ports::declared(&st),
                                e.shift,
                            )
                        })
                        .unwrap_or_default(),
                    None => return None,
                };
                Some(StackPorts {
                    id: e.id,
                    name: e.name,
                    running,
                    containers: false,
                    ports,
                })
            })
            .collect();
        overlaps(&with_containers(stacks))
    };
    let found = from_hub().unwrap_or_else(here);
    if found.is_empty() {
        return vec![f(
            Level::Ok,
            "ports: no two stacks on this machine share one",
        )];
    }
    found
        .iter()
        .map(|o| {
            f(
                Level::Warn,
                format!(
                    "ports: two stacks use {}; only one of them can hold it at a time",
                    overlap_text(o)
                ),
            )
        })
        .collect()
}

/// `GET path` on `127.0.0.1:port` with this user's token, as JSON.
fn get_json(port: u16, path: &str) -> Option<serde_json::Value> {
    let token = devstack_daemon::token::load_or_create().ok()?;
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(5)))
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut r = agent
        .get(&format!("http://127.0.0.1:{port}{path}"))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .ok()?;
    if r.status() != 200 {
        return None;
    }
    serde_json::from_str(&r.body_mut().read_to_string().ok()?).ok()
}

/// A newer release, if GitHub answers within a few seconds (skipped with
/// `DEVSTACK_NO_UPDATE_CHECK`).
fn release() -> Option<Finding> {
    if devstack_hub::release::check_disabled() {
        return None;
    }
    let current = devstack_config::VERSION;
    Some(match devstack_hub::release::latest() {
        Ok(latest) if devstack_hub::release::newer(&latest, current) => f(
            Level::Warn,
            format!("devstack {latest} is out (this is {current}): `devstack update`"),
        ),
        Ok(_) => f(
            Level::Ok,
            format!("devstack {current} is the latest release"),
        ),
        Err(e) => release_error(&e.message),
    })
}

/// Why the release check failed. A certificate the system does not trust
/// means a TLS-inspecting proxy that is not in the system's store, or a
/// clock that is off: `devstack update` would fail the same way.
fn release_error(e: &str) -> Finding {
    let l = e.to_lowercase();
    if l.contains("certificate") || l.contains("tls") || l.contains("unknownissuer") {
        f(
            Level::Warn,
            format!(
                "could not check for a newer release, TLS failed: {e}. devstack trusts the system's certificate store; a proxy that inspects TLS needs its root certificate there (and HTTPS_PROXY set if it is not transparent)"
            ),
        )
    } else {
        f(
            Level::Info,
            format!("could not check for a newer release: {e}"),
        )
    }
}

fn hub() -> Finding {
    let s = crate::integration::status();
    // No link where the platform has none yet (macOS): `preview` says so.
    let no_link = devstack_desktop::LINK_UNAVAILABLE.is_some();
    if s.autostart && no_link {
        let note = devstack_desktop::autostart_note()
            .map(|n| format!(" ({n})"))
            .unwrap_or_default();
        f(Level::Ok, format!("hub: starts at logon{note}"))
    } else if s.autostart && s.link {
        f(
            Level::Ok,
            "hub: starts at logon, the dashboard can start it",
        )
    } else {
        f(
            Level::Info,
            format!(
                "hub: {}; `devstack hub install` registers {}",
                crate::integration::status_text(),
                if no_link { "it" } else { "both" }
            ),
        )
    }
}

/// A platform devstack runs on as a preview (macOS, ADR-0054), and what it
/// does not do there yet.
fn preview() -> Option<Finding> {
    let p = devstack_desktop::PREVIEW?;
    Some(f(
        Level::Info,
        format!("{}: not here yet: {}", p.name, p.not_yet.join("; ")),
    ))
}

/// The running devstack should be the one a new terminal finds.
fn path_entry() -> Option<Finding> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    let on_path = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| same_dir(&d, &dir)))
        .unwrap_or(false);
    let found = find_on_path("devstack");
    Some(match found {
        Some(p) if !same_dir(p.parent().unwrap_or(&p), &dir) => f(
            if devstack_desktop::is_dev_build(&exe) {
                Level::Info
            } else {
                Level::Warn
            },
            format!(
                "PATH finds another devstack first: {} (this one is {})",
                p.display(),
                exe.display()
            ),
        ),
        _ if on_path => f(Level::Ok, format!("on PATH: {}", exe.display())),
        _ => f(
            Level::Info,
            format!(
                "{} is not on PATH (fine for a build from source; the installer adds its directory)",
                exe.display()
            ),
        ),
    })
}

/// The hooks of the pools' skills (ADR-0094): which agents get them, which
/// switched on get none, and whether the entries find `devstack`.
fn agent_hooks() -> Vec<Finding> {
    let index = devstack_hub::agenthooks::read_index(&devstack_hub::upstreams::dir());
    if index.hooks.is_empty() {
        return Vec::new();
    }
    let name =
        |id: &str| devstack_skills::agents::get(id).map_or(id.to_string(), |a| a.name.clone());
    let mut out = Vec::new();
    if index.agents.is_empty() {
        out.push(f(
            Level::Info,
            format!(
                "agent hooks: {} from the pools' skills, but no agent switched on gets them",
                index.hooks.len()
            ),
        ));
    } else {
        let trust = if index.agents.iter().any(|a| a == "codex") {
            " (Codex runs its entry once you trusted it with `/hooks`)"
        } else {
            ""
        };
        out.push(f(
            Level::Ok,
            format!(
                "agent hooks: {} from the pools' skills, for {}{trust}",
                index.hooks.len(),
                index
                    .agents
                    .iter()
                    .map(|a| name(a))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    // An agent with hooks, but without an end of a session (#462).
    let ends = index
        .hooks
        .iter()
        .any(|h| h.hook.event == devstack_node::hooks::Event::SessionEnd);
    let no_end: Vec<String> = index
        .agents
        .iter()
        .filter(|a| ends && !devstack_hub::agenthooks::has_session_end(a))
        .map(|a| name(a))
        .collect();
    if !no_end.is_empty() {
        out.push(f(
            Level::Info,
            format!(
                "agent hooks: {} get no session-end hooks (the agent reports no end of a session)",
                no_end.join(", ")
            ),
        ));
    }
    // An agent with hooks, but without the end of an answer (#672).
    let stops = index
        .hooks
        .iter()
        .any(|h| h.hook.event == devstack_node::hooks::Event::Stop);
    let no_stop: Vec<String> = index
        .agents
        .iter()
        .filter(|a| stops && !devstack_hub::agenthooks::has_stop(a))
        .map(|a| name(a))
        .collect();
    if !no_stop.is_empty() {
        out.push(f(
            Level::Info,
            format!(
                "agent hooks: {} get no stop hooks (the agent reports no end of an answer)",
                no_stop.join(", ")
            ),
        ));
    }
    // The tool hooks call through the hub (#672): without it, they are silent.
    let tools = index.hooks.iter().filter(|h| h.hook.tool.is_some()).count();
    if tools > 0
        && !index.agents.is_empty()
        && devstack_hub::who_answers(devstack_hub::port()) != devstack_hub::Listener::Ours
    {
        out.push(f(
            Level::Info,
            format!(
                "agent hooks: {tools} call a tool of their upstream through the hub, which does not run: `devstack hub start`"
            ),
        ));
    }
    if !index.without.is_empty() {
        let with: Vec<String> = devstack_skills::agents::all()
            .iter()
            .filter(|a| a.hooks.is_some())
            .map(|a| a.name.clone())
            .collect();
        out.push(f(
            Level::Info,
            format!(
                "agent hooks: {} get none; devstack writes hooks for {} only",
                index.without.join(", "),
                with.join(" and ")
            ),
        ));
    }
    if !index.agents.is_empty() && find_on_path("devstack").is_none() {
        out.push(f(
            Level::Warn,
            "agent hooks: the agents run `devstack hook`, but `devstack` is not on PATH",
        ));
    }
    out
}

/// Whether coding agents find devstack's MCP server in this folder (the
/// stack's repository, or the folder `doctor` runs in without one, #492),
/// and an entry that doubles it under another name.
fn mcp_registration(stack_file: &Path) -> Vec<Finding> {
    let folder = stack_file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok());
    let Some(folder) = folder else {
        return Vec::new();
    };
    let files = devstack_hub::mcp::registered(&folder);
    let mut out = vec![if let Some(first) = files.first() {
        f(
            Level::Ok,
            format!(
                "devstack's MCP server is registered for {} ({})",
                folder.display(),
                first.display()
            ),
        )
    } else {
        f(
            Level::Info,
            format!(
                "devstack's MCP server is not registered for {}: agents here have no devstack tools (no pool upstreams, no hooks bound to them); register it for every folder in the dashboard (MCP upstreams), or add {{ \"devstack\": {{ \"command\": \"devstack\", \"args\": [\"mcp\"] }} }} to the repository's .mcp.json",
                folder.display()
            ),
        )
    }];
    out.extend(devstack_hub::mcp::doubles(&folder).into_iter().map(|d| {
        f(
            Level::Warn,
            format!(
                "{} loads devstack's MCP server twice: the entry `{}` in {} runs it under another name than `devstack`; remove one, or name it `devstack`",
                d.agent,
                d.name,
                d.file.display()
            ),
        )
    }));
    out
}

/// A pool's upstream an agent also has as a server of its own, at the same
/// URL (#473): its tools twice once accepted, and before that a hook bound
/// to it looked silent.
fn upstreams_direct() -> Vec<Finding> {
    let Ok(views) =
        devstack_hub::upstreams::Upstreams::without_secrets(devstack_hub::upstreams::dir()).views()
    else {
        return Vec::new();
    };
    views
        .iter()
        .filter_map(|v| v.pool.as_ref().map(|p| (v, p)))
        .flat_map(|(v, p)| {
            p.direct.iter().map(move |d| {
                // A warning, and for one the pool makes exclusive the text
                // says so (#741, ADR-0069 addendum 2026-12-22, point 4).
                f(
                    Level::Warn,
                    direct_text(&p.pool, &p.name, p.status, p.exclusive, &v.upstream.url, d),
                )
            })
        })
        .collect()
}

fn direct_text(
    pool: &str,
    name: &str,
    status: &str,
    exclusive: bool,
    url: &str,
    d: &devstack_hub::agentmcp::Direct,
) -> String {
    let scope = match &d.folder {
        Some(folder) => format!("{} scope, {folder}", d.scope.as_str()),
        None => format!("{} scope", d.scope.as_str()),
    };
    let what = match (exclusive, status == "accepted") {
        (true, true) => {
            "the pool reaches this service only through devstack, and the agent is told not to use the own entry"
        }
        (true, false) => {
            "the pool reaches this service only through devstack: accept it in the dashboard (Upstreams)"
        }
        (false, true) => "the agent gets its tools twice",
        (false, false) => {
            "accept it in the dashboard (Upstreams) to have it once, through devstack"
        }
    };
    format!(
        "upstream `{name}` of pool `{pool}` ({url}) is also configured directly in {} ({scope}, entry `{}`): {what}; remove the own entry with `{}`",
        d.agent_name, d.name, d.remove
    )
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        std::fs::canonicalize(p)
            .unwrap_or_else(|_| p.to_path_buf())
            .to_string_lossy()
            .to_lowercase()
    };
    norm(a) == norm(b)
}

/// Builds and snapshots write many small files; Defender scans each one. A Dev
/// Drive (or an exclusion, which needs admin rights) makes that much cheaper.
#[cfg(windows)]
fn dev_drive(stack_file: &Path) -> Option<Finding> {
    let abs = std::path::absolute(stack_file).ok()?;
    let drive: String = abs.to_string_lossy().chars().take(2).collect();
    if !drive.ends_with(':') {
        return None;
    }
    let out = output_within(
        Command::new("fsutil").args(["devdrv", "query", &drive]),
        TOOL_TIMEOUT,
    )?;
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    // "This is a trusted developer volume." / "Dies ist ein vertrauenswürdiges Entwicklervolume."
    let trusted = out.status.success()
        && (text.contains("trusted developer volume") || text.contains("vertrauensw"));
    Some(if trusted {
        f(Level::Ok, format!("{drive} is a trusted Dev Drive"))
    } else {
        f(
            Level::Info,
            format!(
                "{drive} is not a Dev Drive: Defender scans every file a build or snapshot writes. A Dev Drive, or an exclusion for {} (admin: `Add-MpPreference -ExclusionPath <dir>`), makes builds faster",
                abs.parent().unwrap_or(&abs).join(".devstack").display()
            ),
        )
    })
}

pub fn print(findings: &[Finding]) -> bool {
    for x in findings {
        let tag = match x.level {
            Level::Ok => "ok  ",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Fail => "FAIL",
        };
        println!("{tag}  {}", x.text);
    }
    findings.iter().all(|x| x.level != Level::Fail)
}

pub fn text(findings: &[Finding]) -> String {
    findings
        .iter()
        .map(|x| {
            let tag = match x.level {
                Level::Ok => "ok",
                Level::Info => "info",
                Level::Warn => "warn",
                Level::Fail => "FAIL",
            };
            format!("{tag}: {}", x.text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The case of 2026-11-23: doctor said "ports: free" for a stack
    /// shifted +2000 and never named the shift, though `--shift none` was
    /// refused for a port another running stack held.
    #[test]
    fn a_shift_is_named_with_what_shift_none_would_meet() {
        use crate::shift::{Now, Unshifted};
        let held = Unshifted {
            shift: 2000,
            holders: vec!["the stack `timetrack` (/work/timetrack) runs on 5433".into()],
            program: None,
        };
        let n = Now {
            shift: 2000,
            refused: None,
            program: None,
            unshifted: Some(held.clone()),
        };
        let out = ports_findings(&n, false);
        assert_eq!(out.len(), 2);
        assert!(out[0].level == Level::Ok && out[0].text == "ports: free at its shift +2000");
        assert!(out[1].level == Level::Info);
        assert!(
            out[1]
                .text
                .starts_with("ports: shifted +2000 on this machine, which sticks"),
            "{}",
            out[1].text
        );
        assert!(
            out[1]
                .text
                .contains("would not start now: the stack `timetrack`")
                && out[1].text.contains("5433"),
            "{}",
            out[1].text
        );
        // Running: its own ports at the shift, and the same note.
        let out = ports_findings(&n, true);
        assert_eq!(
            out[0].text,
            "ports: the stack runs at its shift +2000, its daemon holds them"
        );
        assert_eq!(out.len(), 2);
        // Not shifted and free: one line, as before.
        let plain = Now {
            shift: 0,
            refused: None,
            program: None,
            unshifted: None,
        };
        let out = ports_findings(&plain, false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].text, "ports: free");
    }

    #[test]
    fn ports_up_would_be_refused_on_are_a_warning_with_who_holds_them() {
        let n = crate::shift::Now {
            shift: 0,
            refused: Some(vec!["another program holds 5433".into()]),
            program: Some(5433),
            unshifted: None,
        };
        let out = ports_findings(&n, false);
        assert!(out[0].level == Level::Warn, "{}", out[0].text);
        assert!(
            out[0].text.starts_with(
                "ports: `devstack up` would not start now: another program holds 5433"
            ) && out[0].text.contains("Get-NetTCPConnection -LocalPort 5433"),
            "{}",
            out[0].text
        );
    }

    #[test]
    fn a_pools_upstream_the_agent_has_itself_is_named_with_its_removal() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join(".claude.json");
        std::fs::write(
            &cfg,
            r#"{"mcpServers":{"tt":{"type":"http","url":"https://timetrack.example/mcp"}}}"#,
        )
        .unwrap();
        let d = &devstack_hub::agentmcp::claude(&cfg, None)[0];
        let t = direct_text(
            "default",
            "timetrack",
            "offered",
            false,
            "https://timetrack.example/mcp",
            d,
        );
        assert!(
            t.contains("directly in Claude Code (user scope, entry `tt`)")
                && t.contains("accept it in the dashboard")
                && t.ends_with("`claude mcp remove --scope user tt`"),
            "{t}"
        );
        let t = direct_text(
            "default",
            "timetrack",
            "accepted",
            false,
            "https://timetrack.example/mcp",
            d,
        );
        assert!(t.contains("tools twice"), "{t}");
        // One the pool makes exclusive (#741) says so.
        for status in ["accepted", "offered"] {
            let t = direct_text(
                "default",
                "timetrack",
                status,
                true,
                "https://timetrack.example/mcp",
                d,
            );
            assert!(
                t.contains("only through devstack")
                    && t.ends_with("`claude mcp remove --scope user tt`"),
                "{t}"
            );
        }
    }

    #[test]
    fn the_memory_line_names_docker_desktops_vm() {
        const GB: u64 = 1 << 30;
        let vm = devstack_compose::EngineMemory {
            total: 31 * GB,
            used: 20 * GB,
        };
        let t = memory_text(vm, Some(36 * GB));
        assert!(
            t.contains("31.0 GB") && t.contains("11.0 GB free") && t.contains("36.0 GB free"),
            "{t}"
        );
        assert!(!memory_text(vm, None).contains("host"));
    }

    #[test]
    fn the_program_of_a_command_line() {
        assert_eq!(
            program("dotnet build x.csproj -c Debug").as_deref(),
            Some("dotnet")
        );
        assert_eq!(
            program("dotnet {artifact}/Api.dll").as_deref(),
            Some("dotnet")
        );
        assert_eq!(program("\"npm\" run serve").as_deref(), Some("npm"));
        assert_eq!(program("{artifact}/api").as_deref(), None);
        assert_eq!(program("./scripts/x.sh").as_deref(), None);
        assert_eq!(program("${NODE} x.js").as_deref(), None);
    }

    /// What the shell runs itself is no program on PATH (#510); the
    /// programs after `&&`, `||`, `;` and `|` are.
    #[test]
    fn the_programs_of_a_line_leave_out_the_shells_builtins() {
        let cmd = |l: &str| programs(l, Shell::Cmd);
        let sh = |l: &str| programs(l, Shell::Sh);
        // The line the stack file reference gives for each shell.
        assert_eq!(
            cmd(r#"set "E2E_URL={service.web.url}" && npx playwright test"#),
            ["npx"]
        );
        assert_eq!(sh("E2E_URL={service.web.url} npx playwright test"), ["npx"]);
        assert_eq!(sh("export E2E_URL=x && npx playwright test"), ["npx"]);
        assert_eq!(cmd("cd web && npm start"), ["npm"]);
        assert_eq!(cmd("SET X=1& CALL build.cmd"), Vec::<String>::new());
        assert_eq!(cmd("(cd web && npm ci) || echo failed"), ["npm"]);
        assert_eq!(sh("cd web; npm ci | tee log.txt"), ["npm", "tee"]);
        assert_eq!(sh(". ./env.sh && dotnet run 2>&1"), ["dotnet"]);
        assert_eq!(cmd("dotnet build 2>&1"), ["dotnet"]);
        // Quoted separators are text.
        assert_eq!(cmd(r#"node -e "a && b" && npm test"#), ["node", "npm"]);
        // A builtin of the other shell is a program here.
        assert_eq!(sh("set -e && echo ok && cargo build"), ["cargo"]);
        assert_eq!(cmd("export X=1"), ["export"]);
    }

    #[test]
    fn a_tool_that_hangs_is_given_up_on() {
        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = Command::new("sleep");
            c.arg("30");
            c
        };
        let t0 = Instant::now();
        assert!(output_within(&mut cmd, Duration::from_millis(300)).is_none());
        assert!(t0.elapsed() < Duration::from_secs(10));
        let mut quick = if cfg!(windows) {
            let mut c = Command::new("cmd");
            c.args(["/c", "echo hi"]);
            c
        } else {
            let mut c = Command::new("echo");
            c.arg("hi");
            c
        };
        let out = output_within(&mut quick, Duration::from_secs(10)).unwrap();
        assert!(String::from_utf8_lossy(&out.stdout).contains("hi"));
    }

    #[test]
    fn a_certificate_error_says_what_to_do() {
        let x = release_error("invalid peer certificate: UnknownIssuer");
        assert!(x.level == Level::Warn && x.text.contains("certificate store"));
        assert!(release_error("timeout").level == Level::Info);
    }

    #[test]
    fn a_tool_that_does_not_exist_is_missing() {
        assert!(find_on_path("devstack-no-such-tool-x9").is_none());
    }
}
