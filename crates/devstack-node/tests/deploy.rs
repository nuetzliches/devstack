//! Deploy targets (#701): only an admin names a target and its grants, a
//! member sees and uses only what a grant gives them, the coordinator holds
//! the target's token, and every deploy, confirmation and rollback is in the
//! audit log.

use devstack_node::coordinator;
use devstack_node::deploy::mock::{Behaviour, Mock};
use devstack_node::deploy::{Grant, MemberDeploy, MemberRollback, State, Target};
use devstack_node::member::{Local, MemberError};
use devstack_node::store::{Role, SHELL, Store};
use std::path::Path;

fn coordinator(dir: &Path) -> (String, String) {
    let fp = coordinator::init(dir, &["127.0.0.1".into()]).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let url = format!(
        "https://127.0.0.1:{}",
        listener.local_addr().unwrap().port()
    );
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        rt.block_on(coordinator::serve(&dir, listener, std::future::pending()))
            .unwrap();
    });
    (url, fp)
}

fn member(
    coord: &Path,
    url: &str,
    fp: &str,
    dir: &Path,
    name: &str,
    role: Role,
    tags: &[&str],
) -> (Local, String) {
    let l = Local::new(dir);
    let m = l.join(url, fp, name).unwrap();
    let store = Store::new(coord);
    store
        .approve(&m.id, &coordinator::ca(coord).unwrap(), Some(role), SHELL)
        .unwrap();
    let tags: Vec<String> = tags.iter().map(|t| (*t).to_string()).collect();
    store.set_tags(&m.id, &tags, SHELL).unwrap();
    l.refresh().unwrap();
    (l, m.id)
}

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const OLDER: &str = "89abcdef0123456789abcdef0123456789abcdef";

fn shop(url: &str, grants: Vec<Grant>) -> Target {
    Target {
        name: "shop".into(),
        url: url.into(),
        token: Some("t0ken".into()),
        repository: "acme/shop".into(),
        environments: vec!["staging".into(), "production".into()],
        grants,
    }
}

fn deploy(env: &str, commit: &str, branch: &str) -> MemberDeploy {
    MemberDeploy {
        environment: env.into(),
        commit: commit.into(),
        branch: branch.into(),
    }
}

fn status<T: std::fmt::Debug>(r: Result<T, MemberError>) -> u16 {
    match r {
        Err(MemberError::Status(s, _)) => s,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_member_deploys_only_what_the_pool_grants() {
    let c = tempfile::tempdir().unwrap();
    let (url, fp) = coordinator(c.path());
    let ad = tempfile::tempdir().unwrap();
    let (admin, _) = member(c.path(), &url, &fp, ad.path(), "lead-pc", Role::Admin, &[]);
    let dd = tempfile::tempdir().unwrap();
    let (dev, dev_id) = member(
        c.path(),
        &url,
        &fp,
        dd.path(),
        "dev-pc",
        Role::Member,
        &["team:dev"],
    );
    let target = Mock::start(Behaviour {
        token: Some("t0ken".into()),
        hold: vec!["production".into()],
        ..Behaviour::default()
    });

    // Only an admin names a target.
    assert_eq!(
        status(dev.admin_deploy_target_put(&shop(&target.url, vec![]))),
        403
    );
    admin
        .admin_deploy_target_put(&shop(&target.url, vec![]))
        .unwrap();
    // The token is never shown, not even to admins.
    let listed = admin.admin_deploy_targets().unwrap();
    assert_eq!(listed[0]["token"], serde_json::Value::Bool(true));

    // Off by default: without a grant the member sees nothing, and gets nothing.
    assert!(dev.deploy_targets().unwrap().is_empty());
    assert_eq!(
        status(dev.deploy("shop", &deploy("staging", COMMIT, "main"))),
        404
    );
    assert!(target.seen().deploys.is_empty());

    // The team may deploy any branch to staging, only main to production.
    admin
        .admin_deploy_target_put(&Target {
            token: None, // kept
            ..shop(
                &target.url,
                vec![
                    Grant {
                        who: vec!["team:dev".into()],
                        environments: vec!["staging".into()],
                        refs: vec!["*".into()],
                    },
                    Grant {
                        who: vec![dev_id.clone()],
                        environments: vec!["production".into()],
                        refs: vec!["main".into()],
                    },
                ],
            )
        })
        .unwrap();
    let mine = dev.deploy_targets().unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].environments.len(), 2);

    let d = dev
        .deploy("shop", &deploy("staging", COMMIT, "refs/heads/feature/x"))
        .unwrap();
    assert_eq!(d.state, State::Live);
    let seen = target.seen();
    assert_eq!(seen.unauthorised, 0, "the coordinator sent the kept token");
    assert_eq!(seen.deploys.len(), 1);
    assert_eq!(seen.deploys[0].repository, "acme/shop");
    assert_eq!(seen.deploys[0].branch, "feature/x");
    assert_eq!(seen.deploys[0].requested_by.id, dev_id);

    // Not granted: another branch to production, an environment the
    // target does not serve, a short commit id.
    assert_eq!(
        status(dev.deploy("shop", &deploy("production", COMMIT, "feature/x"))),
        403
    );
    assert_eq!(
        status(dev.deploy("shop", &deploy("qa", COMMIT, "main"))),
        404
    );
    assert_eq!(
        status(dev.deploy("shop", &deploy("staging", "0123abc", "main"))),
        400
    );
    assert_eq!(
        status(dev.deploy("shop", &deploy("staging", COMMIT, "a..b"))),
        400
    );
    assert_eq!(target.seen().deploys.len(), 1);

    // Production waits for a person; the log and the list show it.
    let held = dev
        .deploy("shop", &deploy("production", OLDER, "main"))
        .unwrap();
    assert_eq!(held.state, State::Held);
    let log = dev.deployment_log("shop", &held.id, 0).unwrap();
    assert!(log.text.contains("deploying"), "{log:?}");
    assert!(!log.done);
    let confirmed = dev.deployment_confirm("shop", &held.id).unwrap();
    assert_eq!(confirmed.state, State::Live);
    assert_eq!(confirmed.confirmed_by.unwrap().id, dev_id);
    assert_eq!(status(dev.deployment_confirm("shop", &held.id)), 409);

    // A second deploy replaces it; a rollback puts the earlier one back.
    dev.deploy("shop", &deploy("production", COMMIT, "main"))
        .and_then(|d| dev.deployment_confirm("shop", &d.id))
        .unwrap();
    let back = dev
        .rollback(
            "shop",
            &MemberRollback {
                environment: "production".into(),
                to: None,
            },
        )
        .unwrap();
    assert_eq!(back.commit, OLDER);
    assert_eq!(back.rollback_of.as_deref(), Some(held.id.as_str()));
    let list = dev.deployments("shop", "production").unwrap();
    assert_eq!(list[0].id, back.id);
    assert!(list.iter().all(|d| d.environment == "production"));

    // Every deploy, confirmation and rollback is in the audit log.
    let audit = admin.admin_audit().unwrap();
    let count = |a: &str| audit.iter().filter(|e| e.action == a).count();
    assert_eq!(count("deploy"), 3);
    assert_eq!(count("deploy-confirm"), 2);
    assert_eq!(count("deploy-rollback"), 1);
    assert_eq!(count("deploy-target"), 2);

    // Taken off: gone for the member too.
    admin.admin_deploy_target_remove("shop").unwrap();
    assert!(dev.deploy_targets().unwrap().is_empty());
    assert_eq!(count("deploy-target-remove"), 0);
    assert!(
        admin
            .admin_audit()
            .unwrap()
            .iter()
            .any(|e| e.action == "deploy-target-remove")
    );
}

#[test]
fn a_member_sees_nothing_of_another_members_environment() {
    let c = tempfile::tempdir().unwrap();
    let (url, fp) = coordinator(c.path());
    let ad = tempfile::tempdir().unwrap();
    let (admin, _) = member(c.path(), &url, &fp, ad.path(), "lead-pc", Role::Admin, &[]);
    let dd = tempfile::tempdir().unwrap();
    let (dev, _) = member(
        c.path(),
        &url,
        &fp,
        dd.path(),
        "dev-pc",
        Role::Member,
        &["qa"],
    );
    let target = Mock::start(Behaviour::default());
    admin
        .admin_deploy_target_put(&shop(
            &target.url,
            vec![
                Grant {
                    who: vec!["qa".into()],
                    environments: vec!["staging".into()],
                    refs: vec!["*".into()],
                },
                Grant {
                    who: vec!["ops".into()],
                    environments: vec!["production".into()],
                    refs: vec!["main".into()],
                },
            ],
        ))
        .unwrap();
    let mine = dev.deploy_targets().unwrap();
    assert_eq!(mine[0].environments.len(), 1, "{mine:?}");
    assert_eq!(status(dev.deployments("shop", "production")), 404);
    assert_eq!(
        status(dev.rollback(
            "shop",
            &MemberRollback {
                environment: "production".into(),
                to: None,
            }
        )),
        403
    );
    // A deployment id is never a path of the target's.
    assert_eq!(status(dev.deployment("shop", "..%2Fadmin")), 400);
}

#[test]
fn a_target_that_refuses_the_coordinator_is_the_pools_problem() {
    let c = tempfile::tempdir().unwrap();
    let (url, fp) = coordinator(c.path());
    let ad = tempfile::tempdir().unwrap();
    let (admin, admin_id) = member(c.path(), &url, &fp, ad.path(), "lead-pc", Role::Admin, &[]);
    let target = Mock::start(Behaviour {
        token: Some("another".into()),
        ..Behaviour::default()
    });
    admin
        .admin_deploy_target_put(&shop(
            &target.url,
            vec![Grant {
                who: vec![admin_id],
                environments: vec!["*".into()],
                refs: vec!["*".into()],
            }],
        ))
        .unwrap();
    assert_eq!(
        status(admin.deploy("shop", &deploy("staging", COMMIT, "main"))),
        502
    );
    assert_eq!(target.seen().unauthorised, 1);
    // A refusal of the target's own reaches the member as a conflict.
    target.set(|b| {
        b.token = None;
        b.refuse = Some("no image for this commit".into());
    });
    match admin.deploy("shop", &deploy("staging", COMMIT, "main")) {
        Err(MemberError::Status(409, m)) => assert!(m.contains("no image"), "{m}"),
        other => panic!("{other:?}"),
    }
    // Nothing deployed, nothing audited as deployed.
    assert!(
        !admin
            .admin_audit()
            .unwrap()
            .iter()
            .any(|e| e.action == "deploy")
    );
}

/// Security review before 0.59.0: a branch a shell would read (S1), a URL
/// whose host is not the loopback it starts like (S5), a targets file that
/// cannot be read (code review, finding 5), and who may read it (S2).
#[test]
fn what_reaches_a_target_or_its_file_is_checked() {
    let c = tempfile::tempdir().unwrap();
    let (url, fp) = coordinator(c.path());
    let ad = tempfile::tempdir().unwrap();
    let (admin, admin_id) = member(c.path(), &url, &fp, ad.path(), "lead-pc", Role::Admin, &[]);
    let target = Mock::start(Behaviour::default());
    let grant = vec![Grant {
        who: vec![admin_id],
        environments: vec!["*".into()],
        refs: vec!["*".into()],
    }];
    // S5: the token would go to deploy.example.com, in clear.
    assert_eq!(
        status(admin.admin_deploy_target_put(&shop(
            "http://localhost:1@deploy.example.com/",
            grant.clone()
        ))),
        400
    );
    admin
        .admin_deploy_target_put(&shop(&target.url, grant.clone()))
        .unwrap();
    // S2: the tokens are the coordinator user's alone.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(c.path().join("deploy-targets.json"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{mode:o}");
    }
    // S1: granted `*`, and still refused: `&` would run in a batch file.
    for bad in ["x&calc", "a|b", "%PATH%", "$(id)", "a\"b", "a;b", "a<b"] {
        assert_eq!(
            status(admin.deploy("shop", &deploy("staging", COMMIT, bad))),
            400,
            "{bad}"
        );
    }
    assert!(target.seen().deploys.is_empty());
    admin
        .deploy("shop", &deploy("staging", COMMIT, "release/1.2+hotfix"))
        .unwrap();
    // Finding 5: an unreadable file is not written over.
    std::fs::write(c.path().join("deploy-targets.json"), "{ broken").unwrap();
    assert_eq!(
        status(admin.admin_deploy_target_put(&shop(&target.url, grant))),
        400
    );
    assert_eq!(
        std::fs::read_to_string(c.path().join("deploy-targets.json")).unwrap(),
        "{ broken"
    );
}
