//! GitHub Desktop on Linux (ADR-0046, amendment 2026-12-29): the community
//! builds are found on `PATH` or by the link they registered, and are handed
//! a folder in the two forms their versions take.
//!
//! What is found depends on the environment, so each case runs this test
//! binary again (`child`) with a `PATH` and XDG folders of its own, in which
//! the programs are scripts that write down their arguments.

#![cfg(target_os = "linux")]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const OPEN: &str = "DEVSTACK_TEST_GITHUB_DESKTOP_OPEN";
const ARGS: &str = "DEVSTACK_TEST_GITHUB_DESKTOP_ARGS";

/// Run by [`Machine::open`] in a process of its own, nothing by itself.
#[test]
fn child() {
    let (Ok(path), Some(args)) = (std::env::var(OPEN), std::env::var_os(ARGS)) else {
        return;
    };
    let Some(found) = devstack_desktop::github_desktop() else {
        return;
    };
    if path.is_empty() {
        devstack_desktop::github_desktop_start(&found).unwrap();
    } else {
        devstack_desktop::github_desktop_open(&found, &path).unwrap();
    }
    let until = Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&args).is_ok_and(|t| t.ends_with("<end>\n")) {
        assert!(Instant::now() < until, "the program did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Machine(tempfile::TempDir);

impl Machine {
    fn new() -> Self {
        let m = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir_all(m.path("bin")).unwrap();
        std::fs::create_dir_all(m.path("share/applications")).unwrap();
        m
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.0.path().join(rel)
    }

    fn script(&self, rel: &str, body: &str) -> PathBuf {
        let p = self.path(rel);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// A program that writes down its arguments.
    fn program(&self, rel: &str) -> PathBuf {
        self.script(
            rel,
            &format!("{{ [ $# = 0 ] || printf '%s\\n' \"$@\"; echo '<end>'; }} > \"${ARGS}\""),
        )
    }

    /// The program that opens `x-github-client` links, by its launcher.
    fn handler(&self, name: &str, exec: &str) {
        self.script(
            "bin/xdg-mime",
            "[ \"$3\" = x-scheme-handler/x-github-client ] && echo client.desktop",
        );
        std::fs::write(
            self.path("share/applications/client.desktop"),
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nName[de]=Etwas\nExec={exec}\n\
                 [Desktop Action new]\nName=New window\nExec=/nowhere/else\n"
            ),
        )
        .unwrap();
    }

    /// The arguments GitHub Desktop was started with for `folder` (empty:
    /// started without one); `None` when it was not found.
    fn open(&self, folder: &str) -> Option<Vec<String>> {
        let args = self.path("args");
        let _ = std::fs::remove_file(&args);
        let out = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child", "--nocapture"])
            .env("PATH", self.path("bin"))
            .env("HOME", self.path("home"))
            .env("XDG_DATA_HOME", self.path("home/share"))
            .env("XDG_DATA_DIRS", self.path("share"))
            .env(OPEN, folder)
            .env(ARGS, &args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = std::fs::read_to_string(&args).ok()?;
        Some(
            text.strip_suffix("<end>\n")
                .unwrap()
                .lines()
                .map(String::from)
                .collect(),
        )
    }
}

fn words(w: &[&str]) -> Option<Vec<String>> {
    Some(w.iter().map(|s| s.to_string()).collect())
}

fn quoted(p: &Path) -> String {
    format!("\"{}\"", p.display())
}

/// Builds from upstream's code read `--cli-open`, the older port only the
/// link; the scheme in capitals keeps the former from taking the link, which
/// they do not know, instead of the switch.
#[test]
fn a_build_on_path_gets_the_folder_in_both_forms() {
    let m = Machine::new();
    m.program("bin/github-desktop");
    assert_eq!(
        m.open("/home/me/my app#1"),
        words(&[
            "--cli-open=/home/me/my app#1",
            "X-GITHUB-CLIENT://openLocalRepo/%2Fhome%2Fme%2Fmy%20app%231?",
        ])
    );
    assert_eq!(m.open(""), words(&[]));
}

#[test]
fn an_appimage_is_found_by_its_registered_link() {
    let m = Machine::new();
    let app = m.program("GitHub Desktop.AppImage");
    m.handler(
        "GitHub Desktop (3.4.13-linux1)",
        &format!("{} --no-sandbox %U", quoted(&app)),
    );
    assert_eq!(
        m.open("/src/app"),
        words(&[
            "--no-sandbox",
            "--cli-open=/src/app",
            "X-GITHUB-CLIENT://openLocalRepo/%2Fsrc%2Fapp?",
        ])
    );
    assert_eq!(m.open(""), words(&["--no-sandbox"]));
}

/// Its launcher runs `flatpak`, and wraps the link in the marks of
/// `--file-forwarding`.
#[test]
fn a_flatpak_is_found_by_its_registered_link() {
    let m = Machine::new();
    m.program("bin/flatpak");
    m.handler(
        "GitHub Desktop",
        "flatpak run --command=github-desktop --file-forwarding io.github.shiftkey.Desktop @@u %U @@",
    );
    assert_eq!(
        m.open("/src/app"),
        words(&[
            "run",
            "--command=github-desktop",
            "--file-forwarding",
            "io.github.shiftkey.Desktop",
            "--cli-open=/src/app",
            "X-GITHUB-CLIENT://openLocalRepo/%2Fsrc%2Fapp?",
        ])
    );
}

/// Forks register GitHub Desktop's link too; they are not offered under its
/// name.
#[test]
fn another_program_with_the_link_is_not_github_desktop() {
    for name in ["Desktop Plus", "GitHub Desktop Plus"] {
        let m = Machine::new();
        let app = m.program("bin/desktop-plus");
        m.handler(name, &format!("{} %U", quoted(&app)));
        assert_eq!(m.open("/src/app"), None, "{name}");
    }
}

#[test]
fn nothing_installed_or_a_launcher_left_behind_is_not_found() {
    let m = Machine::new();
    assert_eq!(m.open("/src/app"), None);
    m.handler("GitHub Desktop", "/gone/GitHubDesktop.AppImage %U");
    assert_eq!(m.open("/src/app"), None);
}
