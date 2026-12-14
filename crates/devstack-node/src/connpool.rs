//! Kept HTTP/1.1 connections to upstreams, per key (#556). A proxy that
//! opens a connection per request and closes it first leaves each one in
//! `TIME_WAIT` on its side for two minutes; under the load of a test suite
//! that drains the ephemeral ports (Windows has 16384). A connection goes
//! back once its answer is read to its end ([`GiveBack`]); one the browser
//! leaves early, or an upgraded one, does not.
//!
//! Used by the static server's forwards, the public link router, the hub's
//! way to a daemon and the service proxy (`devstack-daemon`, `proxy.rs`),
//! which also forgets an instance's connections when it drains it.
//!
//! An upstream closes a connection that sat idle for its keep-alive timeout
//! (Node.js 5 s, gunicorn 2 s, Kestrel 130 s). A request written on it just
//! as the close arrives fails although the upstream never saw it: hyper
//! hands it back unsent only if it noticed the close first, otherwise it
//! reports the connection closed before an answer. [`Pool::send`] sends such
//! a request once more on a new connection when that is safe ([`replay`]),
//! and a connection idle for longer than [`IDLE_FOR`] is not reused at all.

use bytes::Bytes;
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::client::conn::http1::SendRequest;
use hyper::{Method, Request, Response};
use std::collections::HashMap;
use std::hash::Hash;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// Idle connections kept per key, unless a pool says otherwise.
pub const IDLE_MAX: usize = 32;

/// How long a connection may sit idle and still take the next request.
/// Below the 5 s keep-alive of Node.js (Vite, Express, Next.js), the most
/// common upstream in a stack, so the race with its close is rare; the
/// retry in [`Pool::send`] covers the rest (gunicorn closes after 2 s, a
/// server may close for its own reasons). Not lower: a connection dropped
/// here leaves its `TIME_WAIT` on this side, and that costs nothing at one
/// per four idle seconds, while a connection busy under load (the case of
/// #556) never sits idle that long. An upstream that keeps connections
/// longer (Kestrel 130 s, nginx 75 s) only gets a new one after a pause.
pub const IDLE_FOR: Duration = Duration::from_secs(4);

/// An idle connection and since when it is idle.
type Idle<B> = (SendRequest<B>, Instant);

pub struct Pool<K, B> {
    /// Per key, the idle connections, the newest last.
    idle: Mutex<HashMap<K, Vec<Idle<B>>>>,
    max: usize,
    idle_for: Duration,
}

impl<K, B> std::fmt::Debug for Pool<K, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pool")
            .field("max", &self.max)
            .field("idle_for", &self.idle_for)
            .finish()
    }
}

impl<K, B> Pool<K, B>
where
    K: Eq + Hash + Clone + Send + 'static,
    B: Body + Send + 'static,
{
    pub fn new(max: usize) -> Arc<Self> {
        Self::idle_for(max, IDLE_FOR)
    }

    /// A pool whose connections are not reused after `idle_for` idle.
    pub fn idle_for(max: usize, idle_for: Duration) -> Arc<Self> {
        Arc::new(Self {
            idle: Mutex::new(HashMap::new()),
            max,
            idle_for,
        })
    }

    /// An idle connection for `key` that can take a request, if there is one.
    pub fn kept(&self, key: &K) -> Option<SendRequest<B>> {
        self.kept_idle(key).map(|(s, _)| s)
    }

    /// [`Self::kept`], with how long the connection was idle.
    fn kept_idle(&self, key: &K) -> Option<(SendRequest<B>, Duration)> {
        let mut idle = self.idle.lock().unwrap();
        let list = idle.get_mut(key)?;
        while let Some((s, since)) = list.pop() {
            if since.elapsed() >= self.idle_for {
                // The newest is too old, so are the others: all close.
                list.clear();
                return None;
            }
            if s.is_ready() {
                return Some((s, since.elapsed()));
            }
            // closed meanwhile: next
        }
        None
    }

    /// Keep `sender` for `key` once its connection is idle again, unless it
    /// closes or `max` are kept already.
    pub async fn give_back(&self, key: K, mut sender: SendRequest<B>) {
        if sender.ready().await.is_err() {
            return;
        }
        let mut idle = self.idle.lock().unwrap();
        let list = idle.entry(key).or_default();
        list.retain(|(_, since)| since.elapsed() < self.idle_for);
        if list.len() < self.max {
            list.push((sender, Instant::now()));
        }
    }

    /// Close the idle connections of `key` (an upstream that goes away).
    pub fn forget(&self, key: &K) {
        self.idle.lock().unwrap().remove(key);
    }

    /// How many idle connections `key` has that may still be reused (for
    /// tests and views).
    pub fn idle(&self, key: &K) -> usize {
        self.idle.lock().unwrap().get(key).map_or(0, |l| {
            l.iter()
                .filter(|(_, since)| since.elapsed() < self.idle_for)
                .count()
        })
    }

    /// Send `req` on a kept connection for `key`, else on one `connect`
    /// opens. A kept one the upstream closed while it was idle fails the
    /// request without an answer; it goes out once more on a new connection
    /// if hyper hands it back unsent, or if it can be sent twice
    /// ([`replay`]) and the error is that close ([`closed_unanswered`]).
    /// A new connection is never tried twice: its failure is the upstream's.
    ///
    /// `client` is the client connection the request came on: a connection
    /// a login bound to it ([`Bound`]) takes the request first, and a
    /// connection whose request or answer binds a login becomes its.
    ///
    /// The connection comes back with the answer, to give back once that is
    /// read; `None` when it is bound to `client` and serves no one else.
    pub async fn send<F, Fut>(
        &self,
        key: &K,
        client: &Bound<K, B>,
        mut req: Request<B>,
        connect: F,
    ) -> Result<(Option<SendRequest<B>>, Response<Incoming>), String>
    where
        B: Default,
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<SendRequest<B>, String>>,
    {
        // Every later request of a client connection a login bound goes
        // over that connection, credentials or not: the login is the
        // connection's. Closed meanwhile, the binding ends.
        // What failed before a new connection was tried, for its error: a
        // 502 says which way the request went (#722).
        let mut before: Option<String> = None;
        if let Some(mut s) = client.take(key)
            && s.ready().await.is_ok()
        {
            let copy = replay(&req);
            match s.try_send_request(req).await {
                Ok(r) => {
                    client.put(key.clone(), s);
                    return Ok((None, r));
                }
                Err(e) => match again(e, copy) {
                    Ok(back) => {
                        req = back;
                        before = Some("the connection bound to this client".into());
                    }
                    Err((e, why)) => {
                        return Err(format!(
                            "{} (on the connection bound to this client; {why})",
                            error_chain(&e)
                        ));
                    }
                },
            }
        }
        let credentials = req.headers().clone();
        let reusable = |s: SendRequest<B>, r: &Response<Incoming>| {
            if binds_connection(&credentials, r.headers()) {
                client.put(key.clone(), s);
                None
            } else {
                Some(s)
            }
        };
        let req = match self.kept_idle(key) {
            None => req,
            Some((mut s, idle)) => {
                let copy = replay(&req);
                let kept = format!("a kept connection idle {} ms", idle.as_millis());
                match s.try_send_request(req).await {
                    Ok(r) => return Ok((reusable(s, &r), r)),
                    Err(e) => match again(e, copy) {
                        Ok(req) => {
                            before = Some(kept);
                            req
                        }
                        Err((e, why)) => {
                            return Err(format!("{} (on {kept}; {why})", error_chain(&e)));
                        }
                    },
                }
            }
        };
        let after = |what: String| match &before {
            Some(b) => format!("{what} (on a new connection, sent again after {b} failed)"),
            None => format!("{what} (on a new connection)"),
        };
        let mut s = connect().await.map_err(after)?;
        let r = s
            .send_request(req)
            .await
            .map_err(|e| after(error_chain(&e)))?;
        Ok((reusable(s, &r), r))
    }
}

/// The connection to an upstream that one client connection is bound to,
/// once a login tied to the connection went over it ([`binds_connection`],
/// #569): every later request of that client connection goes over it, as
/// Windows Negotiate/NTLM needs its handshake and what follows on one
/// connection, and it never goes back to the pool, so no other client gets
/// the login. It closes with the client connection (dropping this). One per
/// client connection, which each proxy creates as it accepts one.
pub struct Bound<K, B>(
    Mutex<Option<(K, SendRequest<B>)>>,
    std::sync::atomic::AtomicBool,
);

impl<K, B> Default for Bound<K, B> {
    fn default() -> Self {
        Self(Mutex::new(None), true.into())
    }
}

impl<K, B> Bound<K, B> {
    /// A client connection that carries more than one visitor (the public
    /// link router's, from `cloudflared`): it binds no login, and a
    /// connection a login ties is dropped after its answer, never reused.
    pub fn never() -> Self {
        Self(Mutex::new(None), false.into())
    }

    /// This client connection turned out to carry more than one visitor (a
    /// request came through Cloudflare, [`through_cloudflare`]): it binds
    /// nothing from now on, and what it bound goes.
    pub fn shared(&self) {
        self.1.store(false, std::sync::atomic::Ordering::SeqCst);
        self.0.lock().unwrap().take();
    }
}

/// Whether a request came through Cloudflare (a public link's tunnel):
/// Cloudflare sets `cf-ray` on every request it passes, and `cloudflared`
/// carries many visitors on one connection (review before 0.53.0).
pub fn through_cloudflare(headers: &hyper::HeaderMap) -> bool {
    headers.contains_key("cf-ray") || headers.contains_key("cf-connecting-ip")
}

impl<K: PartialEq, B> Bound<K, B> {
    /// The bound connection, if it is to `key`; one to another key (the
    /// upstream changed) is dropped.
    fn take(&self, key: &K) -> Option<SendRequest<B>> {
        let (k, s) = self.0.lock().unwrap().take()?;
        (k == *key).then_some(s)
    }

    /// Bind `s` to this client connection; one that binds nothing ([`Self::never`])
    /// drops it instead, and it serves no one again.
    fn put(&self, key: K, s: SendRequest<B>) {
        if self.1.load(std::sync::atomic::Ordering::SeqCst) {
            *self.0.lock().unwrap() = Some((key, s));
        }
    }

    /// Whether a connection is bound (for tests and views).
    pub fn is_bound(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }
}

/// Whether a request (`request`, its headers) or its answer (`answer`) ties
/// a login to the connection: the Windows schemes (Negotiate, NTLM,
/// Kerberos, CredSSP), which Kestrel and HTTP.sys authenticate per
/// connection. Such a connection stays with its client connection
/// ([`Bound`], #569), as YARP keeps it with the client's. A challenge may
/// offer several schemes in one value (`Negotiate, NTLM`).
pub fn binds_connection(request: &hyper::HeaderMap, answer: &hyper::HeaderMap) -> bool {
    const SCHEMES: [&str; 4] = ["negotiate", "ntlm", "kerberos", "credssp"];
    let bound = |v: &hyper::header::HeaderValue| {
        v.to_str().unwrap_or("").split(',').any(|part| {
            let scheme = part.split_whitespace().next().unwrap_or("");
            SCHEMES.iter().any(|s| scheme.eq_ignore_ascii_case(s))
        })
    };
    request
        .get_all(hyper::header::AUTHORIZATION)
        .iter()
        .any(bound)
        || answer
            .get_all(hyper::header::WWW_AUTHENTICATE)
            .iter()
            .any(bound)
}

/// What to send again on a new connection after a request on a kept one
/// failed with `e`: the request hyper hands back unsent, else `copy` (from
/// [`replay`]) if the upstream closed the connection before it answered;
/// otherwise the error.
/// With the error, why the request was not sent again.
fn again<B>(
    mut e: hyper::client::conn::TrySendError<Request<B>>,
    copy: Option<Request<B>>,
) -> Result<Request<B>, (hyper::Error, &'static str)> {
    if let Some(back) = e.take_message() {
        return Ok(back);
    }
    match copy {
        Some(copy) if closed_unanswered(e.error()) => Ok(copy),
        Some(_) => Err((
            e.into_error(),
            "not sent again: not a close of the connection",
        )),
        None => Err((
            e.into_error(),
            "not sent again: it has a body or is not idempotent",
        )),
    }
}

/// `e` with each of its causes, an I/O error with its kind: what a 502
/// says of why the connection to the upstream failed (#722). hyper's own
/// text alone ("error writing a body to connection") is the same for a
/// reset, a closed pipe and a write that timed out.
pub fn error_chain(e: &hyper::Error) -> String {
    let mut out = e.to_string();
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        match s.downcast_ref::<std::io::Error>() {
            Some(io) => out.push_str(&format!(": {io} ({:?})", io.kind())),
            None => out.push_str(&format!(": {s}")),
        }
        source = s.source();
    }
    out
}

/// A copy of `req` to send again if the first is lost to a closed kept
/// connection: only for a method that is idempotent (RFC 9110 §9.2.2), and
/// a request without a body. Its extensions are not copied. As browsers and
/// Go's `net/http` do: the upstream may have seen the first one, which an
/// idempotent request allows; one with a body is not kept to be sent twice.
pub fn replay<B: Body + Default>(req: &Request<B>) -> Option<Request<B>> {
    let idempotent = matches!(
        *req.method(),
        Method::GET | Method::HEAD | Method::OPTIONS | Method::TRACE | Method::PUT | Method::DELETE
    );
    if !idempotent || req.body().size_hint().exact() != Some(0) {
        return None;
    }
    let mut copy = Request::new(B::default());
    *copy.method_mut() = req.method().clone();
    *copy.uri_mut() = req.uri().clone();
    *copy.version_mut() = req.version();
    *copy.headers_mut() = req.headers().clone();
    Some(copy)
}

/// Whether `e` is the upstream closing the connection before any answer:
/// hyper's "connection closed before message completed", or the reset a
/// request written on a closed connection meets (on Windows an abort).
pub fn closed_unanswered(e: &hyper::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    if e.is_incomplete_message() {
        return true;
    }
    let mut source = std::error::Error::source(e);
    while let Some(s) = source {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            return matches!(io.kind(), ConnectionReset | ConnectionAborted | BrokenPipe);
        }
        source = s.source();
    }
    false
}

/// The body of an answer that gives its connection back to the pool once it
/// is read to its end. Dropped before that (the browser went away, a stream
/// that does not end), the connection goes with it.
pub struct GiveBack<K, B> {
    body: Incoming,
    back: Option<Back<K, B>>,
}

/// Where a connection goes at the end of its answer.
type Back<K, B> = (Arc<Pool<K, B>>, K, SendRequest<B>);

impl<K, B> std::fmt::Debug for GiveBack<K, B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GiveBack")
            .field("body", &self.body)
            .field("pending", &self.back.is_some())
            .finish()
    }
}

impl<K, B> GiveBack<K, B>
where
    K: Eq + Hash + Clone + Send + 'static,
    B: Body + Send + 'static,
{
    /// `resp`'s body, giving `sender` back to `pool` under `key` at its end
    /// (none: the connection goes with the answer).
    pub fn wrap(
        pool: Arc<Pool<K, B>>,
        key: K,
        sender: Option<SendRequest<B>>,
        resp: Response<Incoming>,
    ) -> Response<Self> {
        let (parts, body) = resp.into_parts();
        let mut wrapped = Self {
            body,
            back: sender.map(|s| (pool, key, s)),
        };
        // An empty answer (a 204, a HEAD) may never be polled.
        if wrapped.body.is_end_stream() {
            wrapped.done();
        }
        Response::from_parts(parts, wrapped)
    }

    fn done(&mut self) {
        if let Some((pool, key, sender)) = self.back.take() {
            tokio::spawn(async move { pool.give_back(key, sender).await });
        }
    }
}

impl<K, B> Body for GiveBack<K, B>
where
    K: Eq + Hash + Clone + Send + Unpin + 'static,
    B: Body + Send + 'static,
{
    type Data = Bytes;
    type Error = hyper::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, hyper::Error>>> {
        let this = self.get_mut();
        let r = Pin::new(&mut this.body).poll_frame(cx);
        match &r {
            // A body of known length is not polled after its last frame:
            // its end is `is_end_stream` then, not a `None`.
            Poll::Ready(None) => this.done(),
            Poll::Ready(Some(Ok(_))) if this.body.is_end_stream() => this.done(),
            Poll::Ready(Some(Err(_))) => this.back = None, // broken: not reused
            _ => {}
        }
        r
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.body.size_hint()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::{BodyExt, Full};
    use hyper_util::rt::TokioIo;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    type B = Full<Bytes>;

    /// How the test upstream treats the requests on one connection.
    #[derive(Clone, Copy)]
    enum Upstream {
        /// Answers the first, then closes on the next without an answer:
        /// what a request meets that is written as the upstream's keep-alive
        /// timeout closes the connection.
        ClosesKept,
        /// Closes on every request without an answer.
        ClosesAll,
        /// Answers the first request of the first connection only, then
        /// closes on every request without an answer: a request sent again
        /// on a new connection fails there too.
        ServesOnce,
        /// Windows NTLM as Kestrel does it, per connection: a request without
        /// credentials gets the challenge (401 `NTLM`), `NTLM t1` the second
        /// leg (401 `NTLM t2`), `NTLM t3` on the same connection after it
        /// 200, and from then on the connection is logged in: a request
        /// without credentials on it gets 200 too. `Basic` gets 200.
        Ntlm,
    }

    /// A raw HTTP/1.1 upstream; counts the connections it accepted.
    async fn upstream(mode: Upstream) -> (u16, Arc<AtomicUsize>) {
        let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = l.local_addr().unwrap().port();
        let conns = Arc::new(AtomicUsize::new(0));
        let c = conns.clone();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let nth = c.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let mut served = 0;
                    // `Ntlm`: 0 nothing, 1 challenged (t2 sent), 2 logged in.
                    let mut login = 0;
                    loop {
                        // One request head (the tests' bodies are tiny).
                        let mut head = Vec::new();
                        let mut b = [0u8; 1024];
                        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                            match s.read(&mut b).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => head.extend_from_slice(&b[..n]),
                            }
                        }
                        let close = match mode {
                            Upstream::ClosesKept => served > 0,
                            Upstream::ClosesAll => true,
                            Upstream::ServesOnce => served > 0 || nth > 1,
                            Upstream::Ntlm => false,
                        };
                        if close {
                            return; // dropped: closed, no answer
                        }
                        served += 1;
                        let head = String::from_utf8_lossy(&head).to_ascii_lowercase();
                        const OK: &[u8] = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok";
                        const CHALLENGE: &[u8] = b"HTTP/1.1 401 Unauthorized\r\nwww-authenticate: NTLM\r\ncontent-length: 0\r\n\r\n";
                        let answer: &[u8] = match mode {
                            Upstream::Ntlm if head.contains("\r\nauthorization: ntlm t1") => {
                                login = 1;
                                b"HTTP/1.1 401 Unauthorized\r\nwww-authenticate: NTLM t2\r\ncontent-length: 0\r\n\r\n"
                            }
                            Upstream::Ntlm if head.contains("\r\nauthorization: ntlm t3") => {
                                if login == 1 {
                                    login = 2;
                                    OK
                                } else {
                                    CHALLENGE
                                }
                            }
                            Upstream::Ntlm if head.contains("\r\nauthorization: basic") => OK,
                            Upstream::Ntlm if login == 2 => OK,
                            Upstream::Ntlm => CHALLENGE,
                            _ => OK,
                        };
                        if s.write_all(answer).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (port, conns)
    }

    async fn connect(port: u16) -> Result<SendRequest<B>, String> {
        let s = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| e.to_string())?;
        let (sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(conn);
        Ok(sender)
    }

    fn request(method: &str, body: &'static str) -> Request<B> {
        Request::builder()
            .method(method)
            .uri("/")
            .header("host", "127.0.0.1")
            .body(Full::new(Bytes::from_static(body.as_bytes())))
            .unwrap()
    }

    /// A request through `pool`, its answer read to its end; the status or
    /// the error the proxy would turn into a 502.
    async fn through(pool: &Arc<Pool<(), B>>, port: u16, req: Request<B>) -> Result<u16, String> {
        through_on(pool, &Bound::default(), port, req).await
    }

    /// The same, as a request of the client connection `client`.
    async fn through_on(
        pool: &Arc<Pool<(), B>>,
        client: &Bound<(), B>,
        port: u16,
        req: Request<B>,
    ) -> Result<u16, String> {
        let (sender, resp) = pool.send(&(), client, req, || connect(port)).await?;
        let status = resp.status().as_u16();
        let body = GiveBack::wrap(pool.clone(), (), sender, resp);
        body.into_body()
            .collect()
            .await
            .map_err(|e| e.to_string())?;
        Ok(status)
    }

    /// Wait until `pool` keeps a connection again (it goes back in a task).
    async fn kept_again(pool: &Arc<Pool<(), B>>) {
        for _ in 0..200 {
            if pool.idle(&()) == 1 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        panic!("the connection did not go back to the pool");
    }

    #[tokio::test]
    async fn a_kept_connection_the_upstream_closes_is_retried_on_a_new_one() {
        let (port, conns) = upstream(Upstream::ClosesKept).await;
        let pool = Pool::new(IDLE_MAX);
        assert_eq!(through(&pool, port, request("GET", "")).await, Ok(200));
        kept_again(&pool).await;
        // Written on the kept connection, met by the upstream's close.
        assert_eq!(through(&pool, port, request("GET", "")).await, Ok(200));
        assert_eq!(conns.load(Ordering::SeqCst), 2);
        // Any idempotent method without a body.
        for (n, method) in ["OPTIONS", "PUT", "DELETE"].into_iter().enumerate() {
            kept_again(&pool).await;
            assert_eq!(through(&pool, port, request(method, "")).await, Ok(200));
            assert_eq!(conns.load(Ordering::SeqCst), 3 + n, "{method}");
        }
    }

    #[tokio::test]
    async fn a_request_with_a_body_or_not_idempotent_is_not_sent_twice() {
        for (method, body) in [("POST", "x"), ("POST", ""), ("PUT", "x")] {
            let (port, conns) = upstream(Upstream::ClosesKept).await;
            let pool = Pool::new(IDLE_MAX);
            assert_eq!(through(&pool, port, request("GET", "")).await, Ok(200));
            kept_again(&pool).await;
            let e = through(&pool, port, request(method, body)).await;
            assert!(e.is_err(), "{method} {body:?}: {e:?}");
            assert_eq!(conns.load(Ordering::SeqCst), 1, "{method} {body:?}");
        }
    }

    /// #722: a 502 says which way the request went, and the I/O error's
    /// kind, not only hyper's "error writing a body to connection".
    #[tokio::test]
    async fn a_failure_says_which_connection_and_whether_it_was_sent_again() {
        // On a kept one, not sent again: a body.
        let (port, _) = upstream(Upstream::ClosesKept).await;
        let pool = Pool::new(IDLE_MAX);
        assert_eq!(through(&pool, port, request("GET", "")).await, Ok(200));
        kept_again(&pool).await;
        let e = through(&pool, port, request("PUT", "x")).await.unwrap_err();
        assert!(
            e.contains("(on a kept connection idle ")
                && e.contains(" ms; not sent again: it has a body or is not idempotent)"),
            "{e}"
        );
        // Sent again on a new one, which failed too.
        let (port, conns) = upstream(Upstream::ServesOnce).await;
        let pool = Pool::new(IDLE_MAX);
        assert_eq!(through(&pool, port, request("GET", "")).await, Ok(200));
        kept_again(&pool).await;
        let e = through(&pool, port, request("GET", "")).await.unwrap_err();
        assert_eq!(conns.load(Ordering::SeqCst), 2, "{e}");
        assert!(
            e.contains("(on a new connection, sent again after a kept connection idle ")
                && e.ends_with(" ms failed)"),
            "{e}"
        );
        // Only a new one.
        let (port, _) = upstream(Upstream::ClosesAll).await;
        let e = through(&Pool::new(IDLE_MAX), port, request("GET", ""))
            .await
            .unwrap_err();
        assert!(e.ends_with("(on a new connection)"), "{e}");
    }

    #[test]
    fn an_io_cause_is_named_with_its_kind() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let e = rt.block_on(async {
            // A connection whose other end is gone: the request cannot be written.
            let l = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .unwrap();
            let port = l.local_addr().unwrap().port();
            let s = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            drop(l.accept().await.unwrap());
            let (mut sender, conn) = hyper::client::conn::http1::handshake::<_, B>(TokioIo::new(s))
                .await
                .unwrap();
            tokio::spawn(conn);
            sender.send_request(request("GET", "")).await.unwrap_err()
        });
        let text = error_chain(&e);
        assert!(text.starts_with(&e.to_string()), "{text}");
        // An incomplete message has no I/O cause; one that has names its kind.
        if std::error::Error::source(&e).is_some_and(|s| s.is::<std::io::Error>()) {
            assert!(text.ends_with(')'), "{text}");
        }
    }

    #[tokio::test]
    async fn a_request_on_a_new_connection_is_not_sent_twice() {
        let (port, conns) = upstream(Upstream::ClosesAll).await;
        let pool = Pool::new(IDLE_MAX);
        let e = through(&pool, port, request("GET", "")).await;
        assert!(e.is_err(), "{e:?}");
        assert_eq!(conns.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_connection_idle_past_its_bound_is_not_reused() {
        let (port, conns) = upstream(Upstream::ClosesKept).await;
        let pool = Pool::idle_for(IDLE_MAX, Duration::from_millis(200));
        assert_eq!(through(&pool, port, request("GET", "")).await, Ok(200));
        kept_again(&pool).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(pool.idle(&()), 0);
        // Not written on the old connection: the upstream sees no request
        // there, and the answer comes from a new one.
        assert_eq!(through(&pool, port, request("POST", "x")).await, Ok(200));
        assert_eq!(conns.load(Ordering::SeqCst), 2);
    }

    fn with_auth(value: &'static str) -> Request<B> {
        let mut r = request("GET", "");
        r.headers_mut()
            .insert("authorization", value.parse().unwrap());
        r
    }

    /// Security review before 0.53.0, finding 1: the public link router's
    /// client connections are `cloudflared`'s, which carry many visitors. A
    /// login bound there would answer the next visitor as the first one, so
    /// such a client binds nothing and a connection a login ties is never
    /// used again: the handshake fails, as before #569, and nobody inherits.
    #[tokio::test]
    async fn a_shared_client_connection_binds_no_login() {
        let (port, _) = upstream(Upstream::Ntlm).await;
        let pool = Pool::new(IDLE_MAX);
        let shared = Bound::never();
        assert_eq!(
            through_on(&pool, &shared, port, with_auth("NTLM t1")).await,
            Ok(401)
        );
        assert_eq!(
            through_on(&pool, &shared, port, with_auth("NTLM t3")).await,
            Ok(401)
        );
        assert!(!shared.is_bound());
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(pool.idle(&()), 0, "a connection a login tied was kept");
        // The next visitor on the same client connection: no one's login.
        assert_eq!(
            through_on(&pool, &shared, port, request("GET", "")).await,
            Ok(401)
        );
        // A client connection found to come through Cloudflare midway
        // (the service proxy, a static forward) lets its binding go.
        let anna = Bound::default();
        through_on(&pool, &anna, port, with_auth("NTLM t1"))
            .await
            .unwrap();
        through_on(&pool, &anna, port, with_auth("NTLM t3"))
            .await
            .unwrap();
        assert!(anna.is_bound());
        let mut via = request("GET", "");
        via.headers_mut()
            .insert("cf-ray", "8f1-FRA".parse().unwrap());
        assert!(through_cloudflare(via.headers()));
        anna.shared();
        assert!(!anna.is_bound());
        assert_eq!(through_on(&pool, &anna, port, via).await, Ok(401));
        assert!(!through_cloudflare(request("GET", "").headers()));
    }

    /// #569 and the review before 0.52.0: a service that ties its login to
    /// the connection (Windows NTLM, Kestrel's and HTTP.sys's default)
    /// needs the whole handshake, and what follows, on one connection, and
    /// must never take another client's request on it as the first one's.
    #[tokio::test]
    async fn a_connection_bound_login_stays_with_its_client_and_no_other() {
        let (port, conns) = upstream(Upstream::Ntlm).await;
        let pool = Pool::new(IDLE_MAX);
        let anna = Bound::default();
        // The challenge, then the handshake's three legs, then a request
        // without credentials on the logged-in connection.
        assert_eq!(
            through_on(&pool, &anna, port, request("GET", "")).await,
            Ok(401)
        );
        assert_eq!(
            through_on(&pool, &anna, port, with_auth("NTLM t1")).await,
            Ok(401)
        );
        assert_eq!(
            through_on(&pool, &anna, port, with_auth("NTLM t3")).await,
            Ok(200),
            "the handshake went over two connections"
        );
        assert_eq!(
            through_on(&pool, &anna, port, request("GET", "")).await,
            Ok(200)
        );
        assert!(anna.is_bound());
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Another client never gets anna's connection.
        assert_eq!(
            pool.idle(&()),
            0,
            "a connection with a bound login was kept"
        );
        let ben = Bound::default();
        assert_eq!(
            through_on(&pool, &ben, port, request("GET", "")).await,
            Ok(401),
            "ben got anna's login"
        );
        // Any other answer keeps its connection, as before.
        let before = conns.load(Ordering::SeqCst);
        assert_eq!(through(&pool, port, with_auth("Basic dTpw")).await, Ok(200));
        kept_again(&pool).await;
        assert!(conns.load(Ordering::SeqCst) <= before + 1);
    }

    #[test]
    fn the_windows_schemes_bind_a_connection_however_they_are_written() {
        let h = |name: &'static str, v: &'static str| {
            let mut m = hyper::HeaderMap::new();
            m.append(name, v.parse().unwrap());
            m
        };
        let none = hyper::HeaderMap::new();
        for v in [
            "Negotiate, NTLM",
            "Basic realm=\"x\", NTLM",
            "kerberos",
            "CredSSP abc",
        ] {
            assert!(binds_connection(&none, &h("www-authenticate", v)), "{v}");
        }
        assert!(binds_connection(&h("authorization", "ntlm TlRM"), &none));
        assert!(!binds_connection(
            &h("authorization", "Bearer x"),
            &h("www-authenticate", "Basic realm=\"ntlm\"")
        ));
    }
}
