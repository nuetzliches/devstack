//! The control API (ADR-0007), secured per ADR-0019: loopback only, every
//! request authenticated, `Host` checked against DNS rebinding, `Origin`
//! checked on mutating requests, no CORS.

use crate::commands::{self, RunError, Runs};
use crate::keptlogs::Read as KeptRead;
use crate::logfiles;
use crate::supervisor::{ContainerTarget, Supervisor};
use axum::Json;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::Deserialize;
use std::sync::Arc;
use tokio_stream::StreamExt;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

/// The most lines one log request returns (a service's, a container's, a
/// command run's).
const MAX_TAIL: usize = 20_000;

#[derive(Clone)]
pub struct AppState {
    pub sup: Arc<Supervisor>,
    pub runs: Arc<Runs>,
    pub usage: Arc<crate::usage::Sampler>,
    pub token: Arc<String>,
    pub port: u16,
    pub shutdown: Arc<tokio::sync::Notify>,
    /// The other working trees (plan §3.5); `None` inside a lane's own API.
    pub lanes: Option<Arc<crate::lanes::Lanes>>,
    /// The main tree's daemon ends with its last tree (ADR-0095); `None`
    /// inside a lane's own API, whose requests come through the main one.
    pub idle: Option<Arc<crate::idle::Idle>>,
}

pub fn router(state: AppState) -> axum::Router {
    let main_tree = state.lanes.is_some();
    let app = routes(state);
    if !main_tree {
        return app;
    }
    // The main working tree is the lane `main` too (ADR-0080):
    // `/v1/lanes/main/v1/...` is its `/v1/...`, so a client can address
    // every tree the same way.
    let inner = app.clone();
    app.route(
        "/v1/lanes/main/v1/{*rest}",
        axum::routing::any(move |req: Request| {
            use tower::ServiceExt;
            let inner = inner.clone();
            async move {
                let (mut parts, body) = req.into_parts();
                let path = parts.uri.path().replacen("/v1/lanes/main", "", 1);
                let query = parts
                    .uri
                    .query()
                    .map(|q| format!("?{q}"))
                    .unwrap_or_default();
                let Ok(uri) = format!("{path}{query}").parse() else {
                    return err(StatusCode::BAD_REQUEST, "bad path");
                };
                parts.uri = uri;
                match inner.oneshot(Request::from_parts(parts, body)).await {
                    Ok(r) => r,
                    Err(e) => match e {},
                }
            }
        }),
    )
}

fn routes(state: AppState) -> axum::Router {
    axum::Router::new()
        .route("/v1/stack", get(stack))
        .route("/v1/ports", get(ports))
        .route("/v1/journal", get(journal))
        .route("/v1/telemetry/take", post(telemetry_take))
        .route("/v1/warm", get(warm_view))
        .route("/v1/up", post(up))
        .route("/v1/down", post(down))
        .route("/v1/shutdown", post(shutdown))
        .route(
            "/v1/public-link",
            post(public_links_open).delete(public_links_close),
        )
        .route(
            "/v1/services/{name}/public-link",
            post(public_link_open).delete(public_link_close),
        )
        .route("/v1/services/{name}/{action}", post(service_action))
        .route("/v1/groups/{name}/{action}", post(group_action))
        .route("/v1/logs", get(logs_all))
        .route("/v1/logs/daemon", get(daemon_log))
        .route("/v1/services/{name}/logs", get(logs))
        .route("/v1/services/{name}/env", get(service_env))
        .route("/v1/services/{name}/logs/stream", get(log_stream))
        .route("/v1/services/{name}/logs/files", get(log_files))
        .route("/v1/services/{name}/builds", get(builds))
        .route("/v1/services/{name}/build-log", get(build_log))
        .route(
            "/v1/infra/{group}/{service}/{action}",
            post(container_action),
        )
        .route("/v1/infra/{group}/{service}/logs", get(infra_logs))
        .route(
            "/v1/infra/{group}/{service}/logs/stream",
            get(infra_log_stream),
        )
        .route("/v1/infra/check", post(infra_check))
        .route("/v1/events", get(events))
        .route("/v1/usage", get(usage))
        .route("/v1/store", get(store_list))
        .route(
            "/v1/store/{service}/{key}",
            axum::routing::delete(store_delete),
        )
        .route("/v1/commands/{name}", post(run_command))
        .route("/v1/commands/{name}/runs", get(command_runs))
        .route("/v1/runs/{id}", get(run_info))
        .route("/v1/runs/{id}/log", get(run_log))
        .route("/v1/runs/{id}/log/stream", get(run_log_stream))
        .route("/v1/runs/{id}/cancel", post(run_cancel))
        .route("/v1/tunnel/{port}", get(tunnel))
        .route("/v1/lanes", get(lanes_list).post(lanes_start))
        .route("/v1/lanes/{lane}/stop", post(lanes_stop))
        .route("/v1/lanes/{lane}/reset", post(lanes_reset))
        .route("/v1/lanes/{lane}/restart", post(lanes_restart))
        .route("/v1/lanes/prune", post(lanes_prune))
        .route("/v1/lanes/{lane}/move", post(lanes_move))
        .route("/v1/lanes/{lane}/share", post(lanes_share))
        .route("/v1/main-slot", post(main_slot))
        .route("/v1/lanes/{lane}/main", post(lanes_take_main))
        .route(
            "/v1/lanes/{lane}/v1/{*rest}",
            axum::routing::any(lane_forward),
        )
        .layer(middleware::from_fn_with_state(
            state.idle.clone().unwrap_or_default(),
            crate::idle::keep,
        ))
        .layer(middleware::from_fn_with_state(state.clone(), audit))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state)
}

/// Every request that changes something goes to the diagnostic log with its
/// answer, refused ones included: "who restarted that, and did it work" is
/// answerable afterwards. Inside the guard: what it turns away (no token, a
/// foreign page's form) changed nothing and would push the record out. Once: a lane's request is logged
/// by the main API it came through (with the lane), not again by the lane's.
async fn audit(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let method = req.method().clone();
    if !s.sup.lane.is_empty() || !audited(&method, req.uri().path()) {
        return next.run(req).await;
    }
    let path = req.uri().path().to_string();
    let via = crate::journal::client(
        req.headers()
            .get("x-devstack-client")
            .and_then(|v| v.to_str().ok()),
    );
    let res = next.run(req).await;
    let status = res.status().as_u16();
    let mut fields = serde_json::json!({ "method": method.as_str(), "path": path,
        "status": status, "via": via });
    // Why it was refused: a 409 alone explains nothing afterwards.
    let res = if status >= 400 {
        let (res, error) = error_of(res).await;
        if let Some(e) = error {
            fields["error"] = e.into();
        }
        res
    } else {
        res
    };
    if let Some(lane) = path
        .strip_prefix("/v1/lanes/")
        .and_then(|r| r.split_once('/'))
        .map(|(l, _)| l)
    {
        fields["lane"] = lane.into();
    } else if let Some(JournalLane(lane)) = res.extensions().get::<JournalLane>() {
        // A lane started: its name is in the answer, not in the path.
        fields["lane"] = lane.as_str().into();
    }
    // Who changed it, kept for whoever looks later (ADR-0067).
    crate::journal::get().record(crate::journal::Entry {
        at: crate::state::now_ms() as u64,
        via,
        lane: fields["lane"].as_str().map(str::to_string),
        method: method.as_str().to_string(),
        path,
        status,
        error: fields["error"].as_str().map(str::to_string),
    });
    crate::diag::log(
        if status >= 400 { "warn" } else { "info" },
        "request",
        fields,
    );
    res
}

/// Whether a request changes something a person may ask about afterwards.
/// Not a read, and not the requester's take of a lane daemon's telemetry
/// lines (#287): it comes every 30 seconds and would push the lane's real
/// changes out of the journal within hours, and its own log line would be
/// the next take's telemetry.
/// The lane a change was for, where its path does not say it (`POST
/// /v1/lanes`): the handler puts it on its answer for the `audit` layer.
#[derive(Clone)]
struct JournalLane(String);

fn audited(method: &axum::http::Method, path: &str) -> bool {
    method != axum::http::Method::GET
        && method != axum::http::Method::HEAD
        && path != "/v1/telemetry/take"
}

#[derive(Deserialize)]
struct JournalQuery {
    /// Unix ms: only what came after.
    #[serde(default)]
    since: u64,
}

/// `GET /v1/journal?since=`: what clients and devstack changed at runtime,
/// oldest first, the last 500 (ADR-0067). A lane's API answers the same:
/// it is the stack's journal, each entry with its lane; a view keeps those
/// of its tree.
async fn journal(Query(q): Query<JournalQuery>) -> Response {
    Json(crate::journal::get().since(q.since)).into_response()
}

/// The `error` of a refused answer (`{"error": …}`, small), for the
/// request's log line; the answer goes on unchanged. An answer whose size is
/// not known up front, or is over the limit, is not read at all: it streams
/// on as it came, and the log line goes without the reason. The hub's audit
/// uses this too.
pub async fn error_of(res: Response) -> (Response, Option<String>) {
    use axum::body::HttpBody;
    const LIMIT: u64 = 64 * 1024;
    let json = res
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !json {
        return (res, None);
    }
    let declared = res
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let small = res.body().size_hint().upper().is_some_and(|n| n <= LIMIT)
        && declared.is_none_or(|n| n <= LIMIT);
    if !small {
        return (res, None);
    }
    let (mut parts, body) = res.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, LIMIT as usize).await else {
        // The body failed while it was read: what is left of it cannot be
        // sent, and the length it declared no longer holds.
        parts.headers.remove(axum::http::header::CONTENT_LENGTH);
        return (Response::from_parts(parts, axum::body::Body::empty()), None);
    };
    let error = serde_json::from_slice::<serde_json::Value>(&bytes)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from));
    (
        Response::from_parts(parts, axum::body::Body::from(bytes)),
        error,
    )
}

fn err(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({ "error": msg.into() }))).into_response()
}

/// ADR-0019, in order: Host, credential, Origin on mutating methods.
async fn guard(State(s): State<AppState>, req: Request, next: Next) -> Response {
    let h = req.headers();
    let host = h
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let allowed = [
        format!("127.0.0.1:{}", s.port),
        format!("localhost:{}", s.port),
        format!("[::1]:{}", s.port),
    ];
    if !allowed.iter().any(|a| a == host) {
        return err(StatusCode::FORBIDDEN, "unexpected Host");
    }
    let bearer = h
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if !bearer.is_some_and(|t| constant_time_eq(t.as_bytes(), s.token.as_bytes())) {
        return err(
            StatusCode::UNAUTHORIZED,
            "missing or wrong token (see `devstack` docs)", // ADR-0019
        );
    }
    if req.method() != Method::GET
        && let Some(origin) = h.get(header::ORIGIN).and_then(|v| v.to_str().ok())
        && !allowed.iter().any(|a| origin == format!("http://{a}"))
    {
        return err(StatusCode::FORBIDDEN, "foreign Origin");
    }
    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

async fn stack(State(s): State<AppState>) -> Response {
    Json(s.sup.view()).into_response()
}

/// `GET /v1/ports`: every port this tree holds or uses on this machine
/// (ADR-0082), in the main tree its lanes' too: those here from their
/// supervisors, those on a node by their forwards here.
async fn ports(State(s): State<AppState>) -> Response {
    let entries = tokio::task::spawn_blocking(move || match &s.lanes {
        Some(l) => l.port_entries(),
        None => crate::ports::tree_entries(&s.sup.port_facts()),
    })
    .await;
    match entries {
        Ok(ports) => Json(serde_json::json!({ "ports": ports })).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /v1/warm`: in a warm lease's container on a node, whether its
/// `prepare` runs are done and what each did (ADR-0065 point 5).
async fn warm_view() -> Response {
    Json(crate::warm::lane_view()).into_response()
}

/// `POST /v1/telemetry/take`: in the daemon of a lane on a node, the
/// diagnostic lines kept since the last take, for its requester to send
/// under its consent (#287); `{"lines": []}` elsewhere.
async fn telemetry_take() -> Response {
    Json(serde_json::json!({ "lines": crate::telemetry::take_relayed() })).into_response()
}

/// What a start of the main tree asks (ADR-0041 point 2).
#[derive(Deserialize, Default)]
struct UpBody {
    /// Run with this profile; `""`: without one. Absent: as it ran last.
    #[serde(default)]
    profile: Option<String>,
    /// Confirms a profile with `data = "fresh"`, which throws the main
    /// tree's data away.
    #[serde(default)]
    yes: bool,
}

/// Long operations run in the background; progress arrives on `/v1/events`.
/// With `profile`, the main tree runs with it from this start on: `409`
/// while it runs with another one, or for a `data = "fresh"` one without
/// `yes`.
async fn up(State(s): State<AppState>, body: Option<Json<UpBody>>) -> Response {
    let body = body.map(|Json(b)| b).unwrap_or_default();
    // One `up` of a tree at a time (ADR-0096 point 4): a second joins the
    // one under way, or is refused when it asks for another profile.
    if !s.sup.begin_up() {
        let runs = s.sup.stack().profile.as_ref().map(|p| p.name.clone());
        let asked = body
            .profile
            .as_deref()
            .map(str::trim)
            .map(|p| (!p.is_empty()).then(|| p.to_string()));
        return match asked {
            Some(a) if a != runs => err(
                StatusCode::CONFLICT,
                format!(
                    "the main working tree is starting {}: wait until it is up, then `devstack down` and start it {}",
                    runs.map_or("without a profile".to_string(), |r| format!(
                        "with the profile `{r}`"
                    )),
                    a.map_or("without one".to_string(), |p| format!(
                        "with the profile `{p}`"
                    )),
                ),
            ),
            _ => (
                StatusCode::ACCEPTED,
                Json(serde_json::json!({ "joined": true })),
            )
                .into_response(),
        };
    }
    if let Err(r) = up_profile(&s, &body) {
        s.sup.up_dropped();
        return r;
    }
    // Before the 202, so that whoever asked is told, and nothing starts.
    let sup = s.sup.clone();
    let checked = tokio::task::spawn_blocking(move || sup.reserved_check())
        .await
        .unwrap_or_else(|e| Err(format!("the check of the ports failed: {e}")));
    if let Err(e) = checked {
        s.sup.up_dropped();
        return err(StatusCode::CONFLICT, e);
    }
    let sup = s.sup.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = sup.up_begun() {
            sup.emit(crate::state::EventBody::Infra {
                group: "*".into(),
                message: format!("up stopped: {e}"),
            });
        }
    });
    StatusCode::ACCEPTED.into_response()
}

/// The profile an `up` asks for, taken (ADR-0041 point 2); the answer
/// that refuses it.
#[allow(clippy::result_large_err)] // the error is the answer itself
fn up_profile(s: &AppState, body: &UpBody) -> Result<(), Response> {
    if let Some(p) = body.profile.as_deref().map(str::trim) {
        let profile = (!p.is_empty()).then_some(p);
        let fresh = profile.is_some_and(|p| {
            s.sup
                .stack()
                .profiles
                .get(p)
                .is_some_and(|p| p.data == Some(devstack_config::model::DataMode::Fresh))
        });
        if fresh && s.lanes.is_some() && !body.yes {
            return Err(err(
                StatusCode::CONFLICT,
                format!(
                    "the profile `{}` starts the main working tree with fresh data: its containers' volumes go. Confirm it, or run it in a lane",
                    p
                ),
            ));
        }
        match s.sup.use_profile(profile) {
            Ok(()) => {}
            Err(crate::supervisor::ProfileRefused::Invalid(e)) => {
                return Err(err(StatusCode::BAD_REQUEST, e));
            }
            Err(crate::supervisor::ProfileRefused::Running(runs)) => {
                return Err(err(
                    StatusCode::CONFLICT,
                    format!(
                        "the main working tree runs {}: stop it first (`devstack down` in it; the lanes keep running), then start it {}",
                        runs.map_or("without a profile".to_string(), |r| format!(
                            "with the profile `{r}`"
                        )),
                        profile.map_or("without one".to_string(), |p| format!(
                            "with the profile `{p}`"
                        )),
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
struct DownQuery {
    /// The containers too, volumes kept (the default since 0.25.0,
    /// ADR-0068); `infra=false` leaves them running.
    #[serde(default = "yes")]
    infra: bool,
    /// The lanes first (`down --all`): each stops with its own containers
    /// (a lane on the main ports gives them back first), so `infra` then
    /// applies to the main tree's too.
    #[serde(default)]
    all: bool,
}

/// `204` once every service (and with `infra`, the default, every Compose
/// group) stopped; `409` naming what did not. In the main tree, lanes that
/// still run keep the daemon they live in (ADR-0024), what serves them
/// (`singleton`, and the containers it comes `after`) and, a lane here,
/// the `shared` containers (ADR-0030): then `200` with `{"lanes": [...],
/// "kept": [...], "containers": [...]}`; every other container goes
/// (ADR-0068). With `all` the lanes stop first (`Lanes::stop_all`).
async fn down(State(s): State<AppState>, Query(q): Query<DownQuery>) -> Response {
    let mut lanes_failed = Vec::new();
    if q.all
        && let Some(l) = s.lanes.clone()
    {
        match tokio::task::spawn_blocking(move || l.stop_all()).await {
            Ok(f) => lanes_failed = f,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    }
    let lanes = s.lanes.as_ref().map(|l| l.active()).unwrap_or_default();
    let local = s.lanes.as_ref().is_some_and(|l| l.any_local());
    let infra = q.infra;
    let sup = s.sup.clone();
    // Lanes that still run keep what serves them (`singleton`).
    let keeping = !lanes.is_empty() && s.lanes.is_some();
    let result = tokio::task::spawn_blocking(move || {
        if keeping {
            let (kept, containers, failed) = sup.down_for_lanes(infra, local);
            if !kept.is_empty() || !containers.is_empty() {
                crate::diag::info(
                    "main_down_kept",
                    serde_json::json!({ "services": kept, "containers": containers,
                        "why": "they serve the lanes that run" }),
                );
            }
            (kept, containers, failed)
        } else {
            (Vec::new(), Vec::new(), sup.down(infra))
        }
    })
    .await;
    let (kept, containers, result) = match result {
        Ok((k, c, f)) => (k, c, Ok(f)),
        Err(e) => (Vec::new(), Vec::new(), Err(e)),
    };
    // The stack stopped: a lane's start or move that failed before is over.
    if let Some(l) = &s.lanes {
        l.forget_failed(None);
    }
    match result.map(|f| [lanes_failed, f].concat()) {
        Ok(failed) if !failed.is_empty() => err(
            StatusCode::CONFLICT,
            format!(
                "did not stop:
{}",
                failed.join(
                    "
"
                )
            ),
        ),
        Ok(_) if !lanes.is_empty() => {
            Json(serde_json::json!({ "lanes": lanes, "kept": kept, "containers": containers }))
                .into_response()
        }
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct ShutdownQuery {
    /// Not while a lane runs: `409` with `{"lanes": [...]}` instead.
    #[serde(default)]
    unless_lanes: bool,
    /// For a restart (ADR-0052): what runs is left for the next daemon, the
    /// lanes on nodes keep running there; lanes do not hold it back.
    #[serde(default)]
    restart: bool,
}

async fn shutdown(State(s): State<AppState>, Query(q): Query<ShutdownQuery>) -> Response {
    if q.restart {
        if let Some(l) = &s.lanes {
            l.restart_next();
        }
    } else if q.unless_lanes {
        let lanes = s.lanes.as_ref().map(|l| l.active()).unwrap_or_default();
        if !lanes.is_empty() {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": format!("lanes run in this daemon: {}", lanes.join(", ")),
                    "lanes": lanes,
                })),
            )
                .into_response();
        }
    }
    s.shutdown.notify_one();
    StatusCode::ACCEPTED.into_response()
}

async fn service_action(
    State(s): State<AppState>,
    Path((name, action)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        // A group by its name, so `devstack restart backend` works.
        if s.sup.stack().groups.contains_key(&name) {
            return group_action(State(s), Path((name, action)), headers).await;
        }
        // A Compose service as a group member names it, or by its own name
        // (`app.web`, `compose.app.web`, `web`), so `devstack restart web`
        // works too (#128).
        if let Some((group, service)) = s.sup.stack().compose_service(&name)
            && matches!(action.as_str(), "start" | "stop" | "restart" | "rebuild")
        {
            return match act_on_container(&s, group, service, action, node_acted(&headers)).await {
                Ok(()) => Json(s.sup.view()).into_response(),
                Err(r) => r,
            };
        }
        return err(
            StatusCode::NOT_FOUND,
            format!(
                "no service `{name}`, no group of that name, and no Compose service (`<group>.<service>`, or a service one compose group starts)"
            ),
        );
    }
    let sup = s.sup.clone();
    let result = match action.as_str() {
        "start" => tokio::task::spawn_blocking(move || sup.start(&name)).await,
        // A stop by hand ends the public link too; the restarts and
        // rebuilds below keep it (it goes to the fixed port).
        "stop" => {
            tokio::task::spawn_blocking(move || {
                sup.close_public_link(&name);
                sup.stop(&name)
            })
            .await
        }
        "restart" => tokio::task::spawn_blocking(move || sup.restart(&name)).await,
        "rebuild" => tokio::task::spawn_blocking(move || sup.rebuild(&name)).await,
        "promote" => tokio::task::spawn_blocking(move || sup.promote(&name)).await,
        "rollback" => tokio::task::spawn_blocking(move || sup.rollback(&name)).await,
        "hot-reload-on" => tokio::task::spawn_blocking(move || sup.hot_reload(&name, true)).await,
        "hot-reload-off" => tokio::task::spawn_blocking(move || sup.hot_reload(&name, false)).await,
        _ => return err(StatusCode::NOT_FOUND, format!("unknown action `{action}`")),
    };
    match result {
        Ok(Ok(())) => Json(s.sup.view()).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /v1/services/{name}/public-link`: open a public link to the
/// service's fixed port (a Cloudflare Quick Tunnel); the view answers, its
/// `public_link` `starting` until the tunnel is registered.
async fn public_link_open(
    State(s): State<AppState>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> Response {
    let sup = s.sup.clone();
    let own = [s.port, crate::namedtunnel::hub_port()];
    let carried = carried_by(&headers);
    match tokio::task::spawn_blocking(move || sup.open_public_link(&name, &own, carried.as_ref()))
        .await
    {
        Ok(Ok(())) => Json(s.sup.view()).into_response(),
        Ok(Err(e)) if e.starts_with("no service") => err(StatusCode::NOT_FOUND, e),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /v1/services/{name}/public-link`: close it (a failed one is
/// cleared); a service without one answers the same.
async fn public_link_close(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        return err(StatusCode::NOT_FOUND, format!("no service `{name}`"));
    }
    let sup = s.sup.clone();
    match tokio::task::spawn_blocking(move || sup.close_public_link(&name)).await {
        Ok(()) => Json(s.sup.view()).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /v1/public-link`: open a public link to every service of the tree
/// that may have one and runs ("make the lane public"); `409` with the
/// reasons when none opened.
async fn public_links_open(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let sup = s.sup.clone();
    let own = [s.port, crate::namedtunnel::hub_port()];
    let carried = carried_by(&headers);
    match tokio::task::spawn_blocking(move || sup.open_public_links(&own, carried.as_ref())).await {
        Ok((opened, failed)) if opened.is_empty() && !failed.is_empty() => {
            err(StatusCode::CONFLICT, failed.join("\n"))
        }
        Ok(_) => Json(s.sup.view()).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// The owner's tunnel that carries a link of a lane on a node, as its
/// owner's daemon passes it on (ADR-0092 point 6); only a daemon on a node
/// takes it (elsewhere the header means nothing).
fn carried_by(headers: &HeaderMap) -> Option<crate::namedtunnel::Config> {
    crate::remote_lane_name()?;
    serde_json::from_str(headers.get(CARRIED)?.to_str().ok()?).ok()
}

/// The header that carries it.
const CARRIED: &str = "x-devstack-public-link-tunnel";

/// Whether a request to a lane on a node opens public links: those are
/// carried by this machine's tunnel, so they need one set up here and the
/// hub running it.
fn remote_public_link(method: &Method, rest: &str) -> bool {
    *method == Method::POST
        && (rest == "public-link"
            || rest
                .strip_prefix("services/")
                .is_some_and(|r| r.ends_with("/public-link") && r.matches('/').count() == 1))
}

/// `DELETE /v1/public-link`: close every public link of the tree.
async fn public_links_close(State(s): State<AppState>) -> Response {
    let sup = s.sup.clone();
    match tokio::task::spawn_blocking(move || sup.close_public_links()).await {
        Ok(()) => Json(s.sup.view()).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[allow(clippy::result_large_err)] // the error is the answer itself
fn lanes_of(s: &AppState) -> Result<&Arc<crate::lanes::Lanes>, Response> {
    s.lanes.as_ref().ok_or_else(|| {
        err(
            StatusCode::NOT_FOUND,
            "lanes are managed by the main working tree's daemon",
        )
    })
}

/// `GET /v1/lanes`: the other working trees this daemon runs (plan §3.5).
async fn lanes_list(State(s): State<AppState>) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    // `git worktree list` runs: off the async workers.
    match tokio::task::spawn_blocking(move || lanes.list()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct LaneStart {
    /// A worktree of the repository (git makes them; devstack never does).
    path: std::path::PathBuf,
    /// Make sure what the lane uses from the main tree runs (`shared`
    /// Compose services, ADR-0030); its own infrastructure starts with its
    /// `up`.
    #[serde(default)]
    infra: bool,
    /// Its main instances run their background workers (ADR-0030).
    #[serde(default)]
    workers: bool,
    /// Start it although the memory check says it does not fit.
    #[serde(default)]
    force: bool,
    /// Run it on this node of the pool instead of here (ADR-0025): its name
    /// or member id.
    #[serde(default)]
    on: Option<String>,
    /// Run it with this profile of the stack file (ADR-0041).
    #[serde(default)]
    profile: Option<String>,
    /// With `on`: GPUs it needs beyond its stack file (`--gpus`, ADR-0114),
    /// `{count, memory?}`.
    #[serde(default)]
    gpus: Option<devstack_node::share::GpuNeed>,
}

/// `POST /v1/lanes` with `{"path", "infra"?}`: start the lane of that
/// worktree (`devstack up` in it does this; with `infra` the shared
/// infrastructure is started if it is not up); `/v1/lanes/<name>/v1/up`
/// then starts its services. `201` with its entry when it is started; with
/// `on`, `202` with its entry while its start on the node goes on (its
/// `moving`; gone once it runs there, or carrying the error), `201` if it
/// runs there already.
async fn lanes_start(State(s): State<AppState>, Json(body): Json<LaneStart>) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    let main = s.sup.clone();
    let usage = s.usage.clone();
    let res = tokio::task::spawn_blocking(move || {
        let view = |name: &str| {
            lanes
                .list()
                .into_iter()
                .find(|v| v.name == name)
                .ok_or_else(|| format!("lane `{name}` is gone"))
        };
        let profile = body.profile.as_deref().filter(|p| !p.trim().is_empty());
        // The lane's own stack file has its profiles: its branch may add one.
        if let Some(p) = profile {
            lanes.check_profile(&body.path, p)?;
        }
        if let Some(on) = body.on.as_deref().filter(|o| !o.trim().is_empty()) {
            // What a local lane would need here is what it needs there.
            let need = lane_estimate(&main, &usage);
            return match lanes.activate_remote(
                &body.path,
                on.trim(),
                need,
                profile,
                body.workers,
                body.gpus,
            )? {
                crate::lanes::RemoteStart::Running(name) => {
                    view(&name).map(|v| (StatusCode::CREATED, v))
                }
                crate::lanes::RemoteStart::Starting(name) => {
                    view(&name).map(|v| (StatusCode::ACCEPTED, v))
                }
            };
        }
        if !body.force {
            memory_fits(&main, &usage)?;
            disk_fits(&main, &usage, &body.path)?;
        }
        let lane = lanes.activate(&body.path, profile)?;
        lane.sup.ask_lane_workers(body.workers);
        if body.infra && main.stack().compose.values().any(|g| !g.shared.is_empty()) {
            main.infra_up()?;
        }
        view(&lane.entry.name).map(|v| (StatusCode::CREATED, v))
    })
    .await;
    match res {
        Ok(Ok((status, view))) => {
            let lane = JournalLane(view.name.clone());
            let mut res = (status, Json(view)).into_response();
            res.extensions_mut().insert(lane);
            res
        }
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// What a lane takes: about what the main tree takes now (ADR-0030), as
/// its services' part and its containers' part: they may live in different
/// memory (#309).
fn lane_need_parts(
    main: &crate::supervisor::Supervisor,
    usage: &crate::usage::Sampler,
) -> (u64, u64) {
    let r = usage.report(main, false);
    (
        r.services.iter().map(|e| e.load.memory).sum::<u64>(),
        r.containers.iter().map(|e| e.load.memory).sum::<u64>(),
    )
}

/// What a lane on a node is expected to need, as this machine estimates it
/// from the main tree (ADR-0049 point 4): the most it took over the last
/// ten minutes, and the disk its tree, state, volumes and images take.
/// A default where the main tree takes nothing yet.
fn lane_estimate(
    main: &crate::supervisor::Supervisor,
    usage: &crate::usage::Sampler,
) -> crate::remote::Expected {
    const CPUS: f64 = 0.5;
    const MEMORY: u64 = 1 << 30;
    const DISK: u64 = 10 << 30;
    let e = usage.estimate(main);
    let runs = e.memory > 0;
    let counted = e.disk_lane > 0;
    let need = devstack_node::share::Need {
        cpus: e.cpus.max(CPUS),
        memory: if runs { e.memory.max(MEMORY) } else { MEMORY },
        builds: if runs { e.builds } else { 0 },
        disk_repo: e.disk_repo,
        disk_lane: if counted { e.disk_lane } else { DISK },
        gpus: None,
    };
    let from = match (runs, counted) {
        (true, true) => "estimated from the main tree".into(),
        (false, true) => {
            "estimated from the main tree (its disk; CPU and memory a default: it runs nothing now)"
                .into()
        }
        (true, false) => "estimated from the main tree (its load; disk a default)".into(),
        (false, false) => "a default: the main tree runs nothing now".into(),
    };
    crate::remote::Expected { need, from }
}

/// A lane here takes disk of its own (ADR-0049 point 9): its snapshot,
/// artifacts and logs, and its own Compose volumes (ADR-0030), about what
/// the main tree's take; its worktree is there already, and it shares the
/// images. Refuse when the drive of its worktree does not have that, with
/// a margin.
fn disk_fits(
    main: &crate::supervisor::Supervisor,
    usage: &crate::usage::Sampler,
    worktree: &std::path::Path,
) -> Result<(), String> {
    const MARGIN: u64 = 2 << 30;
    let Some(d) = usage
        .report(main, false)
        .lanes
        .into_iter()
        .next()
        .and_then(|l| l.disk)
    else {
        return Ok(()); // not counted yet: no reason to refuse
    };
    let need = d.snapshot + d.artifacts + d.logs + d.volumes.unwrap_or(0);
    let Some(free) = devstack_proc::disk_free(worktree) else {
        return Ok(());
    };
    if free >= need + MARGIN {
        return Ok(());
    }
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
    Err(format!(
        "a lane needs about {:.1} GB of disk (what the main tree's snapshot, artifacts, logs and volumes take), {:.1} GB are free on the drive of its worktree:          remove lanes you no longer need, start it on another machine of the pool          (`devstack up --on <node>`, see `devstack pool`), or start it anyway with `devstack up --force`",
        gb(need),
        gb(free)
    ))
}

/// A lane is a second copy of the stack, containers included (ADR-0030): it
/// needs about what the main tree takes now. Refuse when the machine does
/// not have that, with a margin, instead of pushing it into swap.
fn memory_fits(
    main: &crate::supervisor::Supervisor,
    usage: &crate::usage::Sampler,
) -> Result<(), String> {
    let (services, containers) = lane_need_parts(main, usage);
    let free = devstack_proc::memory_available();
    // Docker Desktop runs the containers in a VM with a limit of its own;
    // the host's free memory does not say whether they fit (#309).
    let vm = if containers > 0 {
        main.docker().engine_memory()
    } else {
        None
    };
    memory_verdict(services, containers, free, vm)
}

/// [`memory_fits`] on numbers: with `vm` the containers are checked against
/// what is free in it and only the services against the host.
fn memory_verdict(
    services: u64,
    containers: u64,
    free: Option<u64>,
    vm: Option<devstack_compose::EngineMemory>,
) -> Result<(), String> {
    const MARGIN: u64 = 1 << 30;
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
    let ways = "stop another lane or close something, start it on another machine of the pool \
         (`devstack up --on <node>`, see `devstack pool`), or start it anyway with `devstack up --force`";
    if let Some(vm) = vm {
        let vm_free = vm.total.saturating_sub(vm.used);
        if containers > 0 && vm_free < containers + MARGIN {
            return Err(format!(
                "a lane's containers need about {:.1} GB (what the main tree's take now), and Docker Desktop's VM, \
                 where they run, has {:.1} GB with {:.1} GB used by the containers that run: {:.1} GB are free there, \
                 whatever the host has (raise its limit in Docker Desktop, or in `.wslconfig` for WSL 2). {ways}",
                gb(containers),
                gb(vm.total),
                gb(vm.used),
                gb(vm_free)
            ));
        }
        let Some(free) = free else {
            return Ok(());
        };
        if services == 0 || free >= services + MARGIN {
            return Ok(());
        }
        return Err(format!(
            "a lane's services need about {:.1} GB (what the main tree's take now; its containers fit in Docker Desktop's VM), \
             {:.1} GB are free on this machine: {ways}",
            gb(services),
            gb(free)
        ));
    }
    let need = services + containers;
    let Some(free) = free else {
        return Ok(()); // not measurable here: no reason to refuse
    };
    if need == 0 || free >= need + MARGIN {
        return Ok(());
    }
    Err(format!(
        "a lane needs about {:.1} GB (what the main tree takes now, containers included), {:.1} GB are free: {ways}",
        gb(need),
        gb(free)
    ))
}

/// `GET /v1/tunnel/{port}` with `Upgrade: devstack-tcp`: the connection
/// becomes a TCP connection to a service's port on this machine's loopback
/// (ADR-0029 point 4). A lane on a node is reached this way: services there
/// listen on its container's loopback, and the requester forwards its
/// local ports through the node agent to here. Only the ports of the stack's
/// services, behind the API's token like every route.
///
/// With `Upgrade: devstack-udp` the connection is a UDP session to the
/// container published on `port` as UDP (ADR-0056): datagrams as frames,
/// sent from a socket of the session's own.
async fn tunnel(State(s): State<AppState>, Path(port): Path<u16>, req: Request) -> Response {
    let udp = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case(crate::udprelay::PROTOCOL));
    if udp {
        udp_tunnel(&s, port, req).await
    } else {
        tcp_tunnel(&s, port, req).await
    }
}

/// [`tunnel`] for a UDP session (ADR-0056 point 4).
async fn udp_tunnel(s: &AppState, port: u16, mut req: Request) -> Response {
    let Some(addr) = s.sup.infra_udp(port) else {
        return err(
            StatusCode::FORBIDDEN,
            format!(
                "port {port} is no container's UDP port in this stack (devstack {} here)",
                env!("CARGO_PKG_VERSION")
            ),
        );
    };
    // The container's name resolves once it runs: before, the datagram is
    // dropped on the requester, and the next one tries again (no hold).
    let socket = match crate::udprelay::connect(&addr).await {
        Ok(x) => x,
        Err(e) => {
            return err(
                StatusCode::BAD_GATEWAY,
                format!("nothing answers at {addr}/udp: {e}"),
            );
        }
    };
    let upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(up) = upgrade.await else { return };
        // A backstop: the requester ends an idle session first.
        let idle = crate::udprelay::Limits::default().idle * 2;
        crate::udprelay::serve(hyper_util::rt::TokioIo::new(up), socket, idle).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, crate::udprelay::PROTOCOL)
        .body(axum::body::Body::empty())
        .expect("a valid response")
}

/// [`tunnel`] for a TCP connection.
async fn tcp_tunnel(s: &AppState, port: u16, mut req: Request) -> Response {
    // A service's port on this machine's loopback, or (a lane on a node) a
    // container's, at its address on the lane's network.
    let container = s.sup.infra_tunnel(port);
    if container.is_none()
        && !s
            .sup
            .stack()
            .services
            .values()
            .any(|svc| svc.port == Some(port))
    {
        return err(
            StatusCode::FORBIDDEN,
            // The release names what the ports mean (a lane on a node
            // serves its stack's ports since 0.10.0): a requester or a member
            // of another release sees the difference.
            format!(
                "port {port} is no service's or container's port in this stack (devstack {} here)",
                env!("CARGO_PKG_VERSION")
            ),
        );
    }
    let wants = req
        .headers()
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case(TUNNEL_PROTOCOL));
    if !wants {
        return err(
            StatusCode::BAD_REQUEST,
            format!("a tunnel needs `Upgrade: {TUNNEL_PROTOCOL}`"),
        );
    }
    let connected = match &container {
        Some(addr) => tokio::net::TcpStream::connect(addr.as_str()).await,
        // Dev servers bound to `localhost` may hold only `::1`.
        None => crate::loopback::connect(port).await,
    };
    let tcp = match connected {
        Ok(t) => t,
        Err(e) => {
            let at = container.unwrap_or_else(|| format!("port {port}"));
            return err(
                StatusCode::BAD_GATEWAY,
                format!("nothing answers at {at}: {e}"),
            );
        }
    };
    let _ = tcp.set_nodelay(true);
    let upgrade = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(up) = upgrade.await else { return };
        let mut io = hyper_util::rt::TokioIo::new(up);
        let mut tcp = tcp;
        let _ = tokio::io::copy_bidirectional(&mut io, &mut tcp).await;
    });
    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::CONNECTION, "upgrade")
        .header(header::UPGRADE, TUNNEL_PROTOCOL)
        .body(axum::body::Body::empty())
        .expect("a valid response")
}

/// The `Upgrade` protocol of a TCP tunnel.
pub const TUNNEL_PROTOCOL: &str = "devstack-tcp";

/// `POST /v1/lanes/{lane}/stop`: its services stop and it is no longer
/// started (`devstack lane stop`); the worktree stays as it is.
async fn lanes_stop(State(s): State<AppState>, Path(lane): Path<String>) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || lanes.stop(&lane).map(|()| lanes.list())).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /v1/lanes/{lane}/reset`: throw a stopped lane's data away, here and
/// on the nodes it ran on (ADR-0038); `[Pruned]`.
async fn lanes_reset(State(s): State<AppState>, Path(lane): Path<String>) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || lanes.reset(&lane)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
struct LaneRestart {
    /// `warm` (absent), `rebuild` or `cold`.
    #[serde(default)]
    mode: Option<String>,
}

/// `POST /v1/lanes/{lane}/restart` with `{"mode"}`: restart a started lane
/// where it runs (`warm`: its running services, from the artifacts there
/// are; `rebuild`: built again; `cold`: stopped, its data thrown away and
/// started again at the same place). `warm` and `rebuild` answer when the
/// services ran, `cold` once the lane is started again (its services start
/// after, on a node its `moving` shows the start). The lanes after it.
async fn lanes_restart(
    State(s): State<AppState>,
    Path(lane): Path<String>,
    body: Option<Json<LaneRestart>>,
) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    let mode = body.and_then(|b| b.0.mode).unwrap_or_else(|| "warm".into());
    if !matches!(mode.as_str(), "warm" | "rebuild" | "cold") {
        return err(
            StatusCode::BAD_REQUEST,
            format!("mode `{mode}`: `warm`, `rebuild` or `cold`"),
        );
    }
    let main = s.sup.clone();
    let usage = s.usage.clone();
    let res = tokio::task::spawn_blocking(move || {
        let need = lane_estimate(&main, &usage);
        lanes.restart(&lane, &mode, need).map(|()| lanes.list())
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
struct Prune {
    /// Also kept lanes on nodes not used for this long (`7d`, `36h`).
    #[serde(default)]
    older_than: Option<String>,
    #[serde(default)]
    dry_run: bool,
}

/// `POST /v1/lanes/prune` with `{"older_than"?, "dry_run"?}`: what this
/// repository's lanes leave behind (ADR-0038 point 5); `[Pruned]`.
async fn lanes_prune(State(s): State<AppState>, body: Option<Json<Prune>>) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    let p = body.map(|b| b.0).unwrap_or_default();
    let older_than = match p.older_than.as_deref().filter(|v| !v.is_empty()) {
        Some(v) => match devstack_config::model::parse_duration(v) {
            Ok(d) => Some(d),
            Err(e) => return err(StatusCode::BAD_REQUEST, format!("older_than: {e}")),
        },
        None => None,
    };
    match tokio::task::spawn_blocking(move || lanes.prune(older_than, p.dry_run)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct LaneMove {
    /// A node of the pool (its name or member id), or `local`.
    to: String,
}

/// `POST /v1/lanes/{lane}/move` with `{"to"}`: move a started lane to
/// another node of the pool or to this machine (ADR-0025 point 10), a cold
/// start at the target that takes over once it is ready. Answers when it is
/// done: the lanes after it.
#[derive(Deserialize)]
struct MainSlot {
    owns: bool,
}

/// `POST /v1/main-slot {"owns"}`: a lane on a node holds its requester's
/// main slot, or no longer (ADR-0025 point 4). Its worker services restart
/// with the switch. Only a daemon in a lane container takes it.
async fn main_slot(State(s): State<AppState>, Json(b): Json<MainSlot>) -> Response {
    if !crate::remote_lane() {
        return err(
            StatusCode::CONFLICT,
            "only a lane on a node takes the main slot this way",
        );
    }
    let was = crate::REMOTE_MAIN.swap(b.owns, std::sync::atomic::Ordering::SeqCst);
    if was != b.owns {
        let sup = s.sup.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for svc in sup.running_worker_services() {
                let _ = sup.relaunch(&svc);
            }
        })
        .await;
        crate::diag::info("main_slot", serde_json::json!({ "owns": b.owns }));
    }
    Json(serde_json::json!({ "owns": b.owns })).into_response()
}

#[derive(Deserialize)]
struct LaneShare {
    /// Member ids or tags of the pool, `*` for every member; empty: nobody.
    #[serde(default)]
    with: Vec<String>,
}

/// `POST /v1/lanes/{lane}/share {"with"}`: share a lane on a node with
/// others in its pool, or stop (ADR-0035); they may use and view it
/// (ADR-0040). Answers with the lanes.
async fn lanes_share(
    State(s): State<AppState>,
    Path(lane): Path<String>,
    Json(body): Json<LaneShare>,
) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    let res = tokio::task::spawn_blocking(move || {
        lanes.share_lane(&lane, body.with).map(|()| lanes.list())
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

async fn lanes_move(
    State(s): State<AppState>,
    Path(lane): Path<String>,
    Json(body): Json<LaneMove>,
) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    let main = s.sup.clone();
    let usage = s.usage.clone();
    let res = tokio::task::spawn_blocking(move || {
        let need = lane_estimate(&main, &usage);
        lanes
            .move_lane(&lane, body.to.trim(), need)
            .map(|()| lanes.list())
    })
    .await;
    match res {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /v1/lanes/{lane}/main`: that lane's instances serve the main slot
/// (`devstack promote --lane`); `main` gives it back to the main working tree.
async fn lanes_take_main(State(s): State<AppState>, Path(lane): Path<String>) -> Response {
    let lanes = match lanes_of(&s) {
        Ok(l) => l.clone(),
        Err(r) => return r,
    };
    match tokio::task::spawn_blocking(move || lanes.take_main(&lane).map(|()| lanes.list())).await {
        Ok(Ok(list)) => Json(list).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// The most of a lane-on-a-node's `/v1/stack` read to mark what is not
/// forwarded here (#615).
const LANE_STACK_MAX: usize = 8 << 20;

/// `/v1/lanes/{lane}/v1/...`: the lane's own API, the same as the main one.
async fn lane_forward(
    State(s): State<AppState>,
    Path((lane, rest)): Path<(String, String)>,
    req: Request,
) -> Response {
    use tower::ServiceExt;
    let lanes = match lanes_of(&s) {
        Ok(l) => l,
        Err(r) => return r,
    };
    if let Some(r) = lanes.remote(&lane) {
        // A node too old to act on the lane's containers would hand the
        // request to the lane's daemon, which has no Docker (#128): said
        // here, by the names of this machine's stack file.
        if let Some(e) = r.too_old_for(&s.sup.stack(), req.method(), &format!("/v1/{rest}")) {
            return err(StatusCode::CONFLICT, e);
        }
        // A public link of a lane on a node is carried by this machine
        // (ADR-0092 point 6): its tunnel named, the hub checked.
        let carried = if remote_public_link(req.method(), &rest) {
            let Some(tunnel) = crate::namedtunnel::read() else {
                return err(
                    StatusCode::CONFLICT,
                    "a lane on a node gets public links through a named tunnel on this machine, your own or a pool's (`devstack tunnel`); a Quick Tunnel would leave from the node",
                );
            };
            if let Err(e) = tokio::task::spawn_blocking(crate::namedtunnel::hub_links)
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            {
                return err(
                    StatusCode::CONFLICT,
                    format!(
                        "the hub carries the lane's public links, and does not answer ({e}): `devstack ui` starts it"
                    ),
                );
            }
            serde_json::to_string(&tunnel).ok()
        } else {
            None
        };
        // On a node: its daemon's API, passed through as it is.
        let query = req
            .uri()
            .query()
            .map(|q| format!("?{q}"))
            .unwrap_or_default();
        let (parts, body) = req.into_parts();
        let mut out = axum::http::Request::new(body);
        *out.method_mut() = parts.method;
        let Ok(uri) = format!("/v1/{rest}{query}").parse::<axum::http::Uri>() else {
            return err(StatusCode::BAD_REQUEST, "bad path");
        };
        *out.uri_mut() = uri;
        for (k, v) in &parts.headers {
            if k != header::HOST && k != header::AUTHORIZATION && k.as_str() != CARRIED {
                out.headers_mut().insert(k, v.clone());
            }
        }
        if let Some(v) = carried.and_then(|c| axum::http::HeaderValue::from_str(&c).ok()) {
            out.headers_mut().insert(CARRIED, v);
        }
        // What the node calls healthy may not reach this machine: a port
        // something else holds here answers with that (#615).
        let held = if out.method() == axum::http::Method::GET && rest == "stack" {
            r.held_here()
        } else {
            Vec::new()
        };
        let resp = r.forward(out).await;
        if held.is_empty() || resp.status() != StatusCode::OK {
            return resp;
        }
        let (parts, body) = resp.into_parts();
        // The node's answer is the lane's to shape: read so far and no
        // further (security review before 0.53.0); a stack's state is a few
        // KiB, a large one with every container's ports some hundred.
        let Ok(bytes) = axum::body::to_bytes(body, LANE_STACK_MAX).await else {
            return err(
                StatusCode::BAD_GATEWAY,
                "the lane's state did not arrive whole, or was larger than a stack's state can be",
            );
        };
        let Ok(mut stack) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Response::from_parts(parts, axum::body::Body::from(bytes));
        };
        crate::remote::mark_not_forwarded(&mut stack, &held);
        let mut out = Json(stack).into_response();
        *out.status_mut() = parts.status;
        return out;
    }
    // A stopped lane's logs stay readable from what it kept (ADR-0132);
    // following one needs it to run.
    if req.method() == Method::GET
        && let Some(read) = crate::keptlogs::read_of(&rest)
    {
        let q = match Query::<LogQuery>::try_from_uri(req.uri()) {
            Ok(Query(q)) => q,
            Err(e) => return err(StatusCode::BAD_REQUEST, e.to_string()),
        };
        let (lanes, lane) = (lanes.clone(), lane.clone());
        let served = tokio::task::spawn_blocking(move || {
            let state = lanes.stopped_state(&lane)?;
            Some(stopped_logs(&state, &lane, read, &q))
        })
        .await;
        match served {
            Ok(Some(r)) => return r,
            Ok(None) => {}
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    }
    // `up` in a lane stopped by `down`: its stack file as it is now (#487).
    let up = req.method() == axum::http::Method::POST && rest == "up";
    let l = {
        let lanes = lanes.clone();
        match tokio::task::spawn_blocking(move || {
            if up {
                // A stack file that does not load now: the lane stays as it was.
                lanes.reread(&lane).map_err(|e| (StatusCode::CONFLICT, e))?;
            }
            lanes.get(&lane).map_err(|e| (StatusCode::NOT_FOUND, e))
        })
        .await
        {
            Ok(Ok(l)) => l,
            Ok(Err((status, e))) => return err(status, e),
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    };
    let query = req
        .uri()
        .query()
        .map(|q| format!("?{q}"))
        .unwrap_or_default();
    let Ok(uri) = format!("/v1/{rest}{query}").parse::<axum::http::Uri>() else {
        return err(StatusCode::BAD_REQUEST, "bad path");
    };
    // A new request, not this one with another URI: its extensions hold this
    // route's path parameters (`lane`, `rest`), and the lane's handlers would
    // read them as theirs ("Wrong number of path arguments").
    let (mut parts, body) = req.into_parts();
    let mut inner = Request::new(body);
    *inner.method_mut() = parts.method;
    *inner.uri_mut() = uri;
    *inner.version_mut() = parts.version;
    *inner.headers_mut() = parts.headers;
    // Of the extensions only the connection's upgrade: a WebSocket or a
    // tunnel through a lane's API needs it.
    if let Some(up) = parts.extensions.remove::<hyper::upgrade::OnUpgrade>() {
        inner.extensions_mut().insert(up);
    }
    match l.router.clone().oneshot(inner).await {
        Ok(r) => r,
        Err(e) => match e {},
    }
}

#[derive(Deserialize)]
struct EnvQuery {
    /// Only what Compose and the stack file give (`devstack env --export`).
    #[serde(default)]
    export: bool,
}

/// `GET /v1/services/{name}/env[?export=true]`: the environment the service
/// gets from this daemon (in a lane: the lane's), `[{name, value, origin}]`.
async fn service_env(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<EnvQuery>,
) -> Response {
    let sup = s.sup.clone();
    let states = s.sup.secret_states(&name);
    match tokio::task::spawn_blocking(move || sup.env_of(&name, !q.export)).await {
        Ok(Ok(env)) => Json(
            env.into_iter()
                .map(|(k, v)| {
                    // A secret shows where it is and whether it resolved,
                    // never its value (ADR-0121).
                    if v.origin.is_secret() {
                        let state = states.get(&k).cloned().unwrap_or_else(|| "not started yet".into());
                        serde_json::json!({ "name": k, "value": "", "origin": v.origin.to_string(), "secret": state })
                    } else {
                        serde_json::json!({ "name": k, "value": v.value, "origin": v.origin.to_string() })
                    }
                })
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `POST /v1/groups/{name}/{start|stop|restart|rebuild}`: every member,
/// its containers too; `409` names the members that failed (the others ran).
/// The node's agent acted on the containers this request names already
/// (a lane on a node, #128): its daemon, which has no Docker, leaves them.
fn node_acted(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key(devstack_node::laneinfra::ACTED_HEADER)
}

async fn group_action(
    State(s): State<AppState>,
    Path((name, action)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Response {
    let acted = node_acted(&headers);
    if !s.sup.stack().groups.contains_key(&name) {
        return err(StatusCode::NOT_FOUND, format!("no group `{name}`"));
    }
    if !matches!(action.as_str(), "start" | "stop" | "restart" | "rebuild") {
        return err(
            StatusCode::NOT_FOUND,
            format!("unknown group action `{action}`"),
        );
    }
    let sup = s.sup.clone();
    match tokio::task::spawn_blocking(move || sup.group_action(&name, &action, acted)).await {
        Ok(Ok(())) => Json(s.sup.view()).into_response(),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
struct LogQuery {
    tail: Option<usize>,
    /// Only lines containing this, case-insensitive.
    grep: Option<String>,
    /// The build log of this build and the logs of the instances that ran it
    /// (a prefix of the id is enough).
    build: Option<String>,
    /// The logs of the instances written to within this duration (`30m`, `2h`).
    since: Option<String>,
    /// One kept log by its name (see `logs/files`).
    file: Option<String>,
}

impl LogQuery {
    fn since(&self) -> Result<Option<std::time::Duration>, String> {
        self.since
            .as_deref()
            .filter(|v| !v.is_empty())
            .map(devstack_config::model::parse_duration)
            .transpose()
            .map_err(|e| format!("since: {e}"))
    }
}

async fn logs(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<LogQuery>,
) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        // A container by its Compose service name, so `devstack logs postgres` works.
        return match s.sup.container_group(&name) {
            Some(group) => container_logs(&s, group, name, &q).await,
            None => err(StatusCode::NOT_FOUND, format!("no service `{name}`")),
        };
    }
    // Files are read: off the async workers.
    tokio::task::spawn_blocking(move || service_logs(&s, &name, &q))
        .await
        .unwrap_or_else(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

fn service_logs(s: &AppState, name: &str, q: &LogQuery) -> Response {
    let current = s.sup.service_log(name);
    kept_logs(
        name,
        &s.sup.log_dir(name),
        current.as_deref(),
        current.as_deref(),
        q,
        &format!("`{name}` has no log yet"),
        &|t: &str| s.sup.repo_paths(t),
    )
}

/// `name`'s logs in `dir` as `q` asks: `current` is the log of the instance
/// that runs now (marked so), `last` what is shown without a selection
/// (`none` when there is none); `repo_paths` shapes a build log's paths.
fn kept_logs(
    name: &str,
    dir: &std::path::Path,
    current: Option<&std::path::Path>,
    last: Option<&std::path::Path>,
    q: &LogQuery,
    none: &str,
    repo_paths: &dyn Fn(&str) -> String,
) -> Response {
    let tail = q.tail.unwrap_or(200).min(MAX_TAIL);
    let grep = q.grep.as_deref().filter(|g| !g.is_empty());
    if let Some(file) = q.file.as_deref() {
        let Some(path) = logfiles::resolve(dir, file) else {
            return err(
                StatusCode::NOT_FOUND,
                format!("`{name}` has no log `{file}`"),
            );
        };
        let lines = matching(&path, tail, grep).join("\n");
        return text(if file.starts_with("build-") {
            repo_paths(&lines)
        } else {
            lines
        });
    }
    let since = match q.since() {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let build = q.build.as_deref().filter(|b| !b.is_empty());
    if build.is_none() && since.is_none() {
        return match last {
            None => err(StatusCode::NOT_FOUND, none),
            Some(p) => text(matching(p, tail, grep).join("\n")),
        };
    }
    let sel = logfiles::select(&logfiles::list(dir, current), build, since);
    if sel.is_empty() {
        return match build {
            Some(b) => err(
                StatusCode::NOT_FOUND,
                format!("`{name}` has no kept log of build `{b}`"),
            ),
            None => text(String::new()),
        };
    }
    text(repo_paths(&combined(dir, &sel, tail, grep, None)))
}

/// A stopped lane's logs, from what it kept in its state `state` (ADR-0132):
/// as a started lane's API answers `read`, without an instance running now.
fn stopped_logs(state: &std::path::Path, lane: &str, read: KeptRead, q: &LogQuery) -> Response {
    let logs = state.join("logs");
    // The newest run log: what a plain read shows, the lane's last run.
    let last = |dir: &std::path::Path| {
        logfiles::list(dir, None)
            .into_iter()
            .find(|f| f.kind == "run")
            .map(|f| dir.join(f.file))
    };
    match read {
        KeptRead::Files(svc) => Json(logfiles::list(&logs.join(svc), None)).into_response(),
        KeptRead::Service(svc) => {
            let dir = logs.join(&svc);
            kept_logs(
                &svc,
                &dir,
                None,
                last(&dir).as_deref(),
                q,
                &format!("lane `{lane}` is stopped, and kept no log of `{svc}`"),
                &|t: &str| t.to_string(),
            )
        }
        KeptRead::All => {
            let Some(grep) = q.grep.as_deref().filter(|g| !g.is_empty()) else {
                return err(StatusCode::BAD_REQUEST, "`grep` is required");
            };
            let since = match q.since() {
                Ok(v) => v,
                Err(e) => return err(StatusCode::BAD_REQUEST, e),
            };
            let mut svcs: Vec<_> = std::fs::read_dir(&logs)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.path().is_dir())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            svcs.sort();
            let svcs = svcs
                .into_iter()
                .map(|svc| {
                    let dir = logs.join(&svc);
                    let l = last(&dir);
                    (svc, dir, None, l)
                })
                .collect();
            text(grep_all(
                svcs,
                grep,
                since,
                q.tail.unwrap_or(50).min(MAX_TAIL),
            ))
        }
    }
}

#[derive(Deserialize)]
struct LimitQuery {
    limit: Option<usize>,
}

/// `GET /v1/services/{name}/builds?limit=50`: the builds of a service, newest
/// first, from the diagnostic log (plan §6).
async fn builds(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<LimitQuery>,
) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        return err(StatusCode::NOT_FOUND, format!("no service `{name}`"));
    }
    let view = s.sup.view().services.into_iter().find(|v| v.name == name);
    let current = view.as_ref().and_then(|v| v.build_id.clone());
    let job = view.as_ref().is_some_and(|v| v.kind == "job");
    // The build on its way now, if any: the others the log leaves on their
    // way were interrupted.
    let on_way = view
        .and_then(|v| v.candidate)
        .filter(|c| matches!(c.state.as_str(), "building" | "starting" | "switching"))
        .and_then(|c| c.build_id);
    // One diagnostic log per daemon, the main tree's; a lane's lines carry its name.
    let path = if s.sup.lane.is_empty() {
        s.sup.state_dir.join("daemon.log")
    } else {
        s.sup
            .state_dir
            .parent()
            .unwrap_or(&s.sup.state_dir)
            .join("daemon.log")
    };
    let lane = s.sup.lane.clone();
    let limit = q.limit.unwrap_or(50).min(500);
    let list = tokio::task::spawn_blocking(move || {
        let mut list = crate::timeline::from_log(
            &path,
            &name,
            &lane,
            current.as_deref(),
            on_way.as_deref(),
            limit,
            job,
        );
        // What of each is still there: older builds outlive their artifact
        // and their log in the list.
        let logs = s.sup.log_dir(&name);
        for e in &mut list {
            e.artifact = s.sup.has_artifact(&name, &e.build);
            e.log = logfiles::resolve(&logs, &format!("build-{}.log", e.build)).is_some();
        }
        list
    })
    .await
    .unwrap_or_default();
    Json(list).into_response()
}

/// `GET /v1/services/{name}/logs/files`: the kept logs, newest first.
async fn log_files(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        return err(StatusCode::NOT_FOUND, format!("no service `{name}`"));
    }
    let current = s.sup.service_log(&name);
    let dir = s.sup.log_dir(&name);
    match tokio::task::spawn_blocking(move || logfiles::list(&dir, current.as_deref())).await {
        Ok(list) => Json(list).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// Several logs as one text, oldest first, each after a header line; `tail`
/// counts the lines of the logs, not the headers. With `prefix`, every line
/// starts with it (the service, when searching all).
fn combined(
    dir: &std::path::Path,
    sel: &[logfiles::LogFile],
    tail: usize,
    grep: Option<&str>,
    prefix: Option<&str>,
) -> String {
    // No part contributes more than `tail` lines; one more says that there
    // are more than were read.
    let mut parts: Vec<(String, Vec<String>, bool)> = sel
        .iter()
        .map(|f| {
            let mut lines = matching(&dir.join(&f.file), tail.saturating_add(1), grep);
            let more = lines.len() > tail;
            if more {
                lines.remove(0);
            }
            (logfiles::header(f), lines, more)
        })
        .filter(|(_, lines, _)| grep.is_none() || !lines.is_empty())
        .collect();
    // Keep the last `tail` lines across all parts; every part keeps its
    // header, so what was cut is visible.
    let mut left = tail;
    let mut cut = vec![0usize; parts.len()];
    for (i, (_, lines, _)) in parts.iter_mut().enumerate().rev() {
        let keep = lines.len().min(left);
        cut[i] = lines.len() - keep;
        lines.drain(..cut[i]);
        left -= keep;
    }
    let pre = prefix.map(|p| format!("{p} | ")).unwrap_or_default();
    let mut out = Vec::new();
    for ((h, lines, more), cut) in parts.into_iter().zip(cut) {
        out.push(format!("{pre}{h}"));
        if cut > 0 || more {
            let plus = if more { "+" } else { "" };
            out.push(format!(
                "{pre}… {}{plus} earlier line(s) not shown (raise `tail`)",
                cut + usize::from(more)
            ));
        }
        out.extend(lines.into_iter().map(|l| format!("{pre}{l}")));
    }
    out.join("\n")
}

/// `GET /v1/logs?grep=…`: "where did this come from" across every service's
/// current log, each line prefixed with its service; `tail` lines per service.
async fn logs_all(State(s): State<AppState>, Query(q): Query<LogQuery>) -> Response {
    let Some(grep) = q.grep.as_deref().filter(|g| !g.is_empty()) else {
        return err(StatusCode::BAD_REQUEST, "`grep` is required");
    };
    let since = match q.since() {
        Ok(v) => v,
        Err(e) => return err(StatusCode::BAD_REQUEST, e),
    };
    let tail = q.tail.unwrap_or(50).min(MAX_TAIL);
    let grep = grep.to_string();
    tokio::task::spawn_blocking(move || {
        let svcs = s
            .sup
            .view()
            .services
            .into_iter()
            .map(|svc| {
                let current = s.sup.service_log(&svc.name);
                (
                    svc.name.clone(),
                    s.sup.log_dir(&svc.name),
                    current.clone(),
                    current,
                )
            })
            .collect();
        text(grep_all(svcs, &grep, since, tail))
    })
    .await
    .unwrap_or_else(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// The lines containing `grep` of each service `(name, its log dir, the log
/// running now, the log shown without `since`)`, each prefixed with its
/// service; `tail` per service. With `since` every instance written to
/// within it, not only the last one. Blocking.
fn grep_all(
    svcs: Vec<(
        String,
        std::path::PathBuf,
        Option<std::path::PathBuf>,
        Option<std::path::PathBuf>,
    )>,
    grep: &str,
    since: Option<std::time::Duration>,
    tail: usize,
) -> String {
    let mut out = Vec::new();
    for (name, dir, current, last) in svcs {
        if let Some(since) = since {
            let sel =
                logfiles::select(&logfiles::list(&dir, current.as_deref()), None, Some(since));
            let text = combined(&dir, &sel, tail, Some(grep), Some(&name));
            if !text.is_empty() {
                out.push(text);
            }
        } else if let Some(p) = last {
            for line in matching(&p, tail, Some(grep)) {
                out.push(format!("{name} | {line}"));
            }
        }
    }
    out.join("\n")
}

/// `GET /v1/logs/daemon?tail=&grep=`: the last lines of this daemon's
/// diagnostic log, as written (JSON lines); in a lane's API only the lane's.
/// What a lane on a node leaves its member to keep at its stop (ADR-0132).
async fn daemon_log(State(s): State<AppState>, Query(q): Query<LogQuery>) -> Response {
    let Some(path) = crate::diag::path() else {
        return text(String::new());
    };
    let tail = q.tail.unwrap_or(200).min(MAX_TAIL);
    let lane = s.sup.lane.clone();
    tokio::task::spawn_blocking(move || {
        let grep = q.grep.as_deref().filter(|g| !g.is_empty());
        let lines = if lane.is_empty() {
            crate::diag::tail(&path, tail, grep)
        } else {
            let mut own: Vec<String> = crate::diag::tail(&path, usize::MAX, grep)
                .into_iter()
                .filter(|l| {
                    serde_json::from_str::<serde_json::Value>(l)
                        .is_ok_and(|v| v["lane"].as_str() == Some(lane.as_str()))
                })
                .collect();
            own.split_off(own.len().saturating_sub(tail))
        };
        text(lines.join("\n"))
    })
    .await
    .unwrap_or_else(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

/// The last `n` lines of a file, optionally only those containing `grep`
/// (what a terminal shows, not the colour codes around it); read from the
/// end. Blocking.
fn matching(path: &std::path::Path, n: usize, grep: Option<&str>) -> Vec<String> {
    logfiles::last_lines(path, n, grep)
}

fn text(body: String) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "text/plain; charset=utf-8".parse().unwrap(),
    );
    (headers, body).into_response()
}

fn text_tail(path: &std::path::Path, n: usize) -> Response {
    text(matching(path, n, None).join("\n"))
}

/// The event stream starts with a snapshot of the whole state, so a client
/// never needs to ask for it on a timer (ADR-0021). Subscribed before the
/// snapshot is taken: nothing that happens in between is lost.
async fn events(State(s): State<AppState>) -> Response {
    let rx = s.sup.events.subscribe();
    let snapshot = crate::state::Event {
        seq: 0,
        at: crate::state::now_ms(),
        body: crate::state::EventBody::Snapshot {
            stack: Box::new(s.sup.view()),
        },
    };
    let sup = s.sup.clone();
    let stream = tokio_stream::once(snapshot)
        .chain(BroadcastStream::new(rx).map(move |e| match e {
            Ok(e) => e,
            // The client fell behind (it stalled, or a burst came): the
            // events it missed are gone, a fresh snapshot sets it right.
            Err(BroadcastStreamRecvError::Lagged(_)) => crate::state::Event {
                seq: 0,
                at: crate::state::now_ms(),
                body: crate::state::EventBody::Snapshot {
                    stack: Box::new(sup.view()),
                },
            },
        }))
        .map(|e| {
            Ok::<_, std::convert::Infallible>(SseEvent::default().json_data(e).unwrap_or_default())
        });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Deserialize)]
struct UsageQuery {
    #[serde(default)]
    history: bool,
}

/// Plan §12: current load per service, build job, container, group and lane;
/// `?history=true` adds the last ten minutes per series.
async fn usage(State(s): State<AppState>, Query(q): Query<UsageQuery>) -> Response {
    Json(s.usage.report(&s.sup, q.history)).into_response()
}

/// `GET /v1/store`: the store of what `prepare` makes (ADR-0062), its
/// entries and what they take. One per repository and machine: a lane's API
/// answers from the same store (on a node, the member's store there).
async fn store_list(State(s): State<AppState>) -> Response {
    let r = tokio::task::spawn_blocking(move || {
        let used = match &s.lanes {
            Some(l) => l.prepared_keys(),
            None => s
                .sup
                .prepared_keys()
                .into_iter()
                .map(|(svc, k)| (s.sup.lane.clone(), svc, k))
                .collect(),
        };
        crate::supervisor::store_view(&s.sup.store(), &used)
    })
    .await;
    match r {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `DELETE /v1/store/{service}/{key}`: an entry of the store removed. The
/// next `prepare` of its inputs runs and makes it again.
async fn store_delete(
    State(s): State<AppState>,
    Path((service, key)): Path<(String, String)>,
) -> Response {
    use crate::supervisor::StoreRemoveError as E;
    let r = tokio::task::spawn_blocking(move || {
        crate::supervisor::store_remove(&s.sup.store(), &service, &key)
    })
    .await;
    match r {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(E::NotFound(e))) => err(StatusCode::NOT_FOUND, e),
        Ok(Err(E::Refused(e))) => err(StatusCode::CONFLICT, e),
        Ok(Err(E::Failed(e))) => err(StatusCode::INTERNAL_SERVER_ERROR, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
struct RunBody {
    #[serde(default)]
    confirm: bool,
}

async fn run_command(
    State(s): State<AppState>,
    Path(name): Path<String>,
    body: Option<Json<RunBody>>,
) -> Response {
    let confirm = body.map(|b| b.0.confirm).unwrap_or(false);
    // It creates and prunes the run's log directory: file I/O, off the
    // async workers.
    let started =
        tokio::task::spawn_blocking(move || commands::start(&s.sup, &s.runs, &name, confirm)).await;
    let Ok(started) = started else {
        return err(StatusCode::INTERNAL_SERVER_ERROR, "the run did not start");
    };
    match started {
        Ok(id) => (StatusCode::ACCEPTED, Json(serde_json::json!({ "run": id }))).into_response(),
        Err(e @ RunError::Unknown(_)) => err(StatusCode::NOT_FOUND, e.to_string()),
        Err(RunError::NeedsConfirmation(text)) => (
            StatusCode::PRECONDITION_REQUIRED,
            Json(serde_json::json!({ "confirm": text })),
        )
            .into_response(),
        Err(e) => err(StatusCode::CONFLICT, e.to_string()),
    }
}

async fn command_runs(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    Json(s.runs.list(Some(&name))).into_response()
}

async fn run_info(State(s): State<AppState>, Path(id): Path<u64>) -> Response {
    match s.runs.get(id) {
        Some(r) => Json(r).into_response(),
        None => err(StatusCode::NOT_FOUND, format!("no run {id}")),
    }
}

async fn run_log(State(s): State<AppState>, Path(id): Path<u64>) -> Response {
    match s.runs.get(id) {
        Some(r) => tokio::task::spawn_blocking(move || text_tail(&r.log, MAX_TAIL))
            .await
            .unwrap_or_else(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
        None => err(StatusCode::NOT_FOUND, format!("no run {id}")),
    }
}

/// `POST /v1/runs/{id}/cancel`: stop a running command run (its `exec`
/// step killed, its `run` step's job stopped, no further step); `202`, or
/// `409` when it is not running.
async fn run_cancel(State(s): State<AppState>, Path(id): Path<u64>) -> Response {
    let (sup, runs) = (s.sup.clone(), s.runs.clone());
    match tokio::task::spawn_blocking(move || runs.cancel(&sup, id)).await {
        Ok(Ok(true)) => StatusCode::ACCEPTED.into_response(),
        Ok(Ok(false)) => err(StatusCode::CONFLICT, format!("run {id} is not running")),
        Ok(Err(e)) if e.starts_with("no run") => err(StatusCode::NOT_FOUND, e),
        Ok(Err(e)) => err(StatusCode::CONFLICT, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

// ------------------------------------------------------------ log streams

fn sse_json(rx: tokio::sync::mpsc::Receiver<serde_json::Value>) -> Response {
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx)
        .map(|v| Ok::<_, std::convert::Infallible>(SseEvent::default().data(v.to_string())));
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

/// Lines appended to `path` since `pos`; a trailing partial line waits.
fn read_new(path: &std::path::Path, pos: &mut u64, partial: &mut String) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    if len < *pos {
        *pos = 0; // truncated or replaced
        partial.clear();
    }
    if len == *pos || f.seek(SeekFrom::Start(*pos)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    *pos += buf.len() as u64;
    partial.push_str(&String::from_utf8_lossy(&buf));
    let mut lines: Vec<String> = partial
        .split('\n')
        .map(|l| l.trim_end_matches('\r').to_string())
        .collect();
    *partial = lines.pop().unwrap_or_default();
    lines
}

fn last_lines(path: &std::path::Path, n: usize) -> (Vec<String>, u64) {
    logfiles::last_lines_at(path, n, None)
}

#[derive(Deserialize)]
struct StreamQuery {
    tail: Option<usize>,
    /// Follow the newest instance of this build (a candidate) instead of the
    /// current one; a prefix of the id is enough.
    build: Option<String>,
}

/// A log line as a terminal shows it (see [`crate::ansi::shown`]).
fn line(text: String) -> serde_json::Value {
    serde_json::json!({"type": "line", "text": crate::ansi::shown(&text)})
}

/// The current instance's console output, then every new line; follows the
/// service across a replacement (an `instance` event marks the switch).
async fn log_stream(
    State(s): State<AppState>,
    Path(name): Path<String>,
    Query(q): Query<StreamQuery>,
) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        return err(StatusCode::NOT_FOUND, format!("no service `{name}`"));
    }
    let (tx, rx) = tokio::sync::mpsc::channel(512);
    let sup = s.sup.clone();
    let tail = q.tail.unwrap_or(200).min(5000);
    let build = q.build.filter(|b| !b.is_empty());
    std::thread::spawn(move || {
        let mut current: Option<std::path::PathBuf> = None;
        let (mut pos, mut partial) = (0u64, String::new());
        let mut first = true;
        loop {
            let path = match &build {
                None => sup.service_log(&name),
                Some(b) => {
                    let dir = sup.log_dir(&name);
                    logfiles::list(&dir, None)
                        .into_iter()
                        .find(|f| {
                            f.kind == "run"
                                && f.build
                                    .as_deref()
                                    .is_some_and(|id| id.starts_with(b.as_str()))
                        })
                        .map(|f| dir.join(f.file))
                }
            };
            if path != current {
                // A build's newest instance starting is no "another instance took over".
                if !first && build.is_none() {
                    let build = sup
                        .view()
                        .services
                        .into_iter()
                        .find(|v| v.name == name)
                        .and_then(|v| v.build_id);
                    let ev = serde_json::json!({"type": "instance", "build_id": build});
                    if tx.blocking_send(ev).is_err() {
                        return;
                    }
                }
                current = path;
                partial.clear();
                pos = 0;
                if first && let Some(p) = &current {
                    let (lines, len) = last_lines(p, tail);
                    pos = len;
                    for l in lines {
                        if tx.blocking_send(line(l)).is_err() {
                            return;
                        }
                    }
                }
                first = false;
            }
            if let Some(p) = &current {
                for l in read_new(p, &mut pos, &mut partial) {
                    if tx.blocking_send(line(l)).is_err() {
                        return;
                    }
                }
            }
            if tx.is_closed() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    });
    sse_json(rx)
}

/// A command run's output as it is written, then its end.
async fn run_log_stream(State(s): State<AppState>, Path(id): Path<u64>) -> Response {
    if s.runs.get(id).is_none() {
        return err(StatusCode::NOT_FOUND, format!("no run {id}"));
    }
    let (tx, rx) = tokio::sync::mpsc::channel(512);
    let runs = s.runs.clone();
    std::thread::spawn(move || {
        let (mut pos, mut partial) = (0u64, String::new());
        loop {
            let Some(run) = runs.get(id) else { return };
            let done = run.status != "running";
            let mut lines = read_new(&run.log, &mut pos, &mut partial);
            if done && !partial.is_empty() {
                lines.push(std::mem::take(&mut partial));
            }
            for l in lines {
                if tx.blocking_send(line(l)).is_err() {
                    return;
                }
            }
            if done {
                let end =
                    serde_json::json!({"type": "end", "status": run.status, "error": run.error});
                let _ = tx.blocking_send(end);
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    });
    sse_json(rx)
}

/// The latest build log of a service, compiler paths pointing at the repository.
async fn build_log(State(s): State<AppState>, Path(name): Path<String>) -> Response {
    if !s.sup.stack().services.contains_key(&name) {
        return err(StatusCode::NOT_FOUND, format!("no service `{name}`"));
    }
    let (sup, n) = (s.sup.clone(), name.clone());
    let log = tokio::task::spawn_blocking(move || sup.latest_build_log(&n)).await;
    let Ok(log) = log else {
        return err(
            StatusCode::INTERNAL_SERVER_ERROR,
            "reading the build log failed",
        );
    };
    match log {
        Some(text) => {
            let mut headers = HeaderMap::new();
            headers.insert(
                header::CONTENT_TYPE,
                "text/plain; charset=utf-8".parse().unwrap(),
            );
            (headers, text).into_response()
        }
        None => err(
            StatusCode::NOT_FOUND,
            format!("`{name}` has no build log yet"),
        ),
    }
}

/// `POST /v1/infra/check`: probe every running container's published ports
/// from this machine; `[{group, service, ports}]` whose forward is lost
/// (accepted and closed at once). Recorded in the view as `unreachable`.
async fn infra_check(State(s): State<AppState>) -> Response {
    let sup = s.sup.clone();
    match tokio::task::spawn_blocking(move || sup.check_forwards(false)).await {
        Ok(lost) => Json(
            lost.into_iter()
                .map(|(group, service, ports)| serde_json::json!({ "group": group, "service": service, "ports": ports }))
                .collect::<Vec<_>>(),
        )
        .into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// `GET /v1/infra/{group}/{service}/logs?tail=&grep=&since=`: a container's
/// output, timestamped (`docker compose logs`).
async fn infra_logs(
    State(s): State<AppState>,
    Path((group, service)): Path<(String, String)>,
    Query(q): Query<LogQuery>,
) -> Response {
    if let Err(e) = infra_target(&s, &group, &service) {
        return err(StatusCode::NOT_FOUND, e);
    }
    container_logs(&s, group, service, &q).await
}

/// `GET /v1/infra/{group}/{service}/logs/stream?tail=`: a container's output
/// as a stream, the same events as a service's (`{"type":"line","text"}`),
/// so the dashboard shows both with one log view. `docker compose logs
/// --follow` runs while someone reads.
async fn infra_log_stream(
    State(s): State<AppState>,
    Path((group, service)): Path<(String, String)>,
    Query(q): Query<StreamQuery>,
) -> Response {
    if let Err(e) = infra_target(&s, &group, &service) {
        return err(StatusCode::NOT_FOUND, e);
    }
    let tail = q.tail.unwrap_or(500).min(5000);
    let mut child = match s.sup.follow_container_logs(&group, &service, tail) {
        Ok(c) => c,
        Err(e) => return err(StatusCode::BAD_GATEWAY, e),
    };
    let (tx, rx) = tokio::sync::mpsc::channel(512);
    for pipe in [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            use std::io::BufRead;
            for l in std::io::BufReader::new(pipe).lines() {
                let Ok(l) = l else { return };
                if tx.blocking_send(line(l)).is_err() {
                    return;
                }
            }
        });
    }
    // The reader is gone, or the container's log ended: stop following.
    std::thread::spawn(move || {
        loop {
            if tx.is_closed() || child.try_wait().ok().flatten().is_some() {
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
    sse_json(rx)
}

async fn container_logs(s: &AppState, group: String, service: String, q: &LogQuery) -> Response {
    let tail = q.tail.unwrap_or(200).min(20_000);
    let grep = q.grep.clone().filter(|g| !g.is_empty());
    let since = q.since.clone().filter(|v| !v.is_empty());
    // With a filter, Docker hands over more and the filter keeps the last `tail`.
    let fetch = if grep.is_some() { 20_000 } else { tail };
    let sup = s.sup.clone();
    let res = tokio::task::spawn_blocking(move || {
        sup.container_logs(&group, &service, fetch, since.as_deref())
    })
    .await;
    match res {
        Ok(Ok(out)) => {
            let needle = grep.map(|g| g.to_lowercase());
            let mut lines: Vec<&str> = out
                .lines()
                .rev()
                .filter(|l| {
                    needle
                        .as_ref()
                        .is_none_or(|g| crate::ansi::strip(l).to_lowercase().contains(g))
                })
                .take(tail)
                .collect();
            lines.reverse();
            text(lines.join("\n"))
        }
        Ok(Err(e)) => err(StatusCode::BAD_GATEWAY, e),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// What a `/v1/infra/{group}/{service}/…` route names: a container of the
/// view, keyed by its Compose service name. `404` with the reason otherwise.
fn infra_target(s: &AppState, group: &str, service: &str) -> Result<ContainerTarget, String> {
    match s.sup.container_target(group, service) {
        None => Err(format!("no compose group `{group}`")),
        Some(ContainerTarget::Unknown) => Err(format!(
            "no compose service `{group}.{service}`: compose group `{group}` does not start it and its project has no container of that service (a container is named by its Compose service, not its container name)"
        )),
        Some(t) => Ok(t),
    }
}

/// `POST /v1/infra/{group}/{service}/{start|stop|restart|rebuild}`: one
/// container. One the group does not start (`managed: false` in the view)
/// can be stopped only: `409` for the others.
async fn container_action(
    State(s): State<AppState>,
    Path((group, service, action)): Path<(String, String, String)>,
    headers: axum::http::HeaderMap,
) -> Response {
    if !matches!(action.as_str(), "start" | "stop" | "restart" | "rebuild") {
        return err(
            StatusCode::BAD_REQUEST,
            format!("unknown action `{action}`: start, stop, restart or rebuild"),
        );
    }
    match act_on_container(&s, group, service, action, node_acted(&headers)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => r,
    }
}

/// `start`, `stop` or `restart` of one container of a compose group, for
/// the container route and a service route that names one; `acted`: a
/// node's agent did it already.
#[allow(clippy::result_large_err)] // the error is the answer itself
async fn act_on_container(
    s: &AppState,
    group: String,
    service: String,
    action: String,
    acted: bool,
) -> Result<(), Response> {
    let target = match infra_target(s, &group, &service) {
        Ok(t) => t,
        Err(e) => return Err(err(StatusCode::NOT_FOUND, e)),
    };
    let sup = s.sup.clone();
    let res = match target {
        ContainerTarget::Unmanaged { name } if action == "stop" => {
            tokio::task::spawn_blocking(move || sup.stop_unmanaged(&group, &service, &name, acted))
                .await
        }
        ContainerTarget::Unmanaged { name } => {
            return Err(err(
                StatusCode::CONFLICT,
                format!(
                    "`{service}` (container `{name}`) belongs to the Compose project, but compose group `{group}` does not start it (it is not in its `services`): devstack can stop it, not {action} it. Add it to `services` to manage it"
                ),
            ));
        }
        _ => {
            tokio::task::spawn_blocking(move || {
                sup.container_action(&group, &service, &action, acted)
            })
            .await
        }
    };
    match res {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(err(StatusCode::CONFLICT, e)),
        Err(e) => Err(err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_a_public_link_of_a_lane_on_a_node_is_seen() {
        let post = Method::POST;
        assert!(remote_public_link(&post, "services/web/public-link"));
        assert!(remote_public_link(&post, "public-link"));
        assert!(!remote_public_link(
            &Method::DELETE,
            "services/web/public-link"
        ));
        assert!(!remote_public_link(&post, "services/web/restart"));
        assert!(!remote_public_link(&post, "services/a/b/public-link"));
    }
    use axum::body::Body;

    const GB: u64 = 1 << 30;

    #[test]
    fn the_telemetry_take_is_no_change_to_audit() {
        use axum::http::Method;
        assert!(!audited(&Method::POST, "/v1/telemetry/take"));
        assert!(!audited(&Method::GET, "/v1/services/api/restart"));
        assert!(audited(&Method::POST, "/v1/services/api/restart"));
        assert!(audited(&Method::DELETE, "/v1/store/api/abc"));
    }

    #[test]
    fn containers_in_docker_desktops_vm_are_checked_against_the_vm() {
        // The case of #309: the host has plenty, the VM does not.
        let vm = devstack_compose::EngineMemory {
            total: 31 * GB,
            used: 20 * GB,
        };
        let e = memory_verdict(GB, 19 * GB, Some(36 * GB), Some(vm)).unwrap_err();
        assert!(
            e.contains("Docker Desktop's VM") && e.contains("--force"),
            "{e}"
        );
        // Room in the VM: only the services count against the host.
        let vm = devstack_compose::EngineMemory {
            total: 31 * GB,
            used: 5 * GB,
        };
        assert!(memory_verdict(GB, 19 * GB, Some(3 * GB), Some(vm)).is_ok());
        let e = memory_verdict(4 * GB, 19 * GB, Some(3 * GB), Some(vm)).unwrap_err();
        assert!(e.contains("services"), "{e}");
        // An engine on the host: everything against the host, as before.
        assert!(memory_verdict(GB, 19 * GB, Some(36 * GB), None).is_ok());
        assert!(memory_verdict(GB, 19 * GB, Some(10 * GB), None).is_err());
        assert!(memory_verdict(GB, 19 * GB, None, None).is_ok());
    }

    fn refused(body: Body, len: Option<usize>) -> Response {
        let mut b = Response::builder()
            .status(StatusCode::CONFLICT)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(n) = len {
            b = b.header(header::CONTENT_LENGTH, n);
        }
        b.body(body).unwrap()
    }

    async fn all(res: Response) -> Vec<u8> {
        axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    #[tokio::test]
    async fn a_small_refusal_gives_its_reason_and_goes_on_unchanged() {
        let text = r#"{"error":"busy"}"#;
        let (res, error) = error_of(refused(Body::from(text), Some(text.len()))).await;
        assert_eq!(error.as_deref(), Some("busy"));
        assert_eq!(all(res).await, text.as_bytes());
    }

    #[tokio::test]
    async fn a_large_refusal_is_not_read_and_arrives_whole() {
        let text = format!(r#"{{"error":"{}"}}"#, "x".repeat(100 * 1024));
        let (res, error) = error_of(refused(Body::from(text.clone()), Some(text.len()))).await;
        assert_eq!(error, None);
        assert_eq!(
            res.headers()[header::CONTENT_LENGTH],
            text.len().to_string().as_str()
        );
        assert_eq!(all(res).await, text.as_bytes());
    }

    #[tokio::test]
    async fn a_refusal_of_unknown_size_is_not_read() {
        let chunks = tokio_stream::iter(vec![
            Ok::<_, std::io::Error>(bytes::Bytes::from_static(br#"{"error":"#)),
            Ok(bytes::Bytes::from_static(br#""streamed"}"#)),
        ]);
        let (res, error) = error_of(refused(Body::from_stream(chunks), None)).await;
        assert_eq!(error, None);
        assert_eq!(all(res).await, br#"{"error":"streamed"}"#);
    }
}
