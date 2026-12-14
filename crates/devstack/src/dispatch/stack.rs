//! The stack as a whole: the stack file, up and down, its status, its
//! environment, the MCP server, and what needs no daemon (init, doctor).

use crate::{Cmd, client, doctor, envcmd, init, load, mcp, repo_of};
use anyhow::Result;
use std::path::Path;

pub(crate) fn run(file: &Path, cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Check { compose } => check(file, compose),
        Cmd::Up {
            workers,
            force,
            on,
            gpus,
            profile,
            run,
            yes,
            shift,
        } => client::up(
            file,
            workers,
            force,
            on.as_deref(),
            gpus,
            profile.as_deref(),
            run,
            yes,
            shift.as_deref(),
        ),
        Cmd::Down {
            keep_infra, all, ..
        } => {
            // A stop takes a tree's containers like its services (ADR-0095).
            if keep_infra {
                eprintln!(
                    "warning: `--keep-infra` is deprecated: a stop takes the containers too, as a lane's always did; it still works for now"
                );
            }
            client::down(file, !keep_infra, all)
        }
        Cmd::Journal { lines } => {
            let c = client::need(&client::state_dir(file)?)?;
            print!("{}", client::journal_text(&c.journal()?, lines));
            Ok(())
        }
        Cmd::Status { wait: false, .. } => {
            let c = client::need(&client::state_dir(file)?)?;
            client::print_status_for(&c.stack()?, file);
            Ok(())
        }
        Cmd::Status {
            wait: true,
            timeout,
        } => {
            // Exit codes 0, 1, 2 are what scripts branch on (#715).
            match client::wait_ready(file, timeout, |_, _| {})? {
                client::WaitOutcome::Ready(stack) => {
                    client::print_status_for(&stack, file);
                    Ok(())
                }
                client::WaitOutcome::Failed {
                    service,
                    reason,
                    stack,
                } => {
                    if let Some(s) = stack {
                        client::print_status_for(&s, file);
                    }
                    eprintln!("\n{service} failed:\n{reason}");
                    std::process::exit(1);
                }
                client::WaitOutcome::TimedOut { stack, pending } => {
                    if let Some(s) = stack {
                        client::print_status_for(&s, file);
                    }
                    eprintln!(
                        "\nnot ready within {}; still waiting for:\n  {}",
                        client::duration_text(timeout),
                        pending.join("\n  ")
                    );
                    std::process::exit(2);
                }
            }
        }
        Cmd::Mcp => mcp::serve(file),
        Cmd::Secret { action } => secret(file, action),
        Cmd::Init { dir, print, json } => {
            let repo = match dir {
                Some(d) => d,
                None => std::env::current_dir()?,
            };
            init::run(&repo, print, json)
        }
        Cmd::Doctor => {
            if !doctor::print(&doctor::run(file)) {
                std::process::exit(1);
            }
            Ok(())
        }
        Cmd::Build { service } => {
            let stack = load(file);
            crate::buildcmd::run(&stack, &repo_of(file)?, &service)
        }
        Cmd::Env {
            service,
            export,
            out,
        } => {
            let stack = load(file);
            envcmd::run(
                &stack,
                &repo_of(file)?,
                file,
                &service,
                export.is_some(),
                out.as_deref(),
            )
        }
        Cmd::Schema => {
            println!(
                "{}",
                serde_json::to_string_pretty(&devstack_config::json_schema())?
            );
            Ok(())
        }
        _ => super::misrouted(),
    }
}

/// The value `devstack secret set` keeps of what it read: without the line
/// end a terminal or a pipe adds, and without the byte order mark Windows
/// PowerShell 5.1 puts in front of what it pipes to a program.
fn secret_value(read: &str) -> &str {
    let read = read.strip_prefix('\u{feff}').unwrap_or(read);
    read.trim_end_matches(['\r', '\n'])
}

/// `devstack secret set|rm|list` (ADR-0121): the keychain's secrets, and
/// the stack's references to them. A value is read from stdin and never
/// printed.
fn secret(file: &Path, action: crate::SecretAction) -> Result<()> {
    use devstack_config::secret::{SecretRef, valid_path};
    use devstack_daemon::secrets;
    match action {
        crate::SecretAction::Set {
            path,
            projects,
            any,
        } => {
            if !valid_path(&path) {
                anyhow::bail!(
                    "`{path}`: a secret's path uses letters, digits, `/`, `_`, `.` and `-`"
                );
            }
            // The projects it is for (#653), before the value is asked for.
            let scope = if any {
                secrets::Scope::Any
            } else {
                let mut keys = Vec::new();
                let cwd = std::env::current_dir()?;
                if secrets::in_repository(&cwd) {
                    keys.push(secrets::project_of(&cwd));
                }
                for p in &projects {
                    let key = secrets::project_arg(p).ok_or_else(|| {
                        anyhow::anyhow!(
                            "`--for {p}`: neither a directory nor an origin like `https://github.com/owner/name`"
                        )
                    })?;
                    if !keys.contains(&key) {
                        keys.push(key);
                    }
                }
                if keys.is_empty() {
                    anyhow::bail!(
                        "not in a repository: name the projects that may use `{path}` with `--for <origin|dir>`, or let every project use it with `--any`"
                    );
                }
                secrets::Scope::For(keys)
            };
            use std::io::{IsTerminal as _, Read as _};
            // On a terminal without echo: scrollback, a recording or an
            // agent reading the terminal never sees it.
            let value = if std::io::stdin().is_terminal() {
                rpassword::prompt_password(format!("value of `{path}` (not shown): "))?
            } else {
                let mut v = String::new();
                std::io::stdin().read_to_string(&mut v)?;
                v
            };
            let value = secret_value(&value);
            if value.is_empty() {
                anyhow::bail!("no value given for `{path}`");
            }
            let place = secrets::keychain_set(&path, value, &scope).map_err(anyhow::Error::msg)?;
            let to = match &scope {
                secrets::Scope::Any => "every project".to_string(),
                secrets::Scope::For(keys) => keys.join(", "),
            };
            println!("kept `{path}` in {place}, for {to}");
            Ok(())
        }
        crate::SecretAction::Rm { path } => {
            if secrets::keychain_remove(&path).map_err(anyhow::Error::msg)? {
                println!("forgot `{path}`");
            } else {
                println!("`{path}` was not in this machine's keychain");
            }
            Ok(())
        }
        crate::SecretAction::List => {
            let stack = load(file);
            let default = stack
                .stack
                .secrets
                .clone()
                .unwrap_or_else(|| secrets::DEFAULT_PROVIDER.into());
            let dir = file
                .parent()
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let project = secrets::project_of(dir);
            let mut rows = Vec::new();
            let mut add = |at: String, env: &std::collections::BTreeMap<String, String>| {
                for (var, v) in env {
                    if let Some(r) = SecretRef::of(v) {
                        let provider = r.provider.unwrap_or_else(|| default.clone());
                        let state = match provider.as_str() {
                            "keychain" => match secrets::keychain_access(&r.path, &project) {
                                secrets::Access::Allowed => "set here".to_string(),
                                secrets::Access::NotSet => {
                                    format!("not set: `devstack secret set {}`", r.path)
                                }
                                secrets::Access::OtherProjects => format!(
                                    "set, for other projects: `devstack secret set {}` (with `--for` for each other project)",
                                    r.path
                                ),
                                secrets::Access::Unbound => format!(
                                    "set, not bound to a project: set it again with `devstack secret set {}`",
                                    r.path
                                ),
                            },
                            "env" if std::env::var(secrets::env_name(&r.path)).is_ok() => {
                                "set in this shell".to_string()
                            }
                            "env" => {
                                format!("`{}` not set in this shell", secrets::env_name(&r.path))
                            }
                            _ => "asked at the start".to_string(),
                        };
                        rows.push(format!("{at}.{var}  {}  ({provider})  {state}", r.path));
                    }
                }
            };
            for (n, s) in &stack.services {
                add(n.clone(), &s.env);
            }
            for (p, prof) in &stack.profiles {
                for (n, s) in &prof.services {
                    add(format!("profile {p}: {n}"), &s.env);
                }
            }
            if rows.is_empty() {
                println!("this stack's `env` refers to no secret");
            }
            for r in rows {
                println!("{r}");
            }
            Ok(())
        }
    }
}

/// A group's build contexts against what a pool node copies of them (#685,
/// `devstack_node::confine::measure_builds`): a warning when more, a note
/// when close; nothing when no service builds from a local context. A
/// warning, not an error: many stacks never run a lane on a node.
fn build_contexts_note(
    docker: &devstack_compose::Docker,
    group: &devstack_compose::Group,
) -> Option<String> {
    let name = &group.name;
    let model = docker.config(group).ok()?;
    match devstack_node::confine::measure_builds(&model, &group.services) {
        Ok(Some(m)) if m.over.is_some() => Some(format!(
            "warning: compose.{name}: a pool node refuses this group's lanes ({} here): {}",
            m.sizes(),
            m.refusal()
        )),
        Ok(Some(m)) if m.close() => Some(format!(
            "note: compose.{name}: the build contexts of {} are close to what a pool node copies ({}); a node copies a context whole, a `.dockerignore` does not make it smaller",
            m.services.join(", "),
            m.sizes()
        )),
        Ok(_) => None,
        Err(e) => Some(format!(
            "warning: compose.{name}: its build contexts could not be measured: {e}"
        )),
    }
}

/// `devstack check`: the stack file, and with `--compose` every Compose group.
fn check(file: &Path, compose: bool) -> Result<()> {
    let stack = load(file);
    println!(
        "{}: ok ({} compose group(s), {} service(s), {} command(s))",
        file.display(),
        stack.compose.len(),
        stack.services.len(),
        stack.commands.len()
    );
    if let Ok(text) = std::fs::read_to_string(file) {
        for w in devstack_config::compat::warnings(&text) {
            println!("warning: {w}");
        }
    }
    for w in devstack_config::validate::warnings(&stack) {
        println!("warning: {w}");
    }
    for w in devstack_config::validate::repo_warnings(&stack, &repo_of(file)?) {
        println!("warning: {w}");
    }
    if compose {
        let repo = repo_of(file)?;
        let docker = devstack_compose::Docker::default();
        let mut failed = false;
        for (name, g) in &stack.compose {
            let group = devstack_compose::Group::from_config(name, g, &repo);
            // Announced ports (ADR-0057) are published 1:1 on fixed ports:
            // what a start checks, on the model it reads.
            let announced = g.announced();
            let checked = docker.validate(&group).and_then(|()| {
                if announced.is_empty() {
                    return Ok(Ok(()));
                }
                docker
                    .config(&group)
                    .map(|m| devstack_compose::check_announced(&m, &announced))
            });
            match checked {
                Ok(Err(e)) => {
                    failed = true;
                    eprintln!("compose.{name}: {e}");
                }
                Ok(Ok(())) => {
                    println!("compose.{name}: ok");
                    if let Some(note) = build_contexts_note(&docker, &group) {
                        println!("{note}");
                    }
                }
                Err(e) => {
                    failed = true;
                    eprintln!("compose.{name}: {e}");
                }
            }
        }
        if failed {
            std::process::exit(1);
        }
        // Reference-only links (ADR-0014): what the deployment sets that
        // the stack file neither sets nor ignores. A notice, not an error.
        for (name, svc) in &stack.services {
            let Some(r) = svc.compose.as_ref().filter(|r| !r.inherit) else {
                continue;
            };
            let group =
                devstack_compose::Group::from_config(&r.group, &stack.compose[&r.group], &repo);
            let model = docker.config(&group)?;
            let Some(m) = model.services.get(&r.service) else {
                eprintln!(
                    "services.{name}: compose.{}.{} not found",
                    r.group, r.service
                );
                std::process::exit(1);
            };
            let drift = devstack_env::drift(svc, m.environment.keys().map(String::as_str));
            if drift.is_empty() {
                println!(
                    "services.{name}: no drift against compose.{}.{}",
                    r.group, r.service
                );
            } else {
                println!(
                    "services.{name}: {} variable(s) of compose.{}.{} neither set nor ignored here:",
                    drift.len(),
                    r.group,
                    r.service
                );
                for k in drift {
                    println!("  {k}");
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::secret_value;

    #[test]
    fn a_piped_secret_keeps_neither_a_bom_nor_the_line_end() {
        // Windows PowerShell 5.1 pipes UTF-8 with a BOM.
        assert_eq!(secret_value("\u{feff}s3cret\r\n"), "s3cret");
        assert_eq!(secret_value("s3cret\n"), "s3cret");
        assert_eq!(secret_value("a\nb\n"), "a\nb");
    }
}
