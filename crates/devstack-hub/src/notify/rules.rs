//! What notifies (ADR-0045 point 2): the changes in a stack's or a lane's
//! event stream that need someone's attention. Only changes: the state a
//! stream starts with (its `snapshot`, the lanes as first read) is the
//! baseline, and what was already so then says nothing (point 3).
//!
//! Events are read as JSON, not as the daemon's types: a daemon of another
//! version may add fields or states, and what is not understood here is
//! simply not notified.

use serde_json::Value;
use std::collections::HashMap;

use crate::summary::Level;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    BuildFailed,
    Held,
    ServiceFailed,
    LaneFailed,
    MainPorts,
    Live,
    GuestLane,
    MachineAsks,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::BuildFailed,
        Kind::Held,
        Kind::ServiceFailed,
        Kind::LaneFailed,
        Kind::MainPorts,
        Kind::Live,
        Kind::GuestLane,
        Kind::MachineAsks,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Kind::BuildFailed => "build_failed",
            Kind::Held => "held",
            Kind::ServiceFailed => "service_failed",
            Kind::LaneFailed => "lane_failed",
            Kind::MainPorts => "main_ports",
            Kind::Live => "live",
            Kind::GuestLane => "guest_lane",
            Kind::MachineAsks => "machine_asks",
        }
    }

    pub fn from_key(key: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::BuildFailed => "A build failed",
            Kind::Held => "A candidate is held and waits for promote",
            Kind::ServiceFailed => "A service exited by itself or failed to start",
            Kind::LaneFailed => "A lane's start or move on a node failed",
            Kind::MainPorts => "A lane took or gave back the main ports",
            Kind::Live => "A candidate went live",
            Kind::GuestLane => "A lane of another member started on this machine",
            Kind::MachineAsks => "A machine asks to run the pool's lanes (to its admins)",
        }
    }

    pub fn default_on(self) -> bool {
        !matches!(self, Kind::MainPorts | Kind::Live)
    }
}

/// Something to tell, before it is known whose stack it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: Kind,
    /// The service it is about; `None` for a lane as a whole.
    pub service: Option<String>,
    /// The lane it is about, for a lane event of the main tree's stream
    /// (a lane's own stream knows its lane already).
    pub lane: Option<String>,
    pub title: String,
    /// One line or a few: why, from the event.
    pub body: String,
}

/// A start the user stopped is no failure (the daemon's `STOPPED`).
const STOPPED_PREFIX: &str = "stopped while it started";
/// A service held back because one it comes `after` failed: that one
/// notifies, not each of its dependants.
const CASCADE_PREFIX: &str = "not started: ";

#[derive(Debug, Default, Clone)]
struct Svc {
    /// `kind`, from the snapshot: a service event carries none.
    kind: String,
    /// `status.state`.
    state: String,
    /// `status.reason` and `status.exit_code`, for what the tray shows.
    reason: String,
    exit_code: Option<i64>,
    /// The candidate's `state` and `build_id`.
    candidate: Option<(String, Option<String>)>,
    /// The candidate's `reason`.
    candidate_reason: String,
    /// The main tree keeps it while lanes run (`kept_for_lanes`; older
    /// daemons mark the singletons only), from the snapshot.
    kept: bool,
}

impl Svc {
    /// It runs, starts or failed: not idle, as the dashboard's
    /// `statusBucket` counts (an exit with 0 and a stop are idle).
    fn busy(&self) -> bool {
        match self.state.as_str() {
            "healthy" | "running" | "starting" | "building" | "failed" | "unhealthy" => true,
            "exited" => self.exit_code != Some(0),
            _ => false,
        }
    }
}

/// What one event stream (the main tree's, or one lane's) showed last, per
/// service.
#[derive(Debug, Default)]
pub struct Scope {
    services: HashMap<String, Svc>,
}

impl Scope {
    /// The notices `event` gives, after the state it changed.
    pub fn apply(&mut self, event: &Value) -> Vec<Notice> {
        match event["type"].as_str() {
            Some("snapshot") => {
                self.services = event["stack"]["services"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| {
                        Some((
                            s["name"].as_str()?.to_string(),
                            Svc {
                                kind: s["kind"].as_str().unwrap_or("").to_string(),
                                state: state_of(&s["status"]),
                                reason: reason_of(&s["status"]),
                                exit_code: s["status"]["exit_code"].as_i64(),
                                candidate: candidate_of(&s["candidate"]),
                                candidate_reason: reason_of(&s["candidate"]),
                                kept: s["kept_for_lanes"]
                                    .as_bool()
                                    .or(s["singleton"].as_bool())
                                    .unwrap_or(false),
                            },
                        ))
                    })
                    .collect();
                Vec::new()
            }
            Some("service") => {
                let Some(name) = event["service"].as_str() else {
                    return Vec::new();
                };
                let svc = self.services.entry(name.to_string()).or_default();
                let before = std::mem::replace(&mut svc.state, state_of(&event["status"]));
                svc.reason = reason_of(&event["status"]);
                svc.exit_code = event["status"]["exit_code"].as_i64();
                service_notice(name, &before, &event["status"])
                    .into_iter()
                    .collect()
            }
            Some("candidate") => {
                let Some(name) = event["service"].as_str() else {
                    return Vec::new();
                };
                let svc = self.services.entry(name.to_string()).or_default();
                let now = candidate_of(&event["candidate"]);
                let before = std::mem::replace(&mut svc.candidate, now.clone());
                svc.candidate_reason = reason_of(&event["candidate"]);
                candidate_notice(name, before, now.as_ref(), &event["candidate"])
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }
}

impl Scope {
    /// What this stream shows now, for the hub's summary (ADR-0060 point 3):
    /// the services ready of all, whether one starts, and what needs
    /// attention, the same as what notifies.
    pub fn glance(&self) -> crate::summary::Glance {
        let mut g = crate::summary::Glance {
            total: self.services.len(),
            ..Default::default()
        };
        let mut names: Vec<&String> = self.services.keys().collect();
        names.sort();
        for name in names {
            let svc = &self.services[name];
            if svc.busy() {
                g.busy += 1;
                g.busy_kept += usize::from(svc.kept);
            }
            match svc.state.as_str() {
                // A job runs until it ends (#544): not ready (#575), and not
                // a start either, which a run of hours would show (#611).
                "running" if svc.kind == "job" => g.jobs += 1,
                "running" | "healthy" => g.ready += 1,
                "completed" if svc.exit_code == Some(0) => g.ready += 1,
                "building" | "starting" => g.starting = true,
                "failed"
                    if !svc.reason.starts_with(STOPPED_PREFIX)
                        && !svc.reason.starts_with(CASCADE_PREFIX) =>
                {
                    g.attention
                        .push(attention(name, "failed", &svc.reason, Level::Error));
                }
                // It runs but fails its health check, until it passes again
                // (ADR-0126 point 6): the dashboard counts it failing too.
                "unhealthy" => {
                    g.attention
                        .push(attention(name, "unhealthy", &svc.reason, Level::Error))
                }
                _ => {}
            }
            match svc.candidate.as_ref().map(|(s, _)| s.as_str()) {
                Some("held") => g.attention.push(attention(
                    name,
                    "build held for promote",
                    &svc.candidate_reason,
                    Level::Warn,
                )),
                Some("failed") => g.attention.push(attention(
                    name,
                    "build failed",
                    &svc.candidate_reason,
                    Level::Error,
                )),
                _ => {}
            }
        }
        g
    }
}

/// `<service>: <what>`, and the first line of why.
fn attention(service: &str, what: &str, reason: &str, level: Level) -> crate::summary::Item {
    crate::summary::Item {
        lane: None,
        service: Some(service.to_string()),
        text: format!("{service}: {what}"),
        detail: first_lines(reason, 1),
        level,
    }
}

fn reason_of(v: &Value) -> String {
    v["reason"].as_str().unwrap_or("").to_string()
}

fn state_of(status: &Value) -> String {
    status["state"].as_str().unwrap_or("").to_string()
}

fn candidate_of(c: &Value) -> Option<(String, Option<String>)> {
    let state = c["state"].as_str()?;
    Some((
        state.to_string(),
        c["build_id"].as_str().map(str::to_string),
    ))
}

fn service_notice(name: &str, before: &str, status: &Value) -> Option<Notice> {
    let notice = |kind, title: String, body: String| Notice {
        kind,
        service: Some(name.to_string()),
        lane: None,
        title,
        body,
    };
    match status["state"].as_str()? {
        "failed" if before != "failed" => {
            let reason = status["reason"].as_str().unwrap_or("");
            if reason.starts_with(STOPPED_PREFIX) || reason.starts_with(CASCADE_PREFIX) {
                return None;
            }
            // The build at its start: the status said `building` until now.
            if before == "building" {
                Some(notice(
                    Kind::BuildFailed,
                    format!("{name}: build failed"),
                    first_lines(reason, 3),
                ))
            } else {
                Some(notice(
                    Kind::ServiceFailed,
                    format!("{name} failed"),
                    first_lines(reason, 3),
                ))
            }
        }
        "exited" if before != "exited" && before != "stopped" && !before.is_empty() => {
            let code = status["exit_code"].as_i64().unwrap_or(0);
            Some(notice(
                Kind::ServiceFailed,
                format!("{name} exited"),
                format!("It ended by itself with code {code}; devstack starts it again."),
            ))
        }
        _ => None,
    }
}

fn candidate_notice(
    name: &str,
    before: Option<(String, Option<String>)>,
    now: Option<&(String, Option<String>)>,
    raw: &Value,
) -> Option<Notice> {
    let notice = |kind, title: String, body: String| Notice {
        kind,
        service: Some(name.to_string()),
        lane: None,
        title,
        body,
    };
    let reason = raw["reason"].as_str().unwrap_or("");
    match (before, now) {
        // Promoted: the candidate that was switching is gone.
        (Some((was, build)), None) if was == "switching" => Some(notice(
            Kind::Live,
            format!("{name}: new build is live"),
            build
                .map(|b| format!("Build {} serves now.", short(&b)))
                .unwrap_or_default(),
        )),
        (before, Some((state, _))) if state == "failed" => {
            if before.is_some_and(|(s, _)| s == "failed") {
                return None;
            }
            Some(notice(
                Kind::BuildFailed,
                format!("{name}: build failed"),
                first_lines(reason, 3),
            ))
        }
        (before, Some((state, build))) if state == "held" => {
            if before.is_some_and(|(s, b)| s == "held" && b == *build) {
                return None;
            }
            Some(notice(
                Kind::Held,
                format!("{name}: build held for promote"),
                first_lines(reason, 3),
            ))
        }
        _ => None,
    }
}

/// What the lanes showed last, from the main tree's stream: who serves the
/// main ports, and the last failed start or move of each.
#[derive(Debug, Default)]
pub struct Lanes {
    known: Option<HashMap<String, LaneSeen>>,
}

#[derive(Debug, Clone, Default)]
struct LaneSeen {
    owns_main: bool,
    failed_at: Option<u64>,
    /// `<start|move> on <node> failed`, and why, while it is so.
    failure: Option<(String, String)>,
}

impl Lanes {
    /// The lanes as read when the stream (re)connects: the baseline.
    pub fn baseline(&mut self, lanes: &Value) {
        self.known = Some(seen(lanes));
    }

    /// The notices a `lanes` event gives. Before a baseline it is one.
    pub fn apply(&mut self, lanes: &Value) -> Vec<Notice> {
        let now = seen(lanes);
        let Some(before) = self.known.replace(now.clone()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for l in lanes.as_array().into_iter().flatten() {
            let Some(name) = l["name"].as_str() else {
                continue;
            };
            let was = before.get(name).cloned().unwrap_or_default();
            let is = &now[name];
            if let Some(at) = is.failed_at
                && was.failed_at != Some(at)
            {
                let m = &l["moving"];
                out.push(Notice {
                    kind: Kind::LaneFailed,
                    service: None,
                    lane: Some(name.to_string()),
                    title: format!("Lane {name}: {}", failed_what(m)),
                    body: first_lines(m["error"].as_str().unwrap_or(""), 3),
                });
            }
            if is.owns_main != was.owns_main && before.contains_key(name) {
                out.push(Notice {
                    kind: Kind::MainPorts,
                    service: None,
                    lane: Some(name.to_string()),
                    title: if is.owns_main {
                        format!("Lane {name} serves the main ports")
                    } else {
                        format!("Lane {name} gave the main ports back")
                    },
                    body: String::new(),
                });
            }
        }
        out
    }

    /// The lanes whose start or move on a node failed and that are still
    /// so, for the hub's summary (ADR-0097).
    pub fn attention(&self) -> Vec<crate::summary::Item> {
        let mut out: Vec<_> = self
            .known
            .iter()
            .flatten()
            .filter_map(|(name, l)| {
                let (what, why) = l.failure.clone()?;
                Some(crate::summary::Item {
                    lane: Some(name.clone()),
                    service: None,
                    text: format!("lane {name}: {what}"),
                    detail: why,
                    level: Level::Error,
                })
            })
            .collect();
        out.sort_by(|a, b| a.lane.cmp(&b.lane));
        out
    }

    /// The lanes that have an API of their own now: started, on this
    /// machine or on a node.
    pub fn started(lanes: &Value) -> Vec<String> {
        lanes
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["active"].as_bool() == Some(true))
            .filter_map(|l| l["name"].as_str().map(str::to_string))
            .collect()
    }
}

fn seen(lanes: &Value) -> HashMap<String, LaneSeen> {
    lanes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| {
            Some((
                l["name"].as_str()?.to_string(),
                LaneSeen {
                    owns_main: l["owns_main"].as_bool().unwrap_or(false),
                    failed_at: l["moving"]["failed_at"].as_u64(),
                    failure: failure(&l["moving"]),
                },
            ))
        })
        .collect()
}

/// A lane's failed start or move: `<start|move> on <node> failed`, and the
/// first line of why; `None` while it has not failed.
fn failure(m: &Value) -> Option<(String, String)> {
    let error = m["error"].as_str()?;
    Some((failed_what(m), first_lines(error, 1)))
}

/// `<start|move> on <node> failed`.
fn failed_what(m: &Value) -> String {
    let what = if m["kind"] == "move" { "move" } else { "start" };
    let to = m["to"].as_str().unwrap_or("a node");
    format!("{what} on {to} failed")
}

/// At most `n` non-empty lines, each at most 200 characters.
fn first_lines(text: &str, n: usize) -> String {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(n)
        .map(|l| {
            if l.chars().count() > 200 {
                format!("{}…", l.chars().take(199).collect::<String>())
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn short(build: &str) -> &str {
    build.get(..8).unwrap_or(build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot(services: Value) -> Value {
        json!({ "type": "snapshot", "seq": 0, "stack": { "services": services } })
    }

    fn service(name: &str, status: Value) -> Value {
        json!({ "type": "service", "service": name, "status": status, "build_id": null })
    }

    fn candidate(name: &str, c: Value) -> Value {
        json!({ "type": "candidate", "service": name, "candidate": c })
    }

    fn kinds(n: &[Notice]) -> Vec<Kind> {
        n.iter().map(|n| n.kind).collect()
    }

    #[test]
    fn the_glance_counts_ready_services_and_names_what_needs_attention() {
        let mut s = Scope::default();
        s.apply(&snapshot(json!([
            { "name": "api", "status": { "state": "healthy" },
              "candidate": { "state": "held", "build_id": "b1", "reason": "schema\nmore" } },
            { "name": "job", "status": { "state": "completed", "exit_code": 0 } },
            { "name": "web", "status": { "state": "failed", "reason": "not started: api failed" } },
            { "name": "worker", "status": { "state": "starting" } }
        ])));
        let g = s.glance();
        assert_eq!((g.ready, g.total, g.starting), (2, 4, true));
        // A service held back by another's failure is not one more thing.
        assert_eq!(g.attention.len(), 1);
        assert_eq!(g.attention[0].text, "api: build held for promote");
        assert_eq!(g.attention[0].detail, "schema");
        assert_eq!(g.attention[0].level, Level::Warn);
        s.apply(&service(
            "worker",
            json!({ "state": "failed", "reason": "port taken" }),
        ));
        let g = s.glance();
        assert!(!g.starting);
        assert_eq!(g.attention[1].text, "worker: failed");
        assert_eq!(g.attention[1].service.as_deref(), Some("worker"));
        assert_eq!(g.attention[1].level, Level::Error);
    }

    /// #575: a job is `running` while it runs (#544), not a service that is
    /// ready; a long-running service's `running` is. #611: nor is it a start,
    /// which a training of hours would show for its whole run.
    #[test]
    fn a_running_job_counts_as_a_job_not_ready_nor_starting() {
        let mut s = Scope::default();
        s.apply(&snapshot(json!([
            { "name": "api", "kind": "long-running", "status": { "state": "running" } },
            { "name": "migrate", "kind": "job", "status": { "state": "starting" } }
        ])));
        assert_eq!((s.glance().starting, s.glance().jobs), (true, 0));
        // The service event carries no kind: the snapshot's stays.
        s.apply(&service("migrate", json!({ "state": "running" })));
        let g = s.glance();
        assert_eq!((g.ready, g.total, g.starting, g.jobs), (1, 2, false, 1));
        s.apply(&service(
            "migrate",
            json!({ "state": "completed", "exit_code": 0 }),
        ));
        let g = s.glance();
        assert_eq!((g.ready, g.starting, g.jobs), (2, false, 0));
    }

    /// What runs, starts or failed is busy, as the dashboard counts it; the
    /// main tree's services kept for its lanes are counted apart.
    #[test]
    fn the_glance_counts_busy_services_and_those_kept_for_lanes() {
        let mut s = Scope::default();
        s.apply(&snapshot(json!([
            { "name": "db", "status": { "state": "healthy" }, "kept_for_lanes": true },
            { "name": "cache", "status": { "state": "running" }, "singleton": true },
            { "name": "api", "status": { "state": "stopped" }, "kept_for_lanes": false },
            { "name": "seed", "status": { "state": "exited", "exit_code": 0 } },
            { "name": "web", "status": { "state": "exited", "exit_code": 1 } }
        ])));
        let g = s.glance();
        assert_eq!((g.busy, g.busy_kept), (3, 2));
    }

    /// An unhealthy service was red in the dashboard only while its tree
    /// was shown: the hub left it out of what needs attention.
    #[test]
    fn an_unhealthy_service_needs_attention_and_an_exit_does_not() {
        let mut s = Scope::default();
        s.apply(&snapshot(json!([
            { "name": "mailer", "status": { "state": "unhealthy", "reason": "GET /health returned 503\nagain" } },
            { "name": "worker", "status": { "state": "exited", "exit_code": 1 } }
        ])));
        let g = s.glance();
        assert_eq!(g.attention.len(), 1);
        assert_eq!(g.attention[0].text, "mailer: unhealthy");
        assert_eq!(g.attention[0].detail, "GET /health returned 503");
        assert_eq!(g.attention[0].level, Level::Error);
        s.apply(&service("mailer", json!({ "state": "healthy" })));
        assert!(s.glance().attention.is_empty());
    }

    #[test]
    fn what_the_snapshot_shows_is_the_baseline() {
        let mut s = Scope::default();
        let n = s.apply(&snapshot(json!([
            { "name": "api", "status": { "state": "failed", "reason": "boom" },
              "candidate": { "state": "held", "build_id": "b1", "reason": "schema" } }
        ])));
        assert!(n.is_empty());
        // The same held build again, and the same failure: nothing new.
        assert!(
            s.apply(&candidate(
                "api",
                json!({ "state": "held", "build_id": "b1" })
            ))
            .is_empty()
        );
        assert!(
            s.apply(&service(
                "api",
                json!({ "state": "failed", "reason": "boom" })
            ))
            .is_empty()
        );
    }

    #[test]
    fn a_failed_candidate_build_notifies_once() {
        let mut s = Scope::default();
        s.apply(&snapshot(
            json!([{ "name": "api", "status": { "state": "healthy" } }]),
        ));
        assert!(
            s.apply(&candidate("api", json!({ "state": "building" })))
                .is_empty()
        );
        let n = s.apply(&candidate(
            "api",
            json!({ "state": "failed", "build_id": null, "reason": "error CS1002: ; expected\n\n  at Foo.cs:3" }),
        ));
        assert_eq!(kinds(&n), [Kind::BuildFailed]);
        assert_eq!(n[0].title, "api: build failed");
        assert_eq!(n[0].body, "error CS1002: ; expected\nat Foo.cs:3");
        assert_eq!(n[0].service.as_deref(), Some("api"));
        // Still failed (the same state sent again): nothing.
        assert!(
            s.apply(&candidate(
                "api",
                json!({ "state": "failed", "reason": "x" })
            ))
            .is_empty()
        );
        // The next build fails again: a new notice (folding is the caller's).
        s.apply(&candidate("api", json!({ "state": "building" })));
        assert_eq!(
            kinds(&s.apply(&candidate("api", json!({ "state": "failed" })))),
            [Kind::BuildFailed]
        );
    }

    #[test]
    fn a_held_candidate_and_a_promotion() {
        let mut s = Scope::default();
        s.apply(&snapshot(
            json!([{ "name": "api", "status": { "state": "healthy" } }]),
        ));
        let n = s.apply(&candidate(
            "api",
            json!({ "state": "held", "build_id": "b2", "reason": "migrations changed" }),
        ));
        assert_eq!(kinds(&n), [Kind::Held]);
        assert_eq!(n[0].body, "migrations changed");
        // A newer build held instead: told again.
        assert_eq!(
            kinds(&s.apply(&candidate(
                "api",
                json!({ "state": "held", "build_id": "b3" })
            ))),
            [Kind::Held]
        );
        s.apply(&candidate(
            "api",
            json!({ "state": "switching", "build_id": "b3" }),
        ));
        let n = s.apply(&candidate("api", Value::Null));
        assert_eq!(kinds(&n), [Kind::Live]);
        assert_eq!(n[0].body, "Build b3 serves now.");
        // A candidate dropped (superseded, reverted) is not a promotion.
        s.apply(&candidate("api", json!({ "state": "building" })));
        assert!(s.apply(&candidate("api", Value::Null)).is_empty());
    }

    #[test]
    fn a_build_failing_at_start_is_a_build_failure() {
        let mut s = Scope::default();
        s.apply(&snapshot(
            json!([{ "name": "api", "status": { "state": "stopped" } }]),
        ));
        s.apply(&service(
            "api",
            json!({ "state": "building", "build_id": null }),
        ));
        let n = s.apply(&service(
            "api",
            json!({ "state": "failed", "reason": "build failed: exit 1" }),
        ));
        assert_eq!(kinds(&n), [Kind::BuildFailed]);
    }

    #[test]
    fn crashes_notify_and_stops_do_not() {
        let mut s = Scope::default();
        s.apply(&snapshot(json!([
            { "name": "api", "status": { "state": "healthy" } },
            { "name": "web", "status": { "state": "starting" } },
            { "name": "worker", "status": { "state": "running" } }
        ])));
        let n = s.apply(&service(
            "api",
            json!({ "state": "exited", "exit_code": 3 }),
        ));
        assert_eq!(kinds(&n), [Kind::ServiceFailed]);
        assert_eq!(n[0].title, "api exited");
        // Given up after its restarts: told (folded by the caller).
        s.apply(&service("api", json!({ "state": "starting" })));
        assert_eq!(
            kinds(&s.apply(&service(
                "api",
                json!({ "state": "failed", "reason": "exited by itself 5 times" })
            ))),
            [Kind::ServiceFailed]
        );
        // A start the user stopped, a dependant held back, a plain stop.
        assert!(
            s.apply(&service(
                "web",
                json!({ "state": "failed", "reason": "stopped while it started (`devstack stop`)" })
            ))
            .is_empty()
        );
        assert!(
            s.apply(&service(
                "web",
                json!({ "state": "failed", "reason": "not started: `api` failed" })
            ))
            .is_empty()
        );
        assert!(
            s.apply(&service("worker", json!({ "state": "stopped" })))
                .is_empty()
        );
        assert!(
            s.apply(&service(
                "worker",
                json!({ "state": "exited", "exit_code": 0 })
            ))
            .is_empty()
        );
    }

    #[test]
    fn a_failed_lane_needs_attention_while_it_is_so() {
        let mut l = Lanes::default();
        let lane = |error: Option<&str>| {
            json!([{ "name": "feat-x", "active": false,
                     "moving": error.map(|e| json!({ "kind": "move", "to": "big-box", "error": e, "failed_at": 1 })) }])
        };
        l.baseline(&lane(Some(
            "no lease: node full
more",
        )));
        // Unlike a notification, what had failed before counts: it still is.
        let a = l.attention();
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].text, "lane feat-x: move on big-box failed");
        assert_eq!(a[0].detail, "no lease: node full");
        assert_eq!(a[0].lane.as_deref(), Some("feat-x"));
        assert_eq!(a[0].level, Level::Error);
        l.apply(&lane(None));
        assert!(l.attention().is_empty());
    }

    #[test]
    fn lanes_failing_and_taking_the_main_ports() {
        let mut l = Lanes::default();
        let lane = |owns: bool, failed_at: Option<u64>| {
            json!([{ "name": "feat-x", "active": true, "owns_main": owns,
                     "moving": failed_at.map(|t| json!({ "kind": "start", "to": "big-box", "error": "no lease: node full", "failed_at": t })) }])
        };
        l.baseline(&lane(false, Some(1)));
        // The failure it started with is old news; the next is not.
        assert!(l.apply(&lane(false, Some(1))).is_empty());
        let n = l.apply(&lane(false, Some(2)));
        assert_eq!(kinds(&n), [Kind::LaneFailed]);
        assert_eq!(n[0].title, "Lane feat-x: start on big-box failed");
        assert_eq!(n[0].lane.as_deref(), Some("feat-x"));
        assert_eq!(kinds(&l.apply(&lane(true, Some(2)))), [Kind::MainPorts]);
        assert_eq!(
            l.apply(&lane(false, Some(2)))[0].title,
            "Lane feat-x gave the main ports back"
        );
        assert_eq!(Lanes::started(&lane(false, None)), ["feat-x"]);
    }

    #[test]
    fn without_a_baseline_the_first_lanes_event_is_one() {
        let mut l = Lanes::default();
        let v =
            json!([{ "name": "a", "owns_main": true, "moving": { "failed_at": 5, "error": "x" } }]);
        assert!(l.apply(&v).is_empty());
    }

    #[test]
    fn kinds_have_stable_keys() {
        for k in Kind::ALL {
            assert_eq!(Kind::from_key(k.key()), Some(k));
        }
        assert!(Kind::BuildFailed.default_on() && !Kind::Live.default_on());
    }
}
