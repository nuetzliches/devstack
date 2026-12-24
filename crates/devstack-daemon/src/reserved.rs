//! The TCP port ranges Windows reserves (Hyper-V, WSL and Docker Desktop
//! take them, and they can change when Windows restarts). Nothing listens
//! in such a range, yet nobody can open a port of it: Docker then runs a
//! container without its published port. A new lane gets no number that
//! moves a port into one ([`crate::lanes`]), and `up` of a lane says so
//! before anything starts ([`crate::supervisor::Supervisor::reserved_check`]).
//!
//! Windows only: elsewhere there are no such ranges, and [`Reserved::now`]
//! is empty.

use devstack_config::Stack;
use std::collections::BTreeMap;

/// The reserved ranges, first and last port each.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reserved(Vec<(u16, u16)>);

impl Reserved {
    pub fn new(ranges: impl IntoIterator<Item = (u16, u16)>) -> Self {
        Self(ranges.into_iter().collect())
    }

    /// The ranges as they are now. Empty when `netsh` does not say: a start
    /// is not refused on a guess.
    pub fn now() -> Self {
        if !cfg!(windows) {
            return Self::default();
        }
        let mut c = std::process::Command::new("netsh");
        c.args([
            "interface",
            "ipv4",
            "show",
            "excludedportrange",
            "protocol=tcp",
        ]);
        devstack_compose::no_window(&mut c);
        match devstack_compose::output_within(c, std::time::Duration::from_secs(5)) {
            Ok(Some(out)) => Self::parse(&String::from_utf8_lossy(&out.stdout)),
            r => {
                crate::diag::warn(
                    "reserved_ports_unknown",
                    serde_json::json!({ "error": r.err().map(|e| e.to_string()) }),
                );
                Self::default()
            }
        }
    }

    /// The table `netsh` prints: rows of two numbers; everything else is
    /// text in the system's language. A row marked `*` is an administered
    /// exclusion: it only keeps Windows from handing the ports out, a
    /// program that names one can open it.
    fn parse(text: &str) -> Self {
        Self(
            text.lines()
                .filter_map(|l| {
                    let mut f = l.split_whitespace();
                    let (a, b) = (f.next()?.parse().ok()?, f.next()?.parse().ok()?);
                    f.next().is_none().then_some((a, b))
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The reserved range `port` is in.
    pub fn range_of(&self, port: u16) -> Option<(u16, u16)> {
        self.0
            .iter()
            .copied()
            .find(|(a, b)| (*a..=*b).contains(&port))
    }

    pub fn contains(&self, port: u16) -> bool {
        self.range_of(port).is_some()
    }
}

/// A TCP port a lane opens on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanePort {
    /// A service, or a container as `<group>.<service>`.
    pub holder: String,
    pub port: u16,
    /// `up` opens it (not a service started by hand only).
    pub at_up: bool,
}

/// The TCP ports lane `lane` opens here: its services' and those its own
/// containers publish, read from its worktree `repo` as it stands now (its
/// `.env` may name other ports than the main tree's). `moved`: what the
/// services' ports in `stack` are still to be moved by; `offset`: the same
/// for the Compose files' ports. A group whose files cannot be read is left
/// out: its start says why.
pub fn lane_ports(
    docker: &devstack_compose::Docker,
    stack: &Stack,
    repo: &std::path::Path,
    lane: &str,
    moved: u16,
    offset: u16,
) -> Vec<LanePort> {
    let mut out: Vec<LanePort> = stack
        .services
        .iter()
        .filter(|(_, s)| crate::supervisor::on_this_platform(s) && !s.singleton())
        .filter_map(|(name, s)| {
            Some(LanePort {
                holder: name.clone(),
                port: s.port?.checked_add(moved)?,
                at_up: s.autostart,
            })
        })
        .collect();
    for (name, cfg) in &stack.compose {
        let mut g = devstack_compose::Group::from_config(name, cfg, repo);
        g.env = devstack_config::model::native_variables(
            &stack.services,
            moved,
            devstack_config::model::LOCAL_SERVICES_HOST,
        );
        g.env.extend(cfg.variables(lane, offset, &cfg.shared));
        match docker.config(&g) {
            Ok(model) => out.extend(published(stack, &g, &cfg.shared, &model, offset)),
            Err(e) => crate::diag::warn(
                "lane_ports_unknown",
                serde_json::json!({ "lane": lane, "group": name, "error": e.to_string() }),
            ),
        }
    }
    out
}

/// The TCP host ports `model`, the files of group `g`, publishes for the
/// containers a lane starts (not the `shared` ones, which are the main
/// tree's), moved by `offset`.
fn published(
    stack: &Stack,
    g: &devstack_compose::Group,
    shared: &[String],
    model: &devstack_compose::Model,
    offset: u16,
) -> Vec<LanePort> {
    let tcp = |p: &&devstack_compose::PortModel| {
        p.protocol
            .as_deref()
            .is_none_or(|p| p.eq_ignore_ascii_case("tcp"))
    };
    let mut out = Vec::new();
    for (service, s) in &model.services {
        if !g.starts(service) || shared.contains(service) || stack.skips(&g.name, service) {
            continue;
        }
        for text in s
            .ports
            .iter()
            .filter(tcp)
            .filter_map(|p| p.published.as_deref())
        {
            // `5432`, or a range `8000-8010`.
            let (a, b) = text.split_once('-').unwrap_or((text, text));
            let (Ok(a), Ok(b)) = (a.trim().parse::<u16>(), b.trim().parse::<u16>()) else {
                continue;
            };
            // 0: Docker picks a port.
            out.extend((a..=b).filter(|p| *p != 0).filter_map(|p| {
                Some(LanePort {
                    holder: format!("{}.{service}", g.name),
                    port: p.checked_add(offset)?,
                    at_up: true,
                })
            }));
        }
    }
    out
}

/// Why lane `lane` cannot start: those of its `ports` that `up` opens and
/// that are `reserved`, each with its holder and the range. Not one that
/// `listens`: whoever has it opened it before the range was reserved (the
/// lane itself, running).
pub fn refusal(
    lane: &str,
    ports: &[LanePort],
    reserved: &Reserved,
    listens: impl Fn(u16) -> bool,
) -> Result<(), String> {
    // By holder and range: a published port range is one entry.
    let mut hits: BTreeMap<(&str, (u16, u16)), Vec<u16>> = BTreeMap::new();
    for p in ports.iter().filter(|p| p.at_up) {
        if let Some(range) = reserved.range_of(p.port)
            && !listens(p.port)
        {
            hits.entry((&p.holder, range)).or_default().push(p.port);
        }
    }
    if hits.is_empty() {
        return Ok(());
    }
    let hits: Vec<String> = hits
        .into_iter()
        .map(|((holder, (a, b)), ports)| {
            let ports: Vec<String> = ports.iter().map(u16::to_string).collect();
            format!("`{holder}` port {} (reserved: {a}-{b})", ports.join(", "))
        })
        .collect();
    Err(format!(
        "lane `{lane}` was not started: Windows reserves ports it needs, so nothing can open them: {}. Give each another base port in this worktree (a container's in the `.env` its Compose files read, a service's as `port` in the stack file), then `devstack down` and `devstack up`. The ranges can change when Windows restarts; `netsh interface ipv4 show excludedportrange protocol=tcp` lists them.",
        hits.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_is_read_in_any_language_without_administered_ranges() {
        let text = "\r\nPortausschlussbereiche für das Protokoll \"tcp\"\r\n\r\nStartport      Endport      \r\n----------    --------      \r\n      5357        5357      \r\n      6274        6373      \r\n     50000       50059     *\r\n\r\n* - Verwaltete Portausschlüsse.\r\n";
        let r = Reserved::parse(text);
        assert_eq!(r, Reserved::new([(5357, 5357), (6274, 6373)]));
        assert_eq!(r.range_of(6274), Some((6274, 6373)));
        assert_eq!(r.range_of(6373), Some((6274, 6373)));
        assert!(!r.contains(6374));
        // Windows opens a port of it for whoever names it.
        assert!(!r.contains(50010));
        assert!(Reserved::parse("").is_empty());
    }

    #[test]
    fn a_lanes_containers_publish_their_own_ports_moved() {
        let stack = devstack_config::from_str(
            "version = 1\n[stack]\nname = \"t\"\n[compose.infra]\nproject = \"t\"\nfiles = [\"c.yml\"]\nservices = [\"db\", \"cache\", \"media\"]\nshared = [\"cache\"]\n",
            std::path::Path::new("t"),
        )
        .unwrap();
        let model = devstack_compose::parse_config(
            r#"{"services": {
                "db": {"ports": [{"target": 5432, "published": "5450", "protocol": "tcp"},
                                 {"target": 9, "protocol": "tcp"}]},
                "cache": {"ports": [{"target": 6379, "published": "6379"}]},
                "media": {"ports": [{"target": 7000, "published": "7000", "protocol": "udp"},
                                    {"target": 7001, "published": "7001-7002"}]},
                "other": {"ports": [{"target": 1, "published": "8000"}]}
            }}"#,
        )
        .unwrap();
        let cfg = &stack.compose["infra"];
        let g = devstack_compose::Group::from_config("infra", cfg, std::path::Path::new("."));
        let got: Vec<(String, u16)> = published(&stack, &g, &cfg.shared, &model, 900)
            .into_iter()
            .map(|p| (p.holder, p.port))
            .collect();
        assert_eq!(
            got,
            [
                ("infra.db".to_string(), 6350),
                ("infra.media".to_string(), 7901),
                ("infra.media".to_string(), 7902)
            ]
        );
    }

    #[test]
    fn a_reserved_port_is_refused_with_its_holder_and_range() {
        let port = |holder: &str, port, at_up| LanePort {
            holder: holder.into(),
            port,
            at_up,
        };
        let ports = [
            port("web", 5100, true),
            port("infra.db", 6350, true),
            port("tool", 6300, false),
        ];
        let reserved = Reserved::new([(6274, 6373)]);
        let e = refusal("wt", &ports, &reserved, |_| false).unwrap_err();
        assert!(
            e.contains("lane `wt`") && e.contains("`infra.db` port 6350 (reserved: 6274-6373)"),
            "{e}"
        );
        // Not what `up` does not open, nor what is free.
        assert!(!e.contains("tool") && !e.contains("web"), "{e}");
        // The lane runs: it opened the port before the range came.
        assert_eq!(refusal("wt", &ports, &reserved, |p| p == 6350), Ok(()));
        assert_eq!(
            refusal("wt", &ports, &Reserved::new([(6374, 6400)]), |_| false),
            Ok(())
        );
    }
}
