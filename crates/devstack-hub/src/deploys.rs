//! Deploys in the dashboard (#701; review card approved 2026-12-10): a
//! stack's environments and their deployments, a deploy of a tree's pushed
//! HEAD, a confirmation by the person at the dashboard, a rollback, and the
//! pool's deploy targets for its admins. The hub calls the coordinator with
//! this machine's member certificate, as for the rest of the pool.
//!
//! - `GET /hub/stacks/{id}/deploy?path=`: what the tree (`path`, a worktree
//!   of the stack; none: the main tree) would deploy, the environments its
//!   stack file declares, and those the pools grant with their last
//!   deployments
//! - `POST /hub/stacks/{id}/deploy` `{path?, environment, pool, target}`
//! - `GET /hub/pool/deploy/{target}/deployments/{id}/log?offset=&pool=`
//! - `POST /hub/pool/deploy/{target}/deployments/{id}/confirm?pool=`
//! - `POST /hub/pool/deploy/{target}/rollback?pool=` `{environment, to?}`
//! - `GET`/`POST /hub/pool/deploy-targets?pool=`, `DELETE
//!   /hub/pool/deploy-targets/{name}?pool=`: an admin's list and changes

use crate::pool::{PoolQuery, blocking, error};
use crate::{AppState, StackEntry, entry, err, local_path};
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use devstack_node::deploy::{self, MemberDeploy, MemberRollback};
use devstack_node::member::Local;
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;

/// Every pool this machine is in, with its membership.
fn pools() -> Vec<(String, Local)> {
    devstack_node::member::pools(&crate::pool::state())
        .into_iter()
        .map(|(name, dir)| (name, Local::new(&dir)))
        .collect()
}

/// The tree `path` of stack `e` and its stack file; the main tree without a
/// path. `Err` with why not, for a path that is no worktree of it (`400`).
fn tree_of(e: &StackEntry, path: Option<&str>) -> Result<(PathBuf, PathBuf), &'static str> {
    let Some(p) = path.filter(|p| !p.trim().is_empty()) else {
        return Ok((e.repo.clone(), e.file.clone()));
    };
    let raw = PathBuf::from(p);
    if !raw.is_absolute() || !local_path(p, &raw) {
        return Err("a folder on this machine");
    }
    let tree =
        devstack_daemon::lanes::worktree_of(&e.repo, &raw).ok_or("not a worktree of this stack")?;
    let rel = e.file.strip_prefix(&e.repo).unwrap_or(&e.file);
    let file = tree.join(rel);
    Ok((tree, file))
}

#[derive(Deserialize, Default)]
pub struct TreeQuery {
    #[serde(default)]
    path: Option<String>,
}

/// `GET /hub/stacks/{id}/deploy?path=`.
pub async fn overview(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<TreeQuery>,
) -> Response {
    let Some(e) = entry(&s, &id) else {
        return err(StatusCode::NOT_FOUND, "no such stack");
    };
    let (tree, file) = match tree_of(&e, q.path.as_deref()) {
        Ok(t) => t,
        Err(m) => return err(StatusCode::BAD_REQUEST, m),
    };
    let answer = tokio::task::spawn_blocking(move || {
        let head = deploy::tree::head(&tree);
        let url = match &head {
            Ok(h) => Some(h.remote_url.clone()),
            Err(_) => deploy::tree::remote_url(&tree),
        };
        let declared: Vec<String> = devstack_config::load(&file)
            .map(|st| st.environments.keys().cloned().collect())
            .unwrap_or_default();
        let environments = url
            .map(|u| deploy::status(&deploy::serving(pools(), &u, None, None), None, 5))
            .unwrap_or_default();
        json!({
            "head": head.as_ref().ok().map(|h| json!({
                "commit": h.commit,
                "branch": h.branch,
                "dirty": h.dirty,
            })),
            "head_error": head.err(),
            "declared": declared,
            "environments": environments,
        })
    })
    .await;
    match answer {
        Ok(v) => Json(v).into_response(),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct DeployBody {
    #[serde(default)]
    path: Option<String>,
    environment: String,
    pool: String,
    target: String,
    /// The commit the person confirmed; another HEAD by now is refused.
    commit: String,
}

/// `POST /hub/stacks/{id}/deploy`: the tree's HEAD, when the remote has it,
/// to an environment its stack file declares.
pub async fn create(
    State(s): State<AppState>,
    Path(id): Path<String>,
    Json(b): Json<DeployBody>,
) -> Response {
    let Some(e) = entry(&s, &id) else {
        return err(StatusCode::NOT_FOUND, "no such stack");
    };
    let (tree, file) = match tree_of(&e, b.path.as_deref()) {
        Ok(t) => t,
        Err(m) => return err(StatusCode::BAD_REQUEST, m),
    };
    let answer = tokio::task::spawn_blocking(move || -> Result<_, (StatusCode, String)> {
        let declared = devstack_config::load(&file)
            .map(|st| st.environments.contains_key(&b.environment))
            .unwrap_or(false);
        if !declared {
            return Err((
                StatusCode::BAD_REQUEST,
                format!("the stack file declares no environment `{}`", b.environment),
            ));
        }
        let head = deploy::tree::head(&tree).map_err(|m| (StatusCode::CONFLICT, m))?;
        // What was confirmed is what goes: the tree may have moved since the
        // page was read.
        if !head.commit.eq_ignore_ascii_case(&b.commit) {
            return Err((
                StatusCode::CONFLICT,
                format!(
                    "HEAD is {} now, not {}: look again before you deploy",
                    &head.commit[..12.min(head.commit.len())],
                    b.commit.get(..12).unwrap_or(&b.commit)
                ),
            ));
        }
        let pool: Vec<(String, Local)> =
            pools().into_iter().filter(|(n, _)| *n == b.pool).collect();
        let found = deploy::serving(
            pool,
            &head.remote_url,
            Some(&b.environment),
            Some(&b.target),
        )
        .into_iter()
        .next()
        .ok_or((
            StatusCode::NOT_FOUND,
            format!(
                "pool `{}` grants you no deploy target `{}` for this repository and `{}`",
                b.pool, b.target, b.environment
            ),
        ))?;
        // The coordinator's answer as it is: its refusal keeps its status.
        Ok(found.local.deploy(
            &found.target.name,
            &MemberDeploy {
                environment: b.environment.clone(),
                commit: head.commit,
                branch: head.branch,
            },
        ))
    })
    .await;
    match answer {
        Ok(Ok(Ok(d))) => Json(d).into_response(),
        Ok(Ok(Err(e))) => crate::pool::error(&e),
        Ok(Err((status, m))) => err(status, m),
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

/// A name or id from the page, as a path segment of the coordinator's.
fn plain(s: &str) -> bool {
    deploy::valid_id(s)
}

#[derive(Deserialize, Default)]
pub struct LogQuery {
    #[serde(default)]
    pool: Option<String>,
    #[serde(default)]
    offset: u64,
}

/// `GET /hub/pool/deploy/{target}/deployments/{id}/log?offset=&pool=`.
pub async fn log(
    Path((target, id)): Path<(String, String)>,
    Query(q): Query<LogQuery>,
) -> Response {
    if !plain(&target) || !plain(&id) {
        return err(StatusCode::BAD_REQUEST, "not a target or deployment");
    }
    let pq = PoolQuery::of(q.pool);
    match blocking(&pq, move |l| l.deployment_log(&target, &id, q.offset)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/deploy/{target}/deployments/{id}/confirm?pool=`: the
/// person at the dashboard lets a held deployment go on.
pub async fn confirm(
    Path((target, id)): Path<(String, String)>,
    Query(q): Query<PoolQuery>,
) -> Response {
    if !plain(&target) || !plain(&id) {
        return err(StatusCode::BAD_REQUEST, "not a target or deployment");
    }
    match blocking(&q, move |l| l.deployment_confirm(&target, &id)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/deploy/{target}/rollback?pool=` `{environment, to?}`.
pub async fn rollback(
    Path(target): Path<String>,
    Query(q): Query<PoolQuery>,
    Json(r): Json<MemberRollback>,
) -> Response {
    if !plain(&target) {
        return err(StatusCode::BAD_REQUEST, "not a target");
    }
    match blocking(&q, move |l| l.rollback(&target, &r)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `GET /hub/pool/deploy-targets`: the pool's targets with their grants, a
/// token only as `true` (admins).
pub async fn targets(Query(q): Query<PoolQuery>) -> Response {
    match blocking(&q, |l| l.admin_deploy_targets()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `POST /hub/pool/deploy-targets`: add a target or change it (admins).
pub async fn target_put(Query(q): Query<PoolQuery>, Json(t): Json<deploy::Target>) -> Response {
    if let Err(m) = t.check() {
        return err(StatusCode::BAD_REQUEST, m);
    }
    match blocking(&q, move |l| l.admin_deploy_target_put(&t)).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => error(&e),
    }
}

/// `DELETE /hub/pool/deploy-targets/{name}` (admins).
pub async fn target_remove(Path(name): Path<String>, Query(q): Query<PoolQuery>) -> Response {
    if !plain(&name) {
        return err(StatusCode::BAD_REQUEST, "not a target");
    }
    match blocking(&q, move |l| l.admin_deploy_target_remove(&name)).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(&e),
    }
}
