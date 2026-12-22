//! The daemon end to end, as a black box through the CLI and the HTTP API
//! (plan §10). Each test builds its own copy of the fixture stack in a
//! temporary directory with free ports, its own Compose project name and its
//! own token directory, so tests neither touch the repository nor each other.
//!
//! Most are opt-in, because they need the .NET 10 SDK (and Docker for the
//! Compose variant): `#[ignore]`d, so `cargo test` lists them as ignored;
//! `cargo test -p devstack --test daemon_lifecycle -- --include-ignored` with
//!   DEVSTACK_INTEGRATION=1          services-only variant (any OS)
//!   DEVSTACK_INTEGRATION_COMPOSE=1  also the variant with a Compose group (Linux containers)
//! runs them (without its variable, an included one returns at once).

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_devstack");

fn enabled(var: &str) -> bool {
    std::env::var(var).as_deref() == Ok("1")
}

/// A free port for a stack's fixed ports, as a real stack has them: outside
/// the OS's ephemeral ranges (Linux 32768-60999, Windows 49152-65535), so
/// an instance port the daemon gets from the OS never takes one (a lane's
/// forward found its fixed port taken so after a restart started everything
/// at once), with room above it for the lanes' ranges (`port_step` 100).
fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let seed = (std::process::id() % 10000) as u16;
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let port = 20000 + (seed.wrapping_add(n.wrapping_mul(37)) % 10000);
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

struct Stack {
    dir: tempfile::TempDir,
    /// Shared by the stacks of one test that run side by side
    /// ([`Stack::beside`]): one user's registry of stacks.
    token_home: std::sync::Arc<tempfile::TempDir>,
    port: u16,
    /// The `kind = "static"` site.
    site_port: u16,
    project: Option<String>,
}

impl Stack {
    fn new(with_compose: bool) -> Self {
        Self::new_in(
            with_compose,
            std::sync::Arc::new(tempfile::tempdir().unwrap()),
        )
    }

    /// Another stack of the same user (token, registry of stacks) beside
    /// this one, in a folder of its own.
    fn beside(&self) -> Self {
        Self::new_in(false, self.token_home.clone())
    }

    fn new_in(with_compose: bool, token_home: std::sync::Arc<tempfile::TempDir>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/fixture-stack");
        let api = dir.path().join("src/Api");
        std::fs::create_dir_all(&api).unwrap();
        for f in ["Api.csproj", "Program.cs"] {
            std::fs::copy(fixture.join("src/Api").join(f), api.join(f)).unwrap();
        }
        std::fs::write(dir.path().join(".gitignore"), ".devstack/\nbin/\nobj/\n").unwrap();
        // A built frontend, as `kind = "static"` serves it (the build is a no-op).
        std::fs::create_dir_all(dir.path().join("src/Site/assets")).unwrap();
        std::fs::write(dir.path().join("src/Site/index.html"), "<p>static site</p>").unwrap();
        std::fs::write(
            dir.path().join("src/Site/assets/app-1.js"),
            "console.log(1)",
        )
        .unwrap();
        let port = free_port();
        let site_port = free_port();
        let project = with_compose.then(|| format!("devstack-it-{}-{port}", std::process::id()));
        let mut toml = String::from("version = 1\n[stack]\nname = \"it\"\n");
        if let Some(p) = &project {
            std::fs::create_dir_all(dir.path().join("deploy")).unwrap();
            std::fs::create_dir_all(dir.path().join("dev")).unwrap();
            std::fs::copy(
                fixture.join("deploy/compose.yml"),
                dir.path().join("deploy/compose.yml"),
            )
            .unwrap();
            // The fixture's overlay pins host port 15432; tests use dynamic ports only.
            let overlay = std::fs::read_to_string(fixture.join("dev/compose.dev.yml"))
                .unwrap()
                .replace("127.0.0.1:15432:5432", "127.0.0.1::5432");
            std::fs::write(dir.path().join("dev/compose.dev.yml"), overlay).unwrap();
            std::fs::write(
                dir.path().join("dev/.env.defaults"),
                "APP_MODE=development\n",
            )
            .unwrap();
            toml.push_str(&format!(
                "[compose.app]\nproject = \"{p}\"\nfiles = [\"deploy/compose.yml\", \"dev/compose.dev.yml\"]\nenv_files = [\"dev/.env.defaults\"]\nservices = [\"db\", \"cache\"]\n"
            ));
        }
        toml.push_str("[services.api]\n");
        if with_compose {
            toml.push_str("compose = { group = \"app\", service = \"api\" }\nrewrite_hosts = [\"db\", \"cache\"]\n");
        }
        toml.push_str(&format!(
            r#"watch = ["src/Api/**"]
build = "dotnet build src/Api/Api.csproj -c Debug -nologo -v q"
output = "src/Api/bin/Debug/net10.0"
run = "dotnet {{artifact}}/Api.dll"
port = {port}
health = {{ http = "/health", timeout = "90s" }}
env = {{ ASPNETCORE_URLS = "http://127.0.0.1:{{port}}" }}
workers = {{ env = {{ Jobs__Enabled = "{{is_main}}" }} }}
promote = {{ hold_if_changed = ["src/Api/Schema/**"] }}
after = ["prep"]
hot_reload = {{ run = "dotnet run --project src/Api/Api.csproj --no-launch-profile -nologo" }}

# A job before the API, like a schema migrator: it must end as `completed`.
[services.prep]
kind = "job"
run = "echo run>>prep.count"

# Independent of everything and broken: `up` reports it and starts the rest.
[services.broken]
run = "exit 3"

[services.site]
kind = "static"
build = "git --version"
output = "src/Site"
watch = ["src/Site/**"]
port = {site_port}
forward = {{ "/info" = "{{service.api.url}}" }}

[commands.ping]
description = "health"
requires = ["api"]
steps = [{{ http = "GET {{service.api.url}}/health" }}]

[commands.reset]
description = "restart the api"
confirm = "Restart?"
steps = [{{ stop = "api" }}, {{ exec = "git --version" }}, {{ start = "api" }}]
"#
        ));
        toml.push_str(if with_compose {
            "
[groups.app]
members = [\"api\", \"compose.app.db\", \"command.ping\"]
"
        } else {
            "
[groups.app]
members = [\"api\", \"command.ping\"]
"
        });
        std::fs::write(dir.path().join("devstack.toml"), toml).unwrap();
        let ok = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success();
        assert!(ok, "git init");
        Self {
            dir,
            token_home,
            port,
            site_port,
            project,
        }
    }

    fn file(&self) -> PathBuf {
        self.dir.path().join("devstack.toml")
    }

    /// Run the CLI with an isolated token location.
    fn cli(&self, args: &[&str], stdin: Option<&str>) -> Output {
        self.cli_with(args, stdin, &[])
    }

    /// [`Self::cli`] with more variables, which a daemon it starts inherits.
    fn cli_with(&self, args: &[&str], stdin: Option<&str>, env: &[(&str, &Path)]) -> Output {
        let mut cmd = Command::new(BIN);
        cmd.args(args).arg("-f").arg(self.file());
        cmd.envs(env.iter().copied())
            .env("LOCALAPPDATA", self.token_home.path())
            .env("XDG_STATE_HOME", self.token_home.path())
            .env("DEVSTACK_NO_HUB", "1");
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd.stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let mut child = cmd.spawn().unwrap();
        if let Some(text) = stdin {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        child.wait_with_output().unwrap()
    }

    /// `devstack mcp` as an agent would start it.
    fn mcp(&self) -> Mcp {
        let mut child = Command::new(BIN)
            .args(["mcp", "-f"])
            .arg(self.file())
            .env("LOCALAPPDATA", self.token_home.path())
            .env("XDG_STATE_HOME", self.token_home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stdout)
                .lines()
                .map_while(Result::ok)
            {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        Mcp {
            stdin: child.stdin.take(),
            child,
            lines: rx,
            next_id: 1,
        }
    }

    fn ok(&self, args: &[&str]) -> String {
        let out = self.cli(args, None);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            out.status.success(),
            "devstack {args:?} failed:\n{text}\n--- daemon.log:\n{}",
            self.daemon_log()
        );
        text
    }

    /// Everything that helps when an assertion fails.
    fn diag(&self) -> String {
        let out = |args: &[&str]| {
            let o = self.cli(args, None);
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            )
        };
        format!(
            "--- status:
{}
--- api log:
{}
--- daemon.log:
{}",
            out(&["status"]),
            out(&["logs", "api", "-n", "40"]),
            self.daemon_log()
        )
    }

    /// The daemon's diagnostic log and its raw output (a panic lands there).
    fn daemon_log(&self) -> String {
        let read = |f: &str| {
            std::fs::read_to_string(self.dir.path().join(".devstack").join(f)).unwrap_or_default()
        };
        format!(
            "{}\n--- daemon.out:\n{}",
            read("daemon.log"),
            read("daemon.out")
        )
    }

    fn api(&self, path: &str) -> Option<String> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .new_agent();
        agent
            .get(&format!("http://127.0.0.1:{}{path}", self.port))
            .call()
            .ok()?
            .body_mut()
            .read_to_string()
            .ok()
    }

    fn info(&self) -> Value {
        serde_json::from_str(&self.api("/info").expect("api answers /info")).unwrap()
    }

    fn daemon_port(&self) -> u16 {
        let info: Value = serde_json::from_slice(
            &std::fs::read(self.dir.path().join(".devstack/daemon.json")).unwrap(),
        )
        .unwrap();
        info["port"].as_u64().unwrap() as u16
    }

    fn daemon_pid(&self) -> u32 {
        let info: Value = serde_json::from_slice(
            &std::fs::read(self.dir.path().join(".devstack/daemon.json")).unwrap(),
        )
        .unwrap();
        info["pid"].as_u64().unwrap() as u32
    }

    /// The daemon's view of one service (`GET /v1/stack`).
    fn service_view(&self, name: &str) -> Value {
        self.stack_view()["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == name)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn stack_view(&self) -> Value {
        self.daemon_get("/v1/stack")
    }

    /// A GET on the daemon's API, with its token.
    fn daemon_get(&self, path: &str) -> Value {
        let daemon: Value = serde_json::from_slice(
            &std::fs::read(self.dir.path().join(".devstack/daemon.json")).unwrap(),
        )
        .unwrap();
        let token = std::fs::read_to_string(self.token_home.path().join("devstack/token")).unwrap();
        let mut r = ureq::get(&format!("http://127.0.0.1:{}{path}", daemon["port"]))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap()
    }

    /// A POST without a body on the daemon's API, with its token: the status.
    fn daemon_post(&self, path: &str) -> u16 {
        let daemon: Value = serde_json::from_slice(
            &std::fs::read(self.dir.path().join(".devstack/daemon.json")).unwrap(),
        )
        .unwrap();
        let token = std::fs::read_to_string(self.token_home.path().join("devstack/token")).unwrap();
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent()
            .post(&format!("http://127.0.0.1:{}{path}", daemon["port"]))
            .header("Authorization", &format!("Bearer {token}"))
            .send_empty()
            .unwrap()
            .status()
            .as_u16()
    }

    /// The first event of a daemon SSE stream.
    fn sse_first(&self, path: &str) -> String {
        use std::io::Read;
        let daemon: Value = serde_json::from_slice(
            &std::fs::read(self.dir.path().join(".devstack/daemon.json")).unwrap(),
        )
        .unwrap();
        let token = std::fs::read_to_string(self.token_home.path().join("devstack/token")).unwrap();
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .build()
            .new_agent();
        let mut r = agent
            .get(&format!("http://127.0.0.1:{}{path}", daemon["port"]))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        let mut reader = r.body_mut().as_reader();
        let mut text = String::new();
        let mut buf = [0u8; 4096];
        while !text.contains("data:") || !text.contains("\n\n") {
            let n = reader.read(&mut buf).unwrap_or(0);
            if n == 0 {
                break;
            }
            text.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        text
    }

    fn prep_runs(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("prep.count"))
            .map(|t| t.lines().count())
            .unwrap_or(0)
    }

    fn artifacts(&self) -> usize {
        std::fs::read_dir(self.dir.path().join(".devstack/artifacts/api"))
            .map(|d| d.count())
            .unwrap_or(0)
    }
}

impl Drop for Stack {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // The daemon's own account is the only evidence once the temp dir is gone.
            eprintln!("--- daemon.log ---\n{}\n--- end ---", self.daemon_log());
        }
        // `--all`: a lane a test started must not keep the daemon.
        let _ = self.cli(&["down", "--all"], None);
    }
}

struct Mcp {
    child: std::process::Child,
    stdin: Option<std::process::ChildStdin>,
    lines: std::sync::mpsc::Receiver<String>,
    next_id: u64,
}

impl Mcp {
    fn request(&mut self, method: &str, params: Value) -> Value {
        use std::io::Write;
        let id = self.next_id;
        self.next_id += 1;
        let msg =
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| panic!("no answer to {method}"));
            let v: Value = serde_json::from_str(&line).expect("stdout carries JSON-RPC only");
            if v["id"] == id {
                return v;
            }
        }
    }

    fn notify(&mut self, method: &str) {
        use std::io::Write;
        let stdin = self.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{}",
            serde_json::json!({ "jsonrpc": "2.0", "method": method })
        )
        .unwrap();
        stdin.flush().unwrap();
    }

    /// (text, isError) of a tool call.
    fn call(&mut self, tool: &str, args: Value) -> (String, bool) {
        let r = self.request(
            "tools/call",
            serde_json::json!({ "name": tool, "arguments": args }),
        );
        let res = &r["result"];
        assert!(res.is_object(), "{tool}: {r}");
        (
            res["content"][0]["text"].as_str().unwrap_or("").to_string(),
            res["isError"].as_bool().unwrap_or(false),
        )
    }

    /// Closing stdin ends the session.
    fn close(mut self) {
        drop(self.stdin.take());
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(10) {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("devstack mcp did not end when stdin closed");
    }
}

fn kill_hard(pid: u32) {
    if cfg!(windows) {
        let _ = Command::new("taskkill")
            .args(["/F", "/PID", &pid.to_string()])
            .output();
    } else {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).output();
    }
}

fn wait_for(cond: impl Fn() -> bool, timeout: Duration) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    cond()
}

fn lifecycle(with_compose: bool) {
    let s = Stack::new(with_compose);

    // up: built, started, healthy; the API sees what devstack gives it. One
    // independent service fails: `up` says so and still starts the rest.
    let out = s.cli(&["up"], None);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success() && text.contains("broken"), "{text}");
    assert_eq!(s.prep_runs(), 1, "the job before the API ran once");
    let info = s.info();
    let first_build = info["build"]
        .as_str()
        .expect("DEVSTACK_BUILD_ID")
        .to_string();
    assert_eq!(info["slot"], "main");
    assert_eq!(
        info["workers"], true,
        "workers on in the main slot (ADR-0008)"
    );
    if with_compose {
        let db = s.api("/env/ConnectionStrings__Db").unwrap();
        assert!(
            db.starts_with("Server=127.0.0.1:") && !db.contains("db:5432"),
            "host rewritten (ADR-0014): {db}"
        );
        assert_eq!(
            s.api("/env/Mode").unwrap(),
            "development",
            "value from the dev env file"
        );
        // A container's output, stdout and stderr in one, by its service name.
        let logs = s.ok(&["logs", "db"]);
        assert!(
            logs.contains("db ready") && logs.contains("db warming up"),
            "container log: {logs}"
        );
        let only = s.ok(&["logs", "db", "--grep", "WARMING"]);
        assert!(
            only.contains("db warming up") && !only.contains("db ready"),
            "{only}"
        );
    }
    // kind = "static": devstack serves the built files, with the SPA fallback.
    assert!(
        wait_for(
            || get_on(s.site_port, "/").is_some(),
            Duration::from_secs(60)
        ),
        "the static site answers\n{}",
        s.diag()
    );
    assert!(get_on(s.site_port, "/").unwrap().contains("static site"));
    assert!(
        get_on(s.site_port, "/assets/app-1.js")
            .unwrap()
            .contains("console.log")
    );
    assert!(
        get_on(s.site_port, "/customers/42")
            .unwrap()
            .contains("static site"),
        "a client route gets index.html"
    );
    assert!(
        get_on(s.site_port, "/assets/missing.js").is_none(),
        "a missing file is a 404"
    );
    // Its `forward` (ADR-0110): the API on the site's own origin.
    let info = get_on(s.site_port, "/info").unwrap_or_default();
    assert!(info.contains("\"pid\""), "the API through the site: {info}");
    let status = s.ok(&["status"]);
    assert!(status.contains("healthy"), "{status}");
    assert!(
        status
            .lines()
            .any(|l| l.starts_with("prep") && l.contains("completed (0)")),
        "a finished job stays `completed`, it is no crash: {status}"
    );

    // The API refuses requests that are not from the user's own processes (ADR-0019).
    let daemon: Value =
        serde_json::from_slice(&std::fs::read(s.dir.path().join(".devstack/daemon.json")).unwrap())
            .unwrap();
    let base = format!("http://127.0.0.1:{}", daemon["port"]);
    let token = std::fs::read_to_string(s.token_home.path().join("devstack/token")).unwrap();
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    assert_eq!(
        agent
            .get(&format!("{base}/v1/stack"))
            .call()
            .unwrap()
            .status(),
        401,
        "no token"
    );
    let foreign_origin = agent
        .post(&format!("{base}/v1/services/api/stop"))
        .header("Authorization", &format!("Bearer {token}"))
        .header("Origin", "https://evil.example")
        .send_empty()
        .unwrap();
    assert_eq!(foreign_origin.status(), 403, "foreign Origin");

    // Resource usage (plan §12): the running API is measured, and with
    // compose its containers too.
    let usage = || -> Value {
        let mut r = agent
            .get(&format!("{base}/v1/usage?history=true"))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        serde_json::from_str(&r.body_mut().read_to_string().unwrap()).unwrap()
    };
    let api_measured = |u: &Value| {
        u["services"].as_array().unwrap().iter().any(|e| {
            e["name"] == "api"
                && e["processes"].as_u64().unwrap_or(0) >= 1
                && e["memory"].as_u64().unwrap_or(0) > 10 * 1024 * 1024
                && e["history"].as_array().is_some_and(|h| !h.is_empty())
        })
    };
    let db_measured = |u: &Value| {
        u["containers"].as_array().unwrap().iter().any(|c| {
            c["group"] == "app" && c["service"] == "db" && c["memory"].as_u64().unwrap_or(0) > 0
        })
    };
    assert!(
        wait_for(
            || {
                let u = usage();
                api_measured(&u) && (!with_compose || db_measured(&u))
            },
            Duration::from_secs(30)
        ),
        "usage not measured: {}
{}",
        usage(),
        s.diag()
    );
    let u = usage();
    assert!(u["lanes"][0]["disk"].is_object(), "disk: {u}");
    let app = u["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["name"] == "app")
        .unwrap_or_else(|| panic!("groups: {u}"));
    let api_mem = u["services"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "api")
        .unwrap()["memory"]
        .as_u64()
        .unwrap();
    assert!(
        app["memory"].as_u64().unwrap() >= api_mem,
        "a group sums its members: {u}"
    );
    let top = s.ok(&["top"]);
    assert!(top.contains("api") && top.contains("lane main"), "{top}");

    // The MCP server: a client of the same API, one endpoint per tool.
    let mut m = s.mcp();
    let init = m.request(
        "initialize",
        serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                            "clientInfo": { "name": "it", "version": "0" } }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18", "{init}");
    assert_eq!(init["result"]["serverInfo"]["name"], "devstack");
    m.notify("notifications/initialized");
    let list = m.request("tools/list", serde_json::json!({}));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for t in [
        "status",
        "up",
        "restart_service",
        "logs",
        "run_command",
        "usage",
    ] {
        assert!(names.contains(&t), "{t} missing: {names:?}");
    }
    let (text, err) = m.call("status", serde_json::json!({}));
    assert!(
        !err && text.contains("api") && text.contains("healthy"),
        "{text}"
    );
    let (text, err) = m.call("logs", serde_json::json!({ "service": "api", "tail": 5 }));
    assert!(!err && !text.is_empty(), "{text}");
    let (text, err) = m.call("run_command", serde_json::json!({ "command": "reset" }));
    assert!(
        err && text.contains("Restart?"),
        "a confirmation is the user's: {text}"
    );
    let (text, err) = m.call("run_command", serde_json::json!({ "command": "ping" }));
    assert!(!err, "{text}");
    let (text, err) = m.call("usage", serde_json::json!({}));
    assert!(!err && text.contains("lane main"), "{text}");
    let (text, err) = m.call("logs", serde_json::json!({ "service": "../x" }));
    assert!(err, "{text}");
    let unknown = m.request(
        "tools/call",
        serde_json::json!({ "name": "nope", "arguments": {} }),
    );
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    assert!(
        s.api("/health").is_some(),
        "the session changed nothing it was not asked to"
    );
    m.close();
    let rebinding = agent
        .get(&format!("{base}/v1/stack"))
        .header("Authorization", &format!("Bearer {token}"))
        .header("Host", "evil.example")
        .call()
        .unwrap();
    assert_eq!(rebinding.status(), 403, "unexpected Host (DNS rebinding)");

    // Commands: HTTP step; confirmation refused; confirmed.
    assert!(s.ok(&["run", "ping"]).contains("200"));
    assert!(
        !s.cli(&["run", "reset"], Some("n\n")).status.success(),
        "a refused confirmation must not run"
    );
    s.ok(&["run", "reset", "--yes"]);
    assert!(
        s.api("/health").is_some(),
        "api back after the reset
{}",
        s.diag()
    );

    // A broken build never replaces the running instance.
    let program = s.dir.path().join("src/Api/Program.cs");
    let source = std::fs::read_to_string(&program).unwrap();
    std::fs::write(&program, format!("{source}\nthis is not C#\n")).unwrap();
    let out = s.cli(&["restart", "api"], None);
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "restart with a compile error must fail"
    );
    assert!(
        text.contains("src") && text.contains("Program.cs") && !text.contains(".devstack"),
        "errors point at the repository: {text}"
    );
    assert_eq!(
        s.info()["build"],
        first_build.as_str(),
        "the old instance keeps running"
    );

    assert_eq!(s.prep_runs(), 1, "a failed build runs no job");
    // The watcher sees the same edit; when its report comes after the
    // restart began (Windows, now and then), its candidate waits for the
    // restart and builds the same tree again once it failed (#683, #233):
    // read the candidate once no build of it is under way.
    let settled = || {
        let c = s.service_view("api")["candidate"].clone();
        // `superseded`: a newer change cancelled this build, another follows
        // (code review before 0.58.0, finding 4).
        let busy = ["changed", "building", "superseded", "starting", "switching"]
            .contains(&c["state"].as_str().unwrap_or(""));
        (!busy).then_some(c)
    };
    assert!(
        wait_for(|| settled().is_some(), Duration::from_secs(120)),
        "the watcher's build of the same edit ends: {}",
        s.service_view("api")["candidate"]
    );
    let candidate = settled().unwrap_or_default();
    assert_eq!(
        candidate["state"], "failed",
        "the failed build is visible as a candidate: {candidate}"
    );
    assert_eq!(
        s.prep_runs(),
        1,
        "the watcher's failed build runs no job either"
    );

    // Fixed: a new build replaces it, and the job it comes after runs again
    // first (a migration that came with the change). Behind the proxy the
    // replacement drops no request (ADR-0010): a poller hits the fixed port
    // throughout.
    std::fs::write(&program, format!("{source}\n// changed\n")).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let poller = {
        let (stop, port) = (stop.clone(), s.port);
        std::thread::spawn(move || {
            let agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(5)))
                .http_status_as_error(false)
                .build()
                .new_agent();
            let (mut ok, mut failed) = (0, Vec::new());
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                match agent.get(&format!("http://127.0.0.1:{port}/health")).call() {
                    Ok(r) if r.status() == 200 => ok += 1,
                    Ok(r) => failed.push(r.status().to_string()),
                    Err(e) => failed.push(e.to_string()),
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            (ok, failed)
        })
    };
    s.ok(&["restart", "api"]);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let (ok, failed) = poller.join().unwrap();
    assert!(
        ok > 10 && failed.is_empty(),
        "{ok} served, failed: {failed:?}"
    );
    assert_eq!(
        s.prep_runs(),
        2,
        "restart reruns the jobs the service comes after"
    );
    let second = s.info();
    let second_build = second["build"].as_str().unwrap().to_string();
    assert_ne!(second_build, first_build);
    assert_eq!(
        second["workers"], true,
        "the relay ends with workers on (ADR-0008)"
    );
    // A watcher may report an edit twice (FSEvents does, late): the second
    // report is checked against the build id and dropped as unchanged, a few
    // milliseconds after the switch.
    assert!(
        wait_for(
            || s.service_view("api")["candidate"].is_null(),
            Duration::from_secs(10)
        ),
        "nothing pending after the switch: {}",
        s.service_view("api")["candidate"]
    );
    let tagged = ureq::get(&format!("http://127.0.0.1:{}/health", s.port))
        .call()
        .unwrap()
        .headers()
        .get("x-devstack-build")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    assert_eq!(
        tagged.as_deref(),
        Some(second_build.as_str()),
        "the proxy names the build"
    );

    // A group by its name: stop and start every member service.
    s.ok(&["stop", "app"]);
    assert!(s.api("/health").is_none(), "group stopped");
    s.ok(&["start", "app"]);
    assert!(
        wait_for(|| s.api("/health").is_some(), Duration::from_secs(60)),
        "group started again"
    );
    assert_eq!(s.info()["build"], second_build.as_str(), "no new build");
    let second = s.info();

    // The daemon dies hard: its services die with it (ADR-0009).
    let api_pid = second["pid"].as_u64().unwrap();
    kill_hard(s.daemon_pid());
    assert!(
        wait_for(|| s.api("/health").is_none(), Duration::from_secs(10)),
        "api {api_pid} survived the daemon"
    );

    // An edit while no daemon runs. `up` again: the last promoted artifact,
    // not built (ADR-0016); the edit then arrives as a candidate.
    std::fs::write(&program, format!("{source}\n// edited while down\n")).unwrap();
    let up = s.cli(&["up"], None); // `broken` fails again
    assert!(
        s.api("/info").is_some(),
        "api not back after up:\n{}{}\n{}",
        String::from_utf8_lossy(&up.stdout),
        String::from_utf8_lossy(&up.stderr),
        s.diag()
    );
    assert!(
        s.daemon_log()
            .lines()
            .any(|l| l.contains("\"event\":\"restored\"")
                && l.contains(&format!("\"build_id\":\"{second_build}\""))),
        "restored from {second_build}, not built\n{}",
        s.diag()
    );
    assert!(
        wait_for(
            || s.api("/info").is_some_and(|i| !i.contains(&second_build))
                && s.service_view("api")["candidate"].is_null(),
            Duration::from_secs(120)
        ),
        "the edit made while down arrives as a candidate\n{}",
        s.diag()
    );
    let third_build = s.info()["build"].as_str().unwrap().to_string();

    // `restart --rebuild` builds the same inputs again under `<id>-2` (#13).
    s.ok(&["restart", "api", "--rebuild"]);
    assert!(
        wait_for(
            || s.api("/info")
                .is_some_and(|i| i.contains(&format!("{third_build}-2"))),
            Duration::from_secs(120)
        ),
        "rebuilt as {third_build}-2\n{}",
        s.diag()
    );
    assert!(
        s.daemon_log().contains("build_forced"),
        "the daemon log says why it built"
    );
    // Also of a stopped service: it starts from the build just made, not
    // from the one it replaces.
    s.ok(&["stop", "api"]);
    s.ok(&["restart", "api", "--rebuild"]);
    assert!(
        s.api("/info")
            .is_some_and(|i| i.contains(&format!("{third_build}-3"))),
        "a stopped service starts from its rebuild\n{}",
        s.diag()
    );

    // A container's log as a stream, like a service's (one log view).
    if s.project.is_some() {
        let first = s.sse_first("/v1/infra/app/db/logs/stream?tail=20");
        assert!(first.contains("\"type\":\"line\""), "{first}");
        assert!(first.contains("db"), "{first}");
        // A Compose service by its name, as a member names it or by itself
        // (#128).
        for name in ["app.db", "compose.app.db", "db"] {
            s.ok(&["restart", name]);
        }
        let out = s.cli(&["restart", "nope.db"], None);
        assert!(!out.status.success(), "no such group");
    }

    // down: nothing left, containers included (ADR-0068).
    s.ok(&["down"]);
    assert!(s.api("/health").is_none());
    if let Some(p) = &s.project {
        let out = Command::new("docker")
            .args([
                "ps",
                "-a",
                "--filter",
                &format!("label=com.docker.compose.project={p}"),
                "-q",
            ])
            .output()
            .unwrap();
        assert!(out.stdout.is_empty(), "containers left behind");
    }
}

#[test]
#[ignore = "needs the .NET 10 SDK: DEVSTACK_INTEGRATION=1, --include-ignored"]
fn lifecycle_services_only() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1 (needs the .NET 10 SDK)");
        return;
    }
    lifecycle(false);
}

#[test]
#[ignore = "needs the .NET 10 SDK and Docker: DEVSTACK_INTEGRATION_COMPOSE=1, --include-ignored"]
fn lifecycle_with_compose() {
    if !enabled("DEVSTACK_INTEGRATION_COMPOSE") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION_COMPOSE=1 (needs the .NET 10 SDK and Docker)");
        return;
    }
    lifecycle(true);
}

/// The launcher, with a stack that needs neither .NET nor Docker: the daemon
/// does not keep the caller's directory (C-2: Windows refuses `git worktree
/// remove` of a directory a process has as its own), two `up` at once both
/// succeed (C-5), a stale `daemon.json` is no running daemon and a port that
/// accepts but never answers is reported instead of waited for (C-4).
#[test]
fn the_launcher_starts_one_daemon_from_anywhere() {
    let repo = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let file = repo.path().join("devstack.toml");
    std::fs::write(&file, "version = 1\n[stack]\nname = \"launcher\"\n").unwrap();
    let cwd = elsewhere.path().join("caller");
    std::fs::create_dir_all(&cwd).unwrap();
    let run = |args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .arg("-f")
            .arg(&file)
            .current_dir(&cwd)
            .env("LOCALAPPDATA", home.path())
            .env("XDG_STATE_HOME", home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let done = |c: std::process::Child| {
        let o = c.wait_with_output().unwrap();
        (
            o.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
        )
    };
    // Two at the same moment: one daemon, and both report success.
    let (a, b) = (run(&["up"]), run(&["up"]));
    let (a, b) = (done(a), done(b));
    assert!(a.0, "first up: {}", a.1);
    assert!(b.0, "second up: {}", b.1);
    // The daemon that lost the state lock gives up within 5 s; a `down`
    // before that would hand it the lock.
    std::thread::sleep(Duration::from_secs(6));
    let state = repo.path().join(".devstack");
    // The state folder git must not list ignores itself.
    assert_eq!(
        std::fs::read_to_string(state.join(".gitignore")).unwrap(),
        devstack_daemon::STATE_GITIGNORE
    );
    #[cfg(target_os = "linux")]
    let info: Value =
        serde_json::from_str(&std::fs::read_to_string(state.join("daemon.json")).unwrap()).unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(
        std::fs::read_link(format!("/proc/{}/cwd", info["pid"])).unwrap(),
        repo.path().canonicalize().unwrap(),
        "the daemon runs in the repository"
    );
    // The caller's directory can go while the daemon runs.
    std::fs::remove_dir_all(&cwd).expect("the daemon holds the caller's directory");
    std::fs::create_dir_all(&cwd).unwrap();
    // The token replaced since the daemon started: it refuses this CLI.
    // `down` says so (not "no daemon"); `down --all` ends it by its pid.
    let token = ["devstack", "token"]
        .iter()
        .fold(home.path().to_path_buf(), |p, s| p.join(s));
    assert!(token.is_file(), "{}", token.display());
    std::fs::write(&token, "not-the-daemons-token").unwrap();
    let (ok, out) = done(run(&["down"]));
    assert!(
        !ok && out.contains("HTTP 401") && out.contains("down --all"),
        "down: {out}"
    );
    let (ok, out) = done(run(&["down", "--all"]));
    assert!(
        ok && out.contains("ending the daemon by its pid"),
        "down --all: {out}"
    );
    assert!(!state.join("daemon.json").exists(), "{out}");
    let (ok, out) = done(run(&["status"]));
    assert!(!ok && out.contains("no daemon is running"), "{out}");

    // A daemon.json whose process is gone: no daemon, said at once.
    let dead = serde_json::json!({ "pid": u32::MAX - 1, "port": free_port(), "started": 0, "version": "0" });
    std::fs::write(state.join("daemon.json"), dead.to_string()).unwrap();
    let t0 = Instant::now();
    let (ok, out) = done(run(&["status"]));
    assert!(!ok && out.contains("no daemon is running"), "{out}");
    assert!(t0.elapsed() < Duration::from_secs(10));

    // A live process on a port that accepts and never answers.
    let silent = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = silent.local_addr().unwrap().port();
    let held = std::thread::spawn(move || {
        let mut kept = Vec::new();
        for c in silent.incoming().take(4).flatten() {
            kept.push(c); // never answered
        }
        std::thread::sleep(Duration::from_secs(30));
    });
    let alive = serde_json::json!({ "pid": std::process::id(), "port": port, "started": 0, "version": "0" });
    std::fs::write(state.join("daemon.json"), alive.to_string()).unwrap();
    let t0 = Instant::now();
    let (ok, out) = done(run(&["status"]));
    assert!(!ok && out.contains("does not answer"), "{out}");
    assert!(t0.elapsed() < Duration::from_secs(40), "{:?}", t0.elapsed());
    // `down` says so too, and how to end it, instead of "no daemon".
    let (ok, out) = done(run(&["down"]));
    assert!(
        !ok && out.contains("does not answer") && out.contains("down --all"),
        "{out}"
    );
    // That process does not hold the stack's lock: not ended by its pid.
    let (ok, out) = done(run(&["down", "--all"]));
    assert!(ok && out.contains("no daemon is running"), "{out}");
    let _ = std::fs::remove_file(state.join("daemon.json"));
    drop(held);
}

/// Without a daemon the MCP tools say so instead of starting anything; only
/// `up` would. Needs neither .NET nor Docker.
#[test]
fn mcp_without_a_daemon() {
    let s = Stack::new(false);
    let mut m = s.mcp();
    let init = m.request(
        "initialize",
        serde_json::json!({ "protocolVersion": "1999-01-01" }),
    );
    assert_eq!(
        init["result"]["protocolVersion"], "2025-06-18",
        "an unknown version is answered with ours: {init}"
    );
    assert_eq!(
        m.request("ping", serde_json::json!({}))["result"],
        serde_json::json!({})
    );
    let (text, err) = m.call("status", serde_json::json!({}));
    assert!(err && text.contains("call `up` first"), "{text}");
    assert!(
        !s.dir.path().join(".devstack/daemon.json").exists(),
        "status must not start a daemon"
    );
    let bad = m.request("no/such", serde_json::json!({}));
    assert_eq!(bad["error"]["code"], -32601, "{bad}");
    m.close();
}

/// Phase 2 (ADR-0003, ADR-0010, ADR-0013): saved edits become candidates on
/// their own and are swapped in behind the proxy, without a single `restart`.
#[test]
#[ignore = "needs the .NET 10 SDK: DEVSTACK_INTEGRATION=1, --include-ignored"]
fn edits_become_candidates() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1 (needs the .NET 10 SDK)");
        return;
    }
    let s = Stack::new(false);
    s.cli(&["up"], None); // `broken` fails, the API runs
    let program = s.dir.path().join("src/Api/Program.cs");
    let source = std::fs::read_to_string(&program).unwrap();
    let build = || s.info()["build"].as_str().unwrap().to_string();
    let candidate = || s.service_view("api")["candidate"].clone();
    let wait = |what: &str, cond: &dyn Fn() -> bool| {
        assert!(
            wait_for(cond, Duration::from_secs(120)),
            "{what}\ncandidate: {}\n{}",
            candidate(),
            s.diag()
        );
    };

    // 1. A saved edit goes live, no request fails meanwhile.
    let b0 = build();
    let artifacts = s.artifacts();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let poller = {
        let (stop, port) = (stop.clone(), s.port);
        std::thread::spawn(move || {
            let agent = ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_secs(5)))
                .http_status_as_error(false)
                .build()
                .new_agent();
            let mut failed = Vec::new();
            while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                match agent.get(&format!("http://127.0.0.1:{port}/health")).call() {
                    Ok(r) if r.status() == 200 => {}
                    Ok(r) => failed.push(r.status().to_string()),
                    Err(e) => failed.push(e.to_string()),
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            failed
        })
    };
    std::fs::write(&program, format!("{source}\n// edit 1\n")).unwrap();
    wait("the edit goes live", &|| {
        build() != b0 && candidate().is_null()
    });
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let failed = poller.join().unwrap();
    assert!(
        failed.is_empty(),
        "requests failed during the swap: {failed:?}"
    );
    assert_eq!(s.artifacts(), artifacts + 1);
    assert_eq!(s.info()["workers"], true, "workers on after the relay");

    // 2. A change during the build supersedes it: only the latest is published.
    let b1 = build();
    let artifacts = s.artifacts();
    std::fs::write(&program, format!("{source}\n// edit 2\n")).unwrap();
    wait("a build starts", &|| candidate()["state"] == "building");
    std::fs::write(&program, format!("{source}\n// edit 3\n")).unwrap();
    wait("the latest edit goes live", &|| {
        build() != b1 && candidate().is_null()
    });
    assert_eq!(
        s.artifacts(),
        artifacts + 1,
        "the superseded build published nothing"
    );

    // 3. A broken edit never replaces main; it shows as a failed candidate.
    let b2 = build();
    std::fs::write(&program, format!("{source}\nthis is not C#\n")).unwrap();
    wait("the broken edit fails", &|| {
        candidate()["state"] == "failed"
    });
    assert_eq!(build(), b2, "main keeps running");
    let reason = candidate()["reason"].as_str().unwrap_or("").to_string();
    assert!(reason.contains("Program.cs"), "{reason}");
    std::fs::write(&program, format!("{source}\n// edit 4\n")).unwrap();
    wait("the fix goes live", &|| {
        build() != b2 && candidate().is_null()
    });

    // 4. A schema change waits for an explicit promote (ADR-0013).
    let b3 = build();
    let schema = s.dir.path().join("src/Api/Schema");
    std::fs::create_dir_all(&schema).unwrap();
    std::fs::write(schema.join("v2.txt"), "a new table").unwrap();
    wait("the schema change is held", &|| {
        candidate()["state"] == "held"
    });
    assert_eq!(build(), b3, "held: main unchanged");
    let held = candidate()["build_id"].as_str().unwrap().to_string();
    // A harmless edit afterwards carries the schema change too: it waits in
    // the held one's place, it is not promoted on its own (ADR-0013).
    std::fs::write(&program, format!("{source}\n// edit 4\n// edit 5\n")).unwrap();
    wait("the newer build is held in its place", &|| {
        let c = candidate();
        c["state"] == "held" && c["build_id"].as_str().is_some_and(|b| b != held)
    });
    assert_eq!(build(), b3, "still held: main unchanged");
    let newest = candidate()["build_id"].as_str().unwrap().to_string();
    s.ok(&["promote", "api"]);
    assert_eq!(build(), newest, "promote takes the newest held build");
    assert!(candidate().is_null());

    // 5. Rollback: the build before the last replacement, without a build.
    let artifacts = s.artifacts();
    s.ok(&["rollback", "api"]);
    assert_eq!(build(), b3, "back to the previous build");
    assert_eq!(s.artifacts(), artifacts, "no build for a rollback");

    // 6. The daemon does not reload its stack file, but says when it changed.
    let file = s.dir.path().join("devstack.toml");
    let original = std::fs::read_to_string(&file).unwrap();
    let changed = || s.stack_view()["config_changed"] == true;
    assert!(!changed(), "unchanged at start");
    std::fs::write(&file, format!("{original}\n# edited\n")).unwrap();
    wait("a changed stack file is reported", &changed);
    let status = s.cli(&["status"], None);
    assert!(
        String::from_utf8_lossy(&status.stdout).contains("stack file changed"),
        "status says so"
    );
    // Same content with CRLF (as a Windows checkout writes it): no change.
    let crlf = original.replace("\r\n", "\n").replace('\n', "\r\n");
    std::fs::write(&file, crlf).unwrap();
    wait("line endings alone are no change", &|| !changed());

    // 7. Every decision above is in the diagnostic log, as JSON lines.
    let log = s.cli(&["logs", "--daemon", "--json", "-n", "5000"], None);
    let log = String::from_utf8_lossy(&log.stdout);
    for needle in [
        "\"event\":\"daemon_start\"",
        "\"event\":\"candidate\"",
        "\"event\":\"request\"",
        "\"path\":\"/v1/services/api/promote\"",
        "\"event\":\"config\"",
    ] {
        assert!(log.contains(needle), "{needle} missing in:\n{log}");
    }
    let readable = s.cli(&["logs", "--daemon", "--grep", "promote"], None);
    let readable = String::from_utf8_lossy(&readable.stdout);
    assert!(
        readable.contains("request") && readable.contains("status=200"),
        "{readable}"
    );

    // 8. Earlier instances stay readable: by build, by time, one by one.
    let out = |args: &[&str]| s.ok(args);
    let list = out(&["logs", "api", "--list"]);
    assert!(list.contains("(running now)"), "{list}");
    assert!(
        list.contains(&b0[..12]) && list.contains("build "),
        "{list}"
    );
    let by_build = out(&["logs", "api", "--build", &b0[..8]]);
    assert!(
        by_build.contains(&format!("── build {b0}")) && by_build.contains("── started"),
        "build log and the instance that ran it:\n{by_build}"
    );
    let since = out(&["logs", "api", "--since", "1h"]);
    assert!(
        since.matches("── started").count() >= 4,
        "every instance of the last hour:\n{since}"
    );
    // The build timeline: every edit above, with what became of it.
    let builds = out(&["builds", "api", "-n", "50"]);
    assert!(
        builds.contains("(running now)")
            && builds.contains("live")
            && builds.contains("superseded"),
        "{builds}"
    );

    // Hot-reload mode: the source tree runs on the same port, edits do not
    // become candidates, and off brings builds back (plan §3.4a).
    s.ok(&["hot-reload", "api", "on"]);
    assert!(
        wait_for(|| s.api("/health").is_some(), Duration::from_secs(120)),
        "api answers in hot-reload mode\n{}",
        s.diag()
    );
    assert_eq!(s.service_view("api")["hot_reload"], true);
    assert!(
        s.ok(&["status"]).contains("hot reload"),
        "status names the mode"
    );
    std::fs::write(&program, format!("{source}\n// edit in hot reload\n")).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert!(candidate().is_null(), "no candidate in hot-reload mode");
    s.ok(&["hot-reload", "api", "off"]);
    assert!(
        s.service_view("api")["build_id"].is_string()
            && s.service_view("api")["hot_reload"] == false,
        "built again: {}",
        s.service_view("api")
    );

    // The console of one build (what a candidate's panel shows).
    let ev = s.sse_first(&format!(
        "/v1/services/api/logs/stream?tail=5&build={}",
        &b0[..8]
    ));
    assert!(
        ev.contains("\"type\":\"line\""),
        "stream of build {b0}: {ev}"
    );
    let bad = s.cli(&["logs", "api", "--log", "../daemon.log"], None);
    assert!(!bad.status.success(), "only kept logs, no other path");

    s.ok(&["down"]);
}

/// A job that hangs ends at its `timeout`; one without is ended by `stop`;
/// an `exec` step at its `timeout` (D-6). Needs no SDK.
#[test]
fn a_hanging_job_or_step_ends() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let hang = if cfg!(windows) {
        "ping -n 60 127.0.0.1 >NUL"
    } else {
        "sleep 60"
    };
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "hang"
[services.migrate]
kind = "job"
run = "{hang}"
timeout = "2s"
[services.seed]
kind = "job"
run = "{hang}"
autostart = false
[commands.slow]
description = "hangs"
steps = [{{ exec = "{hang}", timeout = "1s" }}]
"#
        ),
    )
    .unwrap();
    let t0 = Instant::now();
    let up = s.cli(&["up"], None);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&up.stdout),
        String::from_utf8_lossy(&up.stderr)
    );
    assert!(!up.status.success(), "{text}");
    assert!(t0.elapsed() < Duration::from_secs(40), "up returned");
    let status = s.ok(&["status"]);
    assert!(status.contains("still ran after 2 s"), "{status}");

    // A start that waits for a job without a timeout: `stop` ends it.
    let file = s.file();
    let home = s.token_home.path().to_path_buf();
    let start = std::thread::spawn(move || {
        Command::new(BIN)
            .args(["start", "seed", "-f"])
            .arg(&file)
            .env("LOCALAPPDATA", &home)
            .env("XDG_STATE_HOME", &home)
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap()
    });
    assert!(
        wait_for(
            // A job runs from its launch (#544).
            || s.service_view("seed")["status"]["state"] == "running",
            Duration::from_secs(20)
        ),
        "{}",
        s.diag()
    );
    // And is measured while it runs (#544).
    assert!(
        wait_for(
            || {
                s.daemon_get("/v1/usage")["services"]
                    .as_array()
                    .is_some_and(|a| {
                        a.iter().any(|e| {
                            e["name"] == "seed" && e["processes"].as_u64().unwrap_or(0) >= 1
                        })
                    })
            },
            Duration::from_secs(20)
        ),
        "{}",
        s.diag()
    );
    let t0 = Instant::now();
    s.ok(&["stop", "seed"]);
    let out = start.join().unwrap();
    assert!(!out.status.success(), "the start was ended");
    assert!(
        t0.elapsed() < Duration::from_secs(15),
        "at once, not after the job"
    );
    assert_eq!(s.service_view("seed")["status"]["state"], "stopped");

    // An `exec` step ends at its timeout.
    let run = s.cli(&["run", "slow"], None);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
    assert!(!run.status.success() && text.contains("timeout"), "{text}");
    s.ok(&["down"]);
}

/// A profile (ADR-0041): chosen at `up`, it says which services start and
/// what every command gets, `--run` runs its command once the tree is
/// ready, and the tree runs with it until it stops.
#[test]
fn a_profile_runs_the_stack_for_a_purpose() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let (idle, mark) = if cfg!(windows) {
        ("ping -n 600 127.0.0.1 >NUL", "echo %MARK%> mark.txt")
    } else {
        ("sleep 600", "echo $MARK > mark.txt")
    };
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "profiled"
[services.base]
kind = "tool"
run = "{idle}"
[services.extra]
kind = "tool"
run = "{idle}"
autostart = false
[commands.check]
description = "writes what it got"
steps = [{{ exec = "{mark}" }}]
[profiles.acc]
description = "an acceptance run"
autostart = ["extra"]
env = {{ MARK = "acceptance-run" }}
command = "check"
"#
        ),
    )
    .unwrap();
    let bad = s.cli(&["up", "--profile", "nope"], None);
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("acc"),
        "names the profiles there are"
    );

    let up = s.ok(&["up", "--profile", "acc", "--run"]);
    assert!(up.contains("profile: acc"), "{up}");
    assert!(up.contains("running `check`"), "{up}");
    let state = |n: &str| {
        s.service_view(n)["status"]["state"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(state("extra"), "running", "the profile starts it");
    assert_eq!(state("base"), "stopped", "and not this one");
    let marked = std::fs::read_to_string(s.dir.path().join("mark.txt")).unwrap();
    assert!(
        marked.contains("acceptance-run"),
        "the command got the profile's env: {marked}"
    );
    assert!(s.ok(&["status"]).contains("profile: acc"));
    // Another profile, or none, needs the tree stopped first.
    let other = s.cli(&["up"], None);
    assert!(!other.status.success(), "the main tree runs with `acc`");
    assert!(String::from_utf8_lossy(&other.stderr).contains("down"));
    // Stopped, it starts with what its start says (ADR-0041 point 2).
    s.ok(&["down"]);
    let plain = s.ok(&["up"]);
    assert!(!plain.contains("profile: acc"), "{plain}");
    assert_eq!(state("base"), "running", "without the profile it starts");
    s.ok(&["down", "--all"]);
}

/// Several stacks on one machine (ADR-0082): two copies of one stack, in
/// two folders, on the same ports. The second's `up` starts nothing while
/// the first runs and names it; `--shift auto` runs it on its ports + 1000,
/// a restart keeps that, and `--shift none` takes it back (the first one
/// stopped by then: its claim only warns). Needs no SDK.
#[test]
fn a_second_stack_on_the_same_ports_runs_shifted() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let first = Stack::new(false);
    let second = first.beside();
    let port = first.site_port;
    let stack_file = |name: &str| {
        format!(
            r#"version = 1
[stack]
name = "{name}"
[services.site]
kind = "static"
build = "git --version"
output = "src/Site"
watch = ["src/Site/**"]
port = {port}
"#
        )
    };
    std::fs::write(first.file(), stack_file("first")).unwrap();
    std::fs::write(second.file(), stack_file("second")).unwrap();
    std::fs::write(
        second.dir.path().join("src/Site/index.html"),
        "<p>second site</p>",
    )
    .unwrap();
    let text = |o: &Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    };
    let daemon_runs = |s: &Stack| s.dir.path().join(".devstack/daemon.json").is_file();

    first.ok(&["up"]);
    assert!(get_on(port, "/").unwrap().contains("static site"));

    // Nobody moves silently: the second starts nothing and names the first.
    let refused = second.cli(&["up"], None);
    let said = text(&refused);
    assert!(!refused.status.success(), "{said}");
    assert!(
        said.contains("`first`") && said.contains(&port.to_string()),
        "{said}"
    );
    assert!(
        said.contains("--shift auto") && said.contains("--shift <n>"),
        "{said}"
    );
    assert!(!daemon_runs(&second), "no daemon started: {said}");
    assert!(
        get_on(port, "/").unwrap().contains("static site"),
        "the first keeps its port"
    );

    // `--shift auto`: the lowest free multiple of 1000.
    let up = second.ok(&["up", "--shift", "auto"]);
    assert!(up.contains("shifted by 1000"), "{up}");
    assert_eq!(second.stack_view()["shift"], 1000);
    assert_eq!(second.service_view("site")["port"], port + 1000);
    assert!(
        get_on(port + 1000, "/").unwrap().contains("second site"),
        "the second answers on its port + 1000"
    );
    assert!(get_on(port, "/").unwrap().contains("static site"));

    // It sticks: a restart without `--shift` keeps it.
    second.ok(&["down"]);
    assert!(wait_for(|| !daemon_runs(&second), Duration::from_secs(30)));
    second.ok(&["up"]);
    assert_eq!(second.stack_view()["shift"], 1000);
    assert!(get_on(port + 1000, "/").unwrap().contains("second site"));
    // Another shift needs the daemon stopped first.
    let busy = second.cli(&["up", "--shift", "none"], None);
    assert!(
        !busy.status.success() && text(&busy).contains("down"),
        "{}",
        text(&busy)
    );

    // `--shift none` takes it back; the first, stopped now, only warns.
    second.ok(&["down"]);
    first.ok(&["down"]);
    assert!(wait_for(
        || !daemon_runs(&first) && !daemon_runs(&second),
        Duration::from_secs(30)
    ));
    let back = second.ok(&["up", "--shift", "none"]);
    assert!(
        back.contains("warning: the stopped stack `first`"),
        "{back}"
    );
    assert!(second.stack_view().get("shift").is_none_or(|s| s == 0));
    assert_eq!(second.service_view("site")["port"], port);
    assert!(get_on(port, "/").unwrap().contains("second site"));
    assert!(
        get_on(port + 1000, "/").is_none(),
        "nothing on the shifted port"
    );
    second.ok(&["down"]);
}

/// A long-running service that exits by itself, with any code, is started
/// again after a backoff, five times in a row at most; a tool stays exited
/// (#103: a lane's dev server exited with 0 and nothing brought it back).
#[test]
fn a_service_that_exits_by_itself_comes_back() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let brief = if cfg!(windows) {
        "ping -n 3 127.0.0.1 >NUL"
    } else {
        "sleep 2"
    };
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "brief"
[services.dev]
kind = "devserver"
run = "{brief}"
[services.ui]
kind = "tool"
run = "{brief}"
"#
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    let state = |name: &str| {
        s.service_view(name)["status"]["state"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let log = || s.daemon_log();
    assert!(
        wait_for(
            || log().contains("\"service_restarting\"") && state("dev") == "running",
            Duration::from_secs(30)
        ),
        "the dev server came back\n{}",
        s.diag()
    );
    assert!(log().contains("\"service_exited\""), "{}", log());
    assert!(
        wait_for(|| state("ui") == "exited", Duration::from_secs(15)),
        "a tool stays exited: {}",
        state("ui")
    );
    // It keeps exiting: after five starts in a row devstack gives up.
    assert!(
        wait_for(|| state("dev") == "failed", Duration::from_secs(120)),
        "{}",
        s.diag()
    );
    let reason = s.service_view("dev")["status"]["reason"].to_string();
    assert!(reason.contains("5 times in a row"), "{reason}");
    s.ok(&["down"]);
}

/// `devstack status --wait` (#715): it waits for a stack not started yet
/// (an `up` in the background) and exits 0 once it is ready, 1 naming a
/// service that failed, 2 when its timeout runs out; the MCP tool alike.
#[test]
fn status_wait_waits_for_the_stack_and_names_a_failure() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let long = if cfg!(windows) {
        "ping -n 600 127.0.0.1 >NUL"
    } else {
        "sleep 600"
    };
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "wait"
[services.web]
kind = "devserver"
run = "{long}"
[services.broken]
run = "exit 3"
autostart = false
"#
        ),
    )
    .unwrap();
    let text = |o: &Output| {
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    };

    // Nothing started: it waits, and says so when the time is up.
    let o = s.cli(&["status", "--wait", "--timeout", "2s"], None);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("not started yet"), "{}", text(&o));

    // An `up` in the background, `status --wait` right after it.
    std::thread::scope(|sc| {
        let up = sc.spawn(|| s.cli(&["up"], None));
        let o = s.cli(&["status", "--wait", "--timeout", "120s"], None);
        assert_eq!(o.status.code(), Some(0), "{}\n{}", text(&o), s.diag());
        assert!(text(&o).contains("web"), "{}", text(&o));
        let up = up.join().unwrap();
        assert!(up.status.success(), "{}", text(&up));
    });

    // The MCP tool: the same rule, `ready` first.
    let mut m = s.mcp();
    m.request(
        "initialize",
        serde_json::json!({ "protocolVersion": "2025-06-18" }),
    );
    let (out, err) = m.call(
        "status",
        serde_json::json!({ "wait": true, "timeout_s": 60 }),
    );
    assert!(!err && out.starts_with("ready"), "{out}");

    // A service started by hand counts: its failure is named, exit code 1.
    let _ = s.cli(&["start", "broken"], None);
    let o = s.cli(&["status", "--wait", "--timeout", "60s"], None);
    assert_eq!(o.status.code(), Some(1), "{}\n{}", text(&o), s.diag());
    assert!(text(&o).contains("broken failed"), "{}", text(&o));
    let (out, err) = m.call(
        "status",
        serde_json::json!({ "wait": true, "timeout_s": 60 }),
    );
    assert!(err && out.contains("failed: broken"), "{out}");
    m.close();

    // Stopped by someone, it is no longer waited for.
    s.ok(&["stop", "broken"]);
    let o = s.cli(&["status", "--wait", "--timeout", "30s"], None);
    assert_eq!(o.status.code(), Some(0), "{}\n{}", text(&o), s.diag());
    s.ok(&["down"]);
}

/// The main tree's `up` right after a `down` that only stopped it (the MCP
/// tool's `POST /v1/down`): the daemon, in its few seconds before it ends by
/// itself, still held the stack file it read at its start, and the `up` ran
/// with that (#490). A daemon that runs nothing and read an older file is
/// ended at the `up`, and a new one reads the file as it is.
#[test]
fn an_up_after_a_down_reads_the_changed_stack_file() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let out = tempfile::tempdir().unwrap();
    let mark = out.path().join("mark.txt");
    let file = |value: &str| {
        let run = if cfg!(windows) {
            format!("echo %MARK%>\"%MARK_FILE%\" & {}", runs_for(600))
        } else {
            format!("echo $MARK > \"$MARK_FILE\"; {}", runs_for(600))
        };
        format!(
            "version = 1\n[stack]\nname = \"stale\"\n[services.dev]\nkind = \"devserver\"\nrun = '{run}'\nenv = {{ MARK = \"{value}\", MARK_FILE = '{}' }}\n",
            mark.display()
        )
    };
    let marked = |value: &str| {
        wait_for(
            || std::fs::read_to_string(&mark).is_ok_and(|t| t.trim() == value),
            Duration::from_secs(30),
        )
    };
    std::fs::write(s.file(), file("one")).unwrap();
    s.ok(&["up"]);
    assert!(marked("one"), "{}", s.diag());
    std::fs::write(s.file(), file("two")).unwrap();
    assert!(
        wait_for(
            || s.ok(&["status"]).contains("stack file changed"),
            Duration::from_secs(15)
        ),
        "{}",
        s.ok(&["status"])
    );
    // What the MCP tool `down` does: the tree stops, the daemon stays a moment.
    assert!(s.daemon_post("/v1/down?infra=true") < 300);
    std::fs::remove_file(&mark).unwrap();
    s.ok(&["up"]);
    assert!(
        marked("two"),
        "mark: {:?}\n{}",
        std::fs::read_to_string(&mark),
        s.diag()
    );
    assert!(!s.ok(&["status"]).contains("stack file changed"));
    // While something runs in it, an `up` keeps the daemon: what runs stays.
    let pid = || {
        serde_json::from_slice::<Value>(
            &std::fs::read(s.dir.path().join(".devstack/daemon.json")).unwrap(),
        )
        .unwrap()["pid"]
            .clone()
    };
    let before = pid();
    std::fs::write(s.file(), file("three")).unwrap();
    assert!(wait_for(
        || s.ok(&["status"]).contains("stack file changed"),
        Duration::from_secs(15)
    ));
    s.ok(&["up"]);
    assert_eq!(pid(), before, "{}", s.diag());
    assert!(marked("two"));
    s.ok(&["down"]);
}

/// A lane takes its worktree's stack file as it is when it starts again:
/// `devstack down` in the worktree stops the lane's services but keeps the
/// lane in the daemon, and the `up` after an edit of the file ran with what
/// the lane read the first time (#487). Without the .NET SDK.
#[test]
fn a_lane_started_again_reads_its_changed_stack_file() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let out = tempfile::tempdir().unwrap();
    let mark = out.path().join("mark.txt");
    let file = |value: &str| {
        let run = if cfg!(windows) {
            format!("echo %MARK%>\"%MARK_FILE%\" & {}", runs_for(600))
        } else {
            format!("echo $MARK > \"$MARK_FILE\"; {}", runs_for(600))
        };
        format!(
            "version = 1\n[stack]\nname = \"reread\"\n[services.dev]\nkind = \"devserver\"\nrun = '{run}'\nenv = {{ MARK = \"{value}\", MARK_FILE = '{}' }}\n",
            mark.display()
        )
    };
    std::fs::write(s.file(), file("one")).unwrap();
    std::fs::write(s.dir.path().join(".gitignore"), ".devstack/\n").unwrap();
    let git = |dir: &Path, args: &[&str]| {
        let o = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    };
    git(s.dir.path(), &["config", "core.autocrlf", "false"]);
    git(s.dir.path(), &["add", "-A"]);
    git(s.dir.path(), &["commit", "-qm", "init"]);
    let wt = s
        .dir
        .path()
        .parent()
        .unwrap()
        .join(format!("wt-reread-{}", s.port));
    git(
        s.dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "reread",
            wt.to_str().unwrap(),
        ],
    );
    let wt_cli = |args: &[&str]| {
        let o = Command::new(BIN)
            .args(args)
            .arg("-f")
            .arg(wt.join("devstack.toml"))
            .env("LOCALAPPDATA", s.token_home.path())
            .env("XDG_STATE_HOME", s.token_home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        )
    };
    let marked = |value: &str| {
        wait_for(
            || std::fs::read_to_string(&mark).is_ok_and(|t| t.trim() == value),
            Duration::from_secs(30),
        )
    };

    let up = wt_cli(&["up"]);
    assert!(marked("one"), "{up}\n{}", s.diag());

    // The file changes while the lane runs: it keeps what it read, and says so.
    std::fs::write(wt.join("devstack.toml"), file("two")).unwrap();
    assert!(
        wait_for(
            || wt_cli(&["status"]).contains("stack file changed"),
            Duration::from_secs(15)
        ),
        "{}",
        wt_cli(&["status"])
    );
    // `down` and `up` in the worktree: the lane runs the file as it is now.
    let down = wt_cli(&["down"]);
    std::fs::remove_file(&mark).unwrap();
    let up = wt_cli(&["up"]);
    assert!(
        marked("two"),
        "{down}\n{up}\nmark: {:?}\n{}",
        std::fs::read_to_string(&mark),
        s.diag()
    );
    assert!(!wt_cli(&["status"]).contains("stack file changed"));

    wt_cli(&["down"]);
    s.ok(&["down", "--all"]);
    git(
        s.dir.path(),
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
}

/// A public link: `devstack tunnel` runs cloudflared (a fake here, which
/// prints what a Quick Tunnel prints) to the service's fixed port, says its
/// address once registered, keeps it across a restart and ends it with the
/// service's stop; `tunnel = false` keeps a service from one.
#[test]
fn a_public_link_goes_to_the_fixed_port_and_ends_with_a_stop() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let (dev, admin) = (free_port(), free_port());
    let url = "https://quiet-river-stone.trycloudflare.com";
    let fake = if cfg!(windows) {
        let f = s.dir.path().join("cloudflared.cmd");
        std::fs::write(
            &f,
            format!(
                "@echo off
echo %* > \"%~dp0args.txt\"
                 echo 2026-11-03T10:00:01Z INF  {url}
                 echo 2026-11-03T10:00:02Z INF Registered tunnel connection connIndex=0
                 ping -n 600 127.0.0.1 >NUL
"
            ),
        )
        .unwrap();
        f
    } else {
        let f = s.dir.path().join("cloudflared");
        std::fs::write(
            &f,
            format!(
                "#!/bin/sh
echo \"$@\" > \"$(dirname \"$0\")/args.txt\"
                 echo \"2026-11-03T10:00:01Z INF  {url}\"
                 echo \"2026-11-03T10:00:02Z INF Registered tunnel connection connIndex=0\"
                 exec sleep 600
"
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        f
    };
    let long = runs_for(600);
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "public"
[services.dev]
kind = "devserver"
run = "{long}"
port = {dev}
[services.admin]
kind = "devserver"
run = "{long}"
port = {admin}
tunnel = false
"#
        ),
    )
    .unwrap();
    let env = [("DEVSTACK_CLOUDFLARED", fake.as_path())];
    let run = |args: &[&str]| {
        let out = s.cli_with(args, None, &env);
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    };
    let (ok, text) = run(&["up"]);
    assert!(ok, "{text}");
    let (ok, text) = run(&["tunnel", "dev"]);
    assert!(
        ok && text.contains(url),
        "{text}
{}",
        s.daemon_log()
    );
    let args = std::fs::read_to_string(s.dir.path().join("args.txt")).unwrap();
    assert!(
        args.contains(&format!("--url http://localhost:{dev}"))
            && args.contains(&format!("--http-host-header localhost:{dev}")),
        "{args}"
    );
    let link = || s.service_view("dev")["public_link"].clone();
    assert_eq!(link()["state"], "open");
    assert!(
        s.ok(&["status"])
            .contains(&format!("dev is public at {url}"))
    );

    let (ok, text) = run(&["tunnel", "admin"]);
    assert!(!ok && text.contains("tunnel = false"), "{text}");
    assert_eq!(s.service_view("admin")["public_link_available"], false);

    // A restart keeps it: it goes to the fixed port.
    s.ok(&["restart", "dev"]);
    assert_eq!(link()["url"], url);
    // A stop by hand ends it.
    s.ok(&["stop", "dev"]);
    assert!(link().is_null(), "{}", link());
    s.ok(&["down"]);
}

/// With a named tunnel set up (ADR-0090, step 2), a link's address is the
/// stable host below its domain, `{service.<name>.public_url}` says it
/// before any link is open, and the link waits for the hub's connector: a
/// hub that does not answer fails it, saying so.
#[test]
fn a_named_tunnel_gives_stable_addresses_and_needs_the_hub() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let dev = free_port();
    let long = runs_for(600);
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "public"
[services.dev]
kind = "devserver"
run = "{long}"
port = {dev}
env = {{ PUBLIC_ORIGIN = "{{service.dev.public_url}}" }}
"#
        ),
    )
    .unwrap();
    let state = s.token_home.path().join("devstack");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(
        state.join("named-tunnel.json"),
        r#"{"domain":"e2e.test","tunnel_id":"t"}"#,
    )
    .unwrap();
    // No hub listens there.
    let hub = free_port();
    let hub_port = hub.to_string();
    let env = [("DEVSTACK_HUB_PORT", Path::new(&hub_port))];
    let run = |args: &[&str]| {
        let out = s.cli_with(args, None, &env);
        (
            out.status.success(),
            format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        )
    };
    let (ok, text) = run(&["up"]);
    assert!(ok, "{text}");
    let (_, text) = run(&["env", "dev"]);
    assert!(text.contains("https://dev-public.e2e.test"), "{text}");
    assert_eq!(s.stack_view()["public_link_domain"], "e2e.test");

    let (ok, text) = run(&["tunnel", "dev"]);
    assert!(!ok && text.contains("does not answer"), "{text}");
    let link = s.service_view("dev")["public_link"].clone();
    assert_eq!(link["state"], "failed", "{link}");
    assert_eq!(link["url"], "https://dev-public.e2e.test");
    s.ok(&["down"]);
}

/// A service's `stop` (ADR-0059) runs when devstack stops an instance, with
/// that instance's port, into its log; after the daemon died, the next start
/// runs the one it recorded.
#[test]
fn a_services_stop_ends_what_its_run_started() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let stopped = s.dir.path().join("stopped.txt");
    // No digit before `>>`: `sh` would read it as a file descriptor.
    let stop = format!("echo stopped-{{port}} >> \"{}\"", stopped.display());
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "stops"
[services.box]
run = "{run}"
stop = '{stop}'
port = {port}
"#,
            run = runs_for(300),
            port = s.port,
        ),
    )
    .unwrap();
    let stops = || std::fs::read_to_string(&stopped).unwrap_or_default();
    let instance_port = || s.service_view("box")["instance_port"].as_u64().unwrap_or(0);

    s.ok(&["up"]);
    let first = instance_port();
    assert!(first != 0, "{}", s.diag());
    s.ok(&["stop", "box"]);
    assert!(
        stops().contains(&format!("stopped-{first}")),
        "the stop of {first}: {}\n{}",
        stops(),
        s.diag()
    );
    let log = s.ok(&["logs", "box"]);
    assert!(log.contains("[devstack] stop: echo stopped-"), "{log}");

    // The daemon dies hard: the next start runs the recorded stop.
    s.ok(&["start", "box"]);
    let second = instance_port();
    assert!(second != 0 && second != first, "{}", s.diag());
    let daemon_port = s.daemon_port();
    kill_hard(s.daemon_pid());
    // Until it is gone, `up` may still reach the dying daemon.
    assert!(
        wait_for(
            || std::net::TcpStream::connect(("127.0.0.1", daemon_port)).is_err(),
            Duration::from_secs(10)
        ),
        "the daemon survived its kill"
    );
    s.ok(&["up"]);
    assert!(
        stops().contains(&format!("stopped-{second}")),
        "the stop {second} recorded: {}\n{}",
        stops(),
        s.diag()
    );
    s.ok(&["down"]);
}

/// A link the instance prints (`link = { from_log }`, ADR-0101) is its
/// link: on its view and in `status`, moved from the instance's internal
/// port to the service's, replaced when a new build takes the main slot,
/// and never in the diagnostic log.
#[test]
fn a_services_link_comes_from_its_output_and_follows_the_instance() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let port = free_port();
    // The artifact's path differs per build: a token per instance.
    std::fs::write(
        s.file(),
        format!(
            r#"version = 1
[stack]
name = "linked"
[services.app]
{SITE_BUILD}run = "echo app ui: http://127.0.0.1:{{port}}/#token={{artifact}} && {long}"
port = {port}
link = {{ from_log = 'app ui: (http://\S+)' }}
"#,
            long = runs_for(600)
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    let link = || {
        s.service_view("app")["link"]
            .as_str()
            .unwrap_or("")
            .to_string()
    };
    let first = s.build_of("app");
    assert!(
        wait_for(|| link().contains(&first), Duration::from_secs(15)),
        "{}\n{}",
        link(),
        s.diag()
    );
    let prefix = format!("http://127.0.0.1:{port}/#token=");
    assert!(
        link().starts_with(&prefix),
        "on the service's port: {}",
        link()
    );
    let status = s.ok(&["status"]);
    assert!(
        status.contains("LINK (printed by the service") && status.contains(&link()),
        "{status}"
    );

    s.edit_site("<p>a new build, a new token</p>");
    assert!(
        wait_for(
            || {
                let b = s.build_of("app");
                b != first && !b.is_empty() && link().contains(&b)
            },
            Duration::from_secs(60)
        ),
        "the new instance's link: {}\n{}",
        link(),
        s.diag()
    );
    assert!(link().starts_with(&prefix), "{}", link());
    assert!(
        !s.daemon_log().contains("#token="),
        "the link stays out of the diagnostic log\n{}",
        s.daemon_log()
    );
    s.ok(&["down"]);
}

/// A command that runs for about `s` seconds.
fn runs_for(s: u32) -> String {
    if cfg!(windows) {
        format!("ping -n {} 127.0.0.1 >NUL", s + 1)
    } else {
        format!("sleep {s}")
    }
}

/// A service built from `src/Site` (the build is a no-op that copies it):
/// an edit there is a new build, without an SDK.
const SITE_BUILD: &str =
    "build = \"git --version\"\noutput = \"src/Site\"\nwatch = [\"src/Site/**\"]\n";

impl Stack {
    fn state(&self, name: &str) -> String {
        self.service_view(name)["status"]["state"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    fn build_of(&self, name: &str) -> String {
        self.service_view(name)["build_id"]
            .as_str()
            .unwrap_or("")
            .to_string()
    }

    fn edit_site(&self, text: &str) {
        std::fs::write(self.dir.path().join("src/Site/index.html"), text).unwrap();
    }
}

/// The first start after a daemon start restores the build last promoted
/// (ADR-0016); one that fails for a passing reason (its port still held)
/// does not use that up: the next start restores again instead of taking the
/// tree into main unpromoted, and the edit then comes as a candidate.
#[test]
fn a_failed_first_start_restores_again() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let port = free_port();
    // `app` is started by hand: `up` refuses a port held at its start
    // (ADR-0096), a service's own start fails on it. `keep` keeps the
    // daemon meanwhile (ADR-0095).
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"restore\"\n[services.keep]\nrun = \"{}\"\n[services.app]\n{SITE_BUILD}run = \"{}\"\nport = {port}\nproxy = false\nautostart = false\n",
            runs_for(600),
            runs_for(600)
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    s.ok(&["start", "app"]);
    let promoted = s.build_of("app");
    assert!(!promoted.is_empty(), "{}", s.diag());
    s.ok(&["down"]);

    s.edit_site("<p>edited while down</p>");
    let held = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    s.ok(&["up"]);
    let start = s.cli(&["start", "app"], None);
    assert!(!start.status.success(), "the port is held: {}", s.diag());
    drop(held);
    s.ok(&["start", "app"]);
    assert_eq!(
        s.build_of("app"),
        promoted,
        "restored, not built\n{}",
        s.diag()
    );
    let restored = s
        .daemon_log()
        .lines()
        .filter(|l| l.contains("\"event\":\"restored\""))
        .count();
    assert!(restored >= 2, "restored at both starts\n{}", s.diag());
    assert!(
        wait_for(
            || {
                let b = s.build_of("app");
                !b.is_empty() && b != promoted && s.state("app") == "running"
            },
            Duration::from_secs(60)
        ),
        "the edit made while down arrives as a candidate\n{}",
        s.diag()
    );
    s.ok(&["down"]);
}

/// A changed build definition comes as a candidate after a restore, like an
/// edit of the tree: the first start after a daemon start ran the build last
/// promoted, made with the old `build` and `watch`, and with no file changed
/// since the last daemon synced the tree nothing followed it.
#[test]
fn a_changed_build_definition_follows_the_restore() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let file = |build: &str, watch: &str| {
        format!(
            "version = 1\n[stack]\nname = \"definition\"\n[services.app]\nbuild = \"{build}\"\noutput = \"src/Site\"\nwatch = [{watch}]\nrun = \"{}\"\nproxy = false\n",
            runs_for(600)
        )
    };
    std::fs::write(s.file(), file("git --version", "\"src/Site/**\"")).unwrap();
    let running = |what: &str| {
        assert!(
            wait_for(
                || s.state("app") == "running" && !s.build_of("app").is_empty(),
                Duration::from_secs(60)
            ),
            "{what}\n{}",
            s.diag()
        );
        s.build_of("app")
    };
    s.ok(&["up"]);
    running("the first build runs");
    // A `--rebuild` (`<id>-2`) has the inputs of the tree: not a change.
    s.ok(&["restart", "app", "--rebuild"]);
    assert!(
        wait_for(
            || s.build_of("app").ends_with("-2") && s.state("app") == "running",
            Duration::from_secs(60)
        ),
        "{}",
        s.diag()
    );
    let first = s.build_of("app");
    s.ok(&["down"]);

    s.ok(&["up"]);
    assert_eq!(running("restored"), first, "{}", s.diag());
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(
        s.build_of("app"),
        first,
        "an unchanged definition makes no candidate\n{}",
        s.diag()
    );
    assert!(
        !s.daemon_log().contains("restored_unsettled"),
        "{}",
        s.diag()
    );
    s.ok(&["down"]);

    // The tree stays as it is; only how the service is built changes.
    std::fs::write(s.file(), file("git version", "\"src/Site/**\", \"src/**\"")).unwrap();
    s.ok(&["up"]);
    assert!(
        wait_for(
            || {
                let b = s.build_of("app");
                !b.is_empty() && b != first && s.state("app") == "running"
            },
            Duration::from_secs(60)
        ),
        "the changed definition arrives as a candidate\n{}",
        s.diag()
    );
    s.ok(&["down"]);
}

/// A stack with one static service `site` whose build takes a while, so that
/// `down` can come in the middle of one, and whose `schema/` is gated; up,
/// with its first build's id.
fn slow_gated_site() -> (Stack, String) {
    let s = Stack::new(false);
    let toml = format!(
        "version = 1\n[stack]\nname = \"settled\"\n[services.site]\nkind = \"static\"\nbuild = \"{}\"\noutput = \"src/Site\"\nwatch = [\"src/Site/**\"]\nport = {}\npromote = {{ hold_if_changed = [\"src/Site/schema/**\"] }}\n",
        runs_for(4),
        s.site_port
    );
    std::fs::write(s.file(), toml).unwrap();
    s.ok(&["up"]);
    s.wait_site("the first build runs", &|| s.site_runs());
    let first = s.build_of("site");
    (s, first)
}

impl Stack {
    /// `running` after a start, `healthy` after a swap (it has no check).
    fn site_runs(&self) -> bool {
        matches!(self.state("site").as_str(), "running" | "healthy")
            && !self.build_of("site").is_empty()
    }

    fn site_candidate(&self) -> Value {
        self.service_view("site")["candidate"].clone()
    }

    fn wait_site(&self, what: &str, cond: &dyn Fn() -> bool) {
        assert!(
            wait_for(cond, Duration::from_secs(60)),
            "{what}\ncandidate: {}\n{}",
            self.site_candidate(),
            self.diag()
        );
    }
}

/// A rollback stays after `down` and `up` (review before 0.62.0, finding 1):
/// the build that runs differs from the tree because the user chose so.
#[test]
fn a_restore_keeps_a_rollback() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let (s, first) = slow_gated_site();
    s.edit_site("<p>second</p>");
    s.wait_site("the edit goes live", &|| {
        s.site_runs() && s.build_of("site") != first && s.site_candidate().is_null()
    });
    s.ok(&["rollback", "site"]);
    assert_eq!(s.build_of("site"), first);

    s.ok(&["down"]);
    s.ok(&["up"]);
    s.wait_site("restored", &|| s.site_runs());
    std::thread::sleep(Duration::from_secs(8));
    assert_eq!(
        s.build_of("site"),
        first,
        "the build the user went back to stays\n{}",
        s.diag()
    );
    assert!(s.site_candidate().is_null(), "{}", s.diag());
    // An edit after it comes as one always does.
    s.edit_site("<p>third</p>");
    s.wait_site("the next edit goes live", &|| {
        s.site_runs() && s.build_of("site") != first
    });
    s.ok(&["down"]);
}

/// A schema input saved, and `down` before its build is done: the next start
/// builds the change and holds it for `promote` (review before 0.62.0,
/// finding 2); it neither goes live on its own nor is forgotten.
#[test]
fn a_restore_keeps_the_schema_gate() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let (s, first) = slow_gated_site();
    let schema = s.dir.path().join("src/Site/schema");
    std::fs::create_dir_all(&schema).unwrap();
    std::fs::write(schema.join("v2.sql"), "a new table").unwrap();
    s.wait_site("its build starts", &|| {
        s.site_candidate()["state"] == "building"
    });
    s.ok(&["down"]);
    // An edit no gate minds, made while no daemon runs, does not hide it.
    s.edit_site("<p>meanwhile</p>");
    s.ok(&["up"]);
    s.wait_site("held or live", &|| {
        s.site_candidate()["state"] == "held" || (s.site_runs() && s.build_of("site") != first)
    });
    assert_eq!(
        s.build_of("site"),
        first,
        "a schema change waits for `promote`\n{}",
        s.diag()
    );
    assert_eq!(s.site_candidate()["state"], "held", "{}", s.diag());
    s.ok(&["promote", "site"]);
    assert_ne!(s.build_of("site"), first);
    s.ok(&["down"]);
}

/// Without `watch` no change comes as a candidate, so the first start after a
/// daemon start builds from the tree instead of restoring (#562): an edit made
/// while down is in the build `up` starts, and an unchanged tree reuses the
/// artifact it had.
#[test]
fn without_watch_the_first_start_builds_from_the_tree() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"nowatch\"\n[services.app]\nbuild = \"git --version\"\noutput = \"src/Site\"\nrun = \"{}\"\nproxy = false\n",
            runs_for(600)
        ),
    )
    .unwrap();
    let running = |what: &str| {
        assert!(
            wait_for(
                || s.state("app") == "running" && !s.build_of("app").is_empty(),
                Duration::from_secs(60)
            ),
            "{what}\n{}",
            s.diag()
        );
        s.build_of("app")
    };
    s.ok(&["up"]);
    let first = running("the first build runs");
    s.ok(&["down"]);

    s.ok(&["up"]);
    assert_eq!(
        running("the unchanged tree runs"),
        first,
        "same inputs, same artifact\n{}",
        s.diag()
    );
    s.ok(&["down"]);

    s.edit_site("<p>edited while down</p>");
    s.ok(&["up"]);
    assert_ne!(
        running("the edited tree runs"),
        first,
        "the edit made while down is in the build `up` starts\n{}",
        s.diag()
    );
    s.ok(&["down"]);
}

/// An edit while a service that exited by itself waits for its restart is
/// not lost: it starts again from its build, and the edit follows as a
/// candidate (ADR-0003).
#[test]
fn an_edit_while_exited_follows_the_restart() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"exits\"\n[services.app]\n{SITE_BUILD}run = \"{}\"\n",
            runs_for(5)
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    let first = s.build_of("app");
    // Two restarts in: the next backoff (4 s) is longer than the watcher's
    // quiet time, so the edit is seen while it is down.
    assert!(
        wait_for(
            || s.daemon_log().matches("\"service_restarting\"").count() >= 2
                && s.state("app") == "running",
            Duration::from_secs(90)
        ),
        "{}",
        s.diag()
    );
    assert!(
        wait_for(|| s.state("app") == "exited", Duration::from_secs(30)),
        "{}",
        s.diag()
    );
    s.edit_site("<p>edited while it was down</p>");
    assert!(
        wait_for(
            || {
                let b = s.build_of("app");
                !b.is_empty() && b != first
            },
            Duration::from_secs(60)
        ),
        "the edit came in as a candidate\n{}",
        s.diag()
    );
    s.ok(&["down"]);
}

/// `restart_on` naming a bare folder restarts a dev server for a file created,
/// saved or deleted in it, within the debounce, and the daemon log says for
/// which path and when the change was seen (#221: on Windows the restart came
/// seconds to minutes late, with whatever reported the folder itself). What
/// Python compiles next to the sources (`__pycache__`) restarts nothing.
#[test]
fn restart_on_a_folder_restarts_for_each_file_in_it() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let server = s.dir.path().join("src/server");
    std::fs::create_dir_all(server.join("__pycache__")).unwrap();
    std::fs::create_dir_all(server.join("pkg")).unwrap();
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"restarts\"\n[services.dev]\nkind = \"devserver\"\nrun = \"{}\"\nrestart_on = [\"src/server\"]\n",
            runs_for(600)
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    let fired = || {
        s.daemon_log()
            .lines()
            .filter(|l| l.contains("\"event\":\"restart_on\""))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let probe = server.join("probe.txt");
    let steps: [(&str, &dyn Fn()); 3] = [
        ("created", &|| std::fs::write(&probe, "probe 1\n").unwrap()),
        ("saved", &|| {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&probe)
                .unwrap();
            f.write_all(b"probe 2\n").unwrap();
        }),
        ("deleted", &|| std::fs::remove_file(&probe).unwrap()),
    ];
    // Running again, as a new process (a restart stops the old one first).
    let pid = || s.service_view("dev")["pid"].as_u64();
    let up = |old: Option<u64>| {
        wait_for(
            || s.state("dev") == "running" && pid().is_some() && pid() != old,
            Duration::from_secs(60),
        )
    };
    let mut old = None;
    for (what, step) in steps {
        assert!(up(old), "{}", s.diag());
        old = pid();
        let before = fired().len();
        let at = Instant::now();
        step();
        assert!(
            wait_for(|| fired().len() > before, Duration::from_secs(10)),
            "a file {what} in the folder restarted the dev server within the debounce\n{}",
            s.diag()
        );
        let took = at.elapsed();
        let line: Value = serde_json::from_str(&fired()[before]).unwrap();
        assert_eq!(line["service"], "dev", "{line}");
        // With the folder itself, when the OS reports it as well.
        let paths = line["paths"].as_array().unwrap();
        assert!(paths.contains(&"src/server/probe.txt".into()), "{line}");
        assert!(line["first_change"].is_string(), "{line}");
        let waited = line["waited_ms"].as_u64().unwrap();
        assert!(
            (1900..6000).contains(&waited),
            "fired one debounce after the change was seen ({what}, after {took:?}): {line}"
        );
    }
    // A change while that restart still stops or starts the dev server is
    // not dropped: it restarts it once more when it is up.
    std::fs::write(server.join("during.txt"), "x").unwrap();
    assert!(
        wait_for(
            || fired()
                .iter()
                .any(|l| l.contains("\"src/server/during.txt\"")),
            Duration::from_secs(60)
        ),
        "a change during a restart restarted it again\n{}",
        s.diag()
    );
    // Up again after that restart, not the one before it: a change while it
    // runs would wait for it and fire after the check below. Counted in the
    // log (one start, then one run per restart): a pid read here may already
    // be the restarted one.
    let runs = || {
        s.daemon_log()
            .lines()
            .filter(|l| l.contains("\"event\":\"service\"") && l.contains("\"state\":\"running\""))
            .count()
    };
    assert!(
        wait_for(
            || runs() > fired().len() && s.state("dev") == "running",
            Duration::from_secs(60)
        ),
        "{}",
        s.diag()
    );
    let before = fired().len();
    std::fs::write(server.join("__pycache__/app.cpython-313.pyc"), "x").unwrap();
    // A new `__pycache__`, as a first start of Python makes it: Windows
    // reports its folder as modified as well (#463).
    let pkg = server.join("pkg");
    std::fs::create_dir(pkg.join("__pycache__")).unwrap();
    std::fs::write(pkg.join("__pycache__/mod.cpython-313.pyc"), "x").unwrap();
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(
        fired().len(),
        before,
        "a compiled module, or a new __pycache__, restarts nothing\n{}",
        s.diag()
    );
    s.ok(&["down"]);
}

/// A `stop` while a candidate's migrator runs: the service stays stopped,
/// the candidate does not start it again (ADR-0003).
#[test]
fn a_stop_while_the_migrator_runs_holds() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    std::fs::write(
        s.file(),
        // `keep` runs on, so the daemon stays once `app` is stopped and the
        // migrator done: it ends with the last thing that runs (ADR-0095).
        format!(
            "version = 1\n[stack]\nname = \"migrating\"\n[services.migrate]\nkind = \"job\"\nrun = \"{}\"\n[services.app]\n{SITE_BUILD}run = \"{}\"\nafter = [\"migrate\"]\n[services.keep]\nkind = \"tool\"\nrun = \"{}\"\n",
            runs_for(8),
            runs_for(600),
            runs_for(600)
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    assert_eq!(s.state("app"), "running", "{}", s.diag());
    s.edit_site("<p>a change with a migration</p>");
    assert!(
        wait_for(|| s.state("migrate") == "running", Duration::from_secs(60)),
        "the candidate runs the migrator\n{}",
        s.diag()
    );
    s.ok(&["stop", "app"]);
    assert!(
        wait_for(
            || s.state("migrate") == "completed",
            Duration::from_secs(60)
        ),
        "{}",
        s.diag()
    );
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        s.state("app"),
        "stopped",
        "the candidate started a stopped service\n{}",
        s.diag()
    );
    s.ok(&["down"]);
}

/// A `stop` while a restart's migrator runs: the restart fails and leaves
/// no candidate behind ("not live yet" for a stopped service that waits for
/// nothing).
#[test]
fn a_stop_while_a_restart_migrates_leaves_no_candidate() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"migrating\"\n[services.migrate]\nkind = \"job\"\nrun = \"{}\"\n[services.app]\n{SITE_BUILD}run = \"{}\"\nafter = [\"migrate\"]\n",
            runs_for(8),
            runs_for(600)
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    assert_eq!(s.state("app"), "running", "{}", s.diag());
    let file = s.file();
    let home = s.token_home.path().to_path_buf();
    let restart = std::thread::spawn(move || {
        Command::new(BIN)
            .args(["restart", "app", "-f"])
            .arg(&file)
            .env("LOCALAPPDATA", &home)
            .env("XDG_STATE_HOME", &home)
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap()
    });
    assert!(
        wait_for(|| s.state("migrate") == "running", Duration::from_secs(60)),
        "the restart runs the migrator\n{}",
        s.diag()
    );
    s.ok(&["stop", "app"]);
    let out = restart.join().unwrap();
    assert!(!out.status.success(), "the stop ended the restart");
    assert_eq!(s.state("app"), "stopped", "{}", s.diag());
    let candidate = &s.service_view("app")["candidate"];
    assert!(candidate.is_null(), "no candidate is left: {candidate}");
    s.ok(&["down"]);
}

/// Two services after the same job, one change: the job runs once for it,
/// not once per candidate (a seed job is not idempotent).
#[test]
fn a_job_runs_once_for_two_candidates() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let idle = runs_for(600);
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"seeded\"\n[services.seed]\nkind = \"job\"\nrun = \"echo run>>seed.count\"\n[services.a]\n{SITE_BUILD}run = \"{idle}\"\nafter = [\"seed\"]\n[services.b]\n{SITE_BUILD}run = \"{idle}\"\nafter = [\"seed\"]\n"
        ),
    )
    .unwrap();
    let runs = || {
        std::fs::read_to_string(s.dir.path().join("seed.count"))
            .map(|t| t.lines().count())
            .unwrap_or(0)
    };
    s.ok(&["up"]);
    assert_eq!(runs(), 1, "{}", s.diag());
    let (a, b) = (s.build_of("a"), s.build_of("b"));
    s.edit_site("<p>a change both build</p>");
    assert!(
        wait_for(
            || s.build_of("a") != a
                && s.build_of("b") != b
                && s.state("a") == "running"
                && s.state("b") == "running",
            Duration::from_secs(90)
        ),
        "{}",
        s.diag()
    );
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(runs(), 2, "once for the change\n{}", s.diag());
    s.ok(&["down"]);
}

/// The relay's second start (with workers) fails: the new build serves
/// without its background workers, and the status keeps saying so after
/// the next health check (ADR-0008).
#[test]
fn serving_without_workers_stays_visible() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1");
        return;
    }
    let s = Stack::new(false);
    let port = free_port();
    let flag = s.dir.path().join("no-workers");
    let site = s.dir.path().join("src/Site");
    // Fails to start with its workers once `flag` exists.
    let run = if cfg!(windows) {
        format!(
            "(if \"%W%\"==\"true\" if exist \"{}\" exit 7) & \"{BIN}\" serve-static \"{}\" --port {{port}}",
            flag.display(),
            site.display()
        )
    } else {
        format!(
            "if [ \"$W\" = true ] && [ -f '{}' ]; then exit 7; fi; exec '{BIN}' serve-static '{}' --port {{port}}",
            flag.display(),
            site.display()
        )
    };
    std::fs::write(
        s.file(),
        format!(
            "version = 1\n[stack]\nname = \"relay\"\n[services.web]\nrun = '''{run}'''\nport = {port}\nhealth = {{ http = \"/\", timeout = \"30s\" }}\nworkers = {{ env = {{ W = \"{{is_main}}\" }} }}\n"
        ),
    )
    .unwrap();
    s.ok(&["up"]);
    assert_eq!(s.state("web"), "healthy", "{}", s.diag());
    std::fs::write(&flag, "").unwrap();
    let out = s.cli(&["restart", "web"], None);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("without background workers"),
        "{text}\n{}",
        s.diag()
    );
    assert!(get_on(port, "/").is_some(), "the new build serves");
    // Past the monitor's next health checks (every 5 s).
    std::thread::sleep(Duration::from_secs(12));
    let status = &s.service_view("web")["status"];
    assert_eq!(status["state"], "unhealthy", "{status}\n{}", s.diag());
    assert!(
        status["reason"]
            .as_str()
            .is_some_and(|r| r.contains("without background workers")),
        "{status}"
    );
    s.ok(&["down"]);
}

/// GET on a port of this machine, the body.
fn get_on(port: u16, path: &str) -> Option<String> {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(3)))
        .build()
        .new_agent()
        .get(&format!("http://127.0.0.1:{port}{path}"))
        .call()
        .ok()?
        .body_mut()
        .read_to_string()
        .ok()
}

#[test]
#[ignore = "needs the .NET 10 SDK: DEVSTACK_INTEGRATION=1, --include-ignored"]
fn a_worktree_runs_as_a_lane() {
    if !enabled("DEVSTACK_INTEGRATION") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION=1 (needs the .NET 10 SDK)");
        return;
    }
    let s = Stack::new(false);
    // A dev server (no HTTP proxy): `promote --lane` forwards its port byte
    // for byte. devstack's own file server stands in for `ng serve`.
    let web_port = free_port();
    // Something that may run once per machine (a tray app): main tree only.
    let tray_port = free_port();
    let mut toml = std::fs::read_to_string(s.file()).unwrap();
    toml.push_str(&format!(
        "\n[services.web]\nkind = \"devserver\"\nrun = '\"{BIN}\" serve-static src/Site --port {{port}}'\nport = {web_port}\nprepare = {{ run = \"mkdir deps && echo x>>prepared.count\", outputs = [\"deps\"] }}\n"
    ));
    toml.push_str(&format!(
        "\n[services.tray]\nkind = \"tool\"\nsingleton = true\nrun = '\"{BIN}\" serve-static src/Site --port {{port}}'\nport = {tray_port}\n"
    ));
    toml.push_str(
        "\n[commands.tray-cycle]\ndescription = \"t\"\nsteps = [{ restart = \"tray\" }, { start = \"tray\" }]\n",
    );
    std::fs::write(s.file(), toml).unwrap();
    s.cli(&["up"], None); // `broken` fails, the API runs
    assert!(
        wait_for(
            || get_on(web_port, "/").is_some_and(|b| b.contains("static site")),
            Duration::from_secs(30)
        ),
        "the main tree's dev server answers\n{}",
        s.diag()
    );
    // Its fixed port is devstack's, forwarded to an instance port of its
    // own (ADR-0043); a restart keeps the address: a request made while it
    // restarts waits and is answered.
    let web = s.service_view("web");
    assert_eq!(web["proxy"]["port"], web_port, "{web}");
    assert!(
        web["instance_port"]
            .as_u64()
            .is_some_and(|p| p != u64::from(web_port)),
        "{web}"
    );
    let restarting = std::thread::spawn({
        let bin = BIN.to_string();
        let file = s.file();
        let home = s.token_home.path().to_path_buf();
        move || {
            Command::new(bin)
                .args(["restart", "web", "-f"])
                .arg(file)
                .env("LOCALAPPDATA", &home)
                .env("XDG_STATE_HOME", &home)
                .env("DEVSTACK_NO_HUB", "1")
                .output()
                .unwrap()
        }
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        get_on(web_port, "/").is_some_and(|b| b.contains("static site")),
        "answered across the restart\n{}",
        s.diag()
    );
    let out = restarting.join().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(
        s.dir.path().join(".gitignore"),
        // `deps` without a slash: git ignores the link to it too (ADR-0044).
        ".devstack/\nprep.count\nprepared.count\ndeps\n",
    )
    .unwrap();
    // Checkouts as the files are (no CRLF on Windows), so main and worktree hash alike.
    git(s.dir.path(), &["config", "core.autocrlf", "false"]);
    git(s.dir.path(), &["add", "-A"]);
    git(s.dir.path(), &["commit", "-qm", "init"]);
    let wt = s
        .dir
        .path()
        .parent()
        .unwrap()
        .join(format!("wt-{}", s.port));
    git(
        s.dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "lane-test",
            wt.to_str().unwrap(),
        ],
    );
    let wt_cli = |args: &[&str]| {
        let out = Command::new(BIN)
            .args(args)
            .arg("-f")
            .arg(wt.join("devstack.toml"))
            .env("LOCALAPPDATA", s.token_home.path())
            .env("XDG_STATE_HOME", s.token_home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    let lane = format!("wt-{}", s.port);

    // 1. Every worktree is a lane at once, not started.
    let list = s.ok(&["lane", "list"]);
    let row = list
        .lines()
        .find(|l| l.starts_with(&lane))
        .unwrap_or_else(|| panic!("the worktree is a lane: {list}"));
    assert!(
        row.contains("lane-test") && row.contains("stopped"),
        "{list}"
    );
    // A worktree without a stack file of its own runs with the main tree's,
    // and says so (ADR-0055).
    let main_file = || {
        s.daemon_get("/v1/lanes")
            .as_array()
            .and_then(|a| a.iter().find(|l| l["name"] == lane.as_str()).cloned())
            .is_some_and(|l| l["main_stack_file"] == true)
    };
    assert!(!main_file(), "its branch has one");
    let (own, aside) = (wt.join("devstack.toml"), wt.join("devstack.toml.aside"));
    std::fs::rename(&own, &aside).unwrap();
    assert!(main_file(), "without its own");
    std::fs::rename(&aside, &own).unwrap();
    assert!(!main_file(), "its own again");

    // A start on a node that failed (there is no pool here) is said with
    // the lane until it is stopped, or started another way.
    let failed = || {
        s.daemon_get("/v1/lanes")
            .as_array()
            .and_then(|a| a.iter().find(|l| l["name"] == lane.as_str()).cloned())
            .is_some_and(|l| l["moving"]["error"].is_string())
    };
    let on = wt_cli(&["up", "--on", "nowhere"]);
    assert!(failed(), "{on}");
    wt_cli(&["lane", "stop", &lane]);
    assert!(!failed(), "gone once the lane is stopped");
    let on = wt_cli(&["up", "--on", "nowhere"]);
    assert!(failed(), "{on}");

    // 2. `up` in the worktree starts it: on its own ports, no workers.
    std::fs::write(wt.join("src/Site/index.html"), "<p>lane site</p>").unwrap();
    let up = wt_cli(&["up"]);
    assert!(up.contains(&format!("lane `{lane}`")), "{up}");
    assert!(!failed(), "gone once the lane started here");
    // Its ports are moved by 100 per lane number; a taken range is skipped.
    let list = s.ok(&["lane", "list"]);
    let offset: u16 = list
        .lines()
        .find(|l| l.starts_with(&lane))
        .and_then(|l| l.split_whitespace().nth(2))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("offset in {list}"));
    assert_eq!(offset % 100, 0, "{list}");
    let lane_port = s.port + offset;
    assert!(
        wait_for(
            || get_on(lane_port, "/health").is_some(),
            Duration::from_secs(120)
        ),
        "the lane's api answers on {lane_port}: {:?}\n{up}\n{}\nlane status:\n{}",
        ureq::get(&format!("http://127.0.0.1:{lane_port}/health"))
            .call()
            .map(|r| r.status()),
        s.diag(),
        wt_cli(&["status"])
    );
    let lane_info =
        || -> Value { serde_json::from_str(&get_on(lane_port, "/info").unwrap()).unwrap() };
    assert_eq!(
        lane_info()["workers"],
        false,
        "a lane without the main slot runs no workers"
    );
    assert_eq!(s.info()["workers"], true, "main keeps its workers");
    let status = wt_cli(&["status"]);
    assert!(
        status.contains("api") && status.contains(&lane_port.to_string()),
        "status of the lane: {status}"
    );
    assert!(
        wait_for(
            || get_on(web_port + offset, "/").is_some_and(|b| b.contains("lane site")),
            Duration::from_secs(30)
        ),
        "the lane's dev server answers on its own port"
    );

    // The lane's API takes requests for one service (a path parameter of
    // its own under /v1/lanes/<lane>/v1/...), and a `singleton = true` service
    // runs in the main tree only: there it answers, in the lane it is refused.
    // `devstack env` in the worktree shows what the lane gets, not the main tree.
    let env = wt_cli(&["env", "api"]);
    assert!(
        env.lines()
            .any(|l| l.starts_with("Jobs__Enabled") && l.contains("= false")),
        "the lane's environment: {env}"
    );
    let logs = wt_cli(&["logs", "api"]);
    assert!(!logs.contains("path arguments"), "{logs}");
    assert!(
        get_on(tray_port, "/").is_some(),
        "the main tree runs the tray"
    );
    let refused = wt_cli(&["start", "tray"]);
    assert!(refused.contains("main working tree only"), "{refused}");
    // A command step on it is skipped in the lane, with a line in the
    // run's log, and the command does not fail for it (#222).
    let run = wt_cli(&["run", "tray-cycle"]);
    assert!(
        run.contains("--- skipped") && run.contains("--- done") && !run.contains("failed"),
        "{run}"
    );
    // Asked of the lane, not of a port: another of its processes (a dev
    // server behind its forward, ADR-0043) may hold `tray_port + offset`
    // by chance and serve the same page.
    let lane_view = s.daemon_get(&format!("/v1/lanes/{lane}/v1/stack"));
    let tray = lane_view["services"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["name"] == "tray")
        .cloned()
        .unwrap_or(Value::Null);
    assert!(
        tray.is_null() || tray["status"]["state"] == "stopped",
        "no tray in the lane: {tray}"
    );
    // The main working tree answers as the lane `main` too (ADR-0080).
    let tray_of = |view: Value| {
        view["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["name"] == "tray")
            .map(|v| v["status"]["state"].clone())
    };
    let as_main = tray_of(s.daemon_get("/v1/lanes/main/v1/stack"));
    assert_eq!(as_main, tray_of(s.daemon_get("/v1/stack")));
    assert!(
        as_main.is_some_and(|st| st != "stopped"),
        "the tray runs in main"
    );
    // Every port the stack holds here, its lane's too (ADR-0082): the main
    // tree's fixed ports and the lane's, moved by its offset, each with what
    // listens on it (the HTTP proxy, a dev server's front).
    let ports = s.daemon_get("/v1/ports");
    let fixed = |ports: &Value, lane: &str, port: u16, holder: &str, via: &str| {
        ports["ports"].as_array().is_some_and(|a| {
            a.iter().any(|e| {
                e["lane"] == lane
                    && e["port"] == port
                    && e["holder"] == holder
                    && e["kind"] == "fixed"
                    && e["via"] == via
                    && e["listening"] == true
            })
        })
    };
    assert!(fixed(&ports, "main", s.port, "api", "proxy"), "{ports}");
    assert!(fixed(&ports, "main", web_port, "web", "forward"), "{ports}");
    assert!(fixed(&ports, &lane, lane_port, "api", "proxy"), "{ports}");
    assert!(
        fixed(&ports, &lane, web_port + offset, "web", "forward"),
        "{ports}"
    );
    // A lane's own `/v1/ports` is its entries only.
    let own = s.daemon_get(&format!("/v1/lanes/{lane}/v1/ports"));
    assert!(fixed(&own, &lane, lane_port, "api", "proxy"), "{own}");
    assert!(
        own["ports"]
            .as_array()
            .is_some_and(|a| a.iter().all(|e| e["lane"] == lane.as_str())),
        "{own}"
    );

    // 3. An edit in the worktree reaches the lane only.
    let main_build = s.info()["build"].as_str().unwrap().to_string();
    let lane_build = lane_info()["build"].as_str().unwrap().to_string();
    assert_eq!(
        lane_build, main_build,
        "same sources, same build id: the lane started from the main tree's artifact"
    );
    let program = wt.join("src/Api/Program.cs");
    let source = std::fs::read_to_string(&program).unwrap();
    std::fs::write(&program, format!("{source}\n// lane edit\n")).unwrap();
    assert!(
        wait_for(
            || lane_info()["build"].as_str() != Some(lane_build.as_str()),
            Duration::from_secs(120)
        ),
        "the lane built the edit\n{}",
        s.diag()
    );
    assert_eq!(s.info()["build"], main_build.as_str(), "main is untouched");
    // A warm restart of the lane: its services restart from the artifact
    // there is, in place; the main tree is not touched.
    let lane_build = lane_info()["build"].as_str().unwrap().to_string();
    assert_eq!(
        s.daemon_post(&format!("/v1/lanes/{lane}/restart")),
        200,
        "{}",
        s.diag()
    );
    assert_eq!(lane_info()["build"], lane_build.as_str(), "the same build");
    assert_eq!(s.info()["build"], main_build.as_str(), "main is untouched");

    // 4. promote --lane: the main ports answer from the lane, the dev server's
    //    through a TCP forward, and the workers move with them. The static
    //    site was stopped in the main tree: it stays stopped when the main
    //    slot comes back.
    s.ok(&["stop", "site"]);
    let lane_build = lane_info()["build"].as_str().unwrap().to_string();
    // A service the lane does not run moves too: its main port answers once
    // it runs there (seen refused for one stopped service).
    wt_cli(&["stop", "site"]);
    s.ok(&["promote", "--lane", &lane]);
    assert!(
        wait_for(
            || s.api("/info").is_some_and(|i| i.contains(&lane_build)),
            Duration::from_secs(60)
        ),
        "the main port serves the lane's build"
    );
    assert!(
        wait_for(
            || get_on(web_port, "/").is_some_and(|b| b.contains("lane site")),
            Duration::from_secs(30)
        ),
        "the dev server's main port forwards to the lane\n{}",
        s.diag()
    );
    // Who did it is on record (ADR-0067): `status` says it, and the
    // journal has both changes with their client.
    let status = s.ok(&["status"]);
    assert!(
        status.contains(&format!(
            "main ports: served by lane `{lane}`, set in the cli"
        )),
        "{status}"
    );
    assert!(status.contains("last `stop` via cli"), "{status}");
    let journal = s.ok(&["journal"]);
    assert!(
        journal
            .lines()
            .any(|l| l.contains(" cli ") && l.contains(&format!("/v1/lanes/{lane}/main"))),
        "{journal}"
    );
    assert!(
        wait_for(|| lane_info()["workers"] == true, Duration::from_secs(60)),
        "the lane runs the workers now"
    );
    // `down` in the main tree stops the main tree only: the lane that serves
    // the main ports keeps them, and the daemon it lives in stays (ADR-0024).
    let daemon = s.daemon_pid();
    let out = s.ok(&["down"]);
    assert!(
        out.contains("lanes keep running") && out.contains(&lane),
        "{out}"
    );
    assert!(
        s.api("/info").is_some_and(|i| i.contains(&lane_build)),
        "the main port still serves the lane\n{}",
        s.diag()
    );
    assert!(
        get_on(web_port, "/").is_some_and(|b| b.contains("lane site")),
        "the dev server's forward stays"
    );
    assert_eq!(s.daemon_pid(), daemon, "the daemon stays");
    s.ok(&["promote", "--lane", "main"]);
    assert!(
        wait_for(
            || s.api("/info").is_some_and(|i| i.contains(&main_build)),
            Duration::from_secs(120)
        ),
        "the main tree serves again\n{}",
        s.diag()
    );
    assert!(
        wait_for(
            || get_on(web_port, "/").is_some_and(|b| b.contains("static site")),
            Duration::from_secs(30)
        ),
        "the main tree's dev server runs on its port again\n{}",
        s.diag()
    );
    assert!(wait_for(
        || s.info()["workers"] == true,
        Duration::from_secs(60)
    ));
    assert_eq!(lane_info()["workers"], false);
    assert!(
        get_on(s.site_port, "/").is_none(),
        "what was stopped before stays stopped\n{}",
        s.ok(&["status"])
    );
    // `down` and `up` in the main tree leave a running lane alone, and what
    // serves it from the main tree (`tray`, `singleton = true`) runs on.
    let out = s.ok(&["down"]);
    assert!(out.contains("lanes keep running"), "{out}");
    assert!(out.contains("tray that serve them"), "{out}");
    assert!(
        wait_for(|| s.api("/health").is_none(), Duration::from_secs(30)),
        "the main tree stopped"
    );
    assert!(
        get_on(tray_port, "/").is_some(),
        "the lanes' `tray` runs on\n{}",
        s.diag()
    );
    let lane_instance = lane_info()["instance"].clone();
    s.cli(&["up"], None); // `broken` fails, the rest runs
    assert!(
        wait_for(|| s.api("/health").is_some(), Duration::from_secs(120)),
        "the main tree runs again\n{}",
        s.diag()
    );
    assert_eq!(s.daemon_pid(), daemon, "in the same daemon");
    assert_eq!(
        lane_info()["instance"],
        lane_instance,
        "the lane ran on, untouched"
    );

    // A restart of the stack carries the lane over (ADR-0052): the next
    // daemon starts it again, from the artifact it ran, without `up` in its
    // worktree.
    let lane_build = lane_info()["build"].as_str().unwrap().to_string();
    assert_eq!(s.daemon_post("/v1/shutdown?restart=true"), 202);
    let state = s.dir.path().join(".devstack");
    assert!(
        wait_for(
            || !state.join("daemon.json").exists(),
            Duration::from_secs(120)
        ),
        "the daemon stopped for the restart\n{}",
        s.daemon_log()
    );
    s.cli(&["up"], None); // `broken` fails, the rest runs
    assert!(
        wait_for(
            || get_on(lane_port, "/info").is_some_and(|i| i.contains(&lane_build)),
            Duration::from_secs(180)
        ),
        "the lane runs again in the next daemon, from its build\n{}",
        s.diag()
    );
    assert_ne!(s.daemon_pid(), daemon, "a new daemon");
    // Its process, not its pid: Windows may give the new one the old pid.
    assert_ne!(
        lane_info()["instance"],
        lane_instance,
        "the lane started again"
    );
    // Logged once the lane's `up` is through, which waits for every service;
    // its api answers before that.
    assert!(
        wait_for(
            || s.daemon_log().contains("\"lane_carried\""),
            Duration::from_secs(60)
        ),
        "{}",
        s.daemon_log()
    );
    assert!(
        !state.join("restart.json").exists(),
        "the word is read once"
    );

    // 5. The lane runs from a copy of its worktree: `prepare` ran there, an
    //    edit reaches its dev server within moments, and nothing runs in the
    //    worktree, so git removes it while the lane runs; the lane goes with it.
    let copy = s
        .dir
        .path()
        .join(".devstack")
        .join(format!("lane-{lane}"))
        .join("lanes/main/src");
    assert!(
        copy.join("prepared.count").is_file(),
        "prepare ran in the lane's copy"
    );
    assert!(
        !wt.join("prepared.count").exists(),
        "and never in the worktree"
    );
    std::fs::write(wt.join("src/Site/index.html"), "<p>lane site 2</p>").unwrap();
    assert!(
        wait_for(
            || get_on(web_port + offset, "/").is_some_and(|b| b.contains("lane site 2")),
            Duration::from_secs(15)
        ),
        "the copy follows the worktree"
    );
    git(&wt, &["add", "-A"]);
    git(&wt, &["commit", "-qm", "lane edit"]);
    git(s.dir.path(), &["worktree", "remove", wt.to_str().unwrap()]);
    assert!(!wt.exists(), "git removed the worktree of a running lane");
    assert!(
        wait_for(
            || get_on(lane_port, "/health").is_none() && get_on(web_port + offset, "/").is_none(),
            Duration::from_secs(15)
        ),
        "the lane stopped with its worktree\n{}",
        s.diag()
    );
    // Its services stop first; it leaves the list once its containers are
    // gone too, which takes a moment longer.
    assert!(
        wait_for(
            || !s.ok(&["lane", "list"]).contains(&lane),
            Duration::from_secs(30)
        ),
        "the lane is forgotten with its worktree\n{}",
        s.diag()
    );
    assert!(s.api("/health").is_some(), "main still runs");

    // 6. A worktree added with git is a lane at once: the daemon notices it
    //    without being asked.
    let extra_name = format!("extra-{}", s.port);
    let extra = s.dir.path().parent().unwrap().join(&extra_name);
    git(
        s.dir.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "extra",
            extra.to_str().unwrap(),
        ],
    );
    let log = s.dir.path().join(".devstack").join("daemon.log");
    assert!(
        wait_for(
            || std::fs::read_to_string(&log).is_ok_and(|t| t
                .lines()
                .any(|l| l.contains("lane_found") && l.contains(&extra_name))),
            Duration::from_secs(10)
        ),
        "the new worktree is found without a request"
    );
    assert!(s.ok(&["lane", "list"]).contains(&extra_name));

    // 7. The main tree names its lanes, and starts and stops one without
    //    going to its worktree (#103).
    let status = s.ok(&["status"]);
    assert!(
        status.contains("lanes: 1 worktree(s), 0 started"),
        "{status}"
    );
    // This lane links what `prepare` made (ADR-0044); the one of step 5 does
    // not: its worktree is removed while it runs, which a link gets in the
    // way of.
    let file = extra.join("devstack.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    let toml = toml.replace(
        "outputs = [\"deps\"] }",
        "outputs = [\"deps\"], link = [\"deps\"] }",
    );
    assert!(toml.contains("link = [\"deps\"]"), "{toml}");
    std::fs::write(&file, toml).unwrap();
    let out = s.cli(&["lane", "start", &extra_name], None); // `broken` fails, the rest runs
    let started = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        started.contains(&format!("lane `{extra_name}` started")),
        "{started}"
    );
    let row = |name: &str| {
        s.ok(&["lane", "list"])
            .lines()
            .find(|l| l.starts_with(name))
            .unwrap_or_default()
            .to_string()
    };
    assert!(
        !row(&extra_name).contains("stopped"),
        "{}",
        row(&extra_name)
    );
    assert!(
        s.ok(&["status"])
            .contains(&format!("1 started ({extra_name})"))
    );
    // What `prepare` made is linked into the worktree while the lane runs,
    // for its git hooks (ADR-0044); `lane stop` takes the link, not the copy's.
    let linked = extra.join("deps");
    let is_link = || std::fs::symlink_metadata(&linked).is_ok_and(|m| m.file_type().is_symlink());
    assert!(
        wait_for(is_link, Duration::from_secs(30)),
        "prepare's directory is linked into the worktree\n{}",
        s.diag()
    );
    // It came from the store, which the lane of step 5 filled with the same
    // inputs (ADR-0062): `prepare` did not run in this lane's copy.
    let extra_src = s
        .dir
        .path()
        .join(".devstack")
        .join(format!("lane-{extra_name}"))
        .join("lanes/main/src");
    assert!(extra_src.join("deps").is_dir(), "{}", s.diag());
    assert!(
        !extra_src.join("prepared.count").exists(),
        "prepare ran although the store had its outputs\n{}",
        s.diag()
    );
    assert!(
        std::fs::read_to_string(&log).is_ok_and(|t| t
            .lines()
            .any(|l| l.contains("prepare_store_hit") && l.contains(&extra_name))),
        "the hit is logged\n{}",
        s.diag()
    );
    s.ok(&["lane", "stop", &extra_name]);
    assert!(row(&extra_name).contains("stopped"), "{}", row(&extra_name));
    assert!(
        std::fs::symlink_metadata(&linked).is_err(),
        "the link goes with the lane"
    );
    let extra_copy = s
        .dir
        .path()
        .join(".devstack")
        .join(format!("lane-{extra_name}"))
        .join("lanes/main/src/deps");
    assert!(extra_copy.is_dir(), "the copy keeps what prepare made");

    // 8. A profile from the lane's own stack file (ADR-0041): its branch adds
    //    one; it says what starts, and `--run` runs its command in the lane.
    let file = extra.join("devstack.toml");
    let mut toml = std::fs::read_to_string(&file).unwrap();
    toml.push_str("\n[profiles.quick]\nautostart = [\"prep\", \"api\"]\ncommand = \"ping\"\n");
    std::fs::write(&file, toml).unwrap();
    let out = s.ok(&["lane", "start", &extra_name, "--profile", "quick", "--run"]);
    assert!(out.contains("running `ping`"), "{out}");
    assert!(
        s.ok(&["lane", "list"])
            .contains("runs with the profile `quick`"),
        "{}",
        s.ok(&["lane", "list"])
    );
    s.ok(&["lane", "stop", &extra_name]);
    assert!(
        !s.ok(&["lane", "list"]).contains("profile `quick`"),
        "a profile holds while the lane runs"
    );

    s.ok(&["down", "--all"]);
    for dir in [&wt, &extra] {
        let _ = Command::new("git")
            .args(["worktree", "remove", "--force"])
            .arg(dir)
            .current_dir(s.dir.path())
            .status();
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// `docker compose -p <project> ps` as (service, name, published host ports).
fn compose_ps(project: &str) -> Vec<(String, String, Vec<u16>)> {
    let out = Command::new("docker")
        .args(["compose", "-p", project, "ps", "--all", "--format", "json"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| l.trim_start().starts_with('{'))
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .map(|c| {
            let ports = c["Publishers"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p["PublishedPort"].as_u64())
                .filter(|p| *p != 0)
                .map(|p| p as u16)
                .collect();
            (
                c["Service"].as_str().unwrap_or("").to_string(),
                c["Name"].as_str().unwrap_or("").to_string(),
                ports,
            )
        })
        .collect()
}

fn started_at(container: &str) -> String {
    let out = Command::new("docker")
        .args(["inspect", "-f", "{{.State.StartedAt}}", container])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// ADR-0030: a lane runs its own Compose project, its host ports moved like
/// its services', without the fixed container names of the main tree; a
/// `shared` service is the main tree's. Restarting a container of the main
/// tree leaves the lane's alone; `lane stop` and removing the worktree take
/// the lane's containers away.
#[test]
#[ignore = "needs the .NET 10 SDK and Docker: DEVSTACK_INTEGRATION_COMPOSE=1, --include-ignored"]
fn a_lane_has_its_own_containers() {
    if !enabled("DEVSTACK_INTEGRATION_COMPOSE") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION_COMPOSE=1 (needs the .NET 10 SDK and Docker)");
        return;
    }
    let s = Stack::new(true);
    let project = s.project.clone().unwrap();
    // A fixed host port and a fixed container name, as deployment files have them.
    let db_port = free_port();
    let main_db = format!("it-db-{db_port}");
    let ov = s.dir.path().join("dev/compose.dev.yml");
    let text = std::fs::read_to_string(&ov).unwrap().replace(
        "  db:\n    ports: [\"127.0.0.1::5432\"]",
        &format!("  db:\n    container_name: {main_db}\n    ports: [\"127.0.0.1:{db_port}:5432\"]"),
    );
    assert!(text.contains(&main_db), "overlay changed: {text}");
    std::fs::write(&ov, text).unwrap();
    let toml = std::fs::read_to_string(s.file()).unwrap().replace(
        "services = [\"db\", \"cache\"]\n",
        "services = [\"db\", \"cache\"]\nshared = [\"cache\"]\n",
    );
    // A command that reaches the tree's own containers (#222).
    let toml = toml
        + r#"
[commands.project]
description = "the tree's Compose project"
steps = [
  { exec = "docker compose -p {compose.app.project} exec -T db true" },
  { exec = "echo project={compose.app.project}" },
]
"#;
    std::fs::write(s.file(), toml).unwrap();
    s.cli(&["up"], None); // `broken` fails, the rest runs

    let git = |dir: &Path, args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(
        s.dir.path().join(".gitignore"),
        ".devstack/\nprep.count\nbin/\nobj/\n",
    )
    .unwrap();
    git(s.dir.path(), &["config", "core.autocrlf", "false"]);
    git(s.dir.path(), &["add", "-A"]);
    git(s.dir.path(), &["commit", "-qm", "init"]);
    let wt = s
        .dir
        .path()
        .parent()
        .unwrap()
        .join(format!("wt-{}", s.port));
    git(
        s.dir.path(),
        &["worktree", "add", "-q", "-b", "iso", wt.to_str().unwrap()],
    );
    let lane = format!("wt-{}", s.port);
    let lane_project = format!("{project}-{lane}");
    let up = Command::new(BIN)
        .args(["up", "-f"])
        .arg(wt.join("devstack.toml"))
        .env("LOCALAPPDATA", s.token_home.path())
        .env("XDG_STATE_HOME", s.token_home.path())
        .env("DEVSTACK_NO_HUB", "1")
        .output()
        .unwrap();
    let up = format!(
        "{}{}",
        String::from_utf8_lossy(&up.stdout),
        String::from_utf8_lossy(&up.stderr)
    );
    let offset: u16 = s
        .ok(&["lane", "list"])
        .lines()
        .find(|l| l.starts_with(&lane))
        .and_then(|l| l.split_whitespace().nth(2))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("lane offset\n{up}"));

    // Its own db, on the moved port, under a name of its own; no cache of its own.
    let ours = compose_ps(&lane_project);
    let db = ours
        .iter()
        .find(|c| c.0 == "db")
        .unwrap_or_else(|| panic!("the lane runs its own db: {ours:?}\n{up}"));
    assert_eq!(db.2, vec![db_port + offset], "{ours:?}");
    assert_ne!(db.1, main_db, "no fixed container name in a lane");
    assert!(
        !ours.iter().any(|c| c.0 == "cache"),
        "cache is shared: {ours:?}"
    );
    // `devstack env` in the worktree: the lane's db, on its moved port.
    let env = Command::new(BIN)
        .args(["env", "api", "-f"])
        .arg(wt.join("devstack.toml"))
        .env("LOCALAPPDATA", s.token_home.path())
        .env("XDG_STATE_HOME", s.token_home.path())
        .output()
        .unwrap();
    let env = format!(
        "{}{}",
        String::from_utf8_lossy(&env.stdout),
        String::from_utf8_lossy(&env.stderr)
    );
    assert!(
        env.contains(&format!("127.0.0.1:{}", db_port + offset))
            && !env.contains(&format!("127.0.0.1:{db_port};")),
        "the lane's db in its environment: {env}"
    );
    let main = compose_ps(&project);
    assert!(
        main.iter().any(|c| c.1 == main_db && c.2 == vec![db_port]),
        "{main:?}"
    );
    // `{compose.app.project}` is the tree's own project: a command's
    // `docker compose -p` reaches the lane's containers in the lane.
    let run = |file: &Path| {
        let out = Command::new(BIN)
            .args(["run", "project", "-f"])
            .arg(file)
            .env("LOCALAPPDATA", s.token_home.path())
            .env("XDG_STATE_HOME", s.token_home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap();
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    };
    let in_lane = run(&wt.join("devstack.toml"));
    assert!(
        in_lane.contains(&format!("project={lane_project}")) && in_lane.contains("--- done"),
        "{in_lane}"
    );
    let in_main = run(&s.file());
    assert!(
        in_main
            .lines()
            .any(|l| l.trim_end() == format!("project={project}")),
        "{in_main}"
    );

    // Restarting the main tree's db does not touch the lane's.
    let before = started_at(&db.1);
    let st = Command::new("docker")
        .args(["restart", &main_db])
        .output()
        .unwrap();
    assert!(st.status.success());
    assert_eq!(started_at(&db.1), before, "the lane's db was restarted too");

    // A lane that runs is not reset (ADR-0038).
    let refused = s.cli(&["lane", "reset", &lane], None);
    assert!(!refused.status.success(), "reset while it runs");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("lane stop"));

    // `down` in the main tree takes its own containers but the `shared`
    // cache the lane uses (ADR-0068); the lane's are its own.
    let down = s.ok(&["down"]);
    assert!(
        down.contains("lanes keep running") && down.contains("app.cache"),
        "{down}"
    );
    let main = compose_ps(&project);
    assert!(
        main.iter().all(|c| c.0 == "cache") && main.iter().any(|c| c.0 == "cache"),
        "only the shared cache stays: {main:?}"
    );
    assert!(
        compose_ps(&lane_project).iter().any(|c| c.0 == "db"),
        "the lane's db runs on"
    );

    // `lane stop` gives the containers back; a removed worktree takes the rest.
    s.ok(&["lane", "stop", &lane]);
    assert!(
        compose_ps(&lane_project).is_empty(),
        "containers after lane stop"
    );
    // Stopped, it is reset: it starts fresh next time. Nothing is left
    // behind by a lane whose worktree is gone.
    let reset = s.ok(&["lane", "reset", &lane]);
    assert!(reset.contains("starts fresh"), "{reset}");
    let prune = s.ok(&["lane", "prune", "--dry-run"]);
    assert!(prune.contains("nothing to prune"), "{prune}");
    git(
        s.dir.path(),
        &["worktree", "remove", "--force", wt.to_str().unwrap()],
    );
    assert!(
        wait_for(
            || !s.ok(&["lane", "list"]).contains(&lane),
            Duration::from_secs(15)
        ),
        "lane gone with its worktree"
    );
    assert!(compose_ps(&lane_project).is_empty());
    let _ = Command::new("docker")
        .args(["compose", "-p", &lane_project, "down", "--volumes"])
        .output();
}

/// ADR-0057: a port the container announces is published 1:1, and a lane
/// moves it inside the container too. Compose is told the number in
/// `DEVSTACK_PORT_<SERVICE>_<PORT>`: the server listens on the files' port
/// in the main tree and on the moved one in a lane, where it is reached;
/// devstack calls it by the files' number in both, and a command's `exec`
/// step gets the variable. Docker only (no .NET).
#[test]
#[ignore = "needs Docker: DEVSTACK_INTEGRATION_COMPOSE=1, --include-ignored"]
fn an_announced_port_moves_inside_a_lanes_container() {
    if !enabled("DEVSTACK_INTEGRATION_COMPOSE") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION_COMPOSE=1 (needs Docker)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = free_port();
    let project = format!("devstack-it-rtc-{}-{p}", std::process::id());
    let var = format!("DEVSTACK_PORT_MEDIA_{p}");
    // The server listens on, and says, the port it is told; `ports` is
    // literal, 1:1 (Docker publishes it on loopback only).
    std::fs::write(
        dir.path().join("compose.yml"),
        format!(
            r#"services:
  media:
    image: busybox:1.36
    environment:
      PORT: ${{{var}:-{p}}}
    command: ["sh", "-c", "mkdir -p /www && echo announces-$$PORT > /www/index.html && exec httpd -f -p $$PORT -h /www"]
    ports: ["127.0.0.1:{p}:{p}"]
"#
        ),
    )
    .unwrap();
    let echo = if cfg!(windows) {
        format!("echo port={{compose.app.media.{p}.port}} var=%{var}%")
    } else {
        format!("echo port={{compose.app.media.{p}.port}} var=${var}")
    };
    std::fs::write(
        dir.path().join("devstack.toml"),
        format!(
            r#"version = 1
[stack]
name = "rtc"
[compose.app]
project = "{project}"
files = ["compose.yml"]
services = ["media"]
announced_ports = ["media:{p}"]
[commands.port]
description = "the announced port"
steps = [{{ exec = "{echo}" }}]
"#
        ),
    )
    .unwrap();
    std::fs::write(dir.path().join(".gitignore"), ".devstack/\n").unwrap();
    let cli = |file: &Path, args: &[&str]| {
        let out = Command::new(BIN)
            .args(args)
            .arg("-f")
            .arg(file)
            .env("LOCALAPPDATA", home.path())
            .env("XDG_STATE_HOME", home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    // What the server answers on a port of this machine.
    let says = |port: u16| -> String {
        use std::io::{Read, Write};
        let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
            return String::new();
        };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n");
        let mut body = String::new();
        let _ = s.read_to_string(&mut body);
        body
    };
    let main_file = dir.path().join("devstack.toml");
    let wt = dir.path().parent().unwrap().join(format!("wt-rtc-{p}"));
    let lane = format!("wt-rtc-{p}");
    let lane_project = format!("{project}-{lane}");
    let lane_file = wt.join("devstack.toml");
    // Whatever happens: the daemon, the containers and the worktree go.
    struct Cleanup<'a>(&'a dyn Fn());
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let clean = || {
        let _ = cli(&main_file, &["down", "--all"]);
        for pr in [&project, &lane_project] {
            let _ = Command::new("docker")
                .args(["compose", "-p", pr, "down", "--volumes"])
                .output();
        }
        let _ = Command::new("git")
            .args(["worktree", "remove", "--force", wt.to_str().unwrap()])
            .current_dir(dir.path())
            .output();
    };
    let _cleanup = Cleanup(&clean);

    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["add", "-A"]);
    git(&["commit", "-qm", "init"]);
    let (ok, up) = cli(&main_file, &["up"]);
    assert!(ok, "{up}");
    // The main tree: the files' port, inside and out.
    let main_says = format!("announces-{p}");
    assert!(
        wait_for(|| says(p).contains(&main_says), Duration::from_secs(30)),
        "the main tree's server on {p}: {:?}",
        says(p)
    );
    let (_, run) = cli(&main_file, &["run", "port"]);
    assert!(
        run.lines()
            .any(|l| l.trim_end() == format!("port={p} var={p}")),
        "{run}"
    );

    git(&["worktree", "add", "-q", "-b", "rtc", wt.to_str().unwrap()]);
    let (ok, up) = cli(&lane_file, &["up"]);
    let (_, list) = cli(&main_file, &["lane", "list"]);
    let offset: u16 = list
        .lines()
        .find(|l| l.starts_with(&lane))
        .and_then(|l| l.split_whitespace().nth(2))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("lane offset\n{list}\n{up}"));
    assert!(ok, "{up}");
    let moved = p + offset;
    // The lane's server listens on, and says, the moved port; the main
    // tree's still answers on its own.
    let lane_says = format!("announces-{moved}");
    assert!(
        wait_for(|| says(moved).contains(&lane_says), Duration::from_secs(30)),
        "the lane's server on {moved}: {:?}\n{up}",
        says(moved)
    );
    assert!(says(p).contains(&main_says), "{:?}", says(p));
    let ours = compose_ps(&lane_project);
    assert!(
        ours.iter().any(|c| c.0 == "media" && c.2 == vec![moved]),
        "{ours:?}"
    );
    // devstack calls it by the files' number, once the lane's daemon read
    // its containers; an `exec` step gets the lane's value.
    let shown = format!("{p}->127.0.0.1:{moved}");
    assert!(
        wait_for(
            || cli(&lane_file, &["status"]).1.contains(&shown),
            Duration::from_secs(30)
        ),
        "{}",
        cli(&lane_file, &["status"]).1
    );
    let (_, run) = cli(&lane_file, &["run", "port"]);
    assert!(
        run.lines()
            .any(|l| l.trim_end() == format!("port={moved} var={moved}")),
        "{run}"
    );
    let (ok, stop) = cli(&main_file, &["lane", "stop", &lane]);
    assert!(ok, "{stop}");
    assert!(compose_ps(&lane_project).is_empty(), "after lane stop");
}

/// A profile's `skip` (ADR-0058): the containers it leaves out do not start
/// with the tree, one an earlier start left running is stopped, and each
/// still starts on demand. Docker only (no .NET).
#[test]
#[ignore = "needs Docker: DEVSTACK_INTEGRATION_COMPOSE=1, --include-ignored"]
fn a_profile_leaves_out_containers() {
    if !enabled("DEVSTACK_INTEGRATION_COMPOSE") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION_COMPOSE=1 (needs Docker)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let id = format!("{}-{}", std::process::id(), free_port());
    let (app, heavy) = (
        format!("devstack-it-skip-app-{id}"),
        format!("devstack-it-skip-heavy-{id}"),
    );
    let sleeper = "    image: busybox:1.36\n    command: [\"sleep\", \"600\"]\n    init: true\n";
    std::fs::write(
        dir.path().join("app.yml"),
        format!("services:\n  db:\n{sleeper}  scanner:\n{sleeper}"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("heavy.yml"),
        format!("services:\n  engine:\n{sleeper}"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("devstack.toml"),
        format!(
            r#"version = 1
[stack]
name = "skip"
[compose.app]
project = "{app}"
files = ["app.yml"]
services = ["db", "scanner"]
[compose.heavy]
project = "{heavy}"
files = ["heavy.yml"]
services = ["engine"]
[profiles.lite]
skip = ["compose.heavy", "compose.app.scanner"]
"#
        ),
    )
    .unwrap();
    std::fs::write(dir.path().join(".gitignore"), ".devstack/\n").unwrap();
    let file = dir.path().join("devstack.toml");
    let cli = |args: &[&str]| {
        let out = Command::new(BIN)
            .args(args)
            .arg("-f")
            .arg(&file)
            .env("LOCALAPPDATA", home.path())
            .env("XDG_STATE_HOME", home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };
    // The services of `project` that run now.
    let running = |project: &str| -> Vec<String> {
        let out = Command::new("docker")
            .args([
                "compose",
                "-p",
                project,
                "ps",
                "--services",
                "--status",
                "running",
            ])
            .output()
            .unwrap();
        let mut s: Vec<String> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        s.sort();
        s
    };
    struct Cleanup<'a>(&'a dyn Fn());
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let clean = || {
        let _ = cli(&["down"]);
        for p in [&app, &heavy] {
            let _ = Command::new("docker")
                .args(["compose", "-p", p, "down", "--volumes", "--timeout", "1"])
                .output();
        }
    };
    let _cleanup = Cleanup(&clean);
    let ok = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success();
    assert!(ok, "git init");

    // Without the profile everything runs; `down --keep-infra` leaves the
    // containers.
    let (ok, up) = cli(&["up"]);
    assert!(ok, "{up}");
    // `up` answers before the containers run when no service waits for them.
    assert!(
        wait_for(
            || running(&app) == ["db", "scanner"] && running(&heavy) == ["engine"],
            Duration::from_secs(60)
        ),
        "{:?} {:?}",
        running(&app),
        running(&heavy)
    );
    let (ok, down) = cli(&["down", "--keep-infra"]);
    assert!(ok, "{down}");
    assert_eq!(
        running(&heavy),
        ["engine"],
        "`down --keep-infra` keeps the containers"
    );

    // With it, what it leaves out goes, and the rest runs.
    let (ok, up) = cli(&["up", "--profile", "lite"]);
    assert!(ok, "{up}");
    assert!(
        wait_for(
            || running(&app) == ["db"] && running(&heavy).is_empty(),
            Duration::from_secs(60)
        ),
        "{:?} {:?}",
        running(&app),
        running(&heavy)
    );

    // On demand it starts all the same.
    let (ok, start) = cli(&["start", "compose.app.scanner"]);
    assert!(ok, "{start}");
    assert!(
        wait_for(
            || running(&app) == ["db", "scanner"],
            Duration::from_secs(30)
        ),
        "{:?}",
        running(&app)
    );
}

/// ADR-0082: a stack shifted on this machine moves its containers' host
/// ports by the shift, an announced port inside the container too, and
/// keeps its Compose project and container names; `{compose.…port}` and
/// `DEVSTACK_PORT_*` follow. `--shift none` takes it back. Docker only.
#[test]
#[ignore = "needs Docker: DEVSTACK_INTEGRATION_COMPOSE=1, --include-ignored"]
fn a_shifted_stacks_containers_move_with_it() {
    if !enabled("DEVSTACK_INTEGRATION_COMPOSE") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION_COMPOSE=1 (needs Docker)");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = free_port();
    let q = free_port();
    let project = format!("devstack-it-shift-{}-{p}", std::process::id());
    let name = format!("{project}-media");
    let var = format!("DEVSTACK_PORT_MEDIA_{p}");
    // One announced port (1:1, the server says its number) and one plain
    // published port, on a fixed container name.
    std::fs::write(
        dir.path().join("compose.yml"),
        format!(
            r#"services:
  media:
    image: busybox:1.36
    container_name: {name}
    environment:
      PORT: ${{{var}:-{p}}}
    command: ["sh", "-c", "mkdir -p /www && echo announces-$$PORT > /www/index.html && httpd -p 80 -h /www && exec httpd -f -p $$PORT -h /www"]
    ports: ["127.0.0.1:{p}:{p}", "127.0.0.1:{q}:80"]
"#
        ),
    )
    .unwrap();
    let echo = if cfg!(windows) {
        format!(
            "echo port={{compose.app.media.{p}.port}} web={{compose.app.media.80.port}} var=%{var}%"
        )
    } else {
        format!(
            "echo port={{compose.app.media.{p}.port}} web={{compose.app.media.80.port}} var=${var}"
        )
    };
    std::fs::write(
        dir.path().join("devstack.toml"),
        format!(
            r#"version = 1
[stack]
name = "shifted"
[compose.app]
project = "{project}"
files = ["compose.yml"]
services = ["media"]
announced_ports = ["media:{p}"]
[commands.port]
description = "the ports"
steps = [{{ exec = "{echo}" }}]
"#
        ),
    )
    .unwrap();
    let file = dir.path().join("devstack.toml");
    let cli = |args: &[&str]| {
        let out = Command::new(BIN)
            .args(args)
            .arg("-f")
            .arg(&file)
            .env("LOCALAPPDATA", home.path())
            .env("XDG_STATE_HOME", home.path())
            .env("DEVSTACK_NO_HUB", "1")
            .output()
            .unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.success(), text)
    };
    let says = |port: u16| -> String {
        use std::io::{Read, Write};
        let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
            return String::new();
        };
        let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
        let _ = s.write_all(b"GET / HTTP/1.0\r\n\r\n");
        let mut body = String::new();
        let _ = s.read_to_string(&mut body);
        body
    };
    struct Cleanup<'a>(&'a dyn Fn());
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            (self.0)();
        }
    }
    let clean = || {
        let _ = cli(&["down", "--all"]);
        let _ = Command::new("docker")
            .args(["compose", "-p", &project, "down", "--volumes"])
            .output();
    };
    let _cleanup = Cleanup(&clean);

    let (ok, up) = cli(&["up", "--shift", "1000"]);
    assert!(ok, "{up}");
    assert!(up.contains("shifted by 1000"), "{up}");
    let (sp, sq) = (p + 1000, q + 1000);
    let moved = format!("announces-{sp}");
    assert!(
        wait_for(|| says(sp).contains(&moved), Duration::from_secs(30)),
        "the announced port moves inside the container: {:?}\n{up}",
        says(sp)
    );
    assert!(
        says(sq).contains(&moved),
        "the plain port moves: {:?}",
        says(sq)
    );
    assert!(
        says(p).is_empty() && says(q).is_empty(),
        "nothing on the files' ports"
    );
    // Its project and container name stay the main tree's.
    let ps = compose_ps(&project);
    assert!(
        ps.iter()
            .any(|c| c.0 == "media" && c.1 == name && c.2.contains(&sp) && c.2.contains(&sq)),
        "{ps:?}"
    );
    let shown = format!("{p}->127.0.0.1:{sp}");
    assert!(
        wait_for(
            || cli(&["status"]).1.contains(&shown),
            Duration::from_secs(30)
        ),
        "{}",
        cli(&["status"]).1
    );
    assert!(cli(&["status"]).1.contains("shifted +1000"));
    let (_, run) = cli(&["run", "port"]);
    assert!(
        run.lines()
            .any(|l| l.trim_end() == format!("port={sp} web={sq} var={sp}")),
        "{run}"
    );

    // Back on the files' ports.
    let (ok, down) = cli(&["down"]);
    assert!(ok, "{down}");
    let (ok, up) = cli(&["up", "--shift", "none"]);
    assert!(ok, "{up}");
    let back = format!("announces-{p}");
    assert!(
        wait_for(|| says(p).contains(&back), Duration::from_secs(30)),
        "{:?}\n{up}",
        says(p)
    );
    assert!(says(q).contains(&back));
    assert!(says(sp).is_empty(), "nothing on the shifted port");
}
