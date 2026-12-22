//! A machine's membership in a pool (ADR-0031 point 2): its key, its request
//! to join, and once approved its certificate, in its own directory. Every
//! call to the coordinator after the first is mutual TLS with the pool's CA.

use crate::coordinator::{
    ApproveRequest, EnrolRequest, JoinAnswer, JoinRequest, LeaseOffer, LeaseRequest, Leasing,
    MemberView, NodeView, OnRequest, ProvisioningView, Report, RoleRequest,
};
use crate::pki;
use crate::store::{AuditEntry, Role, State};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum MemberError {
    #[error("{0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("{0}")]
    Pki(#[from] pki::PkiError),
    #[error("coordinator: {0}")]
    Http(#[from] ureq::Error),
    /// The coordinator answered, with an error.
    #[error("{0}: {1}")]
    Status(u16, String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T> = std::result::Result<T, MemberError>;

/// `member.json`: which pool this machine belongs to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Membership {
    /// The coordinator's base URL, `https://host:port`.
    pub coordinator: String,
    /// SHA-256 of the pool's CA certificate.
    pub ca_fingerprint: String,
    pub id: String,
    pub name: String,
    pub csr: String,
    pub state: State,
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> MemberError + '_ {
    move |e| MemberError::Io(path.into(), e)
}

fn write_private(path: &Path, text: &str) -> Result<()> {
    pki::write_private(path, text).map_err(io(path))
}

/// Lower case, without the colons and spaces a fingerprint is often written
/// with.
pub fn normalise_fingerprint(fp: &str) -> String {
    fp.chars()
        .filter(char::is_ascii_hexdigit)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn agent(tls: ureq::tls::TlsConfig) -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .new_agent()
}

/// `GET` `url`, and once more when the connection broke before an answer:
/// on macOS a socket the peer reset fails the next `setsockopt` with
/// EINVAL, which ureq makes right after the connect and before each read.
/// A `GET` changes nothing, so asking again is safe; an answer, an error
/// status included, is taken as it is.
fn fetch(
    agent: &ureq::Agent,
    url: &str,
) -> std::result::Result<ureq::http::Response<ureq::Body>, ureq::Error> {
    match agent.get(url).call() {
        Err(ureq::Error::Io(_)) => {
            std::thread::sleep(Duration::from_millis(100));
            agent.get(url).call()
        }
        r => r,
    }
}

fn tls_builder() -> ureq::tls::TlsConfigBuilder {
    ureq::tls::TlsConfig::builder().provider(ureq::tls::TlsProvider::Rustls)
}

fn roots(ca_pem: &str) -> Result<ureq::tls::RootCerts> {
    let ca = ureq::tls::Certificate::from_pem(ca_pem.as_bytes())?;
    Ok(ureq::tls::RootCerts::new_with_certs(&[ca]))
}

/// The body of an answer, or the coordinator's error as text.
fn body(mut r: ureq::http::Response<ureq::Body>) -> Result<String> {
    let status = r.status();
    let text = r.body_mut().read_to_string()?;
    if status.is_success() {
        Ok(text)
    } else {
        Err(MemberError::Status(
            status.as_u16(),
            text.trim().to_string(),
        ))
    }
}

fn json<T: serde::de::DeserializeOwned>(text: &str) -> Result<T> {
    serde_json::from_str(text).map_err(|e| MemberError::Other(format!("unexpected answer: {e}")))
}

/// Where this machine's membership lives: `DEVSTACK_POOL_DIR`, else `pool/`
/// in devstack's per-user state `state` (the CLI and the hub share it).
pub fn default_dir(state: &Path) -> PathBuf {
    std::env::var_os("DEVSTACK_POOL_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| state.join("pool"))
}

/// The pool a machine joins first, and the one meant where none is named
/// (ADR-0034).
pub const DEFAULT_POOL: &str = "default";

/// Is `name` usable as a pool's name: `a-z`, `0-9`, `-`, `_`, at most 32?
pub fn valid_pool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Where this machine's membership of the pool `name` lives: the default
/// pool's in [`default_dir`], every other one's in `pools/<name>` beside it
/// (ADR-0034: a membership per pool).
pub fn pool_dir(state: &Path, name: &str) -> PathBuf {
    let default = default_dir(state);
    if name == DEFAULT_POOL {
        return default;
    }
    default
        .parent()
        .map_or_else(|| state.to_path_buf(), Path::to_path_buf)
        .join("pools")
        .join(name)
}

/// Where this machine's lanes start when no `--on` says (ADR-0025, amended
/// 2026-10-21): `None` here (the default), else an `--on` value (`pool`, a
/// pool's name, a node, `<pool>:<node>`). Kept in `placement.json` in
/// devstack's per-user state; setting it is the user's consent to send a
/// worktree there without being asked.
pub fn default_on(state: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct File {
        on: Option<String>,
    }
    let f: File =
        serde_json::from_slice(&std::fs::read(state.join("placement.json")).ok()?).ok()?;
    f.on.map(|o| o.trim().to_string())
        .filter(|o| !o.is_empty() && !is_here(o))
}

/// Set where lanes start without `--on`; `None` or `local`: here.
pub fn set_default_on(state: &Path, on: Option<&str>) -> std::io::Result<()> {
    let on = on.map(str::trim).filter(|o| !o.is_empty() && !is_here(o));
    std::fs::create_dir_all(state)?;
    std::fs::write(
        state.join("placement.json"),
        serde_json::to_vec_pretty(&serde_json::json!({ "on": on }))?,
    )
}

/// `local` (or `here`): this machine, whatever the default says.
pub fn is_here(on: &str) -> bool {
    on.eq_ignore_ascii_case("local") || on.eq_ignore_ascii_case("here")
}

/// The pools this machine belongs to or asked to join: the default pool
/// first (always, joined or not), then the others by name.
pub fn pools(state: &Path) -> Vec<(String, PathBuf)> {
    let mut out = vec![(DEFAULT_POOL.to_string(), default_dir(state))];
    let others = pool_dir(state, "x")
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let mut names: Vec<String> = std::fs::read_dir(&others)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().join("member.json").is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n != DEFAULT_POOL && valid_pool_name(n))
        .collect();
    names.sort();
    out.extend(names.into_iter().map(|n| {
        let d = others.join(&n);
        (n, d)
    }));
    out
}

/// Where a lane is to run, as `--on` names it (ADR-0034 point 3), split
/// into the pool and what its coordinator is asked for (a node, or `pool`
/// for its choice):
///
/// - `<pool>:<node>`, `<pool>:` or `<pool>:pool`: in that pool;
/// - `<pool>` alone, a pool this machine belongs to other than the default
///   one: that pool's coordinator chooses;
/// - anything else (`pool`, a node's name or id): the default pool.
pub fn resolve_on(state: &Path, on: &str) -> std::result::Result<(String, String), String> {
    let on = on.trim();
    let known = pools(state);
    let have = |p: &str| known.iter().any(|(n, _)| n == p);
    if let Some((pool, node)) = on.split_once(':') {
        if !have(pool) {
            return Err(format!(
                "this machine is in no pool `{pool}` (`devstack join <coordinator> --pool {pool}`)"
            ));
        }
        let node = if node.is_empty() { "pool" } else { node };
        return Ok((pool.to_string(), node.to_string()));
    }
    if on != DEFAULT_POOL && !on.eq_ignore_ascii_case("pool") && have(on) {
        return Ok((on.to_string(), "pool".into()));
    }
    if on == DEFAULT_POOL {
        return Ok((DEFAULT_POOL.into(), "pool".into()));
    }
    Ok((DEFAULT_POOL.into(), on.to_string()))
}

/// This machine's membership, in `dir`.
#[derive(Clone)]
pub struct Local {
    dir: PathBuf,
}

impl Local {
    pub fn new(dir: &Path) -> Self {
        Self { dir: dir.into() }
    }

    /// Where the membership lives.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, f: &str) -> PathBuf {
        self.dir.join(f)
    }

    pub fn membership(&self) -> Result<Option<Membership>> {
        let p = self.path("member.json");
        match std::fs::read(&p) {
            Ok(b) => Ok(Some(json(&String::from_utf8_lossy(&b))?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(MemberError::Io(p, e)),
        }
    }

    fn save(&self, m: &Membership) -> Result<()> {
        let p = self.path("member.json");
        std::fs::write(
            &p,
            serde_json::to_vec_pretty(m).expect("membership serialises"),
        )
        .map_err(io(&p))
    }

    /// Ask `coordinator` to admit this machine, after checking that its CA is
    /// the one with `fingerprint`. A machine that asked before asks again with
    /// the same key, so the request is the same; joining another pool starts
    /// over with a new key.
    pub fn join(&self, coordinator: &str, fingerprint: &str, name: &str) -> Result<Membership> {
        self.ask(coordinator, fingerprint, name, None)
    }

    /// Join as a machine a provisioner made (ADR-0051 point 6): with the
    /// token of its request, approved and granted as a node at once. Always
    /// with a new key: a machine enrols once.
    pub fn enrol(
        &self,
        coordinator: &str,
        fingerprint: &str,
        name: &str,
        token: &str,
    ) -> Result<Membership> {
        let _ = std::fs::remove_file(self.path("member.key"));
        self.ask(coordinator, fingerprint, name, Some(token))
    }

    fn ask(
        &self,
        coordinator: &str,
        fingerprint: &str,
        name: &str,
        enrol: Option<&str>,
    ) -> Result<Membership> {
        let coordinator = coordinator.trim_end_matches('/').to_string();
        let fp = normalise_fingerprint(fingerprint);
        if fp.len() != 64 {
            return Err(MemberError::Other(
                "the fingerprint is the coordinator's 64 hex digits (`devstack node fingerprint` on it)".into(),
            ));
        }
        std::fs::create_dir_all(&self.dir).map_err(io(&self.dir))?;

        // The CA, over a connection that proves nothing by itself: the
        // fingerprint is what makes it trustworthy.
        let blind = agent(tls_builder().disable_verification(true).build());
        let ca = body(fetch(&blind, &format!("{coordinator}/v1/ca"))?)?;
        let got = pki::fingerprint(&ca)?;
        if got != fp {
            return Err(MemberError::Other(format!(
                "the coordinator's CA has the fingerprint {got}, not {fp}: not joining"
            )));
        }

        let same_pool = self
            .membership()?
            .filter(|m| m.ca_fingerprint == fp && self.path("member.key").exists());
        let (id, csr) = match same_pool {
            Some(m) => (m.id, m.csr),
            None => {
                let (key, csr) = pki::member_request(name)?;
                write_private(&self.path("member.key"), &key)?;
                let _ = std::fs::remove_file(self.path("member.pem"));
                (pki::member_id(&csr)?, csr)
            }
        };
        write_private(&self.path("ca.pem"), &ca)?;

        let verified = agent(tls_builder().root_certs(roots(&ca)?).build());
        let (path, request) = match enrol {
            None => (
                "join",
                serde_json::to_string(&JoinRequest {
                    name: name.into(),
                    csr: csr.clone(),
                }),
            ),
            Some(token) => (
                "enrol",
                serde_json::to_string(&EnrolRequest {
                    name: name.into(),
                    csr: csr.clone(),
                    token: token.into(),
                }),
            ),
        };
        let a: JoinAnswer = json(&body(
            verified
                .post(&format!("{coordinator}/v1/{path}"))
                .header("Content-Type", "application/json")
                .send(request.expect("a request serialises"))?,
        )?)?;
        if a.id != id {
            return Err(MemberError::Other(format!(
                "the coordinator answered for `{}`, not `{id}`",
                a.id
            )));
        }
        let m = Membership {
            coordinator,
            ca_fingerprint: fp,
            id,
            name: name.into(),
            csr,
            state: a.state,
        };
        self.take(&m, a)
    }

    /// Store what the coordinator answered about this machine's request.
    fn take(&self, m: &Membership, a: JoinAnswer) -> Result<Membership> {
        let mut m = m.clone();
        m.state = a.state;
        if let Some(cert) = a.cert.filter(|_| a.state == State::Approved) {
            write_private(&self.path("member.pem"), &cert)?;
        }
        self.save(&m)?;
        Ok(m)
    }

    /// Ask the coordinator again whether this machine is admitted.
    pub fn refresh(&self) -> Result<Membership> {
        let m = self.need()?;
        let ca = std::fs::read_to_string(self.path("ca.pem")).map_err(io(&self.path("ca.pem")))?;
        let verified = agent(tls_builder().root_certs(roots(&ca)?).build());
        let a: JoinAnswer = json(&body(fetch(
            &verified,
            &format!("{}/v1/join/{}", m.coordinator, m.id),
        )?)?)?;
        self.take(&m, a)
    }

    fn need(&self) -> Result<Membership> {
        self.membership()?.ok_or_else(|| {
            MemberError::Other(
                "this machine is in no pool: `devstack join <coordinator>` first".into(),
            )
        })
    }

    /// An agent that talks to the pool as this member.
    pub fn client(&self) -> Result<(Membership, ureq::Agent)> {
        let m = self.need()?;
        let read = |f: &str| {
            let p = self.path(f);
            std::fs::read_to_string(&p).map_err(|e| MemberError::Io(p, e))
        };
        if m.state != State::Approved || !self.path("member.pem").exists() {
            return Err(MemberError::Other(format!(
                "this machine is {} in the pool, not approved: on the coordinator, `devstack node members approve {}`",
                m.state.as_str(),
                m.id
            )));
        }
        let cert = ureq::tls::Certificate::from_pem(read("member.pem")?.as_bytes())?;
        let key = ureq::tls::PrivateKey::from_pem(read("member.key")?.as_bytes())?;
        let tls = tls_builder()
            .root_certs(roots(&read("ca.pem")?)?)
            .client_cert(Some(ureq::tls::ClientCert::new_with_certs(&[cert], key)))
            .build();
        Ok((m, agent(tls)))
    }

    /// `GET` a coordinator path as this member.
    pub fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let (m, a) = self.client()?;
        json(&body(fetch(&a, &format!("{}{path}", m.coordinator))?)?)
    }

    /// `POST` JSON to a coordinator path as this member; an empty answer
    /// reads as `null`.
    pub fn post<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        payload: &impl Serialize,
    ) -> Result<T> {
        let (m, a) = self.client()?;
        let text = body(
            a.post(&format!("{}{path}", m.coordinator))
                .header("Content-Type", "application/json")
                .send(serde_json::to_string(payload).expect("a request serialises"))?,
        )?;
        json(if text.trim().is_empty() {
            "null"
        } else {
            &text
        })
    }

    /// `PUT` JSON to a coordinator path as this member; the answer is not
    /// read.
    pub fn put(&self, path: &str, payload: &impl Serialize) -> Result<()> {
        let (m, a) = self.client()?;
        body(
            a.put(&format!("{}{path}", m.coordinator))
                .header("Content-Type", "application/json")
                .send(serde_json::to_string(payload).expect("a request serialises"))?,
        )?;
        Ok(())
    }

    /// `PUT` JSON to a coordinator path as this member, its answer read.
    pub fn put_json<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        payload: &impl Serialize,
    ) -> Result<T> {
        let (m, a) = self.client()?;
        json(&body(
            a.put(&format!("{}{path}", m.coordinator))
                .header("Content-Type", "application/json")
                .send(serde_json::to_string(payload).expect("a request serialises"))?,
        )?)
    }

    /// `DELETE` a coordinator path as this member; the answer is not read.
    pub fn delete(&self, path: &str) -> Result<()> {
        let (m, a) = self.client()?;
        body(a.delete(&format!("{}{path}", m.coordinator)).call()?)?;
        Ok(())
    }

    /// The pool's CA, this member's certificate and key, PEM (for a client
    /// that talks to a node).
    pub fn pems(&self) -> Result<(String, String, String)> {
        self.client()?;
        let read = |f: &str| {
            let p = self.path(f);
            std::fs::read_to_string(&p).map_err(|e| MemberError::Io(p, e))
        };
        Ok((read("ca.pem")?, read("member.pem")?, read("member.key")?))
    }

    /// Ask the coordinator for a lane on a node (ADR-0031 point 4).
    pub fn lease(&self, r: &LeaseRequest) -> Result<LeaseOffer> {
        self.post("/v1/leases", r)
    }

    /// [`Self::lease`], waiting for a machine a provisioner makes when no
    /// node can take the lane (ADR-0051 point 5), or for the lanes starting
    /// on a node to settle when it takes the lane then (#524): an offer, or
    /// the lease that waits, to ask about with [`Self::wait`].
    pub fn lease_or_wait(&self, r: &LeaseRequest) -> Result<Leasing> {
        self.post("/v1/leases?wait=provision&settle=true", r)
    }

    /// The lease that waits for a machine: offered, or still waiting; an
    /// error once it cannot come.
    pub fn wait(&self, lease: &str) -> Result<Leasing> {
        self.get(&format!("/v1/leases/{lease}/wait"))
    }

    /// Let this member's lanes go to provisioned nodes, or keep them off
    /// (ADR-0051 point 10).
    pub fn set_provisioned(&self, on: bool) -> Result<()> {
        self.put("/v1/me/provisioned", &OnRequest { on })
    }

    /// Allow a member to cause provisioning, or take it back (admins only).
    pub fn admin_provision(&self, id: &str, on: bool) -> Result<MemberView> {
        self.post(
            &format!("/v1/admin/members/{id}/provision"),
            &OnRequest { on },
        )
    }

    /// Confirm a provisioned node (admins only).
    pub fn admin_confirm(&self, id: &str) -> Result<MemberView> {
        self.post(&format!("/v1/admin/nodes/{id}/confirm"), &())
    }

    /// Give a provisioned node back (admins only).
    pub fn admin_give_back(&self, id: &str) -> Result<()> {
        self.post::<serde_json::Value>(&format!("/v1/admin/nodes/{id}/give-back"), &())?;
        Ok(())
    }

    /// The provisioner, the pool's settings for it, the machines (admins).
    pub fn admin_provisioning(&self) -> Result<ProvisioningView> {
        self.get("/v1/admin/provisioning")
    }

    pub fn admin_provisioning_set(
        &self,
        settings: &crate::provision::Settings,
    ) -> Result<crate::provision::Settings> {
        self.post("/v1/admin/provisioning", settings)
    }

    pub fn me(&self) -> Result<MemberView> {
        self.get("/v1/me")
    }

    /// Where a lane of this machine's would go in the pool, best first:
    /// with `profile`, by what its runs took (ADR-0049), at least `floor`,
    /// what its stack file declares (#731).
    pub fn placement(
        &self,
        repo: &str,
        lane: &str,
        need: crate::share::Need,
        floor: Option<crate::share::Need>,
        profile: Option<&str>,
    ) -> Result<Vec<crate::coordinator::Placement>> {
        self.get(&placement_path(repo, lane, need, floor, profile))
    }

    pub fn members(&self) -> Result<Vec<MemberView>> {
        self.get("/v1/members")
    }

    pub fn nodes(&self) -> Result<Vec<NodeView>> {
        self.get("/v1/nodes")
    }

    /// Report to the coordinator; its answer says what the node is to do.
    pub fn report(&self, r: &Report) -> Result<crate::coordinator::ReportAnswer> {
        let v: Option<crate::coordinator::ReportAnswer> = self.post("/v1/nodes/report", r)?;
        Ok(v.unwrap_or_default())
    }

    /// The leases of the pool: which lane runs where.
    pub fn leases(&self) -> Result<Vec<crate::coordinator::Lease>> {
        self.get("/v1/leases")
    }

    /// Pause a node, or let it take lanes again (admins only).
    pub fn admin_pause(&self, id: &str, paused: bool) -> Result<MemberView> {
        let what = if paused { "pause" } else { "resume" };
        self.post(&format!("/v1/admin/nodes/{id}/{what}"), &())
    }

    /// Share a lane this machine leased, or stop sharing it (`None`,
    /// ADR-0035).
    pub fn share_lease(
        &self,
        lease: &str,
        sharing: Option<&crate::coordinator::Sharing>,
    ) -> Result<()> {
        self.put(&format!("/v1/leases/{lease}/share"), &sharing)
    }

    /// The lanes others share with this machine.
    pub fn shared(&self) -> Result<Vec<crate::coordinator::SharedLane>> {
        self.get("/v1/shared")
    }

    /// Whom a lease on this node is shared with (the node asks).
    pub fn lease_shared(&self, lease: &str) -> Result<Option<crate::coordinator::Sharing>> {
        self.get(&format!("/v1/leases/{lease}/shared"))
    }

    /// A node's capacity over time, or the pool's (`node` none); `day`: the
    /// last 24 hours by minute, else the last hour (ADR-0036).
    pub fn history(&self, node: Option<&str>, day: bool) -> Result<Vec<crate::coordinator::Point>> {
        let range = if day { "24h" } else { "1h" };
        match node {
            Some(n) => self.get(&format!("/v1/history?node={n}&range={range}")),
            None => self.get(&format!("/v1/history?range={range}")),
        }
    }

    /// Whether the pool collects telemetry (ADR-0037).
    /// The MCP upstreams the pool names for its members (ADR-0069 option
    /// B); none from a coordinator that names none yet (`404`).
    pub fn upstreams(&self) -> Result<Vec<crate::upstreams::PoolUpstream>> {
        match self.get("/v1/upstreams") {
            Err(MemberError::Status(404, _)) => Ok(Vec::new()),
            r => r,
        }
    }

    /// Add an upstream to the pool's list, or change it (admins only).
    pub fn admin_upstream_put(
        &self,
        u: &crate::upstreams::PoolUpstream,
    ) -> Result<Vec<crate::upstreams::PoolUpstream>> {
        self.post("/v1/admin/upstreams", u)
    }

    /// Take an upstream off the pool's list (admins only).
    pub fn admin_upstream_remove(&self, name: &str) -> Result<()> {
        self.delete(&format!("/v1/admin/upstreams/{name}"))
    }

    /// The deploy targets the pool grants this member (#701); none from a
    /// coordinator before them (`404`).
    pub fn deploy_targets(&self) -> Result<Vec<crate::deploy::MemberTarget>> {
        match self.get("/v1/deploy") {
            Err(MemberError::Status(404, _)) => Ok(Vec::new()),
            r => r,
        }
    }

    /// Deploy a pushed commit through `target`.
    pub fn deploy(
        &self,
        target: &str,
        r: &crate::deploy::MemberDeploy,
    ) -> Result<crate::deploy::Deployment> {
        self.post(&format!("/v1/deploy/{target}"), r)
    }

    /// The deployments of `environment` at `target`, newest first.
    pub fn deployments(
        &self,
        target: &str,
        environment: &str,
    ) -> Result<Vec<crate::deploy::Deployment>> {
        self.get(&format!(
            "/v1/deploy/{target}/deployments?environment={environment}"
        ))
    }

    pub fn deployment(&self, target: &str, id: &str) -> Result<crate::deploy::Deployment> {
        self.get(&format!("/v1/deploy/{target}/deployments/{id}"))
    }

    /// A deployment's log from `offset`.
    pub fn deployment_log(
        &self,
        target: &str,
        id: &str,
        offset: u64,
    ) -> Result<crate::deploy::Log> {
        self.get(&format!(
            "/v1/deploy/{target}/deployments/{id}/log?offset={offset}"
        ))
    }

    /// Let a held deployment go on.
    pub fn deployment_confirm(&self, target: &str, id: &str) -> Result<crate::deploy::Deployment> {
        self.post(
            &format!("/v1/deploy/{target}/deployments/{id}/confirm"),
            &serde_json::json!({}),
        )
    }

    /// Put an earlier deployment of an environment back.
    pub fn rollback(
        &self,
        target: &str,
        r: &crate::deploy::MemberRollback,
    ) -> Result<crate::deploy::Deployment> {
        self.post(&format!("/v1/deploy/{target}/rollback"), r)
    }

    /// Every deploy target with its grants, tokens as `true` (admins only).
    pub fn admin_deploy_targets(&self) -> Result<Vec<serde_json::Value>> {
        self.get("/v1/admin/deploy-targets")
    }

    /// Add a deploy target, or change it (admins only).
    pub fn admin_deploy_target_put(
        &self,
        t: &crate::deploy::Target,
    ) -> Result<Vec<serde_json::Value>> {
        self.post("/v1/admin/deploy-targets", t)
    }

    /// Take a deploy target off the pool (admins only).
    pub fn admin_deploy_target_remove(&self, name: &str) -> Result<()> {
        self.delete(&format!("/v1/admin/deploy-targets/{name}"))
    }

    /// The skill sets the pool gives this member, as last fetched
    /// (ADR-0074); none from a coordinator before them (`404`).
    pub fn skills(&self) -> Result<Vec<crate::skills::SetManifest>> {
        match self.get("/v1/skills") {
            Err(MemberError::Status(404, _)) => Ok(Vec::new()),
            r => r,
        }
    }

    /// A skill's archive (`.tar.gz`), at most [`crate::skills::MAX_ARCHIVE`].
    pub fn skill_archive(&self, set: &str, skill: &str) -> Result<Vec<u8>> {
        let (m, a) = self.client()?;
        let mut r = fetch(
            &a,
            &format!("{}/v1/skills/{set}/{skill}.tar.gz", m.coordinator),
        )?;
        if !r.status().is_success() {
            return Err(MemberError::Status(
                r.status().as_u16(),
                r.body_mut().read_to_string().unwrap_or_default(),
            ));
        }
        Ok(r.body_mut()
            .with_config()
            .limit(crate::skills::MAX_ARCHIVE)
            .read_to_vec()?)
    }

    /// Every skill set with its state (admins only).
    pub fn admin_skills(&self) -> Result<crate::skills::AdminView> {
        self.get("/v1/admin/skills")
    }

    /// Add a skill set, or change it (admins only).
    pub fn admin_skill_put(&self, s: &crate::skills::SkillSet) -> Result<crate::skills::AdminView> {
        self.post("/v1/admin/skills", s)
    }

    /// Stop handing a skill set out (admins only).
    pub fn admin_skill_remove(&self, name: &str) -> Result<()> {
        self.delete(&format!("/v1/admin/skills/{name}"))
    }

    /// Have the coordinator fetch the sets (or `set`) again (admins only).
    pub fn admin_skills_refresh(&self, set: Option<&str>) -> Result<()> {
        let path = match set {
            Some(s) => format!("/v1/admin/skills/refresh?set={s}"),
            None => "/v1/admin/skills/refresh".into(),
        };
        self.post::<serde_json::Value>(&path, &serde_json::json!({}))?;
        Ok(())
    }

    pub fn telemetry_info(&self) -> Result<crate::telemetry::Info> {
        self.get("/v1/telemetry")
    }

    /// Send OTLP/JSON (`logs` or `metrics`) to the pool's collector, through
    /// the coordinator.
    pub fn telemetry_send(&self, kind: &str, body: &serde_json::Value) -> Result<()> {
        let _: serde_json::Value = self.post(&format!("/v1/telemetry/{kind}"), body)?;
        Ok(())
    }

    /// Set a member's tags (admins only, ADR-0033).
    pub fn admin_tags(&self, id: &str, tags: &[String]) -> Result<MemberView> {
        self.post(
            &format!("/v1/admin/members/{id}/tags"),
            &crate::coordinator::TagsRequest {
                tags: tags.to_vec(),
            },
        )
    }

    /// Grant a member to run the pool's lanes, or take it back (admins
    /// only).
    pub fn admin_node(&self, id: &str, node: bool) -> Result<MemberView> {
        self.post(
            &format!("/v1/admin/members/{id}/node"),
            &crate::coordinator::NodeRequest { node },
        )
    }

    /// Set what a node lets run on it; `None` lifts it (admins only).
    pub fn admin_policy(
        &self,
        id: &str,
        policy: Option<crate::policy::NodePolicy>,
    ) -> Result<MemberView> {
        self.post(&format!("/v1/admin/nodes/{id}/policy"), &policy)
    }

    /// End a lease (admins only): its node stops the lane.
    /// Have server `id` update its devstack (admins only, ADR-0039).
    pub fn admin_update(&self, id: &str, req: &crate::coordinator::UpdateRequest) -> Result<()> {
        self.post::<serde_json::Value>(&format!("/v1/admin/nodes/{id}/update"), req)?;
        Ok(())
    }

    /// Withdraw the update ordered for node `id` while it waits for its
    /// lanes (admins only, ADR-0039).
    pub fn admin_update_cancel(&self, id: &str) -> Result<()> {
        self.delete(&format!("/v1/admin/nodes/{id}/update"))
    }

    /// Have node `id` remove the stopped lanes it keeps (admins only,
    /// ADR-0038).
    pub fn admin_prune(&self, id: &str) -> Result<()> {
        self.post::<serde_json::Value>(&format!("/v1/admin/nodes/{id}/prune"), &())?;
        Ok(())
    }

    pub fn admin_end(&self, lease: &str) -> Result<()> {
        self.post::<serde_json::Value>(&format!("/v1/admin/leases/{lease}/end"), &())?;
        Ok(())
    }

    /// Every member with the address it asked from (admins only, ADR-0032).
    pub fn admin_members(&self) -> Result<Vec<MemberView>> {
        self.get("/v1/admin/members")
    }

    pub fn admin_approve(&self, id: &str, role: Option<Role>) -> Result<MemberView> {
        self.post(
            &format!("/v1/admin/members/{id}/approve"),
            &ApproveRequest { role },
        )
    }

    /// Remove a member, or reject its request.
    pub fn admin_remove(&self, id: &str) -> Result<MemberView> {
        self.post(&format!("/v1/admin/members/{id}/remove"), &())
    }

    pub fn admin_role(&self, id: &str, role: Role) -> Result<MemberView> {
        self.post(
            &format!("/v1/admin/members/{id}/role"),
            &RoleRequest { role },
        )
    }

    pub fn admin_audit(&self) -> Result<Vec<AuditEntry>> {
        self.get("/v1/admin/audit")
    }
}

/// `GET /v1/placement` for `lane` of `repo`: `need` as the requester
/// expects it, `floor` what its stack file declares (#731), GPUs from the
/// floor (else from `need`, ADR-0114). An older coordinator ignores the
/// `floor_*` and ranks by `need` as before.
pub(crate) fn placement_path(
    repo: &str,
    lane: &str,
    need: crate::share::Need,
    floor: Option<crate::share::Need>,
    profile: Option<&str>,
) -> String {
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let mut path = format!(
        "/v1/placement?repo={}&lane={}&cpus={}&memory={}&disk={}",
        enc(repo),
        enc(lane),
        need.cpus,
        need.memory,
        need.disk_lane
    );
    if let Some(p) = profile {
        path.push_str(&format!("&profile={}", enc(p)));
    }
    let gpus = floor.and_then(|f| f.gpus).or(need.gpus);
    if let Some(g) = gpus.filter(|g| g.count > 0) {
        path.push_str(&format!("&gpus={}&gpu_memory={}", g.count, g.memory));
    }
    if let Some(f) = floor {
        if f.cpus.is_finite() && f.cpus > 0.0 {
            path.push_str(&format!("&floor_cpus={}", f.cpus));
        }
        if f.memory > 0 {
            path.push_str(&format!("&floor_memory={}", f.memory));
        }
        if f.disk() > 0 {
            path.push_str(&format!("&floor_disk={}", f.disk()));
        }
    }
    path
}

#[cfg(test)]
mod tests {

    /// The placement sends what the stack file declares as a floor, and the
    /// estimate an older coordinator reads as before (#731).
    #[test]
    fn the_placement_sends_the_declared_floor() {
        use crate::share::{GpuNeed, Need};
        let floor = Need {
            cpus: 6.0,
            memory: 16 << 30,
            disk_lane: 60 << 30,
            gpus: Some(GpuNeed {
                count: 1,
                memory: 14 << 30,
            }),
            ..Need::default()
        };
        let p = super::placement_path("my shop", "fix", floor, Some(floor), Some("face"));
        assert_eq!(
            p,
            format!(
                "/v1/placement?repo=my%20shop&lane=fix&cpus=6&memory={m}&disk={d}&profile=face\
                 &gpus=1&gpu_memory={g}&floor_cpus=6&floor_memory={m}&floor_disk={d}",
                m = 16u64 << 30,
                d = 60u64 << 30,
                g = 14u64 << 30
            )
        );
        // Nothing declared: no floor, as an older requester asks.
        let p = super::placement_path("shop", "fix", Need::default(), None, None);
        assert_eq!(p, "/v1/placement?repo=shop&lane=fix&cpus=0&memory=0&disk=0");
    }

    /// A connection that breaks before an answer is asked once more; an
    /// answer, an error status included, is not.
    #[test]
    fn a_get_is_asked_again_when_its_connection_breaks() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", l.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            // The first connection goes without a word.
            drop(l.accept().unwrap().0);
            // Then a 503, then nothing: asked once more at most.
            let (mut c, _) = l.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = c.read(&mut buf).unwrap();
            c.write_all(b"HTTP/1.1 503 Service Unavailable\r\ncontent-length: 4\r\nconnection: close\r\n\r\nbusy")
                .unwrap();
        });
        let a = agent(tls_builder().build());
        let r = fetch(&a, &url).unwrap();
        assert_eq!(r.status(), 503);
        server.join().unwrap();
    }

    #[test]
    fn where_lanes_start_by_default() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(default_on(d.path()), None, "here unless set");
        set_default_on(d.path(), Some("pool")).unwrap();
        assert_eq!(default_on(d.path()).as_deref(), Some("pool"));
        set_default_on(d.path(), Some("team:build-box")).unwrap();
        assert_eq!(default_on(d.path()).as_deref(), Some("team:build-box"));
        for here in ["local", "here", "LOCAL", ""] {
            set_default_on(d.path(), Some(here)).unwrap();
            assert_eq!(default_on(d.path()), None, "{here}");
        }
        assert!(is_here("Local") && !is_here("pool"));
    }

    use super::*;

    #[test]
    fn on_names_a_pool_and_a_node() {
        if std::env::var_os("DEVSTACK_POOL_DIR").is_some() {
            return;
        }
        let state = tempfile::tempdir().unwrap();
        let acme = pool_dir(state.path(), "acme");
        assert_eq!(acme, state.path().join("pools").join("acme"));
        assert_eq!(
            pool_dir(state.path(), DEFAULT_POOL),
            state.path().join("pool")
        );
        std::fs::create_dir_all(&acme).unwrap();
        std::fs::write(acme.join("member.json"), "{}").unwrap();
        let names: Vec<String> = pools(state.path()).into_iter().map(|(n, _)| n).collect();
        assert_eq!(names, ["default", "acme"]);
        let r = |on: &str| resolve_on(state.path(), on);
        let pair = |p: &str, n: &str| Ok((p.to_string(), n.to_string()));
        assert_eq!(r("build-server"), pair("default", "build-server"));
        assert_eq!(r("pool"), pair("default", "pool"));
        assert_eq!(r("default"), pair("default", "pool"));
        assert_eq!(r("acme"), pair("acme", "pool"));
        assert_eq!(r("acme:gpu-1"), pair("acme", "gpu-1"));
        assert_eq!(r("acme:"), pair("acme", "pool"));
        assert_eq!(r("default:build-server"), pair("default", "build-server"));
        assert!(r("other:x").is_err());
        assert!(!valid_pool_name("Acme"));
        assert!(!valid_pool_name("../x"));
    }
}
