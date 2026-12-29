//! TLS between the pool's machines (ADR-0027, ADR-0031): servers that know
//! their caller by its client certificate, and a client that knows a node by
//! the member id in its certificate, not by the address it is reached at.

use crate::pki;
use axum::{Extension, Router};
use http_body_util::BodyExt;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, thiserror::Error)]
pub enum TlsError {
    #[error("tls: {0}")]
    Rustls(#[from] rustls::Error),
    #[error("{0}")]
    Pki(#[from] pki::PkiError),
    /// Nothing answered there.
    #[error("{0}")]
    Unreachable(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, TlsError>;

/// The crypto provider of every TLS connection in the pool.
///
/// aws-lc-rs, the one provider that offers a post-quantum key exchange
/// (X25519MLKEM768, preferred); rustls deprecated *ring*'s in 0.23.48 for
/// lacking one (#720). Keep this the only place that names the provider.
pub fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

fn roots(ca_pem: &str) -> Result<Arc<rustls::RootCertStore>> {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(pki::first_der(ca_pem)?))?;
    Ok(Arc::new(roots))
}

fn chain_and_key(
    cert_pem: &str,
    key_pem: &str,
) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
    let pem = |e: rustls_pki_types::pem::Error| TlsError::Other(format!("PEM: {e:?}"));
    let chain = CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(pem)?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).map_err(pem)?;
    Ok((chain, key))
}

/// A server for the pool: `cert_pem`/`key_pem` its own, clients verified
/// against the pool's CA. `require_client`: refuse a connection without a
/// client certificate (a node); else let it in and decide per request (the
/// coordinator, where joining needs none).
pub fn server_config(
    ca_pem: &str,
    cert_pem: &str,
    key_pem: &str,
    require_client: bool,
) -> Result<rustls::ServerConfig> {
    let builder =
        rustls::server::WebPkiClientVerifier::builder_with_provider(roots(ca_pem)?, provider());
    let builder = if require_client {
        builder
    } else {
        builder.allow_unauthenticated()
    };
    let verifier = builder
        .build()
        .map_err(|e| TlsError::Other(format!("client verifier: {e}")))?;
    let (chain, key) = chain_and_key(cert_pem, key_pem)?;
    Ok(rustls::ServerConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(verifier)
        .with_single_cert(chain, key)?)
}

/// A client for the pool: servers verified against the pool's CA, this
/// member's certificate presented.
pub fn client_config(ca_pem: &str, cert_pem: &str, key_pem: &str) -> Result<rustls::ClientConfig> {
    let (chain, key) = chain_and_key(cert_pem, key_pem)?;
    Ok(rustls::ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots(ca_pem)?)
        .with_client_auth_cert(chain, key)?)
}

/// Who is calling: the fingerprint of the client certificate it presented,
/// the member id that certificate was issued to, and where the connection
/// came from.
#[derive(Clone, Debug)]
pub struct Peer {
    pub fp: Option<String>,
    pub member: Option<String>,
    pub addr: std::net::SocketAddr,
}

/// How many connections a pool server holds at once: lanes' tunnels and
/// streams are long-lived, so the limit is generous.
const MAX_CONNECTIONS: usize = 1024;
/// How long a connection may take to send a request's head.
const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Serve `app` over TLS on `listener` until `stop` resolves; every request
/// carries its connection's [`Peer`] as an extension.
pub async fn serve(
    config: rustls::ServerConfig,
    listener: tokio::net::TcpListener,
    app: Router,
    stop: impl std::future::Future<Output = ()>,
) {
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    // Connections at once: past this, the next waits until one closes.
    let open = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    tokio::pin!(stop);
    loop {
        let permit = tokio::select! {
            p = open.clone().acquire_owned() => match p {
                Ok(p) => p,
                Err(_) => return,
            },
            () = &mut stop => return,
        };
        let (tcp, addr) = tokio::select! {
            a = listener.accept() => match a {
                Ok(a) => a,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
            () = &mut stop => return,
        };
        // Small writes go out at once: a tunnel's request/answer turns would
        // otherwise wait for delayed ACKs (about 40 ms each).
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let app = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let Ok(Ok(tls)) =
                tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)).await
            else {
                return;
            };
            let leaf = tls
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|c| c.first())
                .map(|c| c.to_vec());
            let peer = Peer {
                fp: leaf.as_deref().map(pki::fingerprint_der),
                member: leaf.as_deref().and_then(pki::member_of),
                addr,
            };
            let svc = hyper_util::service::TowerToHyperService::new(app.layer(Extension(peer)));
            // A request's head arrives within this, or the connection goes:
            // a caller that sends nothing holds nothing for long.
            let _ = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(HEADER_READ_TIMEOUT)
                .serve_connection(hyper_util::rt::TokioIo::new(tls), svc)
                .with_upgrades()
                .await;
        });
    }
}

/// An answer: status and body.
pub struct Answer {
    pub status: u16,
    pub body: bytes::Bytes,
}

/// A connection to a pool server, and the `host:port` it goes to.
type Dialled = (
    tokio_rustls::client::TlsStream<tokio::net::TcpStream>,
    String,
);

/// How long the address that answered last is tried alone before the others
/// are asked too.
const LAST_ONE: Duration = Duration::from_secs(3);
/// How long an address further up the list may still take once one below it
/// answered: the list's order is the user's preference.
const PREFER: Duration = Duration::from_millis(300);
/// How long an address that is not the first is kept to before the ones
/// above it are asked again (the machine is back in the office).
const KEEP: Duration = Duration::from_secs(300);

/// Which of a peer's addresses answered last, and when that was found, by
/// the name checked there and its addresses.
static ANSWERED: Mutex<BTreeMap<String, (String, Instant)>> = Mutex::new(BTreeMap::new());

fn peer_key(name: &str, urls: &[String]) -> String {
    format!("{name}\n{}", urls.join("\n"))
}

/// The address of `urls` that answered last for `name`, unless one above it
/// is due to be asked again.
pub fn answered(name: &str, urls: &[String]) -> Option<String> {
    let (url, at) = ANSWERED
        .lock()
        .unwrap()
        .get(&peer_key(name, urls))
        .cloned()?;
    (urls.first() == Some(&url) || at.elapsed() < KEEP).then_some(url)
}

/// The address that answered last no longer does (or may not): the next
/// connection asks them all.
pub fn forget(name: &str, urls: &[String]) {
    ANSWERED.lock().unwrap().remove(&peer_key(name, urls));
}

/// `host:port` of `https://host[:port][/]`, 443 where it names no port.
pub fn authority_of(url: &str) -> Result<String> {
    let a = url
        .strip_prefix("https://")
        .ok_or_else(|| TlsError::Other(format!("`{url}` is no https:// address")))?
        .trim_end_matches('/');
    let port = a.rsplit(']').next().is_some_and(|r| r.contains(':'));
    Ok(if port { a.into() } else { format!("{a}:443") })
}

/// Connect to `url`; the server there proves with its certificate that it
/// is `name`, whatever the address.
async fn dial_one(config: Arc<rustls::ClientConfig>, url: &str, name: &str) -> Result<Dialled> {
    let authority = authority_of(url)?;
    let server = ServerName::try_from(name.to_string())
        .map_err(|e| TlsError::Other(format!("server name `{name}`: {e}")))?;
    let tcp = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::net::TcpStream::connect(&authority),
    )
    .await
    .map_err(|_| TlsError::Unreachable(format!("{authority}: no answer within 10 s")))?
    .map_err(|e| TlsError::Unreachable(format!("{authority}: {e}")))?;
    // Small writes go out at once, as on the server's side.
    let _ = tcp.set_nodelay(true);
    let tls = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_rustls::TlsConnector::from(config).connect(server, tcp),
    )
    .await
    .map_err(|_| TlsError::Unreachable(format!("{authority}: TLS: no answer within 10 s")))?
    .map_err(|e| TlsError::Other(format!("{authority}: TLS: {e}")))?;
    Ok((tls, authority))
}

/// Connect to the peer `name` at the first of `urls` that answers and
/// proves to be it. Nothing is sent before that, so trying another address
/// never repeats a request.
async fn dial(config: Arc<rustls::ClientConfig>, urls: &[String], name: &str) -> Result<Dialled> {
    if let [url] = urls {
        return dial_one(config, url, name).await;
    }
    if let Some(url) = answered(name, urls) {
        if let Ok(Ok(d)) =
            tokio::time::timeout(LAST_ONE, dial_one(config.clone(), &url, name)).await
        {
            return Ok(d);
        }
        forget(name, urls);
    }
    // All at once: away from a network, its address answers nothing for
    // seconds, and the other one should not wait for that.
    let mut tries = tokio::task::JoinSet::new();
    for (i, url) in urls.iter().enumerate() {
        let (config, url, name) = (config.clone(), url.clone(), name.to_string());
        tries.spawn(async move { (i, dial_one(config, &url, &name).await) });
    }
    let mut errors: BTreeMap<usize, TlsError> = BTreeMap::new();
    let mut best: Option<(usize, Dialled)> = None;
    let mut until = tokio::time::Instant::now() + Duration::from_secs(30);
    while let Ok(Some(r)) = tokio::time::timeout_at(until, tries.join_next()).await {
        match r {
            Ok((i, Ok(d))) => {
                if best.is_none() {
                    until = tokio::time::Instant::now() + PREFER;
                }
                if best.as_ref().is_none_or(|(b, _)| i < *b) {
                    best = Some((i, d));
                }
            }
            Ok((i, Err(e))) => {
                errors.insert(i, e);
            }
            Err(e) => return Err(TlsError::Other(format!("connecting: {e}"))),
        }
        // Everything above the best one said no: nothing to wait for.
        if let Some((b, _)) = &best
            && (0..*b).all(|i| errors.contains_key(&i))
        {
            break;
        }
    }
    let Some((i, d)) = best else {
        let nowhere = errors
            .values()
            .all(|e| matches!(e, TlsError::Unreachable(_)));
        let why = errors
            .values()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(if nowhere {
            TlsError::Unreachable(why)
        } else {
            TlsError::Other(why)
        });
    };
    ANSWERED
        .lock()
        .unwrap()
        .insert(peer_key(name, urls), (urls[i].clone(), Instant::now()));
    Ok(d)
}

/// [`dial`] from blocking code, for the address alone: which of `urls`
/// answers as `name` with a certificate of the CA `ca_pem`. No certificate
/// of this machine is shown.
pub fn find(ca_pem: &str, urls: &[String], name: &str) -> Result<String> {
    if let Some(url) = answered(name, urls) {
        return Ok(url);
    }
    let config = Arc::new(
        rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots(ca_pem)?)
            .with_no_client_auth(),
    );
    // A thread of its own: the caller may be on a runtime's thread, where
    // another runtime cannot block.
    let authority = std::thread::scope(|s| {
        s.spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| TlsError::Other(e.to_string()))?
                .block_on(dial(config, urls, name))
                .map(|(_, authority)| authority)
        })
        .join()
        .unwrap_or_else(|_| Err(TlsError::Other("connecting failed".into())))
    })?;
    urls.iter()
        .find(|u| authority_of(u).is_ok_and(|a| a == authority))
        .cloned()
        .ok_or_else(|| TlsError::Other(format!("{authority}: not one of the addresses")))
}

/// One request to the member `member` (a node) at one of `api`
/// (`https://host:port` each), over a connection that proves it is that
/// member.
pub async fn request(
    config: Arc<rustls::ClientConfig>,
    api: &[String],
    member: &str,
    method: &str,
    path: &str,
    body: Option<(&'static str, bytes::Bytes)>,
) -> Result<Answer> {
    let (tls, authority) = dial(config, api, &pki::member_dns(member)).await?;
    let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls))
        .await
        .map_err(|e| TlsError::Other(format!("{authority}: {e}")))?;
    tokio::spawn(conn);
    // What sends it is a devstack daemon, the lane's requester: the lane
    // daemon's journal says "by devstack", not "an unknown client"
    // (ADR-0067). The client a person used is in the requester's journal.
    let mut req = hyper::Request::builder()
        .method(method)
        .uri(path)
        .header(hyper::header::HOST, &authority)
        .header("x-devstack-client", "auto");
    let payload = match body {
        Some((ty, b)) => {
            req = req.header(hyper::header::CONTENT_TYPE, ty);
            b
        }
        None => bytes::Bytes::new(),
    };
    let req = req
        .body(http_body_util::Full::new(payload))
        .map_err(|e| TlsError::Other(e.to_string()))?;
    let res = tokio::time::timeout(Duration::from_secs(120), send.send_request(req))
        .await
        .map_err(|_| TlsError::Other(format!("{authority}{path}: no answer within 120 s")))?
        .map_err(|e| TlsError::Other(format!("{authority}{path}: {e}")))?;
    let status = res.status().as_u16();
    let body = res
        .into_body()
        .collect()
        .await
        .map_err(|e| TlsError::Other(format!("{authority}{path}: {e}")))?
        .to_bytes();
    Ok(Answer { status, body })
}

/// Send `req` to the coordinator at one of `urls` (`https://host:port`
/// each), checked by `host`, a name its certificate was made for, and hand
/// back the answer as it arrives: a stream stays a stream (ADR-0073).
pub async fn send_to<B>(
    config: Arc<rustls::ClientConfig>,
    urls: &[String],
    host: &str,
    mut req: hyper::Request<B>,
) -> Result<hyper::Response<hyper::body::Incoming>>
where
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (tls, authority) = dial(config, urls, host).await?;
    let (mut s, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls))
        .await
        .map_err(|e| TlsError::Other(format!("{authority}: {e}")))?;
    tokio::spawn(conn);
    req.headers_mut().insert(
        hyper::header::HOST,
        hyper::header::HeaderValue::from_str(&authority)
            .map_err(|e| TlsError::Other(e.to_string()))?,
    );
    tokio::time::timeout(Duration::from_secs(15), s.send_request(req))
        .await
        .map_err(|_| TlsError::Other(format!("{authority}: no answer within 15 s")))?
        .map_err(|e| TlsError::Other(format!("{authority}: {e}")))
}

/// The host of `host:port`, `[v6]:port` without its brackets.
pub fn host_of(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        return rest.split(']').next().unwrap_or(rest);
    }
    authority.rsplit_once(':').map_or(authority, |(h, _)| h)
}

/// Compare two secrets in constant time.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |x, (p, q)| x | (p ^ q)) == 0
}

/// Send `req` (path and query in its URI) to the member `member` at one of
/// `api` and
/// hand back the answer as it arrives: streams stay streams.
pub async fn send<B>(
    config: Arc<rustls::ClientConfig>,
    api: &[String],
    member: &str,
    mut req: hyper::Request<B>,
) -> Result<hyper::Response<hyper::body::Incoming>>
where
    B: hyper::body::Body + Send + 'static,
    B::Data: Send,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let (tls, authority) = dial(config, api, &pki::member_dns(member)).await?;
    let (mut s, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(tls))
        .await
        .map_err(|e| TlsError::Other(format!("{authority}: {e}")))?;
    // Upgrades too: a tunnel to a lane's port is one (ADR-0029 point 4).
    tokio::spawn(conn.with_upgrades());
    req.headers_mut().insert(
        hyper::header::HOST,
        hyper::header::HeaderValue::from_str(&authority)
            .map_err(|e| TlsError::Other(e.to_string()))?,
    );
    s.send_request(req)
        .await
        .map_err(|e| TlsError::Other(format!("{authority}: {e}")))
}

#[cfg(test)]
mod tests {
    /// The pool's own TLS, server and client as the coordinator and a member
    /// build them, agrees on the post-quantum key exchange (#720).
    #[test]
    fn the_pool_negotiates_a_post_quantum_key_exchange() {
        use crate::pki;
        let ca = pki::new_ca().unwrap();
        let server = pki::server_cert(&ca, &["coordinator.test".into()]).unwrap();
        let (key, csr) = pki::member_request("member").unwrap();
        let id = pki::member_id(&csr).unwrap();
        let cert = pki::sign_member(&ca, &csr, &id).unwrap();
        let sc = super::server_config(&ca.cert, &server.cert, &server.key, true).unwrap();
        let cc = super::client_config(&ca.cert, &cert, &key).unwrap();
        let mut s = rustls::ServerConnection::new(std::sync::Arc::new(sc)).unwrap();
        let mut c = rustls::ClientConnection::new(
            std::sync::Arc::new(cc),
            "coordinator.test".try_into().unwrap(),
        )
        .unwrap();
        // The handshake in memory: each side's records to the other.
        for _ in 0..10 {
            let mut buf = Vec::new();
            while c.wants_write() {
                c.write_tls(&mut buf).unwrap();
            }
            s.read_tls(&mut buf.as_slice()).unwrap();
            s.process_new_packets().unwrap();
            let mut buf = Vec::new();
            while s.wants_write() {
                s.write_tls(&mut buf).unwrap();
            }
            c.read_tls(&mut buf.as_slice()).unwrap();
            c.process_new_packets().unwrap();
            if !c.is_handshaking() && !s.is_handshaking() {
                break;
            }
        }
        assert!(!c.is_handshaking(), "the handshake did not finish");
        assert_eq!(
            c.negotiated_key_exchange_group().map(|g| g.name()),
            Some(rustls::NamedGroup::X25519MLKEM768)
        );
    }
}
