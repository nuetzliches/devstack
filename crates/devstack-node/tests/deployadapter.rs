//! The reference deploy target (ADR-0128): it runs the operator's command per
//! environment, holds where it is told to, puts an earlier commit back on a
//! rollback, and refuses what is not its repository or not the pool's token.

use devstack_node::deploy::{DeployRequest, Requester, RollbackRequest, State, Target};
use devstack_node::deployadapter::{Config, serve_on};
use std::time::{Duration, Instant};

const ONE: &str = "1111111111111111111111111111111111111111";
const TWO: &str = "2222222222222222222222222222222222222222";

/// A command that prints the commit it was given, or fails.
fn command(fail: bool) -> String {
    if cfg!(windows) {
        if fail {
            r#"["cmd", "/C", "exit 3"]"#.into()
        } else {
            r#"["cmd", "/C", "echo deploying %DEVSTACK_DEPLOY_COMMIT% to %DEVSTACK_DEPLOY_ENVIRONMENT%"]"#.into()
        }
    } else if fail {
        r#"["sh", "-c", "exit 3"]"#.into()
    } else {
        r#"["sh", "-c", "echo deploying $DEVSTACK_DEPLOY_COMMIT to $DEVSTACK_DEPLOY_ENVIRONMENT"]"#
            .into()
    }
}

/// A command that takes about a second, then prints its commit and who
/// asked.
fn slow() -> String {
    if cfg!(windows) {
        r#"["cmd", "/C", "ping -n 2 127.0.0.1 >NUL & echo done %DEVSTACK_DEPLOY_COMMIT% for %DEVSTACK_DEPLOY_REQUESTED_BY%"]"#.into()
    } else {
        r#"["sh", "-c", "sleep 1; echo done $DEVSTACK_DEPLOY_COMMIT for $DEVSTACK_DEPLOY_REQUESTED_BY"]"#.into()
    }
}

fn start(dir: &std::path::Path) -> String {
    let file = dir.join("target.toml");
    std::fs::write(
        &file,
        format!(
            "listen = \"127.0.0.1:0\"\nrepository = \"acme/shop\"\n\n[environments.staging]\ndeploy = {}\n\n[environments.production]\ndeploy = {}\nconfirm = true\n\n[environments.broken]\ndeploy = {}\n\n[environments.slow]\ndeploy = {}\n\n[environments.held]\ndeploy = {}\nconfirm = true\n",
            command(false),
            command(false),
            command(true),
            slow(),
            slow()
        ),
    )
    .unwrap();
    let config = Config::load(&file).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        rt.block_on(serve_on(config, Some("tok".into()), listener))
            .unwrap();
    });
    url
}

fn target(url: &str, token: &str) -> devstack_node::deploy::Client {
    Target {
        name: "shop".into(),
        url: url.into(),
        token: Some(token.into()),
        repository: "acme/shop".into(),
        environments: vec!["staging".into()],
        grants: vec![],
    }
    .client()
}

fn me() -> Requester {
    Requester {
        id: "m1".into(),
        name: "dev-pc".into(),
    }
}

fn deploy(env: &str, commit: &str) -> DeployRequest {
    DeployRequest {
        repository: "acme/shop".into(),
        environment: env.into(),
        commit: commit.into(),
        branch: "main".into(),
        requested_by: me(),
    }
}

fn until(
    c: &devstack_node::deploy::Client,
    id: &str,
    want: State,
) -> devstack_node::deploy::Deployment {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let d = c.get_one(id).unwrap();
        if d.state == want {
            return d;
        }
        assert!(
            Instant::now() < end,
            "{id} stayed {:?}, wanted {want:?}",
            d.state
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn it_runs_the_command_holds_confirms_fails_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let url = start(dir.path());
    let c = target(&url, "tok");

    let first = c.deploy(&deploy("staging", ONE)).unwrap();
    until(&c, &first.id, State::Live);
    let log = c.log(&first.id, 0).unwrap();
    assert!(
        log.text.contains(&format!("deploying {ONE} to staging")),
        "{log:?}"
    );
    assert!(log.done);

    // A later one replaces it; a rollback runs the command with the earlier commit.
    let second = c.deploy(&deploy("staging", TWO)).unwrap();
    until(&c, &second.id, State::Live);
    assert_eq!(c.get_one(&first.id).unwrap().state, State::Replaced);
    let back = c
        .rollback(&RollbackRequest {
            repository: "acme/shop".into(),
            environment: "staging".into(),
            to: None,
            requested_by: me(),
        })
        .unwrap();
    let back = until(&c, &back.id, State::Live);
    assert_eq!(back.commit, ONE);
    assert_eq!(back.rollback_of.as_deref(), Some(first.id.as_str()));
    assert!(c.log(&back.id, 0).unwrap().text.contains(ONE));

    // Production waits for a person; the confirmation starts the command.
    let held = c.deploy(&deploy("production", TWO)).unwrap();
    assert_eq!(held.state, State::Held);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(c.get_one(&held.id).unwrap().state, State::Held);
    c.confirm(&held.id, &me()).unwrap();
    let done = until(&c, &held.id, State::Live);
    assert_eq!(done.confirmed_by.unwrap().id, "m1");

    // A command that fails is a failed deployment, with why.
    let broken = c.deploy(&deploy("broken", ONE)).unwrap();
    let failed = until(&c, &broken.id, State::Failed);
    assert!(failed.reason.unwrap().contains("exited"));

    // The newest first.
    let list = c.list("staging").unwrap();
    assert_eq!(list[0].id, back.id);
    assert!(list.iter().all(|d| d.environment == "staging"));
}

#[test]
fn it_refuses_another_repository_another_environment_and_a_wrong_token() {
    let dir = tempfile::tempdir().unwrap();
    let url = start(dir.path());
    let c = target(&url, "tok");
    let other = DeployRequest {
        repository: "acme/other".into(),
        ..deploy("staging", ONE)
    };
    assert_eq!(c.deploy(&other).unwrap_err().status, 422);
    assert_eq!(c.deploy(&deploy("qa", ONE)).unwrap_err().status, 422);
    assert_eq!(
        c.deploy(&deploy("staging", "abc123")).unwrap_err().status,
        422
    );
    assert_eq!(
        target(&url, "wrong")
            .deploy(&deploy("staging", ONE))
            .unwrap_err()
            .status,
        401
    );
    assert!(c.list("staging").unwrap().is_empty());
}

const THREE: &str = "3333333333333333333333333333333333333333";

/// Code review before 0.59.0, finding 2: deployments of one environment run
/// in the order they came, so the newest request is what stays live.
#[test]
fn queued_deployments_run_in_the_order_they_came() {
    let dir = tempfile::tempdir().unwrap();
    let url = start(dir.path());
    let c = target(&url, "tok");
    let first = c.deploy(&deploy("slow", ONE)).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    // Asked one after the other while the first runs.
    let ids: Vec<String> = [TWO, THREE, ONE, TWO, THREE]
        .iter()
        .map(|commit| c.deploy(&deploy("slow", commit)).unwrap().id)
        .collect();
    let last = ids.last().unwrap();
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let all = c.list("slow").unwrap();
        if all
            .iter()
            .all(|d| matches!(d.state, State::Live | State::Replaced | State::Failed))
        {
            break;
        }
        assert!(Instant::now() < end, "still running: {all:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
    let live: Vec<_> = c
        .list("slow")
        .unwrap()
        .into_iter()
        .filter(|d| d.state == State::Live)
        .collect();
    assert_eq!(live.len(), 1, "{live:?}");
    assert_eq!(&live[0].id, last, "the newest request stays live");
    assert_eq!(live[0].commit, THREE);
    // Each ran once, after the one before it.
    let mut ended = Vec::new();
    for id in std::iter::once(&first.id).chain(ids.iter()) {
        let log = c.log(id, 0).unwrap().text;
        assert_eq!(log.matches("$ ").count(), 1, "{id}: {log}");
        ended.push(
            std::fs::metadata(dir.path().join("state/logs").join(format!("{id}.log")))
                .unwrap()
                .modified()
                .unwrap(),
        );
    }
    assert!(
        ended.windows(2).all(|w| w[0] <= w[1]),
        "out of order: {ended:?}"
    );
}

/// Code review before 0.59.0, finding 3: two confirmations of one held
/// deployment at once run its command once.
#[test]
fn two_confirmations_at_once_run_the_command_once() {
    let dir = tempfile::tempdir().unwrap();
    let url = start(dir.path());
    let held = target(&url, "tok").deploy(&deploy("held", ONE)).unwrap();
    assert_eq!(held.state, State::Held);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let answers: Vec<_> = (0..8)
        .map(|_| {
            let (url, id, barrier) = (url.clone(), held.id.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                target(&url, "tok").confirm(&id, &me()).map(|_| ())
            })
        })
        .collect();
    let ok = answers
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(Result::is_ok)
        .count();
    assert_eq!(ok, 1, "exactly one confirmation goes through");
    let c = target(&url, "tok");
    until(&c, &held.id, State::Live);
    let log = c.log(&held.id, 0).unwrap().text;
    assert_eq!(log.matches("$ ").count(), 1, "{log}");
}

/// Security review before 0.59.0, S1: what a member names reaches the
/// command as plain text, never as code.
#[test]
fn a_members_name_reaches_the_command_as_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let url = start(dir.path());
    let c = target(&url, "tok");
    let d = c
        .deploy(&DeployRequest {
            requested_by: Requester {
                id: "m1".into(),
                name: "dev & echo INJECTED %PATH% $(id) `id`".into(),
            },
            ..deploy("slow", ONE)
        })
        .unwrap();
    until(&c, &d.id, State::Live);
    let log = c.log(&d.id, 0).unwrap().text;
    // A batch file would have run `echo INJECTED …` as a command of its own.
    assert!(
        !log.lines().any(|l| l.trim_start().starts_with("INJECTED")),
        "{log}"
    );
    // `sh` folds the two spaces of an unquoted variable into one.
    let words = log.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(words.contains("for dev echo INJECTED PATH id id"), "{log}");
    // A branch a shell would read is refused before anything runs.
    let bad = DeployRequest {
        branch: "x&calc".into(),
        ..deploy("slow", ONE)
    };
    assert_eq!(c.deploy(&bad).unwrap_err().status, 422);
}

/// Code review before 0.59.0, finding 5: a state file that cannot be read is
/// not started over; the adapter refuses to start.
#[test]
fn an_unreadable_state_file_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("state")).unwrap();
    std::fs::write(dir.path().join("state/deployments.json"), "{ not json").unwrap();
    let file = dir.path().join("target.toml");
    std::fs::write(
        &file,
        format!(
            "listen = \"127.0.0.1:0\"\nrepository = \"acme/shop\"\n\n[environments.staging]\ndeploy = {}\n",
            command(false)
        ),
    )
    .unwrap();
    let config = Config::load(&file).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    // Serving on (and writing over the file) is the failure; refusing is quick.
    let e = rt
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(5), serve_on(config, None, listener)).await
        })
        .expect("it refuses to start instead of serving on")
        .unwrap_err();
    assert!(e.contains("cannot be read"), "{e}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("state/deployments.json")).unwrap(),
        "{ not json"
    );
}
