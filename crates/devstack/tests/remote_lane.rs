//! A lane on another machine of the pool, end to end through the CLI
//! (ADR-0025, ADR-0029, ADR-0031): a coordinator, a node agent and a
//! requester on one Linux host. First without the daemon (`node run-lane`),
//! then as a developer runs it: `devstack up --on` in a worktree, the lane's
//! API on its forwarded local port, `devstack down`. Each time the node is
//! left with nothing.
//!
//! Opt-in: it needs Docker and a static Linux build of devstack for the lane
//! container (the release's kind), named by `DEVSTACK_LANE_BIN`:
//!   DEVSTACK_INTEGRATION_NODE=1 DEVSTACK_LANE_BIN=<musl build>
//! and `-- --include-ignored` (the test is `#[ignore]`d by default).

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_devstack");

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// `devstack <args>` as the member in `pool` (or none), output checked.
fn run(pool: Option<&Path>, args: &[&str]) -> Output {
    let mut c = Command::new(BIN);
    c.args(args);
    if let Some(p) = pool {
        c.env("DEVSTACK_POOL_DIR", p);
    }
    let out = c.output().unwrap();
    assert!(
        out.status.success(),
        "devstack {}: {}{}",
        args.join(" "),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn text(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

struct Kill(Child);
impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn join(url: &str, fp: &str, coord: &Path, pool: &Path, name: &str) {
    run(
        Some(pool),
        &[
            "join",
            url,
            "--fingerprint",
            fp,
            "--name",
            name,
            "--no-wait",
        ],
    );
    run(
        None,
        &[
            "node",
            "members",
            "approve",
            name,
            "--dir",
            &coord.to_string_lossy(),
        ],
    );
    run(Some(pool), &["join", url, "--fingerprint", fp]);
}

#[test]
#[ignore = "needs Linux, Docker and a static build: DEVSTACK_INTEGRATION_NODE=1, DEVSTACK_LANE_BIN, --include-ignored"]
fn a_lane_runs_on_a_node_of_the_pool() {
    if std::env::var("DEVSTACK_INTEGRATION_NODE").as_deref() != Ok("1") {
        eprintln!("skipped: set DEVSTACK_INTEGRATION_NODE=1 (Linux, Docker, DEVSTACK_LANE_BIN)");
        return;
    }
    let lane_bin = std::env::var("DEVSTACK_LANE_BIN").expect("DEVSTACK_LANE_BIN");
    let (coord, node, me) = (
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
        tempfile::tempdir().unwrap(),
    );
    let c = coord.path().to_string_lossy().into_owned();
    run(
        None,
        &["node", "init", "--address", "127.0.0.1", "--dir", &c],
    );
    let fp = text(&run(None, &["node", "fingerprint", "--dir", &c]))
        .trim()
        .to_string();
    let cport = free_port();
    let _coordinator = Kill(
        Command::new(BIN)
            .args([
                "node",
                "serve",
                "--listen",
                &format!("127.0.0.1:{cport}"),
                "--dir",
                &c,
            ])
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let url = format!("https://127.0.0.1:{cport}");
    let until = Instant::now() + Duration::from_secs(20);
    while std::net::TcpStream::connect(("127.0.0.1", cport)).is_err() {
        assert!(Instant::now() < until, "the coordinator does not listen");
        std::thread::sleep(Duration::from_millis(100));
    }
    join(&url, &fp, coord.path(), node.path(), "ci-node");
    join(&url, &fp, coord.path(), me.path(), "ci-dev");
    // Only a node an admin granted runs the pool's lanes.
    run(
        None,
        &["node", "members", "node", "ci-node", "on", "--dir", &c],
    );

    let nport = free_port();
    let _agent = Kill(
        Command::new(BIN)
            .args([
                "node",
                "agent",
                "--listen",
                &format!("127.0.0.1:{nport}"),
                "--max-cpus",
                "2",
                "--max-memory-gib",
                "2",
                // A server: a lane there may take the main slot (ADR-0025
                // point 4).
                "--dedicated",
            ])
            .env("DEVSTACK_POOL_DIR", node.path())
            .env("DEVSTACK_LANE_BIN", &lane_bin)
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        let pool = text(&run(Some(me.path()), &["pool"]));
        if pool
            .lines()
            .any(|l| l.contains("ci-node") && l.contains("online"))
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "the node never came online:\n{pool}"
        );
        std::thread::sleep(Duration::from_secs(1));
    }

    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/fixture-stack/devstack.toml");
    let out = run(
        Some(me.path()),
        &[
            "-f",
            &fixture.to_string_lossy(),
            "node",
            "run-lane",
            "--on",
            "ci-node",
            "--lane",
            "ci",
        ],
    );
    let log = text(&out);
    assert!(log.contains("api=healthy"), "{log}");

    // Released: its container and its Compose project are gone.
    node_is_clear();

    // As a developer runs it: a worktree of a repository with the fixture.
    let repo = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let main = repo.path().join("main");
    let wt = repo.path().join("wt");
    copy_fixture(&main);
    slow_db(&main);
    with_prepare(&main);
    git(&main, &["init", "-q"]);
    git(&main, &["add", "-A"]);
    git(
        &main,
        &[
            "-c",
            "user.email=ci@example.invalid",
            "-c",
            "user.name=ci",
            "commit",
            "-qm",
            "fixture",
        ],
    );
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            &wt.to_string_lossy(),
            "-b",
            "ci-remote",
        ],
    );
    let cli = |dir: &Path, args: &[&str]| {
        let out = Command::new(BIN)
            .args(args)
            .current_dir(dir)
            .env("DEVSTACK_POOL_DIR", me.path())
            .env("XDG_STATE_HOME", state.path())
            .env("DEVSTACK_NO_HUB", "1")
            .env("DEVSTACK_NO_UPDATE_CHECK", "1")
            .env("DEVSTACK_WARM_EVERY_MS", "2000")
            .env("DEVSTACK_WARM_QUIET_MS", "0")
            .output()
            .unwrap();
        let both = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(out.status.success(), "devstack {}: {both}", args.join(" "));
        both
    };
    // The daemon answers 202 once leased; `up` follows the start on the
    // node step by step, which ends when the lane's daemon answers there,
    // then the lane's services as they start.
    let mut child = Command::new(BIN)
        .args(["up", "--on", "ci-node"])
        .current_dir(&wt)
        .env("DEVSTACK_POOL_DIR", me.path())
        .env("XDG_STATE_HOME", state.path())
        .env("DEVSTACK_NO_HUB", "1")
        .env("DEVSTACK_NO_UPDATE_CHECK", "1")
        .env("DEVSTACK_WARM_EVERY_MS", "2000")
        .env("DEVSTACK_WARM_QUIET_MS", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let drain = |p: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(mut p) = p {
                let _ = p.read_to_string(&mut s);
            }
            s
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let api = |path: &str| api_get(&main, state.path(), path);
    // The lane runs there once its daemon answers (#164): its containers
    // come up after, under it. The fixture's db here is healthy 20 s after
    // it starts (`slow_db`), so the daemon answers well before.
    let until = Instant::now() + Duration::from_secs(900);
    loop {
        let lane = api("/v1/lanes")
            .and_then(|v| v.as_array()?.iter().find(|l| l["name"] == "wt").cloned());
        if lane
            .as_ref()
            .is_some_and(|l| l["active"] == true && l["moving"].is_null())
        {
            break;
        }
        if let Some(st) = child.try_wait().unwrap() {
            panic!(
                "`up --on` ended ({st}) before the lane ran:\n{}{}",
                out.join().unwrap(),
                err.join().unwrap()
            );
        }
        assert!(Instant::now() < until, "the lane never ran: {lane:?}");
        std::thread::sleep(Duration::from_millis(250));
    }
    let health = lane_db("{{.State.Health.Status}}");
    assert_ne!(
        health, "healthy",
        "the lane's daemon answered only once its db was healthy"
    );
    // Its services start only once its infrastructure is up, as a local
    // lane's: `api` may build meanwhile, but starts with the db healthy.
    let until = Instant::now() + Duration::from_secs(600);
    loop {
        let api_state = api("/v1/lanes/wt/v1/stack").and_then(|v| {
            v["services"]
                .as_array()?
                .iter()
                .find(|s| s["name"] == "api")
                .and_then(|s| s["status"]["state"].as_str().map(str::to_string))
        });
        if let Some(st) = api_state.filter(|s| s != "stopped" && s != "building") {
            assert_eq!(
                lane_db("{{.State.Health.Status}}"),
                "healthy",
                "api is {st} before the db is healthy"
            );
            break;
        }
        assert!(
            child.try_wait().unwrap().is_none() && Instant::now() < until,
            "api never started"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    // The lane's own daemon keeps its lines for this daemon to send with
    // its own telemetry (ADR-0037 addendum, #287); taken once. This test's
    // daemon sends no telemetry, so nothing took them before.
    let (st, body) = api_request(
        &main,
        state.path(),
        "POST",
        "/v1/lanes/wt/v1/telemetry/take",
    )
    .expect("the lane answers");
    assert_eq!(st, 200, "{body}");
    let taken: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(
        taken["lines"]
            .as_array()
            .is_some_and(|l| l.iter().any(|l| l["event"] == "daemon_start")),
        "{body}"
    );
    let (_, again) = api_request(
        &main,
        state.path(),
        "POST",
        "/v1/lanes/wt/v1/telemetry/take",
    )
    .expect("the lane answers");
    assert!(!again.contains("daemon_start"), "taken once: {again}");

    // A warm restart restarts its running services on the node, through
    // the lane's own API: the lane stays where it is.
    let node_of = || {
        api("/v1/lanes")
            .and_then(|v| v.as_array()?.iter().find(|l| l["name"] == "wt").cloned())
            .map(|l| l["node"].clone())
    };
    let before = node_of();
    let (st, body) = api_request(&main, state.path(), "POST", "/v1/lanes/wt/restart")
        .expect("the daemon answers");
    assert_eq!(st, 200, "{body}");
    assert_eq!(node_of(), before, "the lane stays on its node");

    // What `prepare` made is linked into the worktree here, from a copy on
    // this machine (ADR-0063), and a git hook there finds it (#277).
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let links = api("/v1/lanes")
            .and_then(|v| v.as_array()?.iter().find(|l| l["name"] == "wt").cloned())
            .map(|l| l["links"].clone());
        if links
            .as_ref()
            .and_then(|l| l.as_array()?.first().cloned())
            .is_some_and(|l| l["state"].as_str().is_some_and(|s| s.starts_with("linked")))
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "the worktree was not linked: {links:?}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    assert_eq!(
        std::fs::read_to_string(wt.join("deps/made.txt"))
            .unwrap()
            .trim(),
        "made"
    );
    let hook = main.join(".git/hooks/pre-commit");
    std::fs::write(&hook, "#!/bin/sh\ntest -f deps/made.txt\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(wt.join("note.txt"), "hooked").unwrap();
    git(&wt, &["add", "note.txt"]);
    git(
        &wt,
        &[
            "-c",
            "user.email=ci@example.invalid",
            "-c",
            "user.name=ci",
            "commit",
            "-qm",
            "a commit through the hook",
        ],
    );
    assert!(
        cli(&wt, &["status"]).contains("deps linked"),
        "status names the link"
    );
    // The node took what the lane's `prepare` made into the member's store
    // (ADR-0062 points 3, 4).
    let until = Instant::now() + Duration::from_secs(120);
    while store_entries(node.path()) == 0 {
        assert!(Instant::now() < until, "the node's store took nothing in");
        std::thread::sleep(Duration::from_secs(1));
    }
    // The main tree's branch moves: its commit is warmed here, then on the
    // node the lane ran on, by a warm lease (ADR-0065).
    std::fs::write(main.join("moved.txt"), "1").unwrap();
    git(&main, &["add", "moved.txt"]);
    git(
        &main,
        &[
            "-c",
            "user.email=ci@example.invalid",
            "-c",
            "user.name=ci",
            "commit",
            // The hook of the worktree's commit above wants `deps`, which
            // the main tree, running in place, has not.
            "--no-verify",
            "-qm",
            "the branch moves",
        ],
    );
    let moved = String::from_utf8_lossy(
        &Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&main)
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    let until = Instant::now() + Duration::from_secs(300);
    loop {
        let log =
            std::fs::read_to_string(main.join(".devstack").join("daemon.log")).unwrap_or_default();
        // This commit's: the daemon's start warmed its first one already.
        let line = |place: &str| {
            log.lines()
                .find(|l| {
                    l.contains("\"prepare_warmed\"")
                        && l.contains(&moved)
                        && l.contains(&format!("\"place\":\"{place}\""))
                })
                .map(str::to_string)
        };
        if let (Some(_), Some(remote)) = (line("local"), line("remote")) {
            // With the ref's files synced, its inputs give the lane's key
            // (#298): the warm at the daemon's start made the entry the lane
            // then copied, and this commit's has it (from the store, or its
            // copy there prepared already). One key, one entry; without the
            // ref's files the warm would have keyed an entry of its own.
            assert!(
                remote.contains("from the store") || remote.contains("prepared before"),
                "{remote}\nthe lanes on the node:\n{}",
                lane_logs(node.path(), "prepare")
            );
            assert_eq!(
                store_entries(node.path()),
                1,
                "the node's store:\n{}",
                lane_logs(node.path(), "prepare")
            );
            break;
        }
        assert!(
            Instant::now() < until && !log.contains("\"prepare_warm_failed\""),
            "the commit was not warmed here and on the node:\n{}",
            log.lines()
                .filter(|l| l.contains("warm"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        std::thread::sleep(Duration::from_secs(1));
    }

    let status = child.wait().unwrap();
    let up = format!("{}{}", out.join().unwrap(), err.join().unwrap());
    assert!(status.success(), "devstack up --on ci-node: {up}");
    assert!(up.contains("on ci-node"), "{up}");
    assert!(up.contains("[3/3] on ci-node: "), "{up}");
    assert!(up.contains("healthy"), "{up}");
    assert!(
        !up.contains("waiting until healthy"),
        "the start waits for no container: {up}"
    );
    // Each phase of the start is timed (B1).
    let log =
        std::fs::read_to_string(main.join(".devstack").join("daemon.log")).unwrap_or_default();
    for phase in [
        "\"lease\"",
        "\"sync\"",
        "images (pull, build) and containers",
        "the lane's daemon",
    ] {
        assert!(
            log.lines()
                .any(|l| l.contains("remote_lane_phase") && l.contains(phase)),
            "no remote_lane_phase for {phase}:\n{log}"
        );
    }
    let list = cli(&main, &["lane", "list"]);
    let line = list
        .lines()
        .find(|l| l.starts_with("wt"))
        .unwrap_or_else(|| panic!("{list}"));
    assert!(line.contains("ci-node"), "{list}");
    let offset: u16 = line
        .split_whitespace()
        .nth(2)
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("{list}"));

    // The lane's API on its port here, forwarded to the node (ADR-0029 point 4).
    let port = 5080 + offset;
    let body = http_get(port, "/health");
    assert!(body.contains("ok"), "GET /health on {port}: {body}");
    // A lane runs without its workers unless asked (ADR-0030 point 6).
    let info = http_get(port, "/info");
    assert!(info.contains("\"workers\":false"), "{info}");

    // The lane's containers, which its daemon cannot reach (no Docker in the
    // lane container): their output and what they use come from the node
    // (#101).
    let logs = cli(&wt, &["logs", "db", "-n", "20"]);
    assert!(logs.contains("db ready"), "{logs}");
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let top = cli(&wt, &["top"]);
        let db = top.lines().find(|l| l.trim_start().starts_with("app/db"));
        if db.is_some_and(|l| l.contains("iB")) {
            break;
        }
        assert!(
            Instant::now() < until,
            "no load measured for app/db:\n{top}"
        );
        std::thread::sleep(Duration::from_secs(3));
    }

    // They are restarted through the node too, the lane's own (its project
    // `devstack-fixture-<slot>`), never the main tree's (#128): one by its
    // name, then the group's container members with its services.
    let before = lane_db_started();
    cli(&wt, &["restart", "app.db"]);
    let after = lane_db_started();
    assert_ne!(before, after, "app.db restarted on the node");
    cli(&wt, &["restart", "app"]);
    assert_ne!(after, lane_db_started(), "the group restarted its db");

    // The main slot to the lane on the node: the fixed port answers from
    // there, and comes back to the main tree (ADR-0025 point 4).
    cli(&main, &["promote", "--lane", "wt"]);
    let body = http_get(5080, "/health");
    assert!(body.contains("ok"), "GET /health on the main port: {body}");
    let list = cli(&main, &["lane", "list"]);
    assert!(
        list.lines()
            .any(|l| l.starts_with("wt") && l.contains("ci-node")),
        "{list}"
    );
    cli(&main, &["promote", "--lane", "main"]);

    // A restart carries the lane over (ADR-0052): the next daemon renews its
    // lease, its containers on the node run on untouched, its port here
    // answers again, and the main slot it held goes back to it.
    cli(&main, &["promote", "--lane", "wt"]);
    let db_before = lane_db_started();
    let (st, _) = api_request(&main, state.path(), "POST", "/v1/shutdown?restart=true")
        .expect("the daemon answers the restart");
    assert_eq!(st, 202);
    let until = Instant::now() + Duration::from_secs(120);
    while main.join(".devstack/daemon.json").exists() {
        assert!(Instant::now() < until, "the daemon did not stop");
        std::thread::sleep(Duration::from_millis(200));
    }
    cli(&main, &["up"]);
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let lane = api("/v1/lanes")
            .and_then(|v| v.as_array()?.iter().find(|l| l["name"] == "wt").cloned());
        if lane
            .as_ref()
            .is_some_and(|l| l["active"] == true && l["node"] == "ci-node" && l["moving"].is_null())
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "the lane was not carried over: {lane:?}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(
        lane_db_started(),
        db_before,
        "the lane's containers on the node ran on"
    );
    let until = Instant::now() + Duration::from_secs(120);
    let log = loop {
        let log =
            std::fs::read_to_string(main.join(".devstack").join("daemon.log")).unwrap_or_default();
        if log.contains("\"main_slot_carried\"") {
            break log;
        }
        assert!(
            Instant::now() < until && !log.contains("\"main_slot_not_carried\""),
            "the main slot did not go back to the lane:\n{log}"
        );
        std::thread::sleep(Duration::from_millis(500));
    };
    assert!(log.contains("\"lane_carried\""), "{log}");
    let body = http_get(port, "/health");
    assert!(
        body.contains("ok"),
        "GET /health on {port} after the restart: {body}"
    );
    let body = http_get(5080, "/health");
    assert!(
        body.contains("ok"),
        "GET /health on the main port after the restart: {body}"
    );

    // With its service running, a warm restart restarts it through the
    // lane's own API, and the lane daemon's journal names those calls as
    // devstack's, not an unknown client's (ADR-0067). Only what came after:
    // the CLI's restarts above are journaled as the CLI's.
    let journal = || {
        let (_, body) = api_request(&main, state.path(), "GET", "/v1/lanes/wt/v1/journal")
            .expect("the lane answers");
        let v: serde_json::Value = serde_json::from_str(&body).unwrap();
        (v, body)
    };
    let (v, _) = journal();
    let last = v
        .as_array()
        .and_then(|a| a.iter().filter_map(|e| e["at"].as_u64()).max())
        .unwrap_or(0);
    let (st, body) = api_request(&main, state.path(), "POST", "/v1/lanes/wt/restart")
        .expect("the daemon answers");
    assert_eq!(st, 200, "{body}");
    let (v, body) = journal();
    let restarts: Vec<&serde_json::Value> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["at"].as_u64().is_some_and(|at| at > last))
        .filter(|e| e["path"].as_str().is_some_and(|p| p.ends_with("/restart")))
        .collect();
    assert!(!restarts.is_empty(), "{body}");
    assert!(restarts.iter().all(|e| e["via"] == "auto"), "{body}");
    cli(&main, &["promote", "--lane", "main"]);

    // `down` in the main tree stops the main tree only: the lane on the
    // node runs on, and answers on its port here.
    let down = cli(&main, &["down"]);
    assert!(down.contains("lanes keep running"), "{down}");
    let body = http_get(port, "/health");
    assert!(
        body.contains("ok"),
        "GET /health on {port} after `down`: {body}"
    );

    // A daemon that ends without stopping the lane (killed, as by a reboot):
    // the node keeps the lease for its grace (#379), so the next daemon says
    // so in its log and follows the lane again, as after a restart (ADR-0052
    // point 6 as amended).
    let info: serde_json::Value = serde_json::from_slice(
        &std::fs::read(main.join(".devstack").join("daemon.json")).expect("daemon.json"),
    )
    .expect("daemon.json is JSON");
    let pid = info["pid"].as_u64().expect("the daemon's pid");
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    let until = Instant::now() + Duration::from_secs(30);
    while Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .is_ok_and(|s| s.success())
    {
        assert!(Instant::now() < until, "the daemon did not die");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = std::fs::remove_file(main.join(".devstack").join("daemon.json"));
    cli(&main, &["up"]);
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let lane = api("/v1/lanes")
            .and_then(|v| v.as_array()?.iter().find(|l| l["name"] == "wt").cloned());
        if lane
            .as_ref()
            .is_some_and(|l| l["active"] == true && l["node"] == "ci-node" && l["moving"].is_null())
        {
            break;
        }
        assert!(
            Instant::now() < until,
            "the lane nobody followed was not taken up again: {lane:?}"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    let log =
        std::fs::read_to_string(main.join(".devstack").join("daemon.log")).unwrap_or_default();
    assert!(log.contains("\"remote_lane_unfollowed\""), "{log}");
    let body = http_get(port, "/health");
    assert!(
        body.contains("ok"),
        "GET /health on {port} after the lane was taken up again: {body}"
    );
    // Its lane container stopped by hand on the node: the node ends the
    // lease as an expired one instead of holding it for its grace (#565),
    // the daemon hears so at its next renewal, and the lane starts again.
    let stopped = Command::new("sh")
        .args([
            "-c",
            "docker ps -q --filter label=devstack.lease | xargs -r docker stop",
        ])
        .status()
        .expect("docker stop");
    assert!(stopped.success(), "docker stop: {stopped}");
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        let log =
            std::fs::read_to_string(main.join(".devstack").join("daemon.log")).unwrap_or_default();
        if log.contains("\"remote_lane_ended\"") {
            break;
        }
        assert!(
            Instant::now() < until,
            "the node kept the lease of a lane whose container is gone: {log}"
        );
        std::thread::sleep(Duration::from_millis(500));
    }
    cli(&wt, &["up", "--on", "ci-node"]);
    let body = http_get(port, "/health");
    assert!(
        body.contains("ok"),
        "GET /health on {port} after the lane whose container was gone started again: {body}"
    );
    // Stopped, its lease goes and the node is clear.
    let stop = cli(&main, &["lane", "stop", "wt"]);
    node_is_clear();
    // Its logs stay here (ADR-0132): its service's, copied at the stop, and
    // its daemon's diagnostic lines, shown with this daemon's.
    assert!(!stop.contains("not all kept"), "{stop}");
    let listed = cli(&wt, &["logs", "api", "--list"]);
    assert!(listed.contains("run-"), "{listed}");
    let kept = cli(&wt, &["logs", "api", "--since", "1h"]);
    assert!(!kept.contains("no kept log matches"), "{kept}");
    let copied = main.join(".devstack").join("lane-wt").join("daemon.log");
    let lines = std::fs::read_to_string(&copied).unwrap_or_default();
    assert!(lines.contains("\"node\":\"ci-node\""), "{lines}");
    let diag = cli(&wt, &["logs", "--daemon", "--tail", "5000"]);
    assert!(diag.contains("lane=wt"), "{diag}");

    // A daemon that ends while the lane starts there, its lease admitted on
    // the node but the lane not yet followed (#563): the next daemon
    // releases that lease, and the lane starts there again rather than
    // meeting its own lease ("runs here already").
    let log_path = main.join(".devstack").join("daemon.log");
    let seen = std::fs::read_to_string(&log_path).unwrap_or_default().len();
    let mut starting = Command::new(BIN)
        .args(["up", "--on", "ci-node"])
        .current_dir(&wt)
        .env("DEVSTACK_POOL_DIR", me.path())
        .env("XDG_STATE_HOME", state.path())
        .env("DEVSTACK_NO_HUB", "1")
        .env("DEVSTACK_NO_UPDATE_CHECK", "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let log = std::fs::read_to_string(&log_path).unwrap_or_default();
        if log.get(seen..).is_some_and(|new| {
            new.lines()
                .any(|l| l.contains("\"remote_lane_phase\"") && l.contains("\"phase\":\"lease\""))
        }) {
            break;
        }
        assert!(Instant::now() < until, "the lane was never leased");
        std::thread::sleep(Duration::from_millis(50));
    }
    let info: serde_json::Value = serde_json::from_slice(
        &std::fs::read(main.join(".devstack").join("daemon.json")).expect("daemon.json"),
    )
    .expect("daemon.json is JSON");
    let pid = info["pid"].as_u64().expect("the daemon's pid");
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    let until = Instant::now() + Duration::from_secs(30);
    while Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .is_ok_and(|s| s.success())
    {
        assert!(Instant::now() < until, "the daemon did not die");
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = starting.wait();
    let _ = std::fs::remove_file(main.join(".devstack").join("daemon.json"));
    cli(&main, &["up"]);
    let up = cli(&wt, &["up", "--on", "ci-node"]);
    assert!(up.contains("on ci-node"), "{up}");
    let log = std::fs::read_to_string(&log_path).unwrap_or_default();
    assert!(
        log.get(seen..)
            .is_some_and(|new| new.contains("\"remote_lane_start_released\"")),
        "{log}"
    );
    cli(&main, &["lane", "stop", "wt"]);
    node_is_clear();

    // Its data thrown away, the lane starts afresh on the node: its build's
    // `prepare` comes from the member's store there (ADR-0062).
    // With `--workers` its workers run there too (#314).
    cli(&main, &["lane", "reset", "wt"]);
    cli(&wt, &["up", "--workers", "--on", "ci-node"]);
    let info = http_get(port, "/info");
    assert!(info.contains("\"workers\":true"), "{info}");
    let list = cli(&main, &["lane", "list"]);
    assert!(list.contains("wt: runs its background workers"), "{list}");
    // Its build too: the member's artifact store on the node has the
    // artifact the lane's first start built (the card of 2026-10-28). The
    // services start side by side, so the lines are gathered until both
    // came (a take hands each line once).
    let mut body = String::new();
    let until = Instant::now() + Duration::from_secs(120);
    loop {
        let (st, b) = api_request(
            &main,
            state.path(),
            "POST",
            "/v1/lanes/wt/v1/telemetry/take",
        )
        .expect("the lane answers");
        assert_eq!(st, 200, "{b}");
        body.push_str(&b);
        if body.contains("prepare_store_hit")
            && body.contains("build_reused")
            && body.contains("\"source\":\"store\"")
        {
            break;
        }
        assert!(Instant::now() < until, "{body}");
        std::thread::sleep(Duration::from_millis(500));
    }

    // A profile that turns the workers on: they run on the node, and still
    // once the lane moved here (#522).
    cli(&main, &["lane", "stop", "wt"]);
    node_is_clear();
    cli(&wt, &["up", "--profile", "workers", "--on", "ci-node"]);
    let info = http_get(port, "/info");
    assert!(info.contains("\"workers\":true"), "on the node: {info}");
    // Stopped by `down`, the lane keeps its lease and its profile: another
    // one is refused with what to do, with or without the node named, not
    // run with the old profile without a word (#674).
    cli(&wt, &["down"]);
    for args in [
        &["up", "--profile", "plain", "--on", "ci-node"][..],
        &["up", "--profile", "plain"][..],
    ] {
        let out = Command::new(BIN)
            .args(args)
            .current_dir(&wt)
            .env("DEVSTACK_POOL_DIR", me.path())
            .env("XDG_STATE_HOME", state.path())
            .env("DEVSTACK_NO_HUB", "1")
            .env("DEVSTACK_NO_UPDATE_CHECK", "1")
            .output()
            .unwrap();
        let both = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{args:?} ran: {both}");
        assert!(
            both.contains("runs with the profile `workers`: `devstack lane stop wt` first"),
            "{args:?}: {both}"
        );
    }
    cli(&wt, &["up", "--profile", "workers", "--on", "ci-node"]);
    cli(&main, &["lane", "move", "wt", "--to", "local"]);
    let info = http_get(port, "/info");
    assert!(info.contains("\"workers\":true"), "moved here: {info}");

    // `down --all`: the daemon ends, and the lane on the node goes with it
    // (ADR-0025 point 7).
    cli(&main, &["down", "--all"]);
    node_is_clear();
}

/// No lane container is left on the node, and no container of a lane's
/// Compose project (`devstack-fixture-<slot>`, the slot 24 hex digits).
fn node_is_clear() {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let ps = Command::new("docker")
            .args(["ps", "-aq", "--filter", "label=devstack.lease"])
            .output()
            .unwrap();
        let projects = Command::new("docker")
            .args([
                "ps",
                "-a",
                "--filter",
                "label=com.docker.compose.project",
                "--format",
                "{{.Label \"com.docker.compose.project\"}}",
            ])
            .output()
            .unwrap();
        let lanes: Vec<String> = String::from_utf8_lossy(&projects.stdout)
            .lines()
            .filter(|p| {
                p.strip_prefix("devstack-fixture-")
                    .is_some_and(|s| s.len() == 24 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            })
            .map(str::to_string)
            .collect();
        if ps.stdout.is_empty() && lanes.is_empty() {
            return;
        }
        assert!(
            Instant::now() < until,
            "a lane container stays on the node: {lanes:?}"
        );
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {}: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// When the lane's `db` container on the node last started: the one of a
/// project `devstack-fixture-<slot>`, not the main tree's.
fn lane_db_started() -> String {
    let out = Command::new("docker")
        .args([
            "ps",
            "--filter",
            "label=com.docker.compose.service=db",
            "--format",
            "{{.Names}}\t{{.Label \"com.docker.compose.project\"}}",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let name = text
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, p)| p.starts_with("devstack-fixture-"))
        .map(|(n, _)| n.to_string())
        .unwrap_or_else(|| panic!("no lane db container:\n{text}"));
    let out = Command::new("docker")
        .args(["inspect", "-f", "{{.State.StartedAt}}", &name])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// `docker inspect -f <format>` of the lane's `db` container on the node
/// (of a project `devstack-fixture-<slot>`, running or not); empty while
/// there is none.
fn lane_db(format: &str) -> String {
    let out = Command::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            "label=com.docker.compose.service=db",
            "--format",
            "{{.Names}}\t{{.Label \"com.docker.compose.project\"}}",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let Some(name) = text
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .find(|(_, p)| p.starts_with("devstack-fixture-"))
        .map(|(n, _)| n.to_string())
    else {
        return String::new();
    };
    let out = Command::new("docker")
        .args(["inspect", "-f", format, &name])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The fixture's db made slow: healthy 20 s after it starts, so a lane's
/// daemon that waited for its containers would answer after that (#164).
fn slow_db(main: &Path) {
    std::fs::write(
        main.join("dev/compose.dev.yml"),
        r#"services:
  api:
    profiles: [container-app]
    depends_on: !override
      db: { condition: service_started, required: false }
      cache: { condition: service_started, required: false }
  db:
    ports: ["127.0.0.1:15432:5432"]
    command: ["sh", "-c", "echo db ready; (sleep 20; touch /tmp/healthy) & trap 'exit 0' TERM; while true; do sleep 1; done"]
    healthcheck:
      test: ["CMD", "test", "-f", "/tmp/healthy"]
      interval: 1s
      start_period: 120s
      start_interval: 1s
  cache:
    ports: ["127.0.0.1::6379"]
"#,
    )
    .unwrap();
}

/// The fixture's API gets a `prepare` whose outputs are kept in the store
/// and linked into a worktree (ADR-0062, ADR-0063); git ignores the link.
fn with_prepare(main: &Path) {
    let file = main.join("devstack.toml");
    let toml = std::fs::read_to_string(&file).unwrap();
    let port = "port          = 5080\n";
    assert!(toml.contains(port), "{toml}");
    let toml = toml.replacen(
        port,
        &format!(
            "{port}prepare       = {{ run = \"mkdir -p deps && echo made > deps/made.txt\", cwd = \".\", inputs = [\"src/Api/Api.csproj\"], outputs = [\"deps\"], link = [\"deps\"] }}\n"
        ),
        1,
    );
    // The main tree's commit warmed ahead, here and on the node (ADR-0065).
    let toml = format!("{toml}\n[prepare]\nwarm = [\"HEAD\"]\n");
    std::fs::write(&file, toml).unwrap();
    let ignore = main.join(".gitignore");
    let mut text = std::fs::read_to_string(&ignore).unwrap();
    text.push_str("deps\n");
    std::fs::write(&ignore, text).unwrap();
}

/// The lines with `what` of every lane daemon's log on the node under `dir`.
fn lane_logs(dir: &Path, what: &str) -> String {
    fn walk(p: &Path, what: &str, out: &mut Vec<String>) {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            let path = e.path();
            if path.is_dir() && !path.is_symlink() {
                if e.file_name() != "node_modules" {
                    walk(&path, what, out);
                }
            } else if e.file_name() == "daemon.log" {
                let text = std::fs::read_to_string(&path).unwrap_or_default();
                out.push(format!("== {}", path.display()));
                out.extend(
                    text.lines()
                        .filter(|l| l.contains(what))
                        .map(str::to_string),
                );
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, what, &mut out);
    out.join("\n")
}

/// The entries of every member store the node agent keeps under `dir`.
fn store_entries(dir: &Path) -> usize {
    fn count(p: &Path, in_stores: bool) -> usize {
        std::fs::read_dir(p)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| {
                let path = e.path();
                if in_stores && path.join(".devstack-store.json").is_file() {
                    1
                } else if in_stores && e.file_name() == "artifacts" {
                    // The build artifacts' store, not `prepare`'s.
                    0
                } else if path.is_dir() && !path.is_symlink() {
                    count(&path, in_stores || e.file_name() == "stores")
                } else {
                    0
                }
            })
            .sum()
    }
    count(dir, false)
}

/// `GET <path>` of the requester's daemon (the main tree's), as its JSON;
/// `None` while it does not answer.
fn api_get(main: &Path, state: &Path, path: &str) -> Option<serde_json::Value> {
    let (status, body) = api_request(main, state, "GET", path)?;
    if status != 200 {
        return None;
    }
    serde_json::from_str(&body).ok()
}

/// `<method> <path>` of the requester's daemon, without a body: its status
/// and body; `None` while it does not answer.
fn api_request(main: &Path, state: &Path, method: &str, path: &str) -> Option<(u16, String)> {
    use std::io::{Read, Write};
    let info: serde_json::Value =
        serde_json::from_slice(&std::fs::read(main.join(".devstack/daemon.json")).ok()?).ok()?;
    let port = info["port"].as_u64()? as u16;
    let token = std::fs::read_to_string(state.join("devstack/token")).ok()?;
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(30))).ok()?;
    // HTTP/1.0: the body comes whole, not in chunks.
    write!(
        s,
        "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\nContent-Length: 0\r\n\r\n",
        token.trim()
    )
    .ok()?;
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n")?;
    let status = head
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some((status, body.to_string()))
}

/// The fixture stack's files (not its local build output) into `to`.
fn copy_fixture(to: &Path) {
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/fixture-stack");
    for rel in [
        "devstack.toml",
        "deploy/compose.yml",
        "dev/compose.dev.yml",
        "dev/.env.defaults",
        "src/Api/Api.csproj",
        "src/Api/Program.cs",
    ] {
        let target = to.join(rel);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::copy(from.join(rel), &target).unwrap();
    }
    std::fs::write(to.join(".gitignore"), ".devstack/\nbin/\nobj/\n").unwrap();
}

/// A plain HTTP GET on loopback; the body.
fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port))
        .unwrap_or_else(|e| panic!("connect to {port}: {e}"));
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out
}
