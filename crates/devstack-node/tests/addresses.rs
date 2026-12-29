//! A member reaches its coordinator at another address than it joined at, or
//! at the one of several that answers (ADR-0134).

use devstack_node::coordinator::{self, Report};
use devstack_node::member::{Local, MemberError};
use devstack_node::store::{Role, SHELL, State, Store};
use devstack_node::tls;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

fn listen(rt: &tokio::runtime::Runtime) -> (tokio::net::TcpListener, u16) {
    let l = rt
        .block_on(tokio::net::TcpListener::bind(("127.0.0.1", 0)))
        .unwrap();
    let port = l.local_addr().unwrap().port();
    (l, port)
}

/// A coordinator whose certificate names 127.0.0.1 alone; its port and
/// fingerprint.
fn start(dir: &Path) -> (u16, String) {
    let fp = coordinator::init(dir, &["127.0.0.1".into()]).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (listener, port) = listen(&rt);
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        rt.block_on(coordinator::serve(&dir, listener, std::future::pending()))
            .unwrap();
    });
    (port, fp)
}

fn member(coord: &Path, url: &str, fp: &str, dir: &Path, name: &str) -> Local {
    let l = Local::new(dir);
    let m = l.join(url, fp, name).unwrap();
    Store::new(coord)
        .approve(
            &m.id,
            &coordinator::ca(coord).unwrap(),
            Some(Role::Admin),
            SHELL,
        )
        .unwrap();
    assert_eq!(l.refresh().unwrap().state, State::Approved);
    l
}

/// An address the coordinator is reached at through a network of its own:
/// passes connections on to `to` until it is dropped.
struct Network {
    port: u16,
    gone: Arc<AtomicBool>,
}

impl Network {
    fn to(to: u16) -> Self {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let gone = Arc::new(AtomicBool::new(false));
        let g = gone.clone();
        std::thread::spawn(move || {
            for c in l.incoming() {
                if g.load(Ordering::SeqCst) {
                    return;
                }
                let (Ok(mut a), Ok(mut b)) = (c, std::net::TcpStream::connect(("127.0.0.1", to)))
                else {
                    continue;
                };
                let (mut a2, mut b2) = (a.try_clone().unwrap(), b.try_clone().unwrap());
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut a, &mut b);
                    let _ = b.shutdown(std::net::Shutdown::Write);
                });
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut b2, &mut a2);
                    let _ = a2.shutdown(std::net::Shutdown::Write);
                });
            }
        });
        Self { port, gone }
    }

    fn url(&self) -> String {
        format!("https://127.0.0.1:{}", self.port)
    }
}

impl Drop for Network {
    fn drop(&mut self) {
        self.gone.store(true, Ordering::SeqCst);
        // Wakes the listener, which goes then.
        let _ = std::net::TcpStream::connect(("127.0.0.1", self.port));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// The coordinator's address changed to one its certificate does not name:
/// the membership goes on there, without a new approval.
#[test]
fn the_address_changes_and_the_membership_stays() {
    let coord = tempfile::tempdir().unwrap();
    let (port, fp) = start(coord.path());
    let d = tempfile::tempdir().unwrap();
    let me = member(
        coord.path(),
        &format!("https://127.0.0.1:{port}"),
        &fp,
        d.path(),
        "pc",
    );
    let before = me.membership().unwrap().unwrap();

    let new = format!("https://localhost:{port}");
    let set = me.set_addresses(&[format!("{new}/")]).unwrap();
    assert_eq!(set.len(), 1);
    assert_eq!(set[0].address, new);
    assert_eq!(set[0].problem, None);
    let m = me.membership().unwrap().unwrap();
    assert_eq!(m.addresses(), std::slice::from_ref(&new));
    assert_eq!((m.id, m.state), (before.id.clone(), State::Approved));
    // A read, a write, and the question whether it is still a member.
    assert_eq!(me.me().unwrap().id, before.id);
    me.report(&Report::default()).unwrap();
    assert_eq!(
        me.refresh().unwrap().addresses(),
        std::slice::from_ref(&new)
    );
    // Joining again at the new address is the same request, too.
    let again = me.join(&new, &fp, "pc").unwrap();
    assert_eq!((again.id, again.state), (before.id, State::Approved));
    assert_eq!(me.me().unwrap().role, Role::Admin);
}

/// Two networks: the one that answers is used, and when it goes the next
/// request, a write, finds the other and arrives once.
#[test]
fn the_address_that_answers_is_used() {
    let coord = tempfile::tempdir().unwrap();
    let (port, fp) = start(coord.path());
    let d = tempfile::tempdir().unwrap();
    let me = member(
        coord.path(),
        &format!("https://127.0.0.1:{port}"),
        &fp,
        d.path(),
        "pc",
    );
    let (office, vpn) = (Network::to(port), Network::to(port));
    me.set_addresses(&[office.url(), vpn.url()]).unwrap();
    let in_use = || me.membership().unwrap().unwrap().in_use();
    let id = me.me().unwrap().id;
    assert_eq!(in_use(), Some(office.url()), "both answer: the first");

    let approvals = || {
        me.admin_audit()
            .unwrap()
            .into_iter()
            .filter(|e| e.action == "tags")
            .count()
    };
    let office_url = office.url();
    drop(office);
    me.admin_tags(&id, &["away".into()]).unwrap();
    assert_eq!(in_use(), Some(vpn.url()));
    assert_eq!(approvals(), 1);

    // The dead one stays in the list, said as such.
    let set = me.set_addresses(&[office_url, vpn.url()]).unwrap();
    assert!(
        set[0].problem.is_some() && set[1].problem.is_none(),
        "{set:?}"
    );

    // Neither answers: said as the coordinator's silence.
    drop(vpn);
    assert!(matches!(me.me(), Err(MemberError::Unreachable(_))));
}

/// Members' certificates come from the same CA and are good for a server: a
/// member at the new address is not taken for the coordinator, neither when
/// it is set nor when it turns up where the coordinator was.
#[test]
fn another_member_does_not_pass_for_the_coordinator() {
    let coord = tempfile::tempdir().unwrap();
    let (port, fp) = start(coord.path());
    let url = format!("https://127.0.0.1:{port}");
    let (d, e) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let me = member(coord.path(), &url, &fp, d.path(), "pc");
    let evil = member(coord.path(), &url, &fp, e.path(), "evil");
    let (ca, cert, key) = evil.pems().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (listener, theirs) = listen(&rt);
    let config = tls::server_config(&ca, &cert, &key, false).unwrap();
    std::thread::spawn(move || {
        rt.block_on(tls::serve(
            config,
            listener,
            axum::Router::new(),
            std::future::pending(),
        ));
    });
    let theirs = format!("https://127.0.0.1:{theirs}");
    let err = me
        .set_addresses(&[url.clone(), theirs.clone()])
        .unwrap_err();
    assert!(matches!(err, MemberError::Invalid(_)), "{err}");
    assert_eq!(
        me.membership().unwrap().unwrap().addresses(),
        std::slice::from_ref(&url)
    );

    // Written past the check: the coordinator is found beside it, and it
    // alone is nobody.
    let edit = |list: &[&String]| {
        let p = d.path().join("member.json");
        let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        v["coordinator"] = serde_json::json!(list[0]);
        v["also_at"] = serde_json::json!(list[1..]);
        v["server_name"] = serde_json::json!("127.0.0.1");
        std::fs::write(&p, v.to_string()).unwrap();
    };
    edit(&[&theirs, &url]);
    assert!(me.me().is_ok());
    assert_eq!(me.membership().unwrap().unwrap().in_use(), Some(url));
    edit(&[&theirs]);
    assert!(me.me().is_err());
}

/// What is no address, and another pool's coordinator, are refused; a
/// membership written before several addresses reads as one.
#[test]
fn what_is_refused_and_what_an_older_file_says() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (port, fp) = start(a.path());
    let (other, _) = start(b.path());
    let d = tempfile::tempdir().unwrap();
    let url = format!("https://127.0.0.1:{port}");
    let me = member(a.path(), &url, &fp, d.path(), "pc");
    let file = std::fs::read_to_string(d.path().join("member.json")).unwrap();
    assert!(
        !file.contains("also_at") && !file.contains("server_name"),
        "{file}"
    );
    for bad in [
        vec![],
        vec!["http://10.0.0.5:4260".to_string()],
        vec!["https://10.0.0.5:4260/x".to_string()],
        vec![format!("https://127.0.0.1:{other}")],
        (1..=9).map(|i| format!("https://127.0.0.1:{i}")).collect(),
    ] {
        let e = me.set_addresses(&bad);
        assert!(matches!(e, Err(MemberError::Invalid(_))), "{bad:?}: {e:?}");
    }
    assert_eq!(me.membership().unwrap().unwrap().addresses(), [url]);
}

/// The coordinator passes a node's further addresses on, but only what is
/// one, and none for a machine no admin granted.
#[test]
fn a_nodes_further_addresses_are_passed_on() {
    let coord = tempfile::tempdir().unwrap();
    let (port, fp) = start(coord.path());
    let d = tempfile::tempdir().unwrap();
    let url = format!("https://127.0.0.1:{port}");
    let me = member(coord.path(), &url, &fp, d.path(), "node");
    let id = me.me().unwrap().id;
    let mut also_at = vec!["file:///etc/passwd".to_string()];
    also_at.extend((1..=20).map(|i| format!("https://100.64.0.{i}:4261")));
    let report = Report {
        sharing: true,
        api: Some("https://10.0.0.7:4261".into()),
        also_at,
        ..Report::default()
    };
    let seen = || me.nodes().unwrap()[0].report.clone().unwrap().also_at;
    me.report(&report).unwrap();
    assert!(seen().is_empty(), "not granted");
    me.admin_node(&id, true).unwrap();
    me.report(&report).unwrap();
    assert_eq!(seen().len(), 7);
    assert_eq!(seen()[0], "https://100.64.0.1:4261");
    me.admin_node(&id, false).unwrap();
    assert!(seen().is_empty(), "taken back");
}
