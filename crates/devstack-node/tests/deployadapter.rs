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

fn start(dir: &std::path::Path) -> String {
    let file = dir.join("target.toml");
    std::fs::write(
        &file,
        format!(
            "listen = \"127.0.0.1:0\"\nrepository = \"acme/shop\"\n\n[environments.staging]\ndeploy = {}\n\n[environments.production]\ndeploy = {}\nconfirm = true\n\n[environments.broken]\ndeploy = {}\n",
            command(false),
            command(false),
            command(true)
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
