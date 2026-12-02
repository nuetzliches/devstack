//! `{bind}` (#660): the address a native service listens on so the
//! containers of its tree reach it at `DEVSTACK_SERVICES_HOST`.
//!
//! - Windows and macOS: `127.0.0.1`. Docker Desktop forwards
//!   `host.docker.internal` to the host's loopback.
//! - Linux: the gateway of Docker's default bridge, what `host-gateway`
//!   resolves to (devstack's overlay maps `host.docker.internal` to it). Not
//!   every interface: the service stays off the LAN. When Docker does not
//!   tell it, or it is no address of this machine (an engine in a VM), the
//!   loopback, with a warning.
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

#[cfg(test)]
mod tests {
    use super::*;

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
