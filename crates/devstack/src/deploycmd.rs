//! `devstack deploy` and the MCP deploy tools (#701; review card approved
//! 2026-12-10): this tree's pushed HEAD to an environment, through a deploy
//! target a pool this machine is in grants.
//!
//! The target is found by the tree's remote: a target serves one
//! repository, and only targets that grant this member something are seen.
//! A confirmation is a person's (card point 6): the CLI asks on a terminal
//! and nowhere else, and no MCP tool gives one.

use anyhow::{Result, anyhow, bail};
use devstack_node::deploy::{self, Deployment, MemberDeploy, MemberRollback, State, Target};
use devstack_node::member::Local;
use serde_json::Value;
use std::io::IsTerminal as _;
use std::path::Path;

/// A target that serves this tree's repository, in the pool that grants it.
pub type Found = deploy::Serving;

/// The pools this machine is in, narrowed to `pool`.
fn pools(pool: Option<&str>) -> Vec<(String, Local)> {
    let state = devstack_daemon::remote::state_dir();
    devstack_node::member::pools(&state)
        .into_iter()
        .filter(|(name, _)| pool.is_none_or(|p| p == name))
        .map(|(name, _)| {
            let local = devstack_daemon::remote::local_member(&name);
            (name, local)
        })
        .collect()
}

/// The targets of the pools this machine is in that serve the repository
/// at `url`, narrowed to `env`, `target` and `pool` where given.
fn find_all(url: &str, env: Option<&str>, target: Option<&str>, pool: Option<&str>) -> Vec<Found> {
    deploy::serving(pools(pool), url, env, target)
}

/// The one target that serves the repository at `url` (and `env`).
fn find(url: &str, env: Option<&str>, target: Option<&str>, pool: Option<&str>) -> Result<Found> {
    let mut all = find_all(url, env, target, pool);
    match all.len() {
        1 => Ok(all.remove(0)),
        0 => {
            let what = env.map_or(String::new(), |e| format!(" and environment `{e}`"));
            bail!(
                "no pool this machine is in grants you a deploy target for this repository{what}: an admin of the pool names one and grants it to you"
            )
        }
        _ => {
            let names: Vec<String> = all
                .iter()
                .map(|f| format!("{} (pool {})", f.target.name, f.pool))
                .collect();
            bail!(
                "several deploy targets serve this repository: name one with --target (or --pool): {}",
                names.join(", ")
            )
        }
    }
}

fn tree(stack_file: &Path) -> Result<std::path::PathBuf> {
    crate::repo_of(stack_file)
}

fn url_of(stack_file: &Path) -> Result<String> {
    let tree = tree(stack_file)?;
    deploy::tree::remote_url(&tree).ok_or_else(|| {
        anyhow!(
            "{} has no remote: a deploy takes a pushed commit",
            tree.display()
        )
    })
}

/// Deploy this tree's HEAD to `env`: the stack file must declare it, the
/// remote must have the commit, and a pool must grant its branch there.
pub fn deploy_head(
    stack_file: &Path,
    env: &str,
    target: Option<&str>,
    pool: Option<&str>,
) -> Result<(Found, Deployment, deploy::tree::Head)> {
    let stack = devstack_config::load(stack_file)?;
    if !stack.environments.contains_key(env) {
        let known: Vec<&String> = stack.environments.keys().collect();
        bail!(
            "the stack file declares no environment `{env}` ([environments.{env}]){}",
            if known.is_empty() {
                String::new()
            } else {
                format!("; it has {known:?}")
            }
        );
    }
    let head = deploy::tree::head(&tree(stack_file)?).map_err(|e| anyhow!(e))?;
    let found = find(&head.remote_url, Some(env), target, pool)?;
    let granted = found
        .target
        .environments
        .iter()
        .filter(|e| e.name == env)
        .flat_map(|e| &e.refs)
        .any(|p| deploy::matches(p, &head.branch));
    if !granted {
        bail!(
            "pool `{}` does not grant you deploying `{}` to `{env}` of `{}`",
            found.pool,
            head.branch,
            found.target.name
        );
    }
    let d = found.local.deploy(
        &found.target.name,
        &MemberDeploy {
            environment: env.into(),
            commit: head.commit.clone(),
            branch: head.branch.clone(),
        },
    )?;
    Ok((found, d, head))
}

/// The environments the pools grant for this repository and their last
/// deployments (at most `last` each).
pub fn status(
    stack_file: &Path,
    env: Option<&str>,
    target: Option<&str>,
    pool: Option<&str>,
    last: usize,
) -> Result<Value> {
    let url = url_of(stack_file)?;
    let all = find_all(&url, env, target, pool);
    Ok(serde_json::to_value(deploy::status(&all, env, last))?)
}

/// The target for an action on a deployment id: the one that serves this
/// repository, or the one named.
fn target_for(stack_file: &Path, target: Option<&str>, pool: Option<&str>) -> Result<Found> {
    find(&url_of(stack_file)?, None, target, pool)
}

pub fn logs(
    stack_file: &Path,
    id: &str,
    offset: u64,
    target: Option<&str>,
    pool: Option<&str>,
) -> Result<(Found, deploy::Log)> {
    let f = target_for(stack_file, target, pool)?;
    let log = f.local.deployment_log(&f.target.name, id, offset)?;
    Ok((f, log))
}

pub fn rollback(
    stack_file: &Path,
    env: &str,
    to: Option<&str>,
    target: Option<&str>,
    pool: Option<&str>,
) -> Result<(Found, Deployment)> {
    let f = find(&url_of(stack_file)?, Some(env), target, pool)?;
    let d = f.local.rollback(
        &f.target.name,
        &MemberRollback {
            environment: env.into(),
            to: to.map(str::to_string),
        },
    )?;
    Ok((f, d))
}

// ------------------------------------------------------------------ the CLI

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}

fn state(s: State) -> &'static str {
    match s {
        State::Queued => "queued",
        State::Building => "building",
        State::Starting => "starting",
        State::Held => "held",
        State::Live => "live",
        State::Failed => "failed",
        State::Replaced => "replaced",
    }
}

fn line(d: &Deployment) -> String {
    let mut s = format!(
        "{}  {:<8}  {}  {}  by {}",
        d.id,
        state(d.state),
        short(&d.commit),
        d.branch,
        d.requested_by.name
    );
    if let Some(c) = &d.confirmed_by {
        s.push_str(&format!(", confirmed by {}", c.name));
    }
    if let Some(r) = &d.rollback_of {
        s.push_str(&format!(" (rollback to {r})"));
    }
    if let Some(r) = &d.reason {
        s.push_str(&format!(": {r}"));
    }
    s
}

/// A confirmation is a person's: refused without a terminal.
fn need_terminal() -> Result<()> {
    if !std::io::stdin().is_terminal() {
        bail!(
            "a held deployment is confirmed by a person, on a terminal or in the dashboard; never by a script or an agent"
        );
    }
    Ok(())
}

/// Ask the person at the terminal; never without one.
fn ask(question: &str) -> Result<bool> {
    need_terminal()?;
    eprint!("{question} [y/N] ");
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim(),
        "y" | "Y" | "yes" | "j" | "J" | "ja"
    ))
}

/// Print the log from `offset` until the deployment is done or held.
fn follow(f: &Found, id: &str, mut offset: u64) -> Result<Deployment> {
    loop {
        let log = f.local.deployment_log(&f.target.name, id, offset)?;
        print!("{}", log.text);
        offset = log.offset;
        let d = f.local.deployment(&f.target.name, id)?;
        let over = matches!(d.state, State::Live | State::Failed | State::Replaced);
        if d.state == State::Held || (over && (log.done || log.text.is_empty())) {
            return Ok(d);
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn confirm_held(f: &Found, d: &Deployment) -> Result<()> {
    println!(
        "{} waits for a confirmation{}",
        d.id,
        d.reason
            .as_ref()
            .map_or(String::new(), |r| format!(": {r}"))
    );
    if !std::io::stdin().is_terminal() {
        println!(
            "confirm it on a terminal (`devstack deploy confirm {}`) or in the dashboard",
            d.id
        );
        return Ok(());
    }
    if ask(&format!(
        "deploy {} ({}) to `{}` through `{}`?",
        short(&d.commit),
        d.branch,
        d.environment,
        f.target.name
    ))? {
        let done = f.local.deployment_confirm(&f.target.name, &d.id)?;
        println!("{}", line(&done));
        if !matches!(done.state, State::Live | State::Failed) {
            let end = follow(f, &done.id, 0)?;
            println!("{}", line(&end));
        }
    } else {
        println!("not confirmed: {} stays held", d.id);
    }
    Ok(())
}

/// `devstack deploy …`.
pub fn cli(stack_file: &Path, pool: Option<&str>, action: crate::DeployAction) -> Result<()> {
    use crate::DeployAction as A;
    match action {
        A::To {
            environment,
            target,
            no_wait,
        } => {
            let (f, d, head) = deploy_head(stack_file, &environment, target.as_deref(), pool)?;
            if head.dirty {
                println!("note: changes not committed are not deployed");
            }
            println!(
                "deploying {} ({}) to `{environment}` through `{}` (pool {})",
                short(&head.commit),
                head.branch,
                f.target.name,
                f.pool
            );
            println!("{}", line(&d));
            if no_wait {
                return Ok(());
            }
            let d = match d.state {
                State::Held => d,
                State::Live | State::Failed | State::Replaced => {
                    // Done already: its log, once.
                    let log = f.local.deployment_log(&f.target.name, &d.id, 0)?;
                    print!("{}", log.text);
                    if d.state == State::Failed {
                        bail!("the deployment failed");
                    }
                    return Ok(());
                }
                _ => follow(&f, &d.id, 0)?,
            };
            if d.state == State::Held {
                confirm_held(&f, &d)?;
            } else {
                println!("{}", line(&d));
                if d.state == State::Failed {
                    bail!("the deployment failed");
                }
            }
            Ok(())
        }
        A::Status {
            environment,
            target,
        } => {
            let url = url_of(stack_file)?;
            let all = find_all(&url, environment.as_deref(), target.as_deref(), pool);
            let list = deploy::status(&all, environment.as_deref(), 5);
            if list.is_empty() {
                println!(
                    "no pool this machine is in grants you a deploy target for this repository"
                );
                return Ok(());
            }
            for e in list {
                println!(
                    "{} / {} (pool {}, branches {}):",
                    e.target,
                    e.environment,
                    e.pool,
                    e.refs.join(", ")
                );
                if let Some(err) = &e.error {
                    println!("  {err}");
                } else if e.deployments.is_empty() {
                    println!("  nothing deployed yet");
                } else {
                    e.deployments.iter().for_each(|d| println!("  {}", line(d)));
                }
            }
            Ok(())
        }
        A::Logs {
            id,
            target,
            follow: keep,
        } => {
            let (f, log) = logs(stack_file, &id, 0, target.as_deref(), pool)?;
            print!("{}", log.text);
            if keep && !log.done {
                let d = follow(&f, &id, log.offset)?;
                println!("{}", line(&d));
            }
            Ok(())
        }
        A::Confirm { id, target } => {
            let f = target_for(stack_file, target.as_deref(), pool)?;
            let d = f.local.deployment(&f.target.name, &id)?;
            if d.state != State::Held {
                bail!("{} waits for no confirmation ({})", d.id, state(d.state));
            }
            need_terminal()?;
            confirm_held(&f, &d)
        }
        A::Rollback {
            environment,
            to,
            target,
        } => {
            let (f, d) = rollback(
                stack_file,
                &environment,
                to.as_deref(),
                target.as_deref(),
                pool,
            )?;
            println!(
                "rolling `{environment}` of `{}` back (pool {})",
                f.target.name, f.pool
            );
            println!("{}", line(&d));
            Ok(())
        }
    }
}

/// `devstack node mock-target`: a deploy target that records, until the
/// process ends.
pub fn mock_target(listen: &str, token: Option<String>, hold: Vec<String>) -> Result<()> {
    use devstack_node::deploy::mock::{Behaviour, Mock};
    let listener =
        std::net::TcpListener::bind(listen).map_err(|e| anyhow!("--listen {listen}: {e}"))?;
    let mock = Mock::serve(
        listener,
        Behaviour {
            token,
            hold,
            refuse: None,
        },
    );
    println!("mock deploy target on {}; Ctrl+C ends it", mock.url);
    let mut shown = (0, 0, 0);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let seen = mock.seen();
        for d in seen.deploys.iter().skip(shown.0) {
            println!(
                "deploy {} {} ({}) to {} for {}",
                d.repository,
                short(&d.commit),
                d.branch,
                d.environment,
                d.requested_by.name
            );
        }
        for (id, by) in seen.confirms.iter().skip(shown.1) {
            println!("confirm {id} by {}", by.name);
        }
        for r in seen.rollbacks.iter().skip(shown.2) {
            println!(
                "rollback {} {} for {}",
                r.environment,
                r.to.as_deref().unwrap_or("(the one before)"),
                r.requested_by.name
            );
        }
        shown = (
            seen.deploys.len(),
            seen.confirms.len(),
            seen.rollbacks.len(),
        );
    }
}

/// `devstack pool targets [list|set <file>|remove <name>]`: the pool's
/// deploy targets and their grants (admins).
pub fn targets(pool: &str, action: Option<crate::PoolTargetsAction>) -> Result<()> {
    use crate::PoolTargetsAction as A;
    if !devstack_node::member::valid_pool_name(pool) {
        bail!("--pool {pool}: a-z, 0-9, `-` and `_`, at most 32");
    }
    let local = devstack_daemon::remote::local_member(pool);
    let list = match action.unwrap_or(A::List) {
        A::List => local.admin_deploy_targets()?,
        A::Set { file } => {
            let text =
                std::fs::read_to_string(&file).map_err(|e| anyhow!("{}: {e}", file.display()))?;
            let t: Target =
                serde_json::from_str(&text).map_err(|e| anyhow!("{}: {e}", file.display()))?;
            if t.token.as_deref().is_some_and(|x| !x.is_empty()) {
                println!(
                    "note: the token is now the coordinator's; remove it from {} if nothing else needs it",
                    file.display()
                );
            }
            t.check().map_err(|e| anyhow!(e))?;
            let list = local.admin_deploy_target_put(&t)?;
            println!(
                "pool `{pool}` deploys `{}` through `{}`",
                t.repository, t.name
            );
            list
        }
        A::Remove { name } => {
            local.admin_deploy_target_remove(&name)?;
            println!("pool `{pool}` no longer has the deploy target `{name}`");
            local.admin_deploy_targets()?
        }
    };
    if list.is_empty() {
        println!("pool `{pool}` has no deploy targets");
        return Ok(());
    }
    for t in &list {
        println!(
            "{}  {}  {}  environments {}{}",
            t["name"].as_str().unwrap_or_default(),
            t["repository"].as_str().unwrap_or_default(),
            t["url"].as_str().unwrap_or_default(),
            t["environments"]
                .as_array()
                .map(|e| e
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", "))
                .unwrap_or_default(),
            if t["token"] == Value::Bool(true) {
                ", a token set"
            } else {
                ""
            }
        );
        for g in t["grants"].as_array().into_iter().flatten() {
            let join = |k: &str| {
                g[k].as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default()
            };
            println!(
                "  grants {}: {} from {}",
                join("who"),
                join("environments"),
                join("refs")
            );
        }
    }
    Ok(())
}
