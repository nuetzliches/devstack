//! The reverse proxy on a service's fixed port (ADR-0010, option B).
//!
//! Instances run on internal ports; the proxy picks the upstream per request,
//! so a promotion takes effect on kept-alive client connections at once.
//! Streaming bodies (SSE) and upgrades (WebSocket) pass through. Every answer
//! says which build served it (`x-devstack-build`) and whether a newer one is
//! on its way (`x-devstack-pending`). Without an upstream the proxy either
//! holds requests for a while (the service is starting) or refuses them with
//! the reason (it is stopped); it never answers for the service.
//!
//! The conditions of ADR-0010: health checks never pass through here; the
//! proxy's state is in the API ([`ProxyView`]); services can opt out
//! (`proxy = false`); long-lived connections are drained with a deadline and
//! then closed by the proxy, so the old instance can stop at once (a body of
//! known length is let finish: cut, it is a network error for the client).
//!
//! Connections to an upstream are kept and reused (no new connection per
//! request), and hop-by-hop headers stay on their hop (RFC 9110 §7.6.1).

use bytes::Bytes;
use devstack_node::connpool::{Bound, Pool};
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

type Body = BoxBody<Bytes, hyper::Error>;

/// Idle connections kept per upstream.
const POOL_MAX: usize = 16;

type Sender = hyper::client::conn::http1::SendRequest<Body>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub port: u16,
    pub build: Option<String>,
}

/// What a request does while there is no upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Waiting {
    /// Wait up to this long for an upstream (the service is starting).
    Hold(Duration),
    /// Answer 503 at once with this reason (the service is stopped).
    Refuse(String),
}

#[derive(Debug, Clone, Serialize)]
pub struct ProxyView {
    pub port: u16,
    pub upstream: Option<u16>,
    pub build: Option<String>,
    pub pending: Option<String>,
    /// Requests and streams in flight, all upstreams.
    pub active: usize,
    pub served: u64,
    pub last_error: Option<String>,
}

struct Track {
    active: AtomicUsize,
    abort: watch::Sender<bool>,
}

struct Shared {
    name: String,
    port: u16,
    upstream: watch::Sender<Option<Upstream>>,
    waiting: Mutex<Waiting>,
    pending: Mutex<Option<String>>,
    tracks: Mutex<HashMap<u16, Arc<Track>>>,
    served: AtomicU64,
    last_error: Mutex<Option<String>>,
    /// `true` ends the listeners (a removed lane's proxies, `Proxy::close`).
    closed: watch::Sender<bool>,
    /// The specific address besides the loopback it listens on (#660).
    also: Mutex<Option<std::net::IpAddr>>,
    /// Who may call it there.
    senders: crate::bind::Senders,
    /// Idle connections to each upstream port, for the next request.
    pool: Arc<Pool<u16, Body>>,
}

impl Shared {
    fn track(&self, port: u16) -> Arc<Track> {
        self.tracks
            .lock()
            .unwrap()
            .entry(port)
            .or_insert_with(|| {
                Arc::new(Track {
                    active: AtomicUsize::new(0),
                    abort: watch::channel(false).0,
                })
            })
            .clone()
    }
}

/// Decrements the upstream's count when a request, its body or its upgraded
/// connection is done.
struct Active(Arc<Track>);
impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The IPv4 listener on a fixed port: the loopback, or every interface for
/// `also` = `0.0.0.0`; and, for a specific `also`, one there besides
/// (#660: where the tree's containers come to a service that takes
/// `{bind}`).
pub(crate) fn loopback_and(
    also: Option<std::net::IpAddr>,
    port: u16,
) -> std::io::Result<(std::net::TcpListener, Option<std::net::TcpListener>)> {
    use std::net::TcpListener;
    match also {
        Some(a) if a.is_unspecified() => Ok((TcpListener::bind((a, port))?, None)),
        Some(a) if !a.is_loopback() => {
            let v4 = TcpListener::bind(("127.0.0.1", port))?;
            Ok((v4, Some(TcpListener::bind((a, port))?)))
        }
        _ => Ok((TcpListener::bind(("127.0.0.1", port))?, None)),
    }
}

/// What a fixed port listens on from its start whatever the tree's address
/// (#660): `127.0.0.1` and `::1`; and an unspecified address, which only a
/// pool node has, known at once there.
pub(crate) fn listened_already(at: std::net::IpAddr) -> bool {
    use std::net::{Ipv4Addr, Ipv6Addr};
    at == Ipv4Addr::LOCALHOST || at == Ipv6Addr::LOCALHOST || at.is_unspecified()
}

/// Accept on `l` for the proxy `shared` until it is closed. `filtered`:
/// the listener on the tree's specific address, which takes only the
/// tree's containers ([`crate::bind::Senders`]).
fn serve(
    shared: &Arc<Shared>,
    l: std::net::TcpListener,
    filtered: bool,
    rt: &tokio::runtime::Handle,
) -> std::io::Result<()> {
    l.set_nonblocking(true)?;
    let local = l.local_addr()?.ip();
    let sh = shared.clone();
    let mut closed = shared.closed.subscribe();
    rt.spawn(async move {
        let Ok(listener) = tokio::net::TcpListener::from_std(l) else {
            return;
        };
        loop {
            let accepted = tokio::select! {
                a = listener.accept() => a,
                _ = closed.wait_for(|c| *c) => return,
            };
            let Ok((stream, peer)) = accepted.inspect(|(s, _)| {
                let _ = s.set_nodelay(true);
            }) else {
                // A connection reset before it was accepted, or no
                // file handles left: keep listening, without spinning.
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            // On the tree's address only its containers (and the machine).
            if filtered && !sh.senders.allows(peer.ip(), local) {
                crate::bind::refused(sh.port, peer.ip());
                drop(stream);
                continue;
            }
            let sh = sh.clone();
            // The upstream connection a login binds to this client's (#569).
            let client = Arc::new(Bound::default());
            let mut closed = sh.closed.subscribe();
            tokio::spawn(async move {
                let service =
                    hyper::service::service_fn(move |r| handle(sh.clone(), client.clone(), r));
                let conn = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .with_upgrades();
                tokio::pin!(conn);
                // A closed proxy (a stopped lane) lets go of its kept
                // connections too: a client would otherwise go on asking
                // it, and be refused, after another lane took the port. A
                // request in flight is answered first, with `Connection:
                // close`; an upgraded connection is the upstream's and
                // ends with it.
                tokio::select! {
                    _ = conn.as_mut() => return,
                    _ = closed.wait_for(|c| *c) => conn.as_mut().graceful_shutdown(),
                }
                let _ = conn.await;
            });
        }
    });
    Ok(())
}

/// A running proxy. Dropping it does not stop the listener (it lives as long
/// as the daemon); `close` does.
#[derive(Clone)]
pub struct Proxy {
    shared: Arc<Shared>,
}

impl Proxy {
    /// Listen on the fixed port, on IPv4 loopback and, where available, IPv6
    /// loopback (a client may resolve `localhost` to `::1` first).
    pub fn bind(name: &str, port: u16, rt: &tokio::runtime::Handle) -> std::io::Result<Self> {
        Self::bind_on(name, port, None, crate::bind::Senders::default(), rt)
    }

    /// [`Self::bind`], and on `also` too: where the containers of the tree
    /// reach a service that takes `{bind}` (#660), from `senders` only
    /// there. `0.0.0.0` listens on every IPv4 interface instead of the
    /// loopback (a lane container on a node, whose networks are the
    /// lane's own), unfiltered.
    pub fn bind_on(
        name: &str,
        port: u16,
        also: Option<std::net::IpAddr>,
        senders: crate::bind::Senders,
        rt: &tokio::runtime::Handle,
    ) -> std::io::Result<Self> {
        let (v4, extra) = loopback_and(also, port)?;
        let v6 = std::net::TcpListener::bind(("::1", port)).ok();
        let shared = Arc::new(Shared {
            name: name.into(),
            port,
            upstream: watch::channel(None).0,
            waiting: Mutex::new(Waiting::Refuse(format!("`{name}` is not started"))),
            pending: Mutex::new(None),
            tracks: Mutex::new(HashMap::new()),
            served: AtomicU64::new(0),
            last_error: Mutex::new(None),
            closed: watch::channel(false).0,
            also: Mutex::new(also.filter(|a| !a.is_loopback() && !a.is_unspecified())),
            senders,
            pool: Pool::new(POOL_MAX),
        });
        for l in std::iter::once(v4).chain(v6) {
            serve(&shared, l, false, rt)?;
        }
        if let Some(l) = extra {
            serve(&shared, l, true, rt)?;
        }
        Ok(Self { shared })
    }

    /// Listen on `also` too, unless it does already (#660): the tree's
    /// address became known after the proxy was bound on the loopback only
    /// (Docker was not up at the service's first start). `127.0.0.1`, `::1`
    /// or an unspecified `also` adds nothing: the first two are listened on
    /// already, the last is known at once where it applies (a pool node).
    pub fn listen_also(
        &self,
        also: std::net::IpAddr,
        rt: &tokio::runtime::Handle,
    ) -> std::io::Result<()> {
        let mut known = self.shared.also.lock().unwrap();
        if listened_already(also) || *known == Some(also) {
            return Ok(());
        }
        let l = std::net::TcpListener::bind((also, self.shared.port))?;
        serve(&self.shared, l, true, rt)?;
        *known = Some(also);
        Ok(())
    }

    /// Stop listening (the port is free once the listener tasks have ended,
    /// a moment later), and close the connections it accepted once the
    /// request on each, if any, is answered.
    pub fn close(&self) {
        self.shared.closed.send_replace(true);
    }

    /// A new upstream starts without the last one's error (ADR-0010
    /// condition 2: the state shown is the state now).
    pub fn set_upstream(&self, upstream: Option<Upstream>) {
        let changed = *self.shared.upstream.borrow() != upstream;
        self.shared.upstream.send_replace(upstream);
        if changed {
            *self.shared.last_error.lock().unwrap() = None;
        }
    }

    pub fn upstream(&self) -> Option<Upstream> {
        self.shared.upstream.borrow().clone()
    }

    pub fn set_waiting(&self, waiting: Waiting) {
        *self.shared.waiting.lock().unwrap() = waiting;
    }

    pub fn set_pending(&self, pending: Option<String>) {
        *self.shared.pending.lock().unwrap() = pending;
    }

    pub fn active(&self, port: u16) -> usize {
        self.shared.track(port).active.load(Ordering::SeqCst)
    }

    /// Let requests to `port` finish for up to `within`, then close what is
    /// left (streams, WebSockets). Returns the number closed. Blocking.
    pub fn drain(&self, port: u16, within: Duration) -> usize {
        let track = self.shared.track(port);
        let t0 = Instant::now();
        while track.active.load(Ordering::SeqCst) > 0 && t0.elapsed() < within {
            std::thread::sleep(Duration::from_millis(25));
        }
        let left = track.active.load(Ordering::SeqCst);
        if left > 0 {
            track.abort.send_replace(true);
            let t1 = Instant::now();
            while track.active.load(Ordering::SeqCst) > 0 && t1.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        self.shared.tracks.lock().unwrap().remove(&port);
        // Its kept connections close: the instance stops next.
        self.shared.pool.forget(&port);
        left
    }

    pub fn view(&self) -> ProxyView {
        let up = self.upstream();
        let active = self
            .shared
            .tracks
            .lock()
            .unwrap()
            .values()
            .map(|t| t.active.load(Ordering::SeqCst))
            .sum();
        ProxyView {
            port: self.shared.port,
            upstream: up.as_ref().map(|u| u.port),
            build: up.and_then(|u| u.build),
            pending: self.shared.pending.lock().unwrap().clone(),
            active,
            served: self.shared.served.load(Ordering::SeqCst),
            last_error: self.shared.last_error.lock().unwrap().clone(),
        }
    }
}

fn text(status: StatusCode, state: &str, body: String) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(body)).map_err(|n| match n {}).boxed());
    *r.status_mut() = status;
    let h = r.headers_mut();
    h.insert("content-type", "text/plain; charset=utf-8".parse().unwrap());
    if let Ok(v) = state.parse() {
        h.insert("x-devstack-state", v);
    }
    r
}

async fn wait_upstream(sh: &Shared) -> Result<Upstream, (String, String)> {
    let mut rx = sh.upstream.subscribe();
    let t0 = Instant::now();
    loop {
        if let Some(u) = rx.borrow_and_update().clone() {
            return Ok(u);
        }
        let waiting = sh.waiting.lock().unwrap().clone();
        match waiting {
            Waiting::Refuse(reason) => return Err(("stopped".into(), reason)),
            Waiting::Hold(max) => {
                let Some(left) = max.checked_sub(t0.elapsed()) else {
                    return Err((
                        "starting".into(),
                        format!("`{}` is still starting after {} s", sh.name, max.as_secs()),
                    ));
                };
                // Wake on a new upstream, or recheck the mode now and then.
                let _ =
                    tokio::time::timeout(left.min(Duration::from_millis(500)), rx.changed()).await;
            }
        }
    }
}

/// Resolves once the drain abort for this upstream is set (never, if its
/// sender is gone). Holds no lock across the await, so the future is `Send`.
async fn aborted(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Remove the hop-by-hop headers (RFC 9110 §7.6.1): those `Connection`
/// names and the fixed ones. An upgrade keeps `Connection` and `Upgrade`,
/// which carry it to the next hop.
pub fn strip_hop_by_hop(h: &mut hyper::HeaderMap, upgrade: bool) {
    let named: Vec<hyper::header::HeaderName> = h
        .get_all(hyper::header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|n| hyper::header::HeaderName::from_bytes(n.trim().as_bytes()).ok())
        .collect();
    for n in named {
        if !(upgrade && n == hyper::header::UPGRADE) {
            h.remove(n);
        }
    }
    // The proxy login headers are this hop's too: a visitor's never reaches
    // the service (review before 0.52.0).
    for n in [
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
    ] {
        h.remove(n);
    }
    if !upgrade {
        h.remove(hyper::header::CONNECTION);
        h.remove(hyper::header::UPGRADE);
    }
}

/// A new connection to `port`.
async fn sender(port: u16) -> Result<Sender, String> {
    let stream = connect(port).await.map_err(|e| e.to_string())?;
    let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(conn.with_upgrades());
    Ok(sender)
}

/// Keep `sender` for the next request to `port`, once its connection is
/// idle again (the response is read to its end), unless it closes.
async fn give_back(sh: &Shared, port: u16, sender: Sender) {
    sh.pool.give_back(port, sender).await;
    // The upstream may have changed meanwhile; a drained port keeps nothing.
    if sh.upstream.borrow().as_ref().is_none_or(|u| u.port != port) {
        sh.pool.forget(&port);
    }
}

async fn connect(port: u16) -> std::io::Result<TcpStream> {
    let s = crate::loopback::connect(port).await?;
    // Small writes go out at once: without, every request after the first on
    // a kept-alive connection waits for a delayed ACK (about 40 ms on Linux).
    let _ = s.set_nodelay(true);
    Ok(s)
}

/// What a request through a public link (Cloudflare) is told when the
/// service does not answer: nothing of the machine behind it.
pub const PUBLIC_UNAVAILABLE: &str = "The service is not available right now.\n";

/// The diagnostic line of a request that failed on its way to the upstream,
/// with the way it went (`connpool::error_chain`): one under load leaves
/// nothing else to tell its cause by (#722). One line per service and port
/// every ten seconds, with how many were left out: a burst (a backend
/// restarting under a polling page, a public link) does not push every other
/// line out of the log. The request's path stays in the file (`request_path`,
/// `diag::LOCAL_ONLY`): it is the application's, and may hold a token. The
/// line it wrote, if any.
fn upstream_error(
    service: &str,
    port: u16,
    method: &str,
    path: &str,
    error: &str,
) -> Option<serde_json::Value> {
    let fields = serde_json::json!({ "service": service, "port": port,
                                     "method": method, "request_path": path, "error": error });
    crate::diag::warn_limited(
        &format!("upstream_error:{service}:{port}"),
        "upstream_error",
        fields.clone(),
    )
    .then_some(fields)
}

async fn handle(
    sh: Arc<Shared>,
    client: Arc<Bound<u16, Body>>,
    mut req: Request<Incoming>,
) -> Result<Response<Body>, Infallible> {
    // A visitor of a public link (review before 0.60.0) learns that the
    // service does not answer, not its name, its port or why: that is in the
    // daemon's log and the dashboard.
    let public = devstack_node::connpool::through_cloudflare(req.headers());
    let up = match wait_upstream(&sh).await {
        Ok(u) => u,
        Err((state, reason)) => {
            let body = if public {
                PUBLIC_UNAVAILABLE.to_string()
            } else {
                format!("devstack: {reason}\n")
            };
            return Ok(text(StatusCode::SERVICE_UNAVAILABLE, &state, body));
        }
    };
    let track = sh.track(up.port);
    track.active.fetch_add(1, Ordering::SeqCst);
    let guard = Active(track.clone());
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    let fail = |e: String| {
        upstream_error(&sh.name, up.port, &method, &path, &e);
        *sh.last_error.lock().unwrap() = Some(e.clone());
        let body = if public {
            PUBLIC_UNAVAILABLE.to_string()
        } else {
            format!("devstack: `{}` (port {}): {e}\n", sh.name, up.port)
        };
        Ok(text(StatusCode::BAD_GATEWAY, "upstream-error", body))
    };

    // A public link's tunnel carries many visitors on one connection: it
    // binds no login (review before 0.53.0).
    if public {
        client.shared();
    }
    let client_upgrade = req
        .headers()
        .contains_key(hyper::header::UPGRADE)
        .then(|| hyper::upgrade::on(&mut req));
    strip_hop_by_hop(req.headers_mut(), client_upgrade.is_some());
    // A kept connection the upstream closed while it was idle: the request
    // goes out once more on a new one where that is safe (`connpool`).
    let (sender, mut resp) = match sh
        .pool
        .send(&up.port, &client, req.map(BodyExt::boxed), || {
            sender(up.port)
        })
        .await
    {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    sh.served.fetch_add(1, Ordering::Relaxed);
    if sh.last_error.lock().unwrap().is_some() {
        *sh.last_error.lock().unwrap() = None; // it answers again
    }
    let upgraded = resp.status() == StatusCode::SWITCHING_PROTOCOLS && client_upgrade.is_some();
    strip_hop_by_hop(resp.headers_mut(), upgraded);
    {
        let h = resp.headers_mut();
        if let Some(b) = up.build.as_deref().and_then(|b| b.parse().ok()) {
            h.insert("x-devstack-build", b);
        }
        if let Some(p) = sh
            .pending
            .lock()
            .unwrap()
            .as_deref()
            .and_then(|p| p.parse().ok())
        {
            h.insert("x-devstack-pending", p);
        }
    }
    let mut abort = track.abort.subscribe();

    if resp.status() == StatusCode::SWITCHING_PROTOCOLS
        && let Some(client_upgrade) = client_upgrade
    {
        let upstream_upgrade = hyper::upgrade::on(&mut resp);
        tokio::spawn(async move {
            let _guard = guard;
            if let (Ok(c), Ok(u)) = (client_upgrade.await, upstream_upgrade.await) {
                let (mut c, mut u) = (TokioIo::new(c), TokioIo::new(u));
                tokio::select! {
                    _ = tokio::io::copy_bidirectional(&mut c, &mut u) => {}
                    _ = aborted(&mut abort) => {}
                }
            }
        });
        let (parts, _) = resp.into_parts();
        return Ok(Response::from_parts(
            parts,
            Full::new(Bytes::new()).map_err(|n| match n {}).boxed(),
        ));
    }

    // Stream the body through a task that also listens for the drain abort;
    // a body of known length is let finish (cut, it is a network error for
    // the client, not something to retry). A body read to its end leaves its
    // connection for the next request.
    let (parts, mut body) = resp.into_parts();
    let bounded = parts.headers.contains_key(hyper::header::CONTENT_LENGTH);
    let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, hyper::Error>>(16);
    let port = up.port;
    tokio::spawn(async move {
        let _guard = guard;
        let complete = loop {
            tokio::select! {
                frame = body.frame() => match frame {
                    Some(Ok(f)) => if tx.send(Ok(f)).await.is_err() { break false },
                    Some(Err(e)) => { let _ = tx.send(Err(e)).await; break false },
                    None => break true,
                },
                _ = aborted(&mut abort), if !bounded => break false,
            }
        };
        if complete && let Some(sender) = sender {
            give_back(&sh, port, sender).await;
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Ok(Response::from_parts(parts, StreamBody::new(stream).boxed()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};

    /// A tiny upstream: `/` answers its name, `/stream` streams lines until closed.
    fn upstream(rt: &tokio::runtime::Runtime, name: &'static str) -> u16 {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        l.set_nonblocking(true).unwrap();
        rt.spawn(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            loop {
                let (s, _) = l.accept().await.unwrap();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |r: Request<Incoming>| async move {
                        if r.uri().path() == "/stream" {
                            let (tx, rx) = mpsc::channel::<Result<Frame<Bytes>, Infallible>>(4);
                            tokio::spawn(async move {
                                for i in 0.. {
                                    let line = Bytes::from(format!("data: {name} {i}\n\n"));
                                    if tx.send(Ok(Frame::data(line))).await.is_err() {
                                        break;
                                    }
                                    tokio::time::sleep(Duration::from_millis(50)).await;
                                }
                            });
                            let body =
                                StreamBody::new(tokio_stream::wrappers::ReceiverStream::new(rx));
                            return Ok::<_, Infallible>(Response::new(body.boxed()));
                        }
                        Ok(Response::new(Full::new(Bytes::from(name)).boxed()))
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(s), svc)
                        .await;
                });
            }
        });
        port
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    }

    /// One request on a kept-alive connection; returns (status, headers, body).
    fn get(conn: &mut std::net::TcpStream, path: &str) -> (u16, String, String) {
        get_as(conn, path, None)
    }

    /// The same, with an `Authorization` header.
    fn get_as(
        conn: &mut std::net::TcpStream,
        path: &str,
        auth: Option<&str>,
    ) -> (u16, String, String) {
        let auth = auth.map_or(String::new(), |a| format!("Authorization: {a}\r\n"));
        get_with(conn, path, &auth)
    }

    /// The same, with `headers` (each line ending in `\r\n`).
    fn get_with(
        conn: &mut std::net::TcpStream,
        path: &str,
        headers: &str,
    ) -> (u16, String, String) {
        write!(conn, "GET {path} HTTP/1.1\r\nHost: x\r\n{headers}\r\n").unwrap();
        let mut r = BufReader::new(conn.try_clone().unwrap());
        let mut head = String::new();
        loop {
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let status = head[9..12].parse().unwrap();
        let lower = head.to_ascii_lowercase();
        let body = if let Some(i) = lower.find("content-length: ") {
            let n: usize = lower[i + 16..]
                .split("\r\n")
                .next()
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let mut b = vec![0; n];
            r.read_exact(&mut b).unwrap();
            String::from_utf8(b).unwrap()
        } else {
            // chunked: one chunk is enough for these tests
            let mut size = String::new();
            r.read_line(&mut size).unwrap();
            let n = usize::from_str_radix(size.trim(), 16).unwrap();
            let mut b = vec![0; n + 2];
            r.read_exact(&mut b).unwrap();
            let mut end = String::new();
            r.read_line(&mut end).unwrap();
            r.read_line(&mut end).unwrap();
            String::from_utf8_lossy(&b[..n]).into_owned()
        };
        (status, lower, body)
    }

    #[test]
    fn flips_on_a_kept_alive_connection_and_tags_the_build() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (a, b) = (upstream(&rt, "a"), upstream(&rt, "b"));
        let port = free_port();
        let p = Proxy::bind("api", port, rt.handle()).unwrap();
        p.set_upstream(Some(Upstream {
            port: a,
            build: Some("b1".into()),
        }));
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (s, h, body) = get(&mut c, "/");
        assert_eq!((s, body.as_str()), (200, "a"));
        assert!(h.contains("x-devstack-build: b1"), "{h}");
        p.set_upstream(Some(Upstream {
            port: b,
            build: Some("b2".into()),
        }));
        p.set_pending(Some("building".into()));
        let (_, h, body) = get(&mut c, "/");
        assert_eq!(
            body, "b",
            "the next request on the same connection goes to the new upstream"
        );
        assert!(
            h.contains("x-devstack-build: b2") && h.contains("x-devstack-pending: building"),
            "{h}"
        );
    }

    /// An upstream that logs a connection in as Kestrel does with NTLM:
    /// `NTLM t1` gets the challenge `NTLM t2`, `NTLM t3` on the same
    /// connection after it logs the connection in, and a logged-in
    /// connection answers 200 without credentials; anything else is 401.
    fn ntlm_upstream(rt: &tokio::runtime::Runtime) -> u16 {
        use std::sync::atomic::AtomicU8;
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        l.set_nonblocking(true).unwrap();
        rt.spawn(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            loop {
                let (s, _) = l.accept().await.unwrap();
                let login = Arc::new(AtomicU8::new(0));
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |r: Request<Incoming>| {
                        let login = login.clone();
                        async move {
                            let auth = r
                                .headers()
                                .get("authorization")
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("")
                                .to_string();
                            let (status, challenge) = match auth.as_str() {
                                "NTLM t1" => {
                                    login.store(1, Ordering::SeqCst);
                                    (401, Some("NTLM t2"))
                                }
                                "NTLM t3" if login.load(Ordering::SeqCst) == 1 => {
                                    login.store(2, Ordering::SeqCst);
                                    (200, None)
                                }
                                "" if login.load(Ordering::SeqCst) == 2 => (200, None),
                                _ => (401, Some("NTLM")),
                            };
                            let mut resp = Response::new(Full::new(Bytes::from("ok")).boxed());
                            *resp.status_mut() = StatusCode::from_u16(status).unwrap();
                            if let Some(c) = challenge {
                                resp.headers_mut()
                                    .insert("www-authenticate", c.parse().unwrap());
                            }
                            Ok::<_, Infallible>(resp)
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(s), svc)
                        .await;
                });
            }
        });
        port
    }

    /// #569 and the review before 0.52.0, through the proxy: a client
    /// connection logs in over its handshake and stays logged in; another
    /// client connection is not.
    #[test]
    fn a_windows_login_through_the_proxy_stays_with_its_client() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let up = ntlm_upstream(&rt);
        let port = free_port();
        let p = Proxy::bind("api", port, rt.handle()).unwrap();
        p.set_upstream(Some(Upstream {
            port: up,
            build: None,
        }));
        let mut anna = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert_eq!(get_as(&mut anna, "/", Some("NTLM t1")).0, 401);
        assert_eq!(
            get_as(&mut anna, "/", Some("NTLM t3")).0,
            200,
            "the handshake did not stay on one connection"
        );
        assert_eq!(
            get(&mut anna, "/").0,
            200,
            "anna's connection is not logged in"
        );
        let mut ben = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert_eq!(get(&mut ben, "/").0, 401, "ben got anna's login");
        assert_eq!(get(&mut anna, "/").0, 200);
    }

    #[test]
    fn hop_by_hop_headers_stay_on_their_hop() {
        let mut h = hyper::HeaderMap::new();
        for (k, v) in [
            ("connection", "keep-alive, x-private"),
            ("keep-alive", "timeout=5"),
            ("x-private", "1"),
            ("te", "trailers"),
            ("content-type", "text/plain"),
        ] {
            h.insert(k, v.parse().unwrap());
        }
        strip_hop_by_hop(&mut h, false);
        let left: Vec<&str> = h.keys().map(|k| k.as_str()).collect();
        assert_eq!(left, ["content-type"]);
        let mut up = hyper::HeaderMap::new();
        up.insert("connection", "upgrade".parse().unwrap());
        up.insert("upgrade", "websocket".parse().unwrap());
        strip_hop_by_hop(&mut up, true);
        assert!(up.contains_key("connection") && up.contains_key("upgrade"));
    }

    #[test]
    fn connections_to_the_upstream_are_kept_and_errors_clear() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let accepted = Arc::new(AtomicUsize::new(0));
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let up = l.local_addr().unwrap().port();
        l.set_nonblocking(true).unwrap();
        let n = accepted.clone();
        rt.spawn(async move {
            let l = tokio::net::TcpListener::from_std(l).unwrap();
            loop {
                let (s, _) = l.accept().await.unwrap();
                n.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(|_r: Request<Incoming>| async {
                        Ok::<_, Infallible>(Response::new(Full::new(Bytes::from("ok"))))
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(s), svc)
                        .await;
                });
            }
        });
        let port = free_port();
        let p = Proxy::bind("api", port, rt.handle()).unwrap();
        // Nothing listens there: an error, gone with the next upstream.
        p.set_upstream(Some(Upstream {
            port: free_port(),
            build: None,
        }));
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert_eq!(get(&mut c, "/").0, 502);
        assert!(p.view().last_error.is_some());
        p.set_upstream(Some(Upstream {
            port: up,
            build: None,
        }));
        assert!(p.view().last_error.is_none());
        for _ in 0..5 {
            // A new client connection each time: the upstream one is kept.
            let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
            assert_eq!(get(&mut c, "/").2, "ok");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "one upstream connection"
        );
    }

    #[test]
    fn a_burst_of_failures_is_one_line_and_the_path_stays_here() {
        // Review before 0.60.0: a 502 per request filled the log, and the
        // application's path (a token, an address) went to the pool.
        let line = upstream_error("burst-api", 4100, "GET", "/reset/tok-123", "refused")
            .expect("the first of a burst is written");
        let out = serde_json::Value::Object(crate::diag::outbound(line.as_object().unwrap()));
        assert!(!out.to_string().contains("tok-123"), "{out}");
        assert_eq!(
            (&out["service"], &out["port"], &out["method"]),
            (&"burst-api".into(), &4100.into(), &"GET".into()),
            "{out}"
        );
        assert_eq!(line["request_path"], "/reset/tok-123", "kept in the file");
        for _ in 0..50 {
            assert!(upstream_error("burst-api", 4100, "GET", "/", "refused").is_none());
        }
        assert!(
            upstream_error("burst-api", 4101, "GET", "/", "refused").is_some(),
            "another port is a burst of its own"
        );
    }

    #[test]
    fn a_public_link_learns_nothing_of_the_inside() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let port = free_port();
        let p = Proxy::bind("secret-api", port, rt.handle()).unwrap();
        let cf = "cf-ray: 8f1-FRA\r\n";
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (s, _, body) = get_with(&mut c, "/", cf);
        assert_eq!(s, 503);
        assert!(!body.contains("secret-api"), "{body}");
        let dead = free_port();
        p.set_upstream(Some(Upstream {
            port: dead,
            build: None,
        }));
        let (s, _, body) = get_with(&mut c, "/", cf);
        assert_eq!(s, 502);
        assert!(
            !body.contains("secret-api") && !body.contains(&dead.to_string()),
            "{body}"
        );
        // Here, the whole story.
        let (s, _, body) = get(&mut c, "/");
        assert_eq!(s, 502);
        assert!(body.contains("secret-api") && body.contains(&dead.to_string()));
    }

    #[test]
    fn holds_while_starting_and_refuses_when_stopped() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let a = upstream(&rt, "a");
        let port = free_port();
        let p = Proxy::bind("api", port, rt.handle()).unwrap();

        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let (s, h, body) = get(&mut c, "/");
        assert_eq!(s, 503);
        assert!(
            h.contains("x-devstack-state: stopped") && body.contains("not started"),
            "{h}{body}"
        );

        p.set_waiting(Waiting::Hold(Duration::from_secs(5)));
        let p2 = p.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            p2.set_upstream(Some(Upstream {
                port: a,
                build: None,
            }));
        });
        let t0 = Instant::now();
        let (s, _, body) = get(&mut c, "/");
        assert_eq!((s, body.as_str()), (200, "a"), "held, then served");
        assert!(t0.elapsed() >= Duration::from_millis(250));
        t.join().unwrap();
    }

    #[test]
    fn a_closed_proxy_lets_go_of_the_connections_it_accepted() {
        // A browser kept its connection to a stopped lane's port and was
        // answered 503 on it by that lane, while the next lane on the same
        // port ran.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let a = upstream(&rt, "a");
        let port = free_port();
        let p = Proxy::bind("web", port, rt.handle()).unwrap();
        p.set_upstream(Some(Upstream {
            port: a,
            build: None,
        }));
        let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        assert_eq!(get(&mut c, "/").2, "a");

        // As `lane stop` leaves it: refusing, then closed.
        p.set_upstream(None);
        p.set_waiting(Waiting::Refuse("`web` is stopped".into()));
        p.close();
        std::thread::sleep(Duration::from_millis(300));

        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = write!(c, "GET / HTTP/1.1\r\nHost: x\r\n\r\n");
        let mut got = Vec::new();
        let ended = match c.read_to_end(&mut got) {
            Ok(_) => true,
            Err(e) => !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
        };
        assert!(
            ended && !String::from_utf8_lossy(&got).contains("HTTP/1.1 503"),
            "the connection is closed, not answered: {}",
            String::from_utf8_lossy(&got)
        );
    }

    #[test]
    fn drain_closes_a_stream_after_the_deadline() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (a, b) = (upstream(&rt, "a"), upstream(&rt, "b"));
        let port = free_port();
        let p = Proxy::bind("api", port, rt.handle()).unwrap();
        p.set_upstream(Some(Upstream {
            port: a,
            build: None,
        }));

        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(s, "GET /stream HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        let mut line = String::new();
        while !line.contains("data: a") {
            line.clear();
            r.read_line(&mut line).unwrap();
        }
        assert_eq!(p.active(a), 1);
        p.set_upstream(Some(Upstream {
            port: b,
            build: None,
        }));
        let t0 = Instant::now();
        assert_eq!(
            p.drain(a, Duration::from_millis(300)),
            1,
            "one stream left at the deadline"
        );
        assert!(t0.elapsed() >= Duration::from_millis(300));
        // The client sees the end of the chunked body (the final zero chunk).
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut ended = false;
        for _ in 0..200 {
            line.clear();
            if r.read_line(&mut line).unwrap_or(0) == 0 {
                break;
            }
            if line == "0\r\n" {
                ended = true;
                break;
            }
        }
        assert!(ended, "the stream was closed for the client");
        assert_eq!(p.active(a), 0);
    }
}
