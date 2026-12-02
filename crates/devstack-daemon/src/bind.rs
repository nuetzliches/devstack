//! `{bind}` (#660): the address a native service listens on so the
//! containers of its tree reach it at `DEVSTACK_SERVICES_HOST`.
//!
//! - Windows and macOS: `127.0.0.1`. Docker Desktop forwards
//!   `host.docker.internal` to the host's loopback.
//! - Linux: the gateway of Docker's default bridge, what `host-gateway`
//!   resolves to (devstack's overlay maps `host.docker.internal` to it). Not
//!   every interface, but not private either: every container on the
//!   machine reaches the gateway, and a device beside the machine that
//!   routes Docker's subnets to it may, unless a firewall drops it. The
//!   proxy and the front there take only the tree's containers
//!   ([`Senders`]); a `proxy = false` service listens itself and takes
//!   anyone who reaches it. When Docker does not tell it, or it is no
//!   address of this machine (an engine in a VM), the loopback, with a
//!   warning.
//! - A lane container on a pool node: `0.0.0.0`. The lane's containers reach
//!   it by the container's name on the lane's own networks; nothing of it is
//!   published, so no other lane reaches it.

use devstack_config::model::Service;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The tree's address for its containers, worked out once Docker told it.
/// Without an answer the loopback, and Docker is asked again after a
/// while (it may not have been started yet).
pub fn address() -> IpAddr {
    static KNOWN: Mutex<Option<IpAddr>> = Mutex::new(None);
    static FAILED: Mutex<Option<Instant>> = Mutex::new(None);
    if let Some(a) = *KNOWN.lock().unwrap() {
        return a;
    }
    let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
    if FAILED
        .lock()
        .unwrap()
        .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
    {
        return lo;
    }
    let docker = devstack_compose::Docker::default();
    match choose(
        cfg!(target_os = "linux"),
        crate::remote_lane(),
        || docker.bridge_gateway(),
        bindable,
    ) {
        Ok(a) => {
            *KNOWN.lock().unwrap() = Some(a);
            a
        }
        Err(why) => {
            *FAILED.lock().unwrap() = Some(Instant::now());
            crate::diag::warn_limited(
                "bind_fallback",
                "bind_fallback",
                serde_json::json!({
                    "error": format!("{why}: `{{bind}}` is 127.0.0.1, which the containers do not reach on Linux"),
                }),
            );
            lo
        }
    }
}

/// [`address`] for a service that takes `{bind}`; the loopback for any
/// other, without asking Docker.
pub fn address_for(svc: &Service) -> IpAddr {
    if svc.takes_bind() {
        address()
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    }
}

/// [`address`] from what is known about the machine: `linux` (else
/// Windows or macOS, with Docker Desktop), `on_node` (a lane container on
/// a pool node), the bridge's gateway and whether this machine can listen
/// on it. `Err`: why the loopback has to do.
pub fn choose(
    linux: bool,
    on_node: bool,
    gateway: impl FnOnce() -> Option<Ipv4Addr>,
    bindable: impl Fn(Ipv4Addr) -> bool,
) -> Result<IpAddr, String> {
    if on_node {
        return Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    }
    if !linux {
        return Ok(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    match gateway() {
        Some(g) if bindable(g) => Ok(IpAddr::V4(g)),
        Some(g) => Err(format!(
            "the gateway of Docker's bridge, {g}, is no address of this machine (an engine in a VM?)"
        )),
        None => Err("Docker did not tell the gateway of its bridge".into()),
    }
}

/// This machine has `ip`: a socket can listen on it.
fn bindable(ip: Ipv4Addr) -> bool {
    std::net::TcpListener::bind((ip, 0)).is_ok()
}

/// What `{bind}` is for `svc`'s instance, `tree` being [`address`]. Behind
/// devstack's proxy or front its instance is reached on the loopback (the
/// proxy, the front and the health check go there) and the fixed port
/// carries the tree's address ([`fixed_port_address`]); a specific address
/// there would cut the instance off from them. Everywhere else the tree's.
pub fn instance(svc: &Service, tree: IpAddr) -> IpAddr {
    if (svc.proxied() || svc.fronted()) && !tree.is_unspecified() {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    } else {
        tree
    }
}

/// Where devstack's proxy or front on `svc`'s fixed port listens besides
/// the loopback: the tree's address for a service that takes `{bind}`
/// (the containers come there), else nowhere.
pub fn fixed_port_address(svc: &Service, tree: IpAddr) -> Option<IpAddr> {
    (svc.takes_bind() && !tree.is_loopback()).then_some(tree)
}

/// Where a health check of `svc`'s instance tries besides the loopback: a
/// service without proxy or front listens on the tree's address itself.
pub fn health_address(svc: &Service, tree: IpAddr) -> Option<IpAddr> {
    let own = instance(svc, tree);
    (svc.takes_bind() && !own.is_loopback() && !own.is_unspecified()).then_some(own)
}

/// Who may call a fixed port on the tree's specific address (the bridge's
/// gateway on Linux): the containers of this tree's Compose projects, by
/// the subnets of the networks they are on, per group. Every container on
/// the machine reaches the gateway, and so may a device beside it that
/// routes Docker's subnets to the machine; the proxy and the front take
/// only these (security review before 0.57.0). Shared by the proxies and
/// fronts of a tree, updated as its groups start.
#[derive(Clone, Default)]
pub struct Senders(
    std::sync::Arc<std::sync::RwLock<std::collections::BTreeMap<String, Vec<Ipv4Subnet>>>>,
);

pub use devstack_compose::Ipv4Subnet;

impl Senders {
    /// The subnets of `group`'s containers as they run now.
    pub fn set(&self, group: &str, subnets: Vec<Ipv4Subnet>) {
        self.0.write().unwrap().insert(group.to_string(), subnets);
    }

    /// Whether a connection from `peer` to `local` (the listener's own
    /// address) is taken: from a subnet of the tree's containers, or from
    /// the machine itself (a process or a host-network container calls
    /// its own address; a packet from outside cannot carry that sender
    /// and still be answered).
    pub fn allows(&self, peer: IpAddr, local: IpAddr) -> bool {
        let peer = match peer {
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => return peer == local,
            },
            v4 => v4,
        };
        if peer == local {
            return true;
        }
        let IpAddr::V4(p) = peer else { return false };
        self.0
            .read()
            .unwrap()
            .values()
            .flatten()
            .any(|s| s.contains(p))
    }
}

/// A connection [`Senders`] refused, said in the daemon's log once a
/// while per sender.
pub fn refused(port: u16, peer: IpAddr) {
    crate::diag::warn_limited(
        &format!("bind_refused_{peer}"),
        "bind_refused",
        serde_json::json!({
            "port": port,
            "from": peer.to_string(),
            "why": "not a container of this tree's Compose projects",
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_trees_containers_and_the_machine_may_call_the_gateway() {
        let gw: IpAddr = "172.17.0.1".parse().unwrap();
        let s = Senders::default();
        let from = |a: &str| a.parse::<IpAddr>().unwrap();
        assert!(!s.allows(from("172.18.0.5"), gw), "nothing known yet");
        assert!(s.allows(gw, gw), "the machine itself");
        s.set("app", vec![Ipv4Subnet::parse("172.18.0.0/16").unwrap()]);
        assert!(s.allows(from("172.18.0.5"), gw));
        assert!(s.allows(from("::ffff:172.18.0.5"), gw));
        assert!(!s.allows(from("172.19.0.5"), gw), "another stack's network");
        assert!(!s.allows(from("192.168.1.20"), gw), "a device on the LAN");
        s.set("app", Vec::new());
        assert!(
            !s.allows(from("172.18.0.5"), gw),
            "the group's networks went"
        );
    }

    /// The proxy and the front on the tree's address take a connection
    /// from the tree's containers and refuse any other; the loopback stays
    /// open to every process of the machine. Loopback addresses stand in:
    /// 127.0.0.2 for the gateway, 127.0.0.3 for a container of the tree,
    /// 127.0.0.4 for anyone else. Where the machine has no second loopback
    /// address (macOS without an alias), there is nothing to try.
    #[test]
    fn the_gateway_listeners_take_only_the_trees_containers() {
        let at = |s: &str| s.parse::<IpAddr>().unwrap();
        let (gw, tree, other) = (at("127.0.0.2"), at("127.0.0.3"), at("127.0.0.4"));
        if [gw, tree, other]
            .iter()
            .any(|a| std::net::TcpListener::bind((*a, 0)).is_err())
        {
            return;
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let free = || {
            std::net::TcpListener::bind(("127.0.0.1", 0))
                .unwrap()
                .local_addr()
                .unwrap()
                .port()
        };
        let senders = Senders::default();
        senders.set("app", vec![Ipv4Subnet::parse("127.0.0.3/32").unwrap()]);
        // An answer means taken: the proxy answers a request (503, nothing
        // started), the front relays to an echo.
        let answered = |from: IpAddr, to: IpAddr, port: u16| {
            rt.block_on(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let s = tokio::net::TcpSocket::new_v4().unwrap();
                s.bind(std::net::SocketAddr::new(from, 0)).unwrap();
                let Ok(mut c) = s.connect(std::net::SocketAddr::new(to, port)).await else {
                    return false;
                };
                let _ = c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").await;
                let mut buf = [0u8; 16];
                matches!(
                    tokio::time::timeout(Duration::from_secs(3), c.read(&mut buf)).await,
                    Ok(Ok(n)) if n > 0
                )
            })
        };

        let p = free();
        let proxy =
            crate::proxy::Proxy::bind_on("api", p, None, senders.clone(), rt.handle()).unwrap();
        proxy.listen_also(gw, rt.handle()).unwrap();
        assert!(answered(tree, gw, p), "a container of the tree");
        assert!(!answered(other, gw, p), "the proxy refuses anyone else");
        assert!(answered(other, at("127.0.0.1"), p), "the loopback is open");

        let echo = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let to = echo.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for c in echo.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut c = c;
                    let _ = std::io::copy(&mut c.try_clone().unwrap(), &mut c);
                });
            }
        });
        let f = free();
        let mut front =
            crate::tcpfwd::Front::bind_on(f, None, senders.clone(), rt.handle()).unwrap();
        front.set(crate::tcpfwd::FrontState::To(to));
        front.listen_also(gw, rt.handle()).unwrap();
        assert!(answered(tree, gw, f), "a container of the tree");
        assert!(!answered(other, gw, f), "the front refuses anyone else");
        proxy.close();
        front.close();
    }

    const GW: Ipv4Addr = Ipv4Addr::new(172, 17, 0, 1);

    fn service(toml: &str) -> Service {
        let text = format!("version = 1\n[stack]\nname = \"t\"\n[services.s]\n{toml}\n");
        devstack_config::from_str(&text, std::path::Path::new("t"))
            .unwrap()
            .services
            .remove("s")
            .unwrap()
    }

    #[test]
    fn the_address_is_the_loopback_on_docker_desktop_the_gateway_on_linux_all_on_a_node() {
        let never = || -> Option<Ipv4Addr> { panic!("Docker is not asked") };
        // Windows and macOS: Docker Desktop forwards to the loopback.
        assert_eq!(
            choose(false, false, never, |_| true),
            Ok(IpAddr::V4(Ipv4Addr::LOCALHOST))
        );
        // A pool node: every interface of the lane container.
        assert_eq!(
            choose(true, true, never, |_| true),
            Ok(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
        );
        // Linux: the bridge's gateway, not the LAN.
        assert_eq!(
            choose(true, false, || Some(GW), |_| true),
            Ok(IpAddr::V4(GW))
        );
        // Not this machine's (an engine in a VM), or not told: the loopback
        // has to do, with a reason.
        let e = choose(true, false, || Some(GW), |_| false).unwrap_err();
        assert!(e.contains("172.17.0.1") && e.contains("no address"), "{e}");
        assert!(choose(true, false, || None, |_| true).is_err());
    }

    #[test]
    fn behind_the_proxy_the_instance_stays_on_the_loopback_and_the_fixed_port_moves() {
        let gw = IpAddr::V4(GW);
        let all = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        let lo = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let proxied = service("run = \"api --urls http://{bind}:{port}\"\nport = 5000");
        assert!(proxied.proxied());
        assert_eq!(instance(&proxied, gw), lo);
        assert_eq!(fixed_port_address(&proxied, gw), Some(gw));
        assert_eq!(health_address(&proxied, gw), None);
        // On a node every interface: the proxy's upstream on the loopback
        // reaches it as well.
        assert_eq!(instance(&proxied, all), all);
        assert_eq!(fixed_port_address(&proxied, all), Some(all));
        // On Windows and macOS nothing moves.
        assert_eq!(instance(&proxied, lo), lo);
        assert_eq!(fixed_port_address(&proxied, lo), None);

        // On its fixed port itself: the tree's address, checked there.
        let own = service("run = \"mock --host {bind} --port {port}\"\nport = 5211\nproxy = false");
        assert_eq!(instance(&own, gw), gw);
        assert_eq!(health_address(&own, gw), Some(gw));
        assert_eq!(health_address(&own, all), None, "the loopback answers");

        // Without `{bind}` the fixed port stays on the loopback.
        let plain = service("run = \"api\"\nport = 5000");
        assert_eq!(fixed_port_address(&plain, gw), None);
        assert_eq!(health_address(&plain, gw), None);
    }
}
