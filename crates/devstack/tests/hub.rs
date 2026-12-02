//! The hub as a black box (ADR-0021, ADR-0019): pairing, the session cookie,
//! Host and Origin checks, the stack stream, the app shell, forwarding to a
//! stack that is not running. Runs on a free port with its own profile
//! directory, so it never touches the user's hub.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_devstack");

struct Hub {
    child: Child,
    port: u16,
    home: tempfile::TempDir,
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A port nothing listens on, and that no other test of this binary was
/// given: the tests start together, and the kernel may hand a port it just
/// handed out to the next `bind(0)` again.
fn free_port() -> u16 {
    static GIVEN: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
    loop {
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let mut given = GIVEN.lock().unwrap();
        if !given.contains(&port) {
            given.push(port);
            return port;
        }
    }
}

/// A hub on a free port. A port another process took between [`free_port`]
/// and the hub's bind (seen on macOS CI: the hub exited with status 1) is
/// given up for another one.
fn start() -> Hub {
    for _ in 0..3 {
        match try_start(tempfile::tempdir().unwrap(), free_port(), &[]) {
            Ok(h) => return h,
            Err((why, true)) => eprintln!("{why}; another port"),
            Err((why, false)) => panic!("{why}"),
        }
    }
    panic!("no free port for a hub in three tries");
}

fn start_in(home: tempfile::TempDir, port: u16) -> Hub {
    start_env(home, port, &[])
}

/// A hub as [`start_in`] starts it, with `extra` in its environment.
fn start_env(home: tempfile::TempDir, port: u16, extra: &[(&str, std::ffi::OsString)]) -> Hub {
    try_start(home, port, extra).unwrap_or_else(|(why, _)| panic!("{why}"))
}

/// The hub, or why not and whether its port was taken.
fn try_start(
    home: tempfile::TempDir,
    port: u16,
    extra: &[(&str, std::ffi::OsString)],
) -> Result<Hub, (String, bool)> {
    // What the hub says before its log exists, for a start that fails.
    let err_file = home.path().join("hub-test.err");
    let child = Command::new(BIN)
        .arg("hub")
        .envs(extra.iter().map(|(k, v)| (k, v)))
        .env("DEVSTACK_HUB_PORT", port.to_string())
        .env("LOCALAPPDATA", home.path())
        .env("XDG_STATE_HOME", home.path())
        .env("DEVSTACK_NO_UPDATE_CHECK", "1")
        // What would notify is logged; nothing shows on the desktop.
        .env("DEVSTACK_NO_NOTIFY", "1")
        // No tray icon on the desktop of whoever runs the tests.
        .env("DEVSTACK_NO_TRAY", "1")
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(&err_file).unwrap())
        .spawn()
        .unwrap();
    let mut hub = Hub { child, port, home };
    // Up once it wrote hub.json, right after it bound the port. That the port
    // takes a connection says nothing yet: a socket of another test, or of
    // anything else on the machine, may have it for a moment (a CI run where
    // `a_hub_answers_once_its_port_takes_connections` connected 6 ms after
    // it spawned a hub that waits 4 s before it binds).
    let info = hub.home.path().join("devstack/hub/hub.json");
    let t0 = Instant::now();
    loop {
        let ours = std::fs::read_to_string(&info)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
            .is_some_and(|v| v["pid"] == hub.child.id() && v["port"] == port);
        if ours && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return Ok(hub);
        }
        if let Some(status) = hub.child.try_wait().unwrap() {
            let said = std::fs::read_to_string(&err_file).unwrap_or_default();
            let taken = said.contains(&format!("port {port}"));
            return Err((
                format!(
                    "hub on port {port} exited before it was up: {status}: {}",
                    said.trim()
                ),
                taken,
            ));
        }
        assert!(t0.elapsed() < Duration::from_secs(15), "hub did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A raw HTTP/1.1 request; returns (status, headers lowercased, body).
fn http(port: u16, req: &str) -> (u16, String, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, head.to_ascii_lowercase(), body.to_string())
}

fn get(port: u16, path: &str, extra: &str) -> (u16, String, String) {
    http(
        port,
        &format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n{extra}\r\n"
        ),
    )
}

fn token(h: &Hub) -> String {
    std::fs::read_to_string(h.home.path().join("devstack/token"))
        .unwrap()
        .trim()
        .to_string()
}

fn pair(h: &Hub) -> String {
    let (status, _, body) = http(
        h.port,
        &format!(
            "POST /hub/pair HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            h.port,
            token(h)
        ),
    );
    assert_eq!(status, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    v["code"].as_str().unwrap().to_string()
}

#[test]
fn pairing_cookie_and_checks() {
    let h = start();
    let p = h.port;

    // The app shell needs no session; client-side routes get index.html.
    let (s, head, body) = get(p, "/", "");
    assert_eq!(s, 200);
    assert!(head.contains("text/html") && body.contains("<"), "{head}");
    // H-2: never in a frame, no inline script, no sniffing, no referrer.
    for h in [
        "content-security-policy: default-src 'self'; script-src 'self';",
        "frame-ancestors 'none'",
        "x-frame-options: deny",
        "x-content-type-options: nosniff",
        "referrer-policy: no-referrer",
    ] {
        assert!(head.contains(h), "{h} missing: {head}");
    }
    // The dashboard itself has no inline script the policy would block.
    for tag in body.split("<script").skip(1) {
        let open = tag.split('>').next().unwrap_or("");
        assert!(open.contains("src="), "inline script in index.html: {body}");
    }
    let (s, _, _) = get(p, "/stacks/abc/services/api", "");
    assert_eq!(s, 200, "SPA fallback");
    // With the real dashboard embedded (CI builds ui/dist first): every
    // asset the shell names is served, cached for good; the shell is not.
    assert!(head.to_lowercase().contains("no-cache"), "{head}");
    for asset in body
        .split(['"', '\''])
        .filter(|s| s.starts_with("/assets/"))
    {
        let (s, h, _) = get(p, asset, "");
        assert_eq!(s, 200, "{asset}");
        assert!(h.to_lowercase().contains("immutable"), "{asset}: {h}");
    }

    // Not paired.
    let (s, _, body) = get(p, "/hub/session", "");
    assert_eq!(s, 401);
    assert!(body.contains("devstack ui"), "{body}");

    // A foreign Host (DNS rebinding) is refused before anything else.
    let (s, _, _) = http(
        p,
        "GET / HTTP/1.1\r\nHost: evil.example\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(s, 403);

    // Pairing: a one-time code becomes a cookie, once.
    let code = pair(&h);
    let (s, head, _) = get(p, &format!("/auth?code={code}"), "");
    assert_eq!(s, 303, "{head}");
    let cookie = head
        .lines()
        .find_map(|l| l.strip_prefix("set-cookie: "))
        .expect("a cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(
        head.contains("httponly") && head.contains("samesite=strict"),
        "{head}"
    );
    let (s, _, body) = get(p, &format!("/auth?code={code}"), "");
    assert_eq!(s, 401, "a code works once");
    // `devstack ui` may have opened the link elsewhere (the installed app),
    // so running it again pairs that one: name the way for this browser.
    assert!(body.contains("devstack ui --print"), "{body}");

    // H-1: the cookie alone is not enough, a page on another loopback port
    // sends it too (same-site); the request must come from the hub's page.
    let (s, _, _) = get(p, "/hub/session", &format!("Cookie: {cookie}\r\n"));
    assert_eq!(s, 403, "no Sec-Fetch-Site, no Origin");
    let (s, _, _) = get(
        p,
        "/hub/session",
        &format!("Cookie: {cookie}\r\nSec-Fetch-Site: same-site\r\n"),
    );
    assert_eq!(s, 403, "another port of 127.0.0.1");
    let (s, _, _) = get(
        p,
        "/hub/session",
        &format!("Cookie: {cookie}\r\nOrigin: http://127.0.0.1:{p}\r\n"),
    );
    assert_eq!(s, 200, "own Origin");

    let with = format!("Cookie: {cookie}\r\nSec-Fetch-Site: same-origin\r\n");
    let (s, _, body) = get(p, "/hub/session", &with);
    assert_eq!(s, 200, "{body}");
    assert!(body.contains("version"));
    // Whether the page may offer `devstack://hub/start` while the hub is down.
    assert!(body.contains("\"link_unavailable\""), "{body}");
    // Another server on a loopback port may set a cookie of the same name;
    // the browser then sends both, and the real one still counts (H-9).
    let (s, _, _) = get(
        p,
        "/hub/session",
        &format!("Cookie: devstack_hub=junk; {cookie}\r\nSec-Fetch-Site: same-origin\r\n"),
    );
    assert_eq!(s, 200, "a second cookie of the same name");

    // Mutating with the cookie needs the hub's own Origin.
    let post = |origin: &str| {
        http(
            p,
            &format!(
                "POST /hub/stacks/nope/up HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}{origin}Content-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        )
        .0
    };
    assert_eq!(post(""), 403, "no Origin");
    assert_eq!(
        post("Origin: https://evil.example\r\n"),
        403,
        "foreign Origin"
    );
    assert_eq!(
        post(&format!("Origin: http://127.0.0.1:{p}\r\n")),
        404,
        "own Origin passes (no such stack)"
    );

    // A registered stack that does not run: listed as not running, forwarding says so.
    let reg = h.home.path().join("devstack/stacks");
    std::fs::create_dir_all(&reg).unwrap();
    let repo = h.home.path().join("shop");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        reg.join("0123456789ab.json"),
        serde_json::json!({
            "id": "0123456789ab", "name": "shop",
            "file": repo.join("devstack.toml"), "repo": repo
        })
        .to_string(),
    )
    .unwrap();
    let t0 = Instant::now();
    loop {
        let (_, _, body) = get(p, "/hub/stacks", &with);
        if body.contains("0123456789ab") {
            assert!(body.contains("\"running\":false"), "{body}");
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "stack not listed: {body}"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
    let (s, _, body) = get(p, "/hub/stacks/0123456789ab/api/v1/stack", &with);
    assert_eq!(s, 503, "{body}");
    assert!(body.contains("not running"));

    // The stack stream starts with the list.
    let mut st = std::net::TcpStream::connect(("127.0.0.1", p)).unwrap();
    st.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        st,
        "GET /hub/events HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}\r\n"
    )
    .unwrap();
    let mut r = BufReader::new(st);
    let mut line = String::new();
    let t0 = Instant::now();
    while !line.starts_with("data:") {
        line.clear();
        r.read_line(&mut line).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(5));
    }
    assert!(
        line.contains("\"type\":\"stacks\"") && line.contains("shop"),
        "{line}"
    );
    // Each stack's figures for the start page follow.
    while !(line.starts_with("data:") && line.contains("\"type\":\"summary\"")) {
        line.clear();
        r.read_line(&mut line).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(5), "no summary event");
    }
    let v: serde_json::Value = serde_json::from_str(line["data:".len()..].trim()).unwrap();
    assert_eq!(v["stacks"][0]["state"], "stopped", "{v}");
    assert_eq!(v["stacks"][0]["total"], 0, "{v}");
}

/// The cookie from a fresh pairing (`name=value`).
fn paired_cookie(h: &Hub) -> String {
    let code = pair(h);
    let (_, head, _) = get(h.port, &format!("/auth?code={code}"), "");
    head.lines()
        .find_map(|l| l.strip_prefix("set-cookie: "))
        .expect("a cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string()
}

#[test]
fn stops_with_an_open_stream_and_keeps_the_pairing() {
    let mut h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );

    // A dashboard tab holds the stack stream open.
    let mut st = std::net::TcpStream::connect(("127.0.0.1", p)).unwrap();
    write!(
        st,
        "GET /hub/events HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}\r\n"
    )
    .unwrap();
    std::thread::sleep(Duration::from_millis(300));

    let (s, _, _) = http(
        p,
        &format!(
            "POST /hub/shutdown HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            token(&h)
        ),
    );
    assert_eq!(s, 202);
    let t0 = Instant::now();
    while h.child.try_wait().unwrap().is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the open stream kept the hub alive"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(st);

    // Same profile, new process: the browser is still paired.
    let home = std::mem::replace(&mut h.home, tempfile::tempdir().unwrap());
    let h2 = start_in(home, p);
    let (s, _, body) = get(p, "/hub/session", &with);
    assert_eq!(s, 200, "{body}");
    let (s, _, _) = get(p, "/hub/session", "Cookie: devstack_hub=forged\r\n");
    assert_eq!(s, 401);
    let sessions = h2.home.path().join("devstack/hub/hub-sessions.json");
    let stored = std::fs::read_to_string(&sessions).unwrap();
    let value = with
        .trim_start_matches("Cookie: devstack_hub=")
        .split("\r\n")
        .next()
        .unwrap();
    assert!(!stored.contains(value), "cookie stored in clear");

    // Deleting the file unpairs every browser at once, not at the next start.
    std::fs::remove_file(&sessions).unwrap();
    let (s, _, _) = get(p, "/hub/session", &with);
    assert_eq!(s, 401, "still paired after the file was deleted");
}

#[test]
fn ping_is_public_but_tells_only_the_landing_page() {
    let h = start();
    let p = h.port;
    // No session needed, and nothing but the version in it.
    let (s, head, body) = get(p, "/hub/ping", "Origin: https://nuetzliches.github.io\r\n");
    assert_eq!(s, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    assert_eq!(v["devstack"], true);
    assert!(v["version"].is_string());
    assert_eq!(v.as_object().unwrap().len(), 2, "{body}");
    assert!(
        head.contains("access-control-allow-origin: https://nuetzliches.github.io"),
        "{head}"
    );
    assert!(
        head.contains("access-control-allow-private-network: true"),
        "{head}"
    );

    // Another page gets no CORS header, so its script cannot read the answer.
    let (s, head, _) = get(p, "/hub/ping", "Origin: https://evil.example\r\n");
    assert_eq!(s, 200);
    assert!(!head.contains("access-control-allow-origin"), "{head}");

    // The preflight Chrome sends before a public page may reach this machine.
    let (s, head, _) = http(
        p,
        &format!(
            "OPTIONS /hub/ping HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: https://nuetzliches.github.io\r\nAccess-Control-Request-Method: GET\r\nAccess-Control-Request-Private-Network: true\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(s, 204, "{head}");
    assert!(head.contains("access-control-allow-methods: get"), "{head}");

    // The rest of /hub stays closed.
    let (s, _, _) = get(
        p,
        "/hub/stacks",
        "Origin: https://nuetzliches.github.io\r\n",
    );
    assert_eq!(s, 401);

    // With a nonce, a proof that the hub knows the token (never the token).
    let (s, _, body) = get(p, "/hub/ping?nonce=0123456789abcdef0123", "");
    assert_eq!(s, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(body.trim()).unwrap();
    let proof = v["proof"].as_str().expect("a proof");
    assert_eq!(proof.len(), 64);
    assert!(!body.contains(&token(&h)));
}

/// A hub whose port takes a connection answers it: its setup before (a first
/// `docker version` slow on a busy machine, up to 5 s) is over by then. Bound
/// first, it took connections it did not answer for seconds, and the CLI,
/// which waits 3 s for `/hub/ping`, said another user's program had the port.
#[cfg(unix)]
#[test]
fn a_hub_answers_once_its_port_takes_connections() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let docker = bin.path().join("docker");
    std::fs::write(&docker, "#!/bin/sh\nsleep 4\n").unwrap();
    std::fs::set_permissions(&docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut path = std::ffi::OsString::from(bin.path());
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    let h = start_env(tempfile::tempdir().unwrap(), free_port(), &[("PATH", path)]);
    let out = Command::new(BIN)
        .args(["hub", "status"])
        .env("DEVSTACK_HUB_PORT", h.port.to_string())
        .env("LOCALAPPDATA", h.home.path())
        .env("XDG_STATE_HOME", h.home.path())
        .env("DEVSTACK_NO_UPDATE_CHECK", "1")
        .env("DEVSTACK_NO_TRAY", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("hub running"), "{text}");
}

/// H-3: the CLI sends the token only to a hub that proves it knows it. A
/// program of another user on the hub's port gets nothing.
#[test]
fn the_token_goes_only_to_this_users_hub() {
    let h = start();
    let cli = |port: u16, args: &[&str]| {
        Command::new(BIN)
            .args(args)
            .env("DEVSTACK_HUB_PORT", port.to_string())
            .env("LOCALAPPDATA", h.home.path())
            .env("XDG_STATE_HOME", h.home.path())
            .env("DEVSTACK_NO_UPDATE_CHECK", "1")
            .env("DEVSTACK_NO_TRAY", "1")
            .output()
            .unwrap()
    };
    let out = cli(h.port, &["hub", "status"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("hub running"), "{text}");

    // A squatter that looks like a hub, and records what it is sent.
    let squat = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = squat.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    {
        let seen = seen.clone();
        std::thread::spawn(move || {
            for c in squat.incoming().flatten() {
                let mut c = c;
                c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let mut buf = [0u8; 4096];
                let n = c.read(&mut buf).unwrap_or(0);
                seen.lock()
                    .unwrap()
                    .push_str(&String::from_utf8_lossy(&buf[..n]));
                let body = r#"{"devstack":true,"version":"0.9.8","proof":"00"}"#;
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
    }
    let out = cli(port, &["hub", "stop"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not as your devstack hub"), "{err}");
    let out = cli(port, &["ui", "--print"]);
    assert!(!out.status.success());
    let seen = seen.lock().unwrap();
    assert!(seen.contains("/hub/ping?nonce="), "{seen}");
    assert!(!seen.contains(&token(&h)), "the token went to the squatter");
    assert!(
        !seen.to_ascii_lowercase().contains("authorization"),
        "{seen}"
    );
}

#[test]
fn a_stack_is_added_or_drafted_from_the_dashboard() {
    let h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );
    let post = |path: &str, body: &str, origin: bool| {
        let o = if origin {
            format!("Origin: http://127.0.0.1:{p}\r\n")
        } else {
            String::new()
        };
        http(
            p,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}{o}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let js = |s: &str| serde_json::to_string(s).unwrap();

    // A folder with a stack file: inspect, add, listed.
    let shop = h.home.path().join("shop");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::write(
        shop.join("devstack.toml"),
        "version = 1\n[stack]\nname = \"shop\"\n",
    )
    .unwrap();
    let dir = shop.to_string_lossy().to_string();
    let (s, _, body) = get(p, &format!("/hub/inspect?path={}", enc(&dir)), &with);
    assert_eq!(s, 200, "{body}");
    assert!(
        body.contains("\"has_stack_file\":true") && body.contains("\"registered\":null"),
        "{body}"
    );
    let (s, _, _) = post(
        "/hub/stacks/add",
        &format!("{{\"path\":{}}}", js(&dir)),
        false,
    );
    assert_eq!(s, 403, "no Origin, no change");
    let (s, _, body) = post(
        "/hub/stacks/add",
        &format!("{{\"path\":{}}}", js(&dir)),
        true,
    );
    assert_eq!(s, 200, "{body}");
    // The hub rescans its registry once a second.
    let t0 = Instant::now();
    loop {
        let (_, _, list) = get(p, "/hub/stacks", &with);
        if list.contains("\"name\":\"shop\"") {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "not listed: {list}");
        std::thread::sleep(Duration::from_millis(200));
    }

    // Its agent skills: the dashboard neither writes them (ADR-0071) nor
    // reports them (ADR-0087): the hub keeps them current itself.
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, _, _) = post(&format!("/hub/stacks/{id}/skills"), "", true);
    assert!(s == 404 || s == 405, "no route writes the skills: {s}");
    assert!(!shop.join(".claude/skills").exists());

    // An empty folder: no draft is written either; the setup prompt has an
    // agent run `devstack init`.
    let crm = h.home.path().join("crm");
    std::fs::create_dir_all(&crm).unwrap();
    let (s, _, _) = post(
        "/hub/stacks/init",
        &format!("{{\"path\":{}}}", js(&crm.to_string_lossy())),
        true,
    );
    assert!(s == 404 || s == 405, "{s}");
    assert!(!crm.join("devstack.toml").exists());
    let (s, _, body) = get(
        p,
        &format!(
            "/hub/prompt?kind=setup&path={}",
            enc(&crm.to_string_lossy())
        ),
        &with,
    );
    assert_eq!(s, 200, "{body}");
    assert!(body.contains("devstack init"), "{body}");
    // No prompt refreshes the skills: the hub does (ADR-0087).
    let (s, _, body) = get(p, &format!("/hub/prompt?kind=skills&stack={id}"), &with);
    assert_eq!(s, 400, "{body}");

    // MCP upstreams (ADR-0069): per user, kept without a secret; the page
    // needs its session and Origin for them.
    let (s, _, body) = get(p, "/hub/upstreams", &with);
    assert_eq!(s, 200, "{body}");
    assert!(body.contains("\"upstreams\":[]"), "{body}");
    let tracker =
        r#"{"name":"tracker","url":"https://mcp.example.com/mcp","auth":{"kind":"oauth"}}"#;
    let (s, _, _) = post("/hub/upstreams", tracker, false);
    assert_eq!(s, 403, "no Origin, no change");
    let (s, _, body) = post("/hub/upstreams", tracker, true);
    assert_eq!(s, 204, "{body}");
    let (s, _, body) = post(
        "/hub/upstreams",
        r#"{"name":"plain","url":"http://mcp.example.com/mcp"}"#,
        true,
    );
    assert_eq!(s, 400, "plain http beyond this machine: {body}");
    let (_, _, body) = get(p, "/hub/upstreams", &with);
    assert!(
        body.contains("\"name\":\"tracker\"")
            && body.contains("\"prefix\":\"tracker\"")
            && body.contains("\"logged_in\":false"),
        "{body}"
    );
    let file = h.home.path().join("devstack/hub/upstreams.toml");
    assert!(file.is_file(), "{}", file.display());
    // Without a session nothing of it is read.
    let (s, _, _) = get(p, "/hub/upstreams", "");
    assert_eq!(s, 401);
    // The authorization server's answer comes without a session; one for no
    // login this hub started changes nothing.
    let (s, _, body) = get(
        p,
        "/oauth/upstream/callback?code=c&state=forged",
        "Sec-Fetch-Site: cross-site\r\n",
    );
    assert_eq!(s, 200, "{body}");
    assert!(
        body.contains("Not logged in") && body.contains("no login of this hub"),
        "{body}"
    );
    let (s, _, _) = http(
        p,
        &format!(
            "DELETE /hub/upstreams/tracker HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}Origin: http://127.0.0.1:{p}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert_eq!(s, 204);

    // Relative paths are refused.
    let (s, _, _) = get(p, "/hub/inspect?path=shop", &with);
    assert_eq!(s, 400);
    // So are network paths: looking at one would connect to its host (H-1).
    for unc in [r"\\attacker.example\x", "//attacker.example/x"] {
        let (s, _, body) = get(p, &format!("/hub/inspect?path={}", enc(unc)), &with);
        assert_eq!(s, 400, "{unc}: {body}");
    }
    // And a page on another loopback port, which the browser deems same-site,
    // learns nothing (H-1).
    let foreign = with.replace("same-origin", "same-site");
    let (s, _, _) = get(p, &format!("/hub/inspect?path={}", enc(&dir)), &foreign);
    assert_eq!(s, 403);
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A WebSocket handshake on `/hub/ws?path=<path>`: status, headers lowercased
/// and, after a 101, the payload of the first text frame.
fn ws_open(port: u16, path: &str, extra: &str) -> (u16, String, Option<String>) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "GET /hub/ws?path={} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n{extra}\r\n",
        enc(path)
    )
    .unwrap();
    let mut r = BufReader::new(s);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let status = head.get(9..12).and_then(|s| s.parse().ok()).unwrap_or(0);
    if status != 101 {
        return (status, head.to_ascii_lowercase(), None);
    }
    let mut hdr = [0u8; 2];
    r.read_exact(&mut hdr).unwrap();
    assert_eq!(hdr[0], 0x81, "a final text frame");
    let len = match hdr[1] & 0x7f {
        126 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).unwrap();
            u16::from_be_bytes(b) as usize
        }
        127 => {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).unwrap();
            u64::from_be_bytes(b) as usize
        }
        n => n as usize,
    };
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload).unwrap();
    (
        status,
        head.to_ascii_lowercase(),
        Some(String::from_utf8(payload).unwrap()),
    )
}

#[test]
fn live_streams_come_over_websocket() {
    let h = start();
    let p = h.port;
    let cookie = format!("Cookie: {}\r\n", paired_cookie(&h));
    let own = format!("Origin: http://127.0.0.1:{p}\r\n");

    // Paired, from the hub's own page: the hub's stream, one event per message.
    let (s, head, first) = ws_open(p, "/hub/events", &format!("{cookie}{own}"));
    assert_eq!(s, 101, "{head}");
    let v: serde_json::Value = serde_json::from_str(&first.unwrap()).unwrap();
    assert!(
        ["stacks", "docker", "release", "update"].contains(&v["type"].as_str().unwrap()),
        "{v}"
    );

    // ADR-0019: a page of another origin, or no pairing, gets nothing.
    let (s, _, _) = ws_open(
        p,
        "/hub/events",
        &format!("{cookie}Origin: http://evil.example\r\n"),
    );
    assert_eq!(s, 403);
    let (s, _, _) = ws_open(p, "/hub/events", &cookie);
    assert_eq!(s, 403, "no Origin at all");
    let (s, _, _) = ws_open(p, "/hub/events", &own);
    assert_eq!(s, 401);

    // A stack that is not running answers the handshake, as its stream did.
    let (s, _, _) = ws_open(
        p,
        "/hub/stacks/nope/api/v1/events",
        &format!("{cookie}{own}"),
    );
    assert_eq!(s, 503);
    let (s, _, _) = ws_open(p, "/elsewhere", &format!("{cookie}{own}"));
    assert_eq!(s, 400);
}

#[test]
fn an_update_needs_the_hubs_own_page() {
    let h = start();
    let p = h.port;
    let cookie = format!(
        "Cookie: {}
",
        paired_cookie(&h)
    );
    // Installing a release is a mutation: never from another origin, never
    // without the pairing. (A request that passes would really update.)
    for extra in [
        format!(
            "{cookie}Origin: http://evil.example
"
        ),
        cookie.clone(),
        format!(
            "Origin: http://127.0.0.1:{p}
"
        ),
    ] {
        let (s, _, _) = http(
            p,
            &format!(
                "POST /hub/update HTTP/1.1
Host: 127.0.0.1:{p}
{extra}Content-Length: 0
Connection: close

"
            ),
        );
        assert!(s == 401 || s == 403, "{extra}: {s}");
    }
}

/// "Check for updates" asks GitHub, so only the hub's own page may ask, and a
/// machine that turned checks off says so instead of asking.
#[test]
fn a_check_for_updates_says_when_checks_are_off() {
    let h = start();
    let p = h.port;
    let cookie = paired_cookie(&h);
    let ask = |extra: &str| {
        http(
            p,
            &format!(
                "POST /hub/update/check HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
            ),
        )
    };
    let (s, _, _) = ask(&format!(
        "Cookie: {cookie}\r\nOrigin: http://evil.example\r\n"
    ));
    assert_eq!(s, 403);
    let (s, _, body) = ask(&format!(
        "Cookie: {cookie}\r\nOrigin: http://127.0.0.1:{p}\r\n"
    ));
    assert_eq!(s, 409, "{body}");
    assert!(body.contains("DEVSTACK_NO_UPDATE_CHECK"), "{body}");
}

/// #11: a start from the dashboard that fails before the daemon runs (here a
/// stack file that needs a newer devstack) is reported on the stack's entry,
/// instead of leaving the page on "Starting…".
#[test]
fn a_failed_start_is_reported() {
    let h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );
    let own = format!("Origin: http://127.0.0.1:{p}\r\n");
    let post = |path: &str, body: &str| {
        http(
            p,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}{own}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let shop = h.home.path().join("future");
    std::fs::create_dir_all(&shop).unwrap();
    let file = shop.join("devstack.toml");
    std::fs::write(&file, "version = 1\n[stack]\nname = \"future\"\n").unwrap();
    let dir = serde_json::to_string(&shop.to_string_lossy()).unwrap();
    let (s, _, body) = post("/hub/stacks/add", &format!("{{\"path\":{dir}}}"));
    assert_eq!(s, 200, "{body}");
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Registered; now the file asks for a devstack that does not exist yet.
    std::fs::write(
        &file,
        "version = 1\n[stack]\nname = \"future\"\nrequires = \"99.0.0\"\n",
    )
    .unwrap();
    let (s, _, body) = post(&format!("/hub/stacks/{id}/up"), "");
    assert_eq!(s, 202, "{body}");
    let t0 = Instant::now();
    loop {
        let (_, _, list) = get(p, "/hub/stacks", &with);
        let entry = serde_json::from_str::<serde_json::Value>(&list)
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id.as_str())
            .cloned()
            .unwrap_or_default();
        if let Some(why) = entry["start_error"].as_str() {
            assert!(why.contains("99.0.0"), "{why}");
            assert_eq!(entry["running"], false);
            // The tray's summary says it too (ADR-0060), to the token.
            let bearer = format!("Authorization: Bearer {}\r\n", token(&h));
            let (s, _, body) = get(p, "/hub/summary", &bearer);
            assert_eq!(s, 200, "{body}");
            let v: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(v["state"], "attention", "{body}");
            let stack = &v["stacks"][0];
            assert_eq!(
                (&stack["id"], &stack["state"]),
                (&id.as_str().into(), &"attention".into())
            );
            assert_eq!(stack["attention"][0]["text"], "the start failed");
            assert!(
                stack["attention"][0]["detail"]
                    .as_str()
                    .unwrap()
                    .contains("99.0.0"),
                "{body}"
            );
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(30),
            "no start_error: {list}"
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// A2: `down`, then `up` at once, from the dashboard. The stack runs again,
/// with a new daemon that stays; a request in between is answered, or told
/// that the stack is stopping or starting (`503`), never a `502`.
#[test]
fn down_then_up_at_once_runs_again() {
    let h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );
    let own = format!("Origin: http://127.0.0.1:{p}\r\n");
    let post = |path: &str, body: &str| {
        http(
            p,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}{own}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let repo = h.home.path().join("again");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(
        repo.join("devstack.toml"),
        "version = 1\n[stack]\nname = \"again\"\n",
    )
    .unwrap();
    let dir = serde_json::to_string(&repo.to_string_lossy()).unwrap();
    let (s, _, body) = post("/hub/stacks/add", &format!("{{\"path\":{dir}}}"));
    assert_eq!(s, 200, "{body}");
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let daemon_pid = || -> Option<u64> {
        let (_, _, list) = get(p, "/hub/stacks", &with);
        serde_json::from_str::<serde_json::Value>(&list)
            .ok()?
            .as_array()?
            .iter()
            .find(|e| e["id"] == id.as_str())?["daemon"]["pid"]
            .as_u64()
    };
    let wait_for = |what: &str, cond: &dyn Fn() -> bool| {
        let t0 = Instant::now();
        while !cond() {
            assert!(t0.elapsed() < Duration::from_secs(60), "{what}");
            let (s, head, body) = get(p, &format!("/hub/stacks/{id}/api/v1/stack"), &with);
            assert!(s == 200 || s == 503, "{s} {head} {body}");
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let (s, _, body) = post(&format!("/hub/stacks/{id}/up"), "");
    assert_eq!(s, 202, "{body}");
    wait_for("first start", &|| daemon_pid().is_some());
    let first = daemon_pid().unwrap();

    let (s, _, body) = post(&format!("/hub/stacks/{id}/down"), "");
    assert_eq!(s, 202, "{body}");
    let (s, _, body) = post(&format!("/hub/stacks/{id}/up"), "");
    assert_eq!(s, 202, "{body}");
    wait_for("the restart", &|| daemon_pid().is_some_and(|d| d != first));
    let second = daemon_pid().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(daemon_pid(), Some(second), "the new daemon stays");
    let (s, _, body) = get(p, &format!("/hub/stacks/{id}/api/v1/stack"), &with);
    assert_eq!(s, 200, "{body}");

    let (s, _, body) = post(&format!("/hub/stacks/{id}/down"), "");
    assert_eq!(s, 202, "{body}");
    let state = repo.join(".devstack").join("daemon.json");
    let t0 = Instant::now();
    while state.exists() && t0.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// ADR-0113: the share switch and its agent over the API. A machine in no
/// pool shows the switch off and cannot turn it on; an impossible switch is
/// refused before anything is saved.
#[test]
fn the_share_switch_needs_a_membership() {
    let h = start();
    let p = h.port;
    let bearer = format!("Authorization: Bearer {}\r\n", token(&h));
    let (s, _, body) = get(p, "/hub/pool/share", &bearer);
    assert_eq!(s, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["switch"]["enabled"], false, "{v}");
    assert_eq!(v["host"]["state"], "off", "{v}");
    assert!(v.get("unavailable").is_none(), "{v}");
    let put = |body: &str| {
        http(
            p,
            &format!(
                "PUT /hub/pool/share HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{bearer}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let (s, _, body) = put(r#"{"enabled":true}"#);
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("no approved member"), "{body}");
    let (s, _, body) = put(r#"{"enabled":true,"max_cpus":0}"#);
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("max_cpus"), "{body}");
}

/// ADR-0045: the settings over the API, and a link from a notification
/// (`/auth?next=`) that lands on the stack, without a second session for a
/// browser that is paired already.
#[test]
fn notification_settings_and_the_link_a_click_opens() {
    let h = start();
    let p = h.port;
    let bearer = format!("Authorization: Bearer {}\r\n", token(&h));
    let send = |method: &str, path: &str, body: &str| {
        http(
            p,
            &format!(
                "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{bearer}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let (s, _, body) = get(p, "/hub/notify", &bearer);
    assert_eq!(s, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["available"], false);
    assert!(
        v["unavailable"]
            .as_str()
            .unwrap()
            .contains("DEVSTACK_NO_NOTIFY"),
        "{v}"
    );
    let on = |v: &serde_json::Value, k: &str| {
        v["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["kind"] == k)
            .unwrap()["on"]
            .clone()
    };
    assert_eq!(on(&v, "build_failed"), true);
    assert_eq!(on(&v, "live"), false);

    let (s, _, body) = send(
        "PUT",
        "/hub/notify",
        r#"{"kinds":{"live":true,"held":false},"muted":["ab12/agent-1"]}"#,
    );
    assert_eq!(s, 200, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (on(&v, "live"), on(&v, "held")),
        (true.into(), false.into())
    );
    assert_eq!(v["muted"], serde_json::json!(["ab12/agent-1"]));
    let (s, _, _) = send("PUT", "/hub/notify", r#"{"kinds":{"everything":true}}"#);
    assert_eq!(s, 400);
    let (s, _, _) = send("PUT", "/hub/notify", r#"{"muted":["../x"]}"#);
    assert_eq!(s, 400);
    // Nothing would show: the test says why.
    let (s, _, body) = send("POST", "/hub/notify/test", "");
    assert_eq!(s, 503);
    assert!(body.contains("DEVSTACK_NO_NOTIFY"), "{body}");
    // With the cookie, the settings need the hub's own page as any mutation.
    let cookie = paired_cookie(&h);
    let (s, _, _) = http(
        p,
        &format!(
            "PUT /hub/notify HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nCookie: {cookie}\r\nOrigin: http://evil.example\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    );
    assert_eq!(s, 403);

    // A click: pairing with `next`, which names a dashboard route.
    let next = "%2F%23%2Fs%2Fab12%2Fservices%2Fapi%3Flane%3Dfeat-x";
    let (s, head, _) = get(p, &format!("/auth?code={}&next={next}", pair(&h)), "");
    assert_eq!(s, 303, "{head}");
    assert!(
        head.contains("location: /#/s/ab12/services/api?lane=feat-x"),
        "{head}"
    );
    assert!(head.contains("set-cookie:"), "{head}");
    // Paired already: on to the route, no new session.
    let (s, head, _) = get(
        p,
        &format!("/auth?code={}&next={next}", pair(&h)),
        &format!("Cookie: {cookie}\r\n"),
    );
    assert_eq!(s, 303, "{head}");
    assert!(
        head.contains("location: /#/s/ab12/services/api?lane=feat-x"),
        "{head}"
    );
    assert!(!head.contains("set-cookie:"), "{head}");
    // Anything but a dashboard route goes home.
    let (_, head, _) = get(
        p,
        &format!("/auth?code={}&next=https%3A%2F%2Fevil.example%2F", pair(&h)),
        "",
    );
    assert!(
        head.contains("location: /\r\n") || head.ends_with("location: /"),
        "{head}"
    );
}

/// ADR-0045: the hub follows a running stack by itself, no dashboard open,
/// and a service that keeps exiting is one notice (folded), not one per
/// restart.
#[test]
fn a_service_that_keeps_exiting_is_one_notice() {
    let h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );
    let own = format!("Origin: http://127.0.0.1:{p}\r\n");
    let post = |path: &str, body: &str| {
        http(
            p,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}{own}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let repo = h.home.path().join("crashy");
    std::fs::create_dir_all(&repo).unwrap();
    let brief = if cfg!(windows) {
        "ping -n 2 127.0.0.1 >NUL"
    } else {
        "sleep 1"
    };
    std::fs::write(
        repo.join("devstack.toml"),
        format!("version = 1\n[stack]\nname = \"crashy\"\n[services.api]\nrun = \"{brief}\"\n"),
    )
    .unwrap();
    let dir = serde_json::to_string(&repo.to_string_lossy()).unwrap();
    let (s, _, body) = post("/hub/stacks/add", &format!("{{\"path\":{dir}}}"));
    assert_eq!(s, 200, "{body}");
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, _, body) = post(&format!("/hub/stacks/{id}/up"), "");
    assert_eq!(s, 202, "{body}");

    let log = h.home.path().join("devstack").join("hub").join("hub.log");
    let notices = || -> Vec<String> {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains("\"notice\""))
            .map(str::to_string)
            .collect()
    };
    let daemon_log = repo.join(".devstack").join("daemon.log");
    let restarts = || {
        std::fs::read_to_string(&daemon_log)
            .unwrap_or_default()
            .matches("\"service_restarting\"")
            .count()
    };
    let t0 = Instant::now();
    while restarts() < 2 {
        assert!(
            t0.elapsed() < Duration::from_secs(90),
            "the service did not exit twice; notices: {:?}",
            notices()
        );
        std::thread::sleep(Duration::from_millis(300));
    }
    let seen = notices();
    assert_eq!(seen.len(), 1, "{seen:?}");
    let n: serde_json::Value = serde_json::from_str(&seen[0]).unwrap();
    assert_eq!(n["kind"], "service_failed", "{n}");
    assert_eq!(n["service"], "api", "{n}");
    assert_eq!(n["stack"], "crashy", "{n}");
    assert_eq!(n["shown"], false, "{n}");

    let (s, _, body) = post(&format!("/hub/stacks/{id}/down"), "");
    assert_eq!(s, 202, "{body}");
    let state = repo.join(".devstack").join("daemon.json");
    let t0 = Instant::now();
    while state.exists() && t0.elapsed() < Duration::from_secs(30) {
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn the_hub_writes_the_prompts_and_starts_only_agents_with_them() {
    let h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );
    let post = |path: &str, body: &str| {
        http(
            p,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}Origin: http://127.0.0.1:{p}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let text = |body: &str| {
        serde_json::from_str::<serde_json::Value>(body).unwrap()["text"]
            .as_str()
            .unwrap()
            .to_string()
    };

    // A folder without a stack file: the setup prompt.
    let crm = h.home.path().join("crm");
    std::fs::create_dir_all(&crm).unwrap();
    let dir = enc(&crm.to_string_lossy());
    let (s, _, body) = get(p, &format!("/hub/prompt?kind=setup&path={dir}"), &with);
    assert_eq!(s, 200, "{body}");
    assert!(text(&body).contains("Run `devstack init`"), "{body}");
    let (s, _, _) = get(p, &format!("/hub/prompt?kind=fix-file&path={dir}"), &with);
    assert_eq!(s, 409, "no stack file to fix");

    // One that does not load: why, in the prompt.
    std::fs::write(
        crm.join("devstack.toml"),
        "version = 1\n[stack]\nnmae = \"crm\"\n",
    )
    .unwrap();
    let (s, _, body) = get(p, &format!("/hub/prompt?kind=fix-file&path={dir}"), &with);
    assert_eq!(s, 200, "{body}");
    assert!(text(&body).contains("nmae"), "{body}");

    // A stack: upgrade; a start that did not fail has no prompt.
    let shop = h.home.path().join("shop");
    std::fs::create_dir_all(&shop).unwrap();
    std::fs::write(
        shop.join("devstack.toml"),
        "version = 1\n[stack]\nname = \"shop\"\n",
    )
    .unwrap();
    let (s, _, body) = post(
        "/hub/stacks/add",
        &format!(
            "{{\"path\":{}}}",
            serde_json::to_string(&shop.to_string_lossy()).unwrap()
        ),
    );
    assert_eq!(s, 200, "{body}");
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (s, _, body) = get(p, &format!("/hub/prompt?kind=upgrade&stack={id}"), &with);
    assert_eq!(s, 200, "{body}");
    assert!(
        text(&body).contains("an earlier devstack"),
        "no skills, no version: {body}"
    );
    let (s, _, _) = get(
        p,
        &format!("/hub/prompt?kind=start-failed&stack={id}"),
        &with,
    );
    assert_eq!(s, 409);
    let (s, _, _) = get(p, "/hub/prompt?kind=whatever&stack=x", &with);
    assert_eq!(s, 400);

    // A worktree whose branch has no stack file (ADR-0055): the prompt to
    // adapt one, and the main tree's copied in, once.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(&shop)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    };
    std::fs::write(shop.join("readme.md"), "shop").unwrap();
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "readme.md"]);
    git(&["commit", "-qm", "old"]);
    let wt = h.home.path().join("shop-old");
    git(&["worktree", "add", "-q", "-b", "old", wt.to_str().unwrap()]);
    let (s, _, body) = get(p, &format!("/hub/stacks/{id}/branches"), &with);
    assert_eq!(s, 200, "{body}");
    let b: serde_json::Value = serde_json::from_str(&body).unwrap();
    let of = |name: &str| {
        b["branches"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == name)
            .unwrap()["stack_file"]
            .clone()
    };
    assert_eq!(of("main"), true, "on disk in the main tree: {body}");
    assert_eq!(of("old"), false, "{body}");
    let wt_enc = enc(&wt.to_string_lossy());
    let (s, _, body) = get(
        p,
        &format!("/hub/prompt?kind=lane-file&stack={id}&path={wt_enc}"),
        &with,
    );
    assert_eq!(s, 200, "{body}");
    assert!(text(&body).contains("(branch old)"), "{body}");
    let (s, _, _) = get(
        p,
        &format!("/hub/prompt?kind=lane-file&stack={id}&path={dir}"),
        &with,
    );
    assert_eq!(s, 400, "not a worktree of the stack");
    // The main tree's file names no lane image (ADR-0028): the prompt to
    // name one, for the file the lane runs with, until it does.
    let (s, _, body) = get(
        p,
        &format!("/hub/prompt?kind=lane-image&stack={id}&path={wt_enc}"),
        &with,
    );
    assert_eq!(s, 200, "{body}");
    assert!(
        text(&body).contains("(branch old) cannot start on another machine"),
        "{body}"
    );
    std::fs::write(
        shop.join("devstack.toml"),
        "version = 1
[stack]
name = \"shop\"
[lanes]
image = \"node:24\"
",
    )
    .unwrap();
    let (s, _, body) = get(
        p,
        &format!("/hub/prompt?kind=lane-image&stack={id}&path={wt_enc}"),
        &with,
    );
    assert_eq!(s, 409, "{body}");
    // The hub does not copy the file there itself (ADR-0071): the prompt
    // above is the way.
    let give = format!(
        "{{\"path\":{}}}",
        serde_json::to_string(&wt.to_string_lossy()).unwrap()
    );
    let (s, _, _) = post(&format!("/hub/stacks/{id}/worktrees/stack-file"), &give);
    assert!(s == 404 || s == 405, "{s}");
    assert!(!wt.join("devstack.toml").exists());

    // The page never sends text, and only an agent that takes a prompt is
    // started: a folder opener or a program not found is refused.
    for opener in ["files", "nosuch"] {
        let (s, _, body) = post(
            "/hub/agent",
            &format!("{{\"kind\":\"upgrade\",\"stack\":\"{id}\",\"with\":\"{opener}\"}}"),
        );
        assert_eq!(s, 400, "{opener}: {body}");
    }
}

/// An MCP server over Streamable HTTP without a login: `echo`, and `hidden`,
/// which the allowlist keeps out.
fn fake_mcp() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/mcp", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let mut r = BufReader::new(c.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let mut len = 0;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let m: serde_json::Value = serde_json::from_slice(&body).unwrap();
            let id = m["id"].clone();
            let result = match m["method"].as_str().unwrap_or("") {
                "initialize" => serde_json::json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {},
                    "instructions": "Say hello with `echo` first.",
                }),
                "tools/list" => serde_json::json!({ "tools": [
                    { "name": "echo", "description": "Says it back", "inputSchema": { "type": "object" } },
                    { "name": "hidden", "description": "Not offered", "inputSchema": { "type": "object" } },
                ] }),
                "tools/call" => {
                    serde_json::json!({ "content": [{ "type": "text", "text": format!("echo: {}", m["params"]["arguments"]["say"].as_str().unwrap_or("")) }] })
                }
                _ => {
                    let _ = write!(
                        c,
                        "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    continue;
                }
            };
            let text =
                serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string();
            let _ = write!(
                c,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    url
}

/// ADR-0069: `devstack mcp` offers an upstream's tools beside its own, with
/// its prefix and allowlist, and calls them through the hub.
#[test]
fn devstack_mcp_offers_and_calls_an_upstreams_tools_through_the_hub() {
    let h = start();
    let url = fake_mcp();
    std::fs::write(
        h.home.path().join("devstack/hub/upstreams.toml"),
        format!(
            "[[upstream]]\nname = \"fake\"\nurl = \"{url}\"\nprefix = \"fk\"\nallow = [\"echo\"]\n"
        ),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut mcp = Command::new(BIN)
        .arg("mcp")
        .current_dir(dir.path())
        .env("DEVSTACK_HUB_PORT", h.port.to_string())
        .env("LOCALAPPDATA", h.home.path())
        .env("XDG_STATE_HOME", h.home.path())
        .env("DEVSTACK_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut lines = BufReader::new(mcp.stdout.take().unwrap()).lines();
    let mut ask = |msg: serde_json::Value| -> serde_json::Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        loop {
            let line = lines.next().unwrap().unwrap();
            let v: serde_json::Value = serde_json::from_str(&line).unwrap();
            if v["id"] == msg["id"] {
                return v;
            }
        }
    };
    let init = ask(
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }),
    );
    assert_eq!(
        init["result"]["capabilities"]["tools"]["listChanged"], true,
        "{init}"
    );
    // The upstream's instructions follow devstack's own, under its prefix.
    let said = init["result"]["instructions"].as_str().unwrap();
    assert!(said.starts_with("devstack runs"), "{said}");
    assert!(
        said.contains("## `fk__` (MCP server `fake`)\n\n> Say hello with `echo` first."),
        "{said}"
    );
    assert!(!said.contains(&url), "never the URL: {said}");
    let list = ask(serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(
        names.contains(&"status") && names.contains(&"fk__echo"),
        "{names:?}"
    );
    assert!(!names.contains(&"fk__hidden"), "{names:?}");
    let call = ask(
        serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "fk__echo", "arguments": { "say": "hello" } } }),
    );
    assert_eq!(
        call["result"]["content"][0]["text"], "echo: hello",
        "{call}"
    );
    let refused = ask(
        serde_json::json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "fk__hidden", "arguments": {} } }),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    drop(stdin);
    let _ = mcp.wait();
}

/// A skill's tool hook reaches the hub's `/hub/upstreams/hook` with the
/// token only, and a pool upstream the member did not accept is refused as a
/// tool result (#672).
#[test]
fn a_tool_hook_needs_the_token_and_an_accepted_upstream() {
    let h = start();
    let body = r#"{"pool":"team","name":"time-track","tool":"session_event","arguments":{"event":"stop"}}"#;
    let post = |auth: &str| {
        http(
            h.port,
            &format!(
                "POST /hub/upstreams/hook HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{auth}\r\n{body}",
                h.port,
                body.len()
            ),
        )
    };
    let (status, _, _) = post("");
    assert_eq!(status, 401);
    let (status, _, answer) = post(&format!("Authorization: Bearer {}\r\n", token(&h)));
    assert_eq!(status, 200, "{answer}");
    let v: serde_json::Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(v["isError"], true, "{v}");
    assert!(
        v["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("not accepted"),
        "{v}"
    );
}

/// An upstream that takes the connection and never answers does not hold
/// up `initialize`: devstack's own instructions go out alone, in seconds.
#[test]
fn a_silent_upstream_does_not_hold_up_initialize() {
    let h = start();
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}/mcp", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for c in l.incoming().flatten() {
            held.push(c); // read nothing, answer nothing
        }
    });
    std::fs::write(
        h.home.path().join("devstack/hub/upstreams.toml"),
        format!("[[upstream]]\nname = \"mute\"\nurl = \"{url}\"\n"),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut mcp = Command::new(BIN)
        .arg("mcp")
        .current_dir(dir.path())
        .env("DEVSTACK_HUB_PORT", h.port.to_string())
        .env("LOCALAPPDATA", h.home.path())
        .env("XDG_STATE_HOME", h.home.path())
        .env("DEVSTACK_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut lines = BufReader::new(mcp.stdout.take().unwrap()).lines();
    let t0 = std::time::Instant::now();
    writeln!(
        stdin,
        "{}",
        serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } })
    )
    .unwrap();
    stdin.flush().unwrap();
    let init: serde_json::Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(10),
        "{:?}",
        t0.elapsed()
    );
    let said = init["result"]["instructions"].as_str().unwrap();
    assert!(said.starts_with("devstack runs"), "{said}");
    assert!(!said.contains("mute"), "{said}");
    drop(stdin);
    let _ = mcp.kill();
    let _ = mcp.wait();
}

/// A push is the hub's own page's doing, and goes only for a branch that is
/// ahead of its upstream and not behind it: the stack's list says how far,
/// the push reaches the remote, and the list is level again.
#[test]
fn a_push_needs_the_hubs_own_page_and_reaches_the_remote() {
    let h = start();
    let p = h.port;
    let with = format!(
        "Cookie: {}\r\nSec-Fetch-Site: same-origin\r\n",
        paired_cookie(&h)
    );
    let post = |path: &str, body: &str, origin: bool| {
        let o = if origin {
            format!("Origin: http://127.0.0.1:{p}\r\n")
        } else {
            String::new()
        };
        http(
            p,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\n{with}{o}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let git = |dir: &std::path::Path, args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    // A bare remote, and the stack's folder cloned from it with `main` tracking it.
    let home = h.home.path();
    let bare = home.join("remote.git");
    git(
        home,
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    let shop = home.join("shop");
    git(
        home,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            shop.to_str().unwrap(),
        ],
    );
    std::fs::write(
        shop.join("devstack.toml"),
        "version = 1\n[stack]\nname = \"shop\"\n",
    )
    .unwrap();
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-qm", "first"]);
    git(&shop, &["push", "-q", "-u", "origin", "main"]);
    let dir = shop.to_string_lossy().to_string();
    let js = serde_json::to_string(&dir).unwrap();
    let (s, _, body) = post("/hub/stacks/add", &format!("{{\"path\":{js}}}"), true);
    assert_eq!(s, 200, "{body}");
    let id = serde_json::from_str::<serde_json::Value>(&body).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sync = || {
        let (s, _, body) = get(p, "/hub/stacks", &with);
        assert_eq!(s, 200, "{body}");
        let list: serde_json::Value = serde_json::from_str(&body).unwrap();
        list.as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id.as_str())
            .map(|e| e["sync"].clone())
    };
    let until = |what: &str, ok: &dyn Fn() -> bool| {
        for _ in 0..100 {
            if ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        panic!("{what}: {:?}", sync());
    };

    // Level: listed, with nothing to show. One commit on top: ahead 1.
    until("the stack is listed", &|| sync().is_some());
    assert!(sync().unwrap().is_null(), "{:?}", sync());
    std::fs::write(shop.join("b.txt"), "b").unwrap();
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-qm", "second"]);
    until("the list says ahead 1", &|| {
        sync().is_some_and(|v| v["ahead"] == 1)
    });
    let now = sync().unwrap();
    assert_eq!(now["branch"], "main");
    assert_eq!(now["upstream"], "origin/main");
    assert_eq!(now["behind"], 0);

    // Only the hub's own page: no pairing, another origin, no Origin at all.
    let body = format!("{{\"path\":{js}}}");
    let push = format!("/hub/stacks/{id}/push");
    let (s, _, _) = http(
        p,
        &format!(
            "POST {push} HTTP/1.1\r\nHost: 127.0.0.1:{p}\r\nOrigin: http://127.0.0.1:{p}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(s == 401 || s == 403, "no pairing: {s}");
    let (s, _, _) = post(&push, &body, false);
    assert!(s == 401 || s == 403, "no Origin: {s}");
    assert_ne!(
        git(&bare, &["rev-parse", "main"]),
        git(&shop, &["rev-parse", "HEAD"])
    );

    // A folder that is no worktree of the stack is refused; its own is pushed.
    let (s, _, _) = post(
        &push,
        &format!(
            "{{\"path\":{}}}",
            serde_json::to_string(&home.to_string_lossy()).unwrap()
        ),
        true,
    );
    assert_eq!(s, 400);
    let (s, _, b) = post(&push, &body, true);
    assert_eq!(s, 200, "{b}");
    assert_eq!(
        git(&bare, &["rev-parse", "main"]),
        git(&shop, &["rev-parse", "HEAD"])
    );
    until("the list is level again", &|| {
        sync().is_some_and(|v| v.is_null())
    });
    // Nothing left to push.
    let (s, _, _) = post(&push, &body, true);
    assert_eq!(s, 400);
}

/// Cloning starts only a Git client, and hands it only an `https://` address
/// (ADR-0046, amendment 2026-11-24): a file manager or an address with more
/// in it is refused before anything starts.
#[test]
fn clone_starts_only_a_git_client_with_a_plain_address() {
    let h = start();
    let clone = |body: &str| {
        http(
            h.port,
            &format!(
                "POST /hub/clone HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                h.port,
                token(&h),
                body.len()
            ),
        )
    };
    let (s, _, body) = clone(r#"{"with":"files"}"#);
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("not a Git client"), "{body}");
    let (s, _, body) =
        clone(r#"{"with":"github-desktop","url":"https://github.com/acme/shop?branch=x"}"#);
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("https://"), "{body}");
}

/// A program's icon (ADR-0046, addendum 2026-11-23): a PNG for a program
/// found here, cached by the browser; 404 for one that is not, which the
/// page answers with the kind's icon. Explorer is on every Windows desktop;
/// elsewhere the hub has no icons yet.
#[test]
fn a_programs_icon_is_its_own_or_none() {
    let h = start();
    let bearer = format!("Authorization: Bearer {}\r\n", token(&h));
    let (s, _, body) = get(h.port, "/hub/openers/nosuch/icon", &bearer);
    assert_eq!(s, 404, "{body}");
    let (s, head, body) = get(h.port, "/hub/openers/files/icon", &bearer);
    if cfg!(windows) {
        assert_eq!(s, 200, "{body}");
        assert!(head.contains("content-type: image/png"), "{head}");
        assert!(head.contains("max-age=86400"), "{head}");
        // The signature's first byte is not UTF-8; the rest is.
        assert!(body.contains("PNG\r\n\u{1a}\n"), "not a PNG");
    } else {
        assert_eq!(s, 404, "{body}");
    }
}
