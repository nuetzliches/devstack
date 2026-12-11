//! The Compose projects this repository's lanes have on this machine: a
//! ledger in the daemon's state directory (`lane-projects.json`), so that
//! what a gone lane leaves can be found and removed. `docker compose ls`
//! lists no project whose containers are gone, and `lane stop` removes the
//! containers and keeps the volumes: a stopped lane whose worktree went is
//! invisible to it.
//!
//! An entry is written for every lane the daemon knows, and when a lane
//! starts a Compose group; it leaves only once removing its project
//! succeeded. A removal that fails (Docker not running when a gone lane is
//! forgotten) stays, and the next daemon start and `devstack lane prune`
//! try it again. Read and written under a file lock: `lane prune` without a
//! daemon (the CLI) and the daemon may both write it.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const FILE: &str = "lane-projects.json";
const LOCK: &str = "lane-projects.lock";

/// A Compose project of a lane, and what removing it needs besides its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub lane: String,
    pub group: String,
    pub project: String,
    /// The lane's own external networks of the group (`<name>-<lane>`).
    #[serde(default)]
    pub networks: Vec<String>,
}

/// The ledger's file in the daemon's state directory `root`.
pub fn file(root: &Path) -> PathBuf {
    root.join(FILE)
}

/// The entries of the main tree's Compose groups for lane `lane`: the
/// projects and networks a lane of that name gets (ADR-0030).
pub fn entries_for(stack: &devstack_config::Stack, lane: &str) -> Vec<Entry> {
    stack
        .compose
        .iter()
        .map(|(g, cfg)| Entry {
            lane: lane.to_string(),
            group: g.clone(),
            project: devstack_env::lane_project(&cfg.project, lane),
            networks: cfg.networks.iter().map(|n| format!("{n}-{lane}")).collect(),
        })
        .collect()
}

/// Every entry; none when there is no ledger. `Err` when it cannot be read:
/// then nobody can say what it held.
pub fn list(root: &Path) -> Result<Vec<Entry>, String> {
    let _lock = lock(root)?;
    read(root)
}

/// Add the entries whose project the ledger does not have yet.
pub fn note(root: &Path, entries: impl IntoIterator<Item = Entry>) {
    let r = change(root, |all| {
        let mut changed = false;
        for e in entries {
            if !all.iter().any(|a| a.project == e.project) {
                all.push(e);
                changed = true;
            }
        }
        changed
    });
    if let Err(e) = r {
        crate::diag::warn("lane_projects_not_saved", serde_json::json!({ "error": e }));
    }
}

/// Take the entries of `projects` out: they are removed.
pub fn forget(root: &Path, projects: &BTreeSet<String>) {
    if projects.is_empty() {
        return;
    }
    let r = change(root, |all| {
        let before = all.len();
        all.retain(|a| !projects.contains(&a.project));
        all.len() != before
    });
    if let Err(e) = r {
        crate::diag::warn("lane_projects_not_saved", serde_json::json!({ "error": e }));
    }
}

/// Remove `e`'s project from Docker (containers, volumes, networks); done,
/// its entry leaves the ledger. `dir` is where Compose runs.
pub fn remove(root: &Path, dir: &Path, e: &Entry) -> Result<(), String> {
    let group = devstack_compose::Group {
        name: e.group.clone(),
        project: e.project.clone(),
        files: Vec::new(),
        env_files: Vec::new(),
        networks: e.networks.clone(),
        services: Vec::new(),
        dir: dir.to_path_buf(),
        // No files: nothing for `DEVSTACK_PORT_*` or `DEVSTACK_LANE*` to fill in.
        env: Default::default(),
    };
    devstack_compose::Docker::default()
        .remove(&group)
        .map_err(|e| e.to_string())?;
    forget(root, &BTreeSet::from([e.project.clone()]));
    Ok(())
}

/// The names of the volumes Compose made for `project`, by its label; none
/// when Docker does not answer.
pub fn volumes(project: &str) -> Vec<String> {
    std::process::Command::new("docker")
        .args(["volume", "ls", "-q", "--filter"])
        .arg(format!("label=com.docker.compose.project={project}"))
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn lock(root: &Path) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
    let path = root.join(LOCK);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    file.lock()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file)
}

fn read(root: &Path) -> Result<Vec<Entry>, String> {
    let path = file(root);
    match std::fs::read(&path) {
        Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Read, let `f` change, and write whole (a temporary file renamed into
/// place) when `f` says it changed something; under the lock throughout.
fn change(root: &Path, f: impl FnOnce(&mut Vec<Entry>) -> bool) -> Result<(), String> {
    let _lock = lock(root)?;
    let mut all = read(root)?;
    if !f(&mut all) {
        return Ok(());
    }
    let text = serde_json::to_vec_pretty(&all).map_err(|e| e.to_string())?;
    let tmp = root.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, file(root)))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(lane: &str, project: &str) -> Entry {
        Entry {
            lane: lane.into(),
            group: "app".into(),
            project: project.into(),
            networks: vec![format!("net-{lane}")],
        }
    }

    #[test]
    fn an_entry_is_noted_once_and_leaves_when_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(list(root).unwrap(), Vec::new(), "no ledger: no entries");
        note(root, [e("fix", "shop-fix"), e("feat", "shop-feat")]);
        note(root, [e("fix", "shop-fix")]);
        assert_eq!(list(root).unwrap().len(), 2);
        forget(root, &BTreeSet::from(["shop-fix".to_string()]));
        assert_eq!(list(root).unwrap(), vec![e("feat", "shop-feat")]);
    }

    #[test]
    fn an_unreadable_ledger_is_said_not_taken_for_empty() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(file(dir.path()), "not json").unwrap();
        assert!(list(dir.path()).is_err());
        // Nor is it overwritten by a note: what it held stays to be read.
        note(dir.path(), [e("fix", "shop-fix")]);
        assert_eq!(
            std::fs::read_to_string(file(dir.path())).unwrap(),
            "not json"
        );
    }

    #[test]
    fn a_lanes_entries_are_its_groups_projects_and_networks() {
        let stack = devstack_config::from_str(
            r#"version = 1
[stack]
name = "shop"
[compose.app]
files = ["compose.yml"]
project = "shop-dev"
networks = ["backend"]
services = ["db"]
"#,
            Path::new("devstack.toml"),
        )
        .unwrap();
        assert_eq!(
            entries_for(&stack, "fix"),
            vec![Entry {
                lane: "fix".into(),
                group: "app".into(),
                project: "shop-dev-fix".into(),
                networks: vec!["backend-fix".into()],
            }]
        );
    }
}
