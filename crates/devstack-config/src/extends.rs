//! `[profiles.<name>] extends` (#661): a profile builds on others. The chain
//! is resolved when the file loads, so every other part of devstack sees a
//! flat profile, as written out by hand.
//!
//! Each base is resolved first; the bases are applied left to right, the
//! profile's own keys last. A later value wins for a single value
//! (`description`, `workers`, `data`, `command`, `autostart`, each part of
//! `need`, each key of a service), maps (`env`, a service's `env` and
//! `forward`) merge key by key, and `skip` is the union, less the profile's
//! `unskip`.

use crate::Issue;
use crate::model::{Need, Profile, ServiceProfile, Stack};
use std::collections::BTreeMap;

/// Resolve every profile's `extends` in place; the problems as issues of
/// `devstack check`. A profile whose chain is broken keeps its own keys.
pub(crate) fn resolve(stack: &mut Stack) -> Vec<Issue> {
    if stack
        .profiles
        .values()
        .all(|p| p.extends.is_empty() && p.unskip.is_empty())
    {
        return Vec::new();
    }
    let raw = stack.profiles.clone();
    let mut done: BTreeMap<String, Profile> = BTreeMap::new();
    let mut issues = Vec::new();
    for name in raw.keys() {
        resolve_one(name, &raw, &mut done, &mut Vec::new(), &mut issues);
    }
    stack.profiles = done;
    issues
}

/// `name` resolved into `done` (once); `path` the chain being resolved, to
/// find a circle.
fn resolve_one(
    name: &str,
    raw: &BTreeMap<String, Profile>,
    done: &mut BTreeMap<String, Profile>,
    path: &mut Vec<String>,
    issues: &mut Vec<Issue>,
) {
    if done.contains_key(name) {
        return;
    }
    let own = &raw[name];
    path.push(name.to_string());
    let mut base = Profile::default();
    let mut broken = false;
    for (i, b) in own.extends.iter().enumerate() {
        let at = if own.extends.len() == 1 {
            format!("profiles.{name}.extends")
        } else {
            format!("profiles.{name}.extends[{i}]")
        };
        if let Some(start) = path.iter().position(|p| p == b) {
            let mut circle = path[start..].to_vec();
            circle.push(b.clone());
            issues.push(Issue {
                path: at,
                message: format!(
                    "profiles extend each other in a circle: {}",
                    circle
                        .iter()
                        .map(|c| format!("`{c}`"))
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ),
            });
            broken = true;
            continue;
        }
        if !raw.contains_key(b) {
            let known: Vec<&str> = raw
                .keys()
                .map(String::as_str)
                .filter(|k| *k != name)
                .collect();
            issues.push(Issue {
                path: at,
                message: if known.is_empty() {
                    format!("no profile `{b}`")
                } else {
                    format!("no profile `{b}` (there are {})", known.join(", "))
                },
            });
            broken = true;
            continue;
        }
        resolve_one(b, raw, done, path, issues);
        if let Some(resolved) = done.get(b) {
            base = merge(base, resolved);
        }
    }
    path.pop();
    if broken {
        // Already reported: the profile stands as written, so its other keys
        // are still checked.
        done.insert(name.to_string(), own.clone());
        return;
    }
    // `unskip` takes back what the bases skip, nothing else.
    let mut skip = base.skip.clone();
    for (i, u) in own.unskip.iter().enumerate() {
        let at = format!("profiles.{name}.unskip[{i}]");
        if own.skip.contains(u) {
            issues.push(Issue {
                path: at,
                message: format!("`{u}` is in the profile's `skip` too: it either starts or not"),
            });
        } else if !skip.contains(u) {
            issues.push(Issue {
                path: at,
                message: if own.extends.is_empty() {
                    format!("`{u}`: `unskip` takes back what a profile in `extends` skips, and this one extends none")
                } else {
                    format!(
                        "`{u}` is not in the `skip` of {}: `unskip` takes back only what is inherited",
                        own.extends
                            .iter()
                            .map(|e| format!("`{e}`"))
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                },
            });
        }
        skip.retain(|s| s != u);
    }
    base.skip = skip;
    let mut out = merge(base, own);
    out.extends = own.extends.clone();
    out.unskip = own.unskip.clone();
    done.insert(name.to_string(), out);
}

/// `upper` over `lower`: its single values win where it has them, maps merge
/// key by key, `skip` is the union in order.
fn merge(lower: Profile, upper: &Profile) -> Profile {
    let mut env = lower.env;
    env.extend(upper.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut skip = lower.skip;
    for s in &upper.skip {
        if !skip.contains(s) {
            skip.push(s.clone());
        }
    }
    let mut services = lower.services;
    for (n, o) in &upper.services {
        let merged = merge_service(services.remove(n).unwrap_or_default(), o);
        services.insert(n.clone(), merged);
    }
    Profile {
        extends: Vec::new(),
        unskip: Vec::new(),
        description: upper.description.clone().or(lower.description),
        workers: upper.workers.or(lower.workers),
        data: upper.data.or(lower.data),
        env,
        autostart: upper.autostart.clone().or(lower.autostart),
        skip,
        services,
        command: upper.command.clone().or(lower.command),
        need: Need {
            cpus: upper.need.cpus.or(lower.need.cpus),
            memory: upper.need.memory.or(lower.need.memory),
            disk: upper.need.disk.or(lower.need.disk),
            gpus: upper.need.gpus.clone().or(lower.need.gpus),
        },
    }
}

fn merge_service(lower: ServiceProfile, upper: &ServiceProfile) -> ServiceProfile {
    let mut forward = lower.forward;
    forward.extend(upper.forward.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut env = lower.env;
    env.extend(upper.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    ServiceProfile {
        kind: upper.kind.or(lower.kind),
        build: upper.build.clone().or(lower.build),
        output: upper.output.clone().or(lower.output),
        run: upper.run.clone().or(lower.run),
        stop: upper.stop.clone().or(lower.stop),
        spa: upper.spa.or(lower.spa),
        forward,
        cwd: upper.cwd.clone().or(lower.cwd),
        health: upper.health.clone().or(lower.health),
        env,
    }
}
