//! The pool in the dashboard (ADR-0032): the hub calls the coordinator with
//! this machine's member certificate, so the browser never holds it, and the
//! coordinator decides by that member's role.
//!
//! - `GET /hub/pool`: this machine's membership, the members and nodes, and
//!   for an admin the members with their addresses and the audit log
//! - `POST /hub/pool/members/{id}/approve` `{role?}`, `.../remove`,
//!   `.../role` `{role}`, `POST /hub/pool/nodes/{id}/pause|resume`,
//!   `POST /hub/pool/leases/{id}/end`, `POST /hub/pool/members/{id}/tags`
//!   `{tags}`, `POST /hub/pool/members/{id}/node` `{node}`,
//!   `POST /hub/pool/nodes/{id}/policy` (a policy or `null`),
//!   `POST /hub/pool/members/{id}/provision` `{on}`,
//!   `POST /hub/pool/nodes/{id}/confirm|give-back` (ADR-0051): an admin's
//!   changes, passed on as they are
//! - `GET /hub/pool/provisioning`: the provisioner, its settings and the
//!   machines (admins); `PUT /hub/pool/provisioned` `{on}`: whether this
//!   member's lanes may run on provisioned nodes (ADR-0051)
//! - `POST /hub/pool/join` `{coordinator, fingerprint, name?}`: ask to join a
//!   pool (`devstack join` without waiting)
//! - `PUT /hub/pool/addresses` `{addresses}`: where this machine reaches the
//!   coordinator, the preferred address first (ADR-0134)
//! - `GET /hub/pools`: the pools this machine belongs to (ADR-0034)
//! - `GET /hub/pool/upstreams`: the MCP upstreams the pool names for its
//!   members; `POST /hub/pool/upstreams` (one), `DELETE
//!   /hub/pool/upstreams/{name}`: an admin's changes (ADR-0069 option B)
//! - deploys and deploy targets (#701): in `deploys.rs`
//!
//! Each takes `?pool=<name>`; without it, the default pool.

use axum::Json;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use devstack_node::member::{Local, MemberError};
use devstack_node::store::{Role, State};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) fn state() -> std::path::PathBuf {
    devstack_daemon::token::token_path()
        .parent()
        .expect("token path has a parent")
        .to_path_buf()
}

/// `?pool=<name>` (ADR-0034); none: the default pool.
#[derive(Deserialize, Default)]
pub struct PoolQuery {
    #[serde(default)]
    pool: Option<String>,
}

impl PoolQuery {
    /// The pool named, or the default.
    pub(crate) fn of(pool: Option<String>) -> Self {
        Self { pool }
    }

    fn name(&self) -> Result<String, MemberError> {
        let p = self
            .pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .unwrap_or(devstack_node::member::DEFAULT_POOL);
        if devstack_node::member::valid_pool_name(p) {
            Ok(p.to_string())
        } else {
            Err(MemberError::Status(
                400,
                json!({ "error": format!("pool `{p}`: a-z, 0-9, `-` and `_`, at most 32") })
                    .to_string(),
            ))
        }
    }
}

/// `GET /hub/pools`: the pools this machine belongs to, the default one
/// first (joined or not).
pub async fn pools() -> Response {
    // A pool joined with the CLI, or approved since: followed from now on.
    crate::poolfeed::sync();
    let list = tokio::task::spawn_blocking(|| {
        devstack_node::member::pools(&state())
            .into_iter()
            .map(|(name, dir)| {
                let m = Local::new(&dir).membership().ok().flatten();
                json!({
                    "name": name,
                    "joined": m.is_some(),
                    "state": m.as_ref().map(|m| m.state),
                    "coordinator": m.as_ref().map(|m| m.coordinator.clone()),
                    "addresses": m.as_ref().map(|m| m.addresses()),
                    "in_use": m.as_ref().and_then(|m| m.in_use()),
                })
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    Json(list).into_response()
}

pub(crate) fn error(e: &MemberError) -> Response {
    let (status, msg) = match e {
        // The coordinator's own answer, with its status: 403 for a member
        // who is no admin, 409 for the last admin, 404 for an unknown id.
        // Only a coordinator's own error (`{"error"}`) is passed on: the body
        // of anything else (a pasted address that is no coordinator) is not
        // the page's to read.
        MemberError::Status(code, msg) => (
            StatusCode::from_u16(*code).unwrap_or(StatusCode::BAD_GATEWAY),
            serde_json::from_str::<Value>(msg)
                .ok()
                .and_then(|v| v["error"].as_str().map(str::to_string))
                .unwrap_or_else(|| format!("the coordinator answered {code}")),
        ),
        MemberError::Http(e) => (
            StatusCode::BAD_GATEWAY,
            format!("the coordinator does not answer: {e}"),
        ),
        MemberError::Unreachable(e) => (
            StatusCode::BAD_GATEWAY,
            format!("the coordinator does not answer: {e}"),
        ),
        MemberError::Invalid(e) => (StatusCode::BAD_REQUEST, e.clone()),
        e => (StatusCode::BAD_GATEWAY, e.to_string()),
    };
    (status, Json(json!({ "error": msg }))).into_response()
}

/// Run a blocking call to the coordinator off the async runtime.
pub(crate) async fn blocking<T: Send + 'static>(
    q: &PoolQuery,
    f: impl FnOnce(&Local) -> Result<T, MemberError> + Send + 'static,
) -> Result<T, MemberError> {
    let pool = q.name()?;
    tokio::task::spawn_blocking(move || {
        f(&Local::new(&devstack_node::member::pool_dir(
            &state(),
            &pool,
        )))
    })
    .await
    .unwrap_or_else(|e| Err(MemberError::Other(format!("pool call failed: {e}"))))
}

/// Everything the pool area shows, in one answer. A machine in no pool, or
/// not approved yet, gets what it can see: how to join, or that it waits.
pub async fn overview(Query(q): Query<PoolQuery>) -> Response {
    let pool = q.name().unwrap_or_default();
    let r = blocking(&q, move |l| {
        let Some(mut m) = l.membership()? else {
            return Ok(json!({ "joined": false }));
        };
        if m.state == State::Pending {
            m = l.refresh()?;
        }
        let me = json!({
            "id": m.id, "name": m.name, "state": m.state, "coordinator": m.coordinator,
            "addresses": m.addresses(), "in_use": m.in_use(),
        });
        if m.state != State::Approved {
            return Ok(json!({ "joined": true, "me": me }));
        }
        let mine = l.me()?;
        let mut v = json!({ "joined": true, "me": me, "nodes": l.nodes()?, "leases": l.leases()? });
        // Known now at the latest: the coordinator just answered.
        v["me"]["in_use"] = json!(m.in_use());
        v["me"]["role"] = json!(mine.role);
        v["me"]["no_provisioned"] = json!(mine.no_provisioned);
        // What another machine runs to join this pool; the fingerprint is
        // public, the approval is what admits it.
        let join_at = m.join_address();
        let as_pool = if pool == devstack_node::member::DEFAULT_POOL {
            String::new()
        } else {
            format!(" --pool {pool}")
        };
        v["join"] = json!({
            "coordinator": join_at,
            "fingerprint": m.ca_fingerprint,
            "command": format!("devstack join {} --fingerprint {}{as_pool}", join_at, m.ca_fingerprint),
        });
        if mine.role == Role::Admin {
            v["members"] = json!(l.admin_members()?);
            v["audit"] = json!(l.admin_audit()?);
            // An older coordinator has no provisioning: the page goes without.
            if let Ok(p) = l.admin_provisioning() {
                v["provisioning"] = json!(p);
            }
        } else {
            v["members"] = json!(l.members()?);
        }
        Ok(v)
    })
    .await;
    // Approved since the last look (the refresh above), or a coordinator
    // without a stream, whose parts are read now that the area opens.
    crate::poolfeed::sync();
    let shown = q.name().unwrap_or_default();
    if crate::poolfeed::live(&shown) == Some(crate::poolfeed::Follow::Old) {
        crate::poolfeed::read_once(&shown);
    }
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

#[derive(Deserialize, Default)]
pub struct RoleBody {
    #[serde(default)]
    role: Option<Role>,
}

pub async fn approve(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    body: Option<Json<RoleBody>>,
) -> Response {
    let role = body.and_then(|Json(b)| b.role);
    match blocking(&q, move |l| l.admin_approve(&id, role)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

pub async fn remove(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_remove(&id)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

pub async fn pause(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_pause(&id, true)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

pub async fn resume(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_pause(&id, false)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

pub async fn tags(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(t): Json<devstack_node::coordinator::TagsRequest>,
) -> Response {
    match blocking(&q, move |l| l.admin_tags(&id, &t.tags)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/members/{id}/node` `{node}`: let a member run the
/// pool's lanes as a node, or take that back.
pub async fn node(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(b): Json<devstack_node::coordinator::NodeRequest>,
) -> Response {
    match blocking(&q, move |l| l.admin_node(&id, b.node)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/members/{id}/provision` `{on}`: let a member's lanes
/// cause provisioning, or take that back (ADR-0051 point 3).
pub async fn provision(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(b): Json<devstack_node::coordinator::OnRequest>,
) -> Response {
    match blocking(&q, move |l| l.admin_provision(&id, b.on)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/nodes/{id}/confirm`: admit a provisioned node's leases
/// (ADR-0051 point 6).
pub async fn confirm(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_confirm(&id)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/nodes/{id}/give-back`: give a provisioned node back by
/// hand (ADR-0051 point 9).
pub async fn give_back(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_give_back(&id)).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(&e),
    }
}

/// `GET /hub/pool/provisioning`: the provisioner, the pool's settings for
/// it and the machines it made (admins).
pub async fn provisioning(Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, |l| l.admin_provisioning()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `PUT /hub/pool/provisioned` `{on}`: whether this member's lanes may run
/// on provisioned nodes (ADR-0051 point 10).
pub async fn set_provisioned(
    Query(q): Query<PoolQuery>,
    Json(b): Json<devstack_node::coordinator::OnRequest>,
) -> Response {
    match blocking(&q, move |l| l.set_provisioned(b.on)).await {
        Ok(()) => Json(json!({ "on": b.on })).into_response(),
        Err(e) => error(&e),
    }
}

pub async fn policy(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(p): Json<Option<devstack_node::policy::NodePolicy>>,
) -> Response {
    match blocking(&q, move |l| l.admin_policy(&id, p)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

#[derive(Deserialize)]
pub struct ConsentBody {
    enabled: bool,
}

/// `GET /hub/pool/default-on`: where this machine's lanes start without
/// `--on` (ADR-0025, amended 2026-10-21): `{on}`, `null` here.
pub async fn default_on() -> Response {
    let state = devstack_daemon::remote::state_dir();
    Json(json!({ "on": devstack_node::member::default_on(&state) })).into_response()
}

/// `PUT /hub/pool/default-on {on}`: set it (`null` or `local`: here). The
/// user's consent to send a worktree there without being asked; only to a
/// pool this machine is an approved member of.
pub async fn set_default_on(Json(b): Json<DefaultOn>) -> Response {
    let on = b.on.as_deref().map(str::trim).filter(|o| !o.is_empty());
    if let Some(o) = on.filter(|o| !devstack_node::member::is_here(o)) {
        let pool = match devstack_daemon::remote::resolve_on(o) {
            Ok((pool, _)) => pool,
            Err(e) => {
                return (StatusCode::BAD_REQUEST, Json(json!({ "error": e }))).into_response();
            }
        };
        let approved = devstack_daemon::remote::local_member(&pool)
            .membership()
            .ok()
            .flatten()
            .is_some_and(|m| m.state == devstack_node::store::State::Approved);
        if !approved {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "error": format!("this machine is no approved member of the pool `{pool}`") })),
            )
                .into_response();
        }
    }
    let state = devstack_daemon::remote::state_dir();
    match devstack_node::member::set_default_on(&state, on) {
        Ok(()) => Json(json!({ "on": devstack_node::member::default_on(&state) })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct DefaultOn {
    #[serde(default)]
    on: Option<String>,
}

/// `GET /hub/pool/telemetry`: whether this machine agreed to send the
/// pool's collector telemetry, whether the pool collects, and what
/// (ADR-0037).
pub async fn telemetry(Query(q): Query<PoolQuery>) -> Response {
    let r = blocking(&q, |l| {
        let consent = devstack_node::telemetry::Consent::load(l.dir());
        let info = if l.membership()?.is_some() {
            l.telemetry_info().unwrap_or_default()
        } else {
            devstack_node::telemetry::Info::default()
        };
        Ok(json!({
            "consent": consent.enabled,
            "collects": info.enabled,
            "what": devstack_node::telemetry::collects(),
        }))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `PUT /hub/pool/telemetry {enabled}`: agree, or take it back.
pub async fn set_telemetry(Query(q): Query<PoolQuery>, Json(b): Json<ConsentBody>) -> Response {
    let r = blocking(&q, move |l| {
        devstack_node::telemetry::Consent { enabled: b.enabled }
            .save(l.dir())
            .map_err(|e| MemberError::Other(e.to_string()))?;
        devstack_daemon::diag::info("telemetry_consent", json!({ "enabled": b.enabled }));
        Ok(json!({ "consent": b.enabled }))
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

#[derive(Deserialize, Default)]
pub struct HistoryQuery {
    #[serde(default)]
    pool: Option<String>,
    #[serde(default)]
    node: Option<String>,
    #[serde(default)]
    range: Option<String>,
}

/// `GET /hub/pool/history?node=&range=1h|24h`: a node's capacity over
/// time, or the pool's (ADR-0036).
pub async fn history(Query(h): Query<HistoryQuery>) -> Response {
    let q = PoolQuery { pool: h.pool };
    let day = h.range.as_deref() == Some("24h");
    match blocking(&q, move |l| l.history(h.node.as_deref(), day)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `GET /hub/pool/placement?pool=&repo=&lane=&cpus=&memory=&profile=`:
/// where the coordinator would start a lane of this machine's, best first,
/// with why (ADR-0026 point 3), by what the lane's runs with `profile`
/// took (ADR-0049), at least what its stack file declares (#731): what the
/// dashboard shows beside the nodes. A lane whose stack file names no lane
/// image goes to no node (ADR-0028).
pub async fn placement(Query(q): Query<PlacementQuery>) -> Response {
    let p = PoolQuery {
        pool: q.pool.clone(),
    };
    let profile = q.profile.clone().filter(|p| !p.is_empty());
    let stacks: Vec<_> = devstack_daemon::registry::list()
        .into_iter()
        .filter(|e| e.name == q.repo)
        .collect();
    // What its stack file declares (CPUs, memory, disk, GPUs; ADR-0049
    // point 5): the floor the lease will hold (#731).
    let declared = stacks.iter().find_map(|e| {
        devstack_daemon::lanes::lane_declared_need(&e.file, &q.lane, profile.as_deref())
    });
    let (need, floor) = placement_ask(declared, &q);
    match blocking(&p, move |l| {
        let mut order = l.placement(&q.repo, &q.lane, need, floor, profile.as_deref())?;
        let blocked = stacks
            .iter()
            .find_map(|e| devstack_daemon::lanes::lane_not_in_pool(&e.file, &q.lane));
        if let Some(why) = blocked {
            devstack_node::coordinator::not_in_pool(&mut order, why);
        }
        Ok(order)
    })
    .await
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// What the hub's placement asks the coordinator: the estimate (what the
/// dashboard says, at least what the stack file declares, which is all an
/// older coordinator reads) and the floor (`declared`, raised by the GPUs a
/// start would ask for, ADR-0114), as the lease of `up --on pool` holds it.
fn placement_ask(
    declared: Option<devstack_node::share::Need>,
    q: &PlacementQuery,
) -> (
    devstack_node::share::Need,
    Option<devstack_node::share::Need>,
) {
    let asked = q
        .gpus
        .filter(|n| *n > 0)
        .map(|count| devstack_node::share::GpuNeed {
            count,
            memory: q.gpu_memory.unwrap_or(0),
        });
    let floor = devstack_daemon::remote::with_gpus(declared, asked);
    let base = floor.unwrap_or_default();
    let need = devstack_node::share::Need {
        cpus: q.cpus.unwrap_or(0.0).max(base.cpus),
        memory: q.memory.unwrap_or(0).max(base.memory),
        ..base
    };
    (need, floor)
}

#[derive(Debug, Deserialize)]
pub struct PlacementQuery {
    #[serde(default)]
    pool: Option<String>,
    repo: String,
    lane: String,
    #[serde(default)]
    cpus: Option<f64>,
    #[serde(default)]
    memory: Option<u64>,
    #[serde(default)]
    profile: Option<String>,
    /// GPUs a start would ask for, each with `gpu_memory` bytes (ADR-0114).
    #[serde(default)]
    gpus: Option<u32>,
    #[serde(default)]
    gpu_memory: Option<u64>,
}

/// `POST /hub/pool/nodes/{id}/update` `{version?, drain?, downgrade?}`
/// (ADR-0039).
pub async fn update(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(b): Json<devstack_node::coordinator::UpdateRequest>,
) -> Response {
    match blocking(&q, move |l| l.admin_update(&id, &b)).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(&e),
    }
}

/// `DELETE /hub/pool/nodes/{id}/update`: withdraw an update the node waits
/// for its lanes for (ADR-0039).
pub async fn update_cancel(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_update_cancel(&id)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/nodes/{id}/prune` (ADR-0038).
pub async fn prune(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_prune(&id)).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(&e),
    }
}

pub async fn end(Path(id): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_end(&id)).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(&e),
    }
}

#[derive(Deserialize)]
pub struct JoinBody {
    coordinator: String,
    fingerprint: String,
    #[serde(default)]
    name: Option<String>,
}

/// Ask a pool's coordinator to admit this machine; the answer comes with
/// the approval, which `GET /hub/pool` picks up.
pub async fn join(Query(q): Query<PoolQuery>, Json(b): Json<JoinBody>) -> Response {
    let name = b
        .name
        .filter(|n| !n.trim().is_empty())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "member".into());
    match blocking(&q, move |l| {
        l.join(&b.coordinator, &b.fingerprint, name.trim())
    })
    .await
    {
        Ok(m) => Json(json!({ "id": m.id, "name": m.name, "state": m.state })).into_response(),
        Err(e) => error(&e),
    }
}

#[derive(Deserialize)]
pub struct AddressesBody {
    addresses: Vec<String>,
}

/// `PUT /hub/pool/addresses {addresses}`: where this machine reaches the
/// pool's coordinator, the preferred one first (ADR-0134).
pub async fn set_addresses(Query(q): Query<PoolQuery>, Json(b): Json<AddressesBody>) -> Response {
    let r = blocking(&q, move |l| {
        let set = l.set_addresses(&b.addresses)?;
        Ok((l.dir().to_path_buf(), set))
    })
    .await;
    match r {
        Ok((dir, set)) => {
            let pool = q.name().unwrap_or_default();
            // Both hold a connection to, or an address toward, the old one.
            crate::poolfeed::again(&pool);
            crate::nodehost::poke(&pool, &dir);
            Json(json!({ "addresses": set })).into_response()
        }
        Err(e) => error(&e),
    }
}

pub async fn role(
    Path(id): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(b): Json<RoleBody>,
) -> Response {
    let Some(role) = b.role else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "name the role: member or admin" })),
        )
            .into_response();
    };
    match blocking(&q, move |l| l.admin_role(&id, role)).await {
        Ok(m) => Json(m).into_response(),
        Err(e) => error(&e),
    }
}

/// The pool's upstreams as the dashboard shows them: a client secret only
/// as `true`.
fn redacted(v: &[devstack_node::upstreams::PoolUpstream]) -> Json<Vec<serde_json::Value>> {
    Json(v.iter().map(|u| u.redacted()).collect())
}

/// `GET /hub/pool/upstreams`: the MCP upstreams the pool names for its
/// members (ADR-0069 option B).
pub async fn upstreams(Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, |l| l.upstreams()).await {
        Ok(v) => redacted(&v).into_response(),
        Err(e) => error(&e),
    }
}

/// This hub asks its pools again now: an admin changed a list.
fn refresh(s: &crate::AppState) {
    let ups = s.upstreams.clone();
    tokio::task::spawn_blocking(move || ups.refresh_pools());
}

/// `POST /hub/pool/upstreams`: add an upstream to the pool's list, or
/// change the one of its name (admins).
pub async fn upstream_put(
    axum::extract::State(s): axum::extract::State<crate::AppState>,
    Query(q): Query<PoolQuery>,
    Json(u): Json<devstack_node::upstreams::PoolUpstream>,
) -> Response {
    match blocking(&q, move |l| l.admin_upstream_put(&u)).await {
        Ok(v) => {
            refresh(&s);
            redacted(&v).into_response()
        }
        Err(e) => error(&e),
    }
}

/// `DELETE /hub/pool/upstreams/{name}`: take an upstream off the pool's
/// list (admins).
pub async fn upstream_remove(
    axum::extract::State(s): axum::extract::State<crate::AppState>,
    Path(name): Path<String>,
    Query(q): Query<PoolQuery>,
) -> Response {
    match blocking(&q, move |l| l.admin_upstream_remove(&name)).await {
        Ok(()) => {
            refresh(&s);
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => error(&e),
    }
}

/// `GET /hub/pool/public-links`: the pool's public links as an admin sees
/// them (ADR-0092): its settings, whether its token is there, Access, the
/// open links.
pub async fn public_links(Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, |l| l.get::<Value>("/v1/admin/public-links")).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/public-links`: whether and how the pool offers them.
pub async fn public_links_set(Query(q): Query<PoolQuery>, Json(b): Json<Value>) -> Response {
    match blocking(&q, move |l| l.post::<Value>("/v1/admin/public-links", &b)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/public-links/close`: close a member's link.
pub async fn public_link_close(Query(q): Query<PoolQuery>, Json(b): Json<Value>) -> Response {
    match blocking(&q, move |l| {
        l.post::<Value>("/v1/admin/public-links/close", &b)
    })
    .await
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `GET /hub/pool/skills`: the pool's skill sets with their state (admins,
/// ADR-0074).
pub async fn skills(Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, |l| l.admin_skills()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/skills`: add a skill set, or change the one of its
/// name (admins).
pub async fn skill_put(
    Query(q): Query<PoolQuery>,
    Json(set): Json<devstack_node::skills::SkillSet>,
) -> Response {
    match blocking(&q, move |l| l.admin_skill_put(&set)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `DELETE /hub/pool/skills/{name}`: stop handing a set out (admins).
pub async fn skill_remove(Path(name): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, move |l| l.admin_skill_remove(&name)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(&e),
    }
}

#[derive(Deserialize, Default)]
pub struct SetQuery {
    #[serde(default)]
    set: Option<String>,
}

/// `POST /hub/pool/skills/refresh[?set=]`: have the coordinator fetch the
/// sets again (admins).
pub async fn skills_refresh(Query(q): Query<PoolQuery>, Query(s): Query<SetQuery>) -> Response {
    match blocking(&q, move |l| l.admin_skills_refresh(s.set.as_deref())).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(&e),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_coordinator_is_an_https_host_and_port() {
        let ok = |c: &str| devstack_node::member::address(c).is_ok();
        assert!(ok("https://pool.example:4261"));
        assert!(ok("HTTPS://10.0.0.5:4261"));
        assert!(ok("https://[fd00::1]:4261"));
        assert!(!ok("http://pool.example:4261"));
        assert!(!ok("https://pool.example:4261/admin?x=1"));
        assert!(!ok("https://user@pool.example"));
        assert!(!ok("https://"));
        assert!(!ok("pool.example:4261"));
    }

    /// The dashboard's placement asks with what the stack file declares
    /// as the floor, CPUs, memory and disk with the GPUs (#731); the
    /// dashboard itself sends none of them.
    #[test]
    fn the_placement_asks_with_the_declared_floor() {
        const GIB: u64 = 1 << 30;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("devstack.toml");
        std::fs::write(
            &file,
            "version = 1\n[stack]\nname = \"t\"\n[services.api]\nrun = \"x\"\n\
             [lanes.need]\ncpus = 2\nmemory = \"4G\"\n\
             [profiles.face]\nneed = { cpus = 6, memory = \"16G\", disk = \"60G\", gpus = { count = 1, memory = \"14G\" } }\n",
        )
        .unwrap();
        let q = |s: &str| -> super::PlacementQuery {
            let uri: axum::http::Uri = format!("/hub/pool/placement?repo=t&lane=wt{s}")
                .parse()
                .unwrap();
            axum::extract::Query::try_from_uri(&uri).unwrap().0
        };
        let declared = devstack_daemon::lanes::lane_declared_need(&file, "wt", Some("face"));
        let (need, floor) = super::placement_ask(declared, &q("&profile=face"));
        let floor = floor.expect("the declared floor");
        assert_eq!(
            (floor.cpus, floor.memory, floor.disk_lane),
            (6.0, 16 * GIB, 60 * GIB)
        );
        let g = floor.gpus.expect("the profile's GPUs");
        assert_eq!((g.count, g.memory), (1, 14 * GIB));
        // The estimate an older coordinator reads is at least the floor.
        assert_eq!(need, floor);

        // A start asking for more GPUs raises them; more CPUs from the
        // dashboard raise the estimate, not the floor.
        let declared = devstack_daemon::lanes::lane_declared_need(&file, "wt", None);
        let (need, floor) = super::placement_ask(declared, &q("&cpus=3&gpus=2&gpu_memory=8"));
        let floor = floor.unwrap();
        assert_eq!((floor.cpus, floor.memory), (2.0, 4 * GIB));
        assert_eq!(floor.gpus.map(|g| (g.count, g.memory)), Some((2, 8)));
        assert_eq!((need.cpus, need.memory), (3.0, 4 * GIB));

        // Nothing declared, nothing asked: no floor.
        let (need, floor) = super::placement_ask(None, &q(""));
        assert_eq!((need, floor), (devstack_node::share::Need::default(), None));
    }
}
