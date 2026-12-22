//! Snapshot, build id, build, publish, cancel and prune against a small git repository.

use devstack_build::{Builder, Layout, Outcome, Snapshot, build_id};
use devstack_config::model::Service;
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

fn git(dir: &Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    fs::create_dir_all(d.path().join("src/feature")).unwrap();
    fs::write(d.path().join("src/a.txt"), "a").unwrap();
    fs::write(d.path().join("src/feature/b.txt"), "b").unwrap();
    fs::write(d.path().join("docs.md"), "docs").unwrap();
    fs::write(d.path().join(".gitignore"), "ignored/\n").unwrap();
    fs::create_dir_all(d.path().join("ignored")).unwrap();
    fs::write(d.path().join("ignored/x"), "x").unwrap();
    git(d.path(), &["add", "src/a.txt"]); // tracked and untracked files both count
    d
}

fn service(toml: &str) -> Service {
    let text = format!("version = 1\n[stack]\nname = \"t\"\n[services.s]\n{toml}");
    devstack_config::from_str(&text, Path::new("t"))
        .unwrap()
        .services
        .remove("s")
        .unwrap()
}

/// Builds run again and again in the same snapshot, so the command must be
/// repeatable (as `dotnet build` and `ng build` are).
#[cfg(windows)]
const OK_BUILD: &str = "build = \"if not exist out mkdir out && git --version > out/version.txt\"
output = \"out\"
run = \"x\"
";
#[cfg(not(windows))]
const OK_BUILD: &str = "build = \"mkdir -p out && git --version > out/version.txt\"
output = \"out\"
run = \"x\"
";

#[test]
fn snapshot_copies_changes_only_and_stamps_them() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    let s1 = snap.sync().unwrap();
    assert_eq!(
        (s1.files, s1.copied, s1.removed),
        (4, 4, 0),
        "a, b, docs.md, .gitignore; not ignored/"
    );
    assert!(!snap.dir.join("ignored/x").exists());

    assert_eq!(snap.sync().unwrap().copied, 0, "no-op sync copies nothing");

    // A restored file keeps an old mtime; its copy must still be newer than any output.
    let old = SystemTime::now() - Duration::from_secs(3600);
    fs::write(r.path().join("src/a.txt"), "a2").unwrap();
    fs::File::options()
        .write(true)
        .open(r.path().join("src/a.txt"))
        .unwrap()
        .set_modified(old)
        .unwrap();
    fs::remove_file(r.path().join("docs.md")).unwrap();
    let before = SystemTime::now() - Duration::from_secs(5);
    let s3 = snap.sync().unwrap();
    assert_eq!((s3.copied, s3.removed), (1, 1));
    assert_eq!(
        fs::read_to_string(snap.dir.join("src/a.txt")).unwrap(),
        "a2"
    );
    assert!(
        fs::metadata(snap.dir.join("src/a.txt"))
            .unwrap()
            .modified()
            .unwrap()
            > before
    );
    assert!(!snap.dir.join("docs.md").exists());

    // The manifest survives a reopen: nothing to copy.
    let mut again = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    assert_eq!(again.sync().unwrap().copied, 0);
}

#[test]
fn build_id_follows_watched_inputs_and_the_build_definition() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    snap.sync().unwrap();
    let watched = service(&format!("{OK_BUILD}watch = [\"src/**\"]\n"));
    let id1 = build_id(&snap.manifest, &watched).unwrap();

    fs::write(r.path().join("docs.md"), "changed docs").unwrap();
    snap.sync().unwrap();
    assert_eq!(
        build_id(&snap.manifest, &watched).unwrap(),
        id1,
        "unwatched change keeps the id"
    );

    fs::write(r.path().join("src/feature/b.txt"), "b2").unwrap();
    snap.sync().unwrap();
    let id2 = build_id(&snap.manifest, &watched).unwrap();
    assert_ne!(id2, id1, "watched change gives a new id");

    let other_cmd = service(&format!(
        "{}watch = [\"src/**\"]\n",
        OK_BUILD.replace("version.txt", "v.txt")
    ));
    assert_ne!(
        build_id(&snap.manifest, &other_cmd).unwrap(),
        id2,
        "a changed build command gives a new id"
    );
}

/// #13: build files above the watched files are inputs (MSBuild's
/// `Directory.Build.targets` at the root); build files beside other projects
/// are not.
#[test]
fn build_files_above_the_watched_ones_count() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    fs::create_dir_all(r.path().join("web")).unwrap();
    fs::write(r.path().join("Directory.Build.targets"), "<Project />").unwrap();
    fs::write(r.path().join("web/package.json"), "{}").unwrap();
    snap.sync().unwrap();
    let watched = service(&format!(
        "{OK_BUILD}watch = [\"src/feature/**\"]
"
    ));
    let id1 = build_id(&snap.manifest, &watched).unwrap();

    fs::write(
        r.path().join("Directory.Build.targets"),
        "<Project><Target Name=\"X\" /></Project>",
    )
    .unwrap();
    snap.sync().unwrap();
    let id2 = build_id(&snap.manifest, &watched).unwrap();
    assert_ne!(id2, id1, "a build file at the root is an input");

    fs::write(r.path().join("web/package.json"), "{\"name\":\"web\"}").unwrap();
    snap.sync().unwrap();
    assert_eq!(
        build_id(&snap.manifest, &watched).unwrap(),
        id2,
        "a build file beside another project is not"
    );
    assert!(devstack_build::is_build_file("x/NuGet.Config"));
    assert!(!devstack_build::is_build_file("src/Program.cs"));
}

#[test]
fn build_publish_failure_cancel_and_prune() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();

    // Success: published, complete, with metadata.
    let ok = service(OK_BUILD);
    let mut run = builder.start("main", &snap, "s", &ok).unwrap();
    let out = builder.wait(&mut run).unwrap();
    let Outcome::Published { id, dir, .. } = out else {
        panic!("{out:?}")
    };
    assert!(
        fs::read_to_string(dir.join("version.txt"))
            .unwrap()
            .contains("git version")
    );
    assert_eq!(builder.artifact("s", &id).unwrap().lane, "main");

    // A directory without metadata under the id (a prune that stopped
    // halfway) is no artifact: the next build publishes it afresh.
    fs::remove_file(dir.join(devstack_build::META_FILE)).unwrap();
    fs::remove_file(dir.join("version.txt")).unwrap();
    let mut run = builder.start("main", &snap, "s", &ok).unwrap();
    assert!(matches!(
        builder.wait(&mut run).unwrap(),
        Outcome::Published { .. }
    ));
    assert!(dir.join("version.txt").is_file(), "republished complete");
    assert!(builder.artifact("s", &id).is_some());

    // Inputs that changed while it built: nothing is published under the
    // id, and an artifact of that id that exists stays as it is.
    let other = service(&OK_BUILD.replace("version.txt", "stale.txt"));
    let mut run = builder.start("main", &snap, "st", &other).unwrap();
    let out = loop {
        if let Some(o) = builder.poll_checked(&mut run, &|| false).unwrap() {
            break o;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(matches!(out, Outcome::Stale { .. }), "{out:?}");
    assert!(builder.artifact("st", &run.id).is_none());
    assert!(
        fs::read_dir(layout.artifacts("st"))
            .map(|mut d| d.next().is_none())
            .unwrap_or(true),
        "no temporary directory left"
    );
    let mut run = builder.start("main", &snap, "s", &ok).unwrap();
    let out = loop {
        if let Some(o) = builder.poll_checked(&mut run, &|| false).unwrap() {
            break o;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(matches!(out, Outcome::Stale { .. }), "{out:?}");
    assert!(
        builder.artifact("s", &id).is_some(),
        "the existing one stays"
    );

    // Failure: nothing published, no temporary directory left.
    let failing = service("build = \"exit 4\"\noutput = \"out\"\nrun = \"x\"\n");
    let mut run = builder.start("main", &snap, "f", &failing).unwrap();
    assert!(matches!(
        builder.wait(&mut run).unwrap(),
        Outcome::Failed { exit_code: 4, .. }
    ));
    assert!(
        !layout.artifacts("f").exists()
            || fs::read_dir(layout.artifacts("f"))
                .unwrap()
                .next()
                .is_none()
    );

    // Cancel: superseded build publishes nothing.
    let slow_cmd = if cfg!(windows) {
        "ping -n 30 127.0.0.1 > nul && mkdir out"
    } else {
        "sleep 30 && mkdir out"
    };
    let slow = service(&format!(
        "build = \"{slow_cmd}\"\noutput = \"out\"\nrun = \"x\"\n"
    ));
    let mut run = builder.start("main", &snap, "c", &slow).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(matches!(
        builder.cancel(&mut run),
        Outcome::Cancelled { .. }
    ));
    assert!(!layout.artifact("c", &run.id).exists());

    // Prune keeps the newest and the pinned.
    for n in 0..3 {
        let svc = service(&OK_BUILD.replace("version.txt", &format!("v{n}.txt")));
        let mut run = builder.start("main", &snap, "p", &svc).unwrap();
        assert!(matches!(
            builder.wait(&mut run).unwrap(),
            Outcome::Published { .. }
        ));
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut ids: Vec<String> = fs::read_dir(layout.artifacts("p"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    ids.sort_by_key(|id| builder.artifact("p", id).unwrap().created);
    let oldest = ids[0].clone();
    let removed = builder.prune("p", 1, &[&oldest]);
    assert_eq!(removed.len(), 1, "3 artifacts, keep 1 newest + 1 pinned");
    assert!(layout.artifact("p", &oldest).exists());
    // Leftovers of an unfinished prune go with the next one.
    let trash = layout.artifacts("p").join(".trash-old");
    fs::create_dir_all(trash.join("x")).unwrap();
    builder.prune("p", 1, &[&oldest]);
    assert!(!trash.exists());
}

/// #523: a build killed while it wrote a file leaves it half written in the
/// snapshot, and an incremental build after it keeps what is there. The next
/// build of the service after a kill writes it again.
#[test]
fn a_killed_builds_half_written_files_are_written_again() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();
    // Incremental, as a build tool is: a file that is there is not written
    // again. The slow one is killed between creating the file and filling it.
    let (slow, fast) = if cfg!(windows) {
        (
            // `if` takes the rest of its line: each in parentheses.
            "mkdir out 2> nul & (if not exist gen.cfg (type nul > gen.cfg && ping -n 30 127.0.0.1 > nul && echo cfg> gen.cfg)) & copy /y gen.cfg out > nul",
            "mkdir out 2> nul & (if not exist gen.cfg (echo cfg> gen.cfg)) & copy /y gen.cfg out > nul",
        )
    } else {
        (
            // Subshells: `{` starts a placeholder in a build line.
            "mkdir -p out && ( [ -e gen.cfg ] || ( : > gen.cfg && sleep 30 && echo cfg > gen.cfg ) ) && cp gen.cfg out/",
            "mkdir -p out && ( [ -e gen.cfg ] || echo cfg > gen.cfg ) && cp gen.cfg out/",
        )
    };
    let svc = |cmd: &str| service(&format!("build = '{cmd}'\noutput = \"out\"\nrun = \"x\"\n"));
    // What an earlier build wrote stays: the next one is incremental still.
    let earlier = snap.dir.join("earlier.cache");
    fs::write(&earlier, "kept").unwrap();
    fs::File::options()
        .write(true)
        .open(&earlier)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(600))
        .unwrap();
    let mut run = builder.start("main", &snap, "g", &svc(slow)).unwrap();
    let gen_cfg = snap.dir.join("gen.cfg");
    let t = std::time::Instant::now();
    while !gen_cfg.exists() {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the build never began"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    builder.cancel(&mut run);
    assert_eq!(
        fs::metadata(&gen_cfg).unwrap().len(),
        0,
        "left half written"
    );

    let mut run = builder.start("main", &snap, "g", &svc(fast)).unwrap();
    let Outcome::Published { dir, .. } = builder.wait(&mut run).unwrap() else {
        panic!("not published")
    };
    assert_eq!(
        fs::read_to_string(dir.join("gen.cfg")).unwrap().trim(),
        "cfg"
    );
    assert_eq!(run.swept, 1, "the one file the killed build wrote");
    assert!(
        snap.dir.join("src/a.txt").is_file(),
        "the repository's files stay"
    );
    assert!(earlier.is_file(), "an earlier build's output stays");
    assert!(
        !snap.dir.join("killed").exists() && !layout.lane("main").join("killed/g.json").exists(),
        "the mark goes with the build after the kill"
    );
}

/// An incremental build as a compiler is one: `out/a.txt` is built from
/// `src/a.txt` only when it is not newer than the source. It reads the source
/// first (into `in.tmp`), works a while, then writes the output: a source
/// synced meanwhile is older than the output it did not go into.
#[cfg(windows)]
// `xcopy /d /l` lists the source only when it is newer than `out\a.txt` (or
// that is missing); it exits 0 either way, so the listing decides.
const MTIME_INCREMENTAL: &str = r"mkdir out 2> nul & (xcopy /d /l /y src\a.txt out\ | findstr /c:a.txt > nul && type src\a.txt > in.tmp && ping -n 4 127.0.0.1 > nul && type in.tmp > out\a.txt) & (call )";
#[cfg(not(windows))]
const MTIME_INCREMENTAL: &str = "mkdir -p out && ( [ out/a.txt -nt src/a.txt ] || ( cp src/a.txt in.tmp && sleep 3 && cp in.tmp out/a.txt ) )";

fn incremental_service() -> Service {
    service(&format!(
        "build = '{MTIME_INCREMENTAL}'\noutput = \"out\"\nrun = \"x\"\nwatch = [\"src/**\"]\n"
    ))
}

/// Starts a build of `svc` as service `s`; while it runs (after it read its
/// source), `during` runs and `src/a.txt` becomes `v2` and is synced: the
/// build is discarded.
fn discarded_build(
    builder: &Builder,
    snap: &mut Snapshot,
    r: &Path,
    svc: &Service,
    during: impl FnOnce(&Snapshot),
) {
    let id0 = build_id(&snap.manifest, svc).unwrap();
    let mut run = builder.start("main", snap, "s", svc).unwrap();
    let read = snap.dir.join("in.tmp");
    let t = std::time::Instant::now();
    while !read.exists() {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the build never began"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    during(snap);
    fs::write(r.join("src/a.txt"), "v2").unwrap();
    assert_eq!(snap.sync().unwrap().copied, 1);
    let now = build_id(&snap.manifest, svc).unwrap();
    assert_ne!(now, id0);
    let out = loop {
        if let Some(o) = builder.poll_checked(&mut run, &|| now == id0).unwrap() {
            break o;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(matches!(out, Outcome::Stale { .. }), "{out:?}");
    assert!(builder.artifact("s", &id0).is_none());
}

/// #736: a source synced while a build runs makes it stale; the stale build
/// still writes its outputs, newer than the source it did not see. The build
/// after it must not take them as up to date: its artifact holds the change.
#[test]
fn a_discarded_builds_outputs_are_written_again() {
    let r = repo();
    fs::write(r.path().join("src/a.txt"), "v1").unwrap();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();
    let svc = incremental_service();
    discarded_build(&builder, &mut snap, r.path(), &svc, |_| {});

    assert_eq!(snap.sync().unwrap().copied, 0, "nothing new to copy");
    let id1 = build_id(&snap.manifest, &svc).unwrap();
    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    let out = builder.wait(&mut run).unwrap();
    let Outcome::Published { id, dir, .. } = out else {
        panic!("{out:?}")
    };
    assert_eq!(id, id1);
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap().trim(),
        "v2",
        "the artifact of the retry holds the source its id says"
    );
    assert_eq!(
        run.restamped, 1,
        "the one source that changed while the discarded build ran"
    );
    assert_eq!(run.swept, 0, "nothing is removed");
    assert!(
        snap.dir.join("src/a.txt").is_file(),
        "the repository's files stay"
    );
}

/// Review before 0.62.0, finding 5: a build that fails after a source was
/// synced while it ran wrote outputs from the old source all the same. The
/// build after it must not take them as up to date either.
#[test]
fn a_failed_builds_outputs_of_old_sources_are_written_again() {
    let r = repo();
    fs::write(r.path().join("src/a.txt"), "v1").unwrap();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();
    // Fails at its end while `fail` is there (no input of the service).
    let fails = if cfg!(windows) {
        "& if exist fail exit 3"
    } else {
        "&& [ ! -e fail ]"
    };
    let svc = service(&format!(
        "build = '{MTIME_INCREMENTAL} {fails}'\noutput = \"out\"\nrun = \"x\"\nwatch = [\"src/**\"]\n"
    ));
    let fail = snap.dir.join("fail");
    fs::write(&fail, "").unwrap();

    let id0 = build_id(&snap.manifest, &svc).unwrap();
    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    let t = std::time::Instant::now();
    while !snap.dir.join("in.tmp").exists() {
        assert!(t.elapsed() < Duration::from_secs(20), "it never began");
        std::thread::sleep(Duration::from_millis(20));
    }
    fs::write(r.path().join("src/a.txt"), "v2").unwrap();
    assert_eq!(snap.sync().unwrap().copied, 1);
    let now = build_id(&snap.manifest, &svc).unwrap();
    let out = loop {
        if let Some(o) = builder.poll_checked(&mut run, &|| now == id0).unwrap() {
            break o;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        matches!(out, Outcome::Failed { exit_code, .. } if exit_code != 0),
        "{out:?}"
    );

    fs::remove_file(&fail).unwrap();
    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    let out = builder.wait(&mut run).unwrap();
    let Outcome::Published { dir, .. } = out else {
        panic!("{out:?}")
    };
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap().trim(),
        "v2",
        "the artifact holds the source its id says"
    );
}

/// Another service in the same snapshot: writes `bout/b.txt` where every
/// service builds (the copy's root).
#[cfg(windows)]
const OTHER_BUILD: &str = r"if not exist bout mkdir bout & echo b> bout\b.txt";
#[cfg(not(windows))]
const OTHER_BUILD: &str = "mkdir -p bout && echo b > bout/b.txt";

/// Review of #738: the retry after a discarded build must not take away what
/// another service's build wrote in the same copy while the discarded one
/// ran (the snapshot is not locked while a build runs): that build's
/// artifact, or its next incremental one, would miss it.
#[test]
fn a_retry_after_a_discarded_build_leaves_another_services_outputs_alone() {
    let r = repo();
    fs::write(r.path().join("src/a.txt"), "v1").unwrap();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();
    let svc = incremental_service();
    let other = service(&format!(
        "build = '{OTHER_BUILD}'\noutput = \"bout\"\nrun = \"x\"\nwatch = [\"docs.md\"]\n"
    ));
    discarded_build(&builder, &mut snap, r.path(), &svc, |snap| {
        let mut run = builder.start("main", snap, "b", &other).unwrap();
        let out = builder.wait(&mut run).unwrap();
        assert!(matches!(out, Outcome::Published { .. }), "{out:?}");
    });
    let written = snap.dir.join("bout/b.txt");
    assert!(written.is_file());

    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    let out = builder.wait(&mut run).unwrap();
    let Outcome::Published { dir, .. } = out else {
        panic!("{out:?}")
    };
    assert_eq!(fs::read_to_string(dir.join("a.txt")).unwrap().trim(), "v2");
    assert!(
        written.is_file(),
        "another service's build output stays in the copy"
    );
}

/// #736: a forced build (`--rebuild`) builds every input of the service
/// again, so it mends a copy whose outputs went stale some other way (here:
/// a source older than the output it did not go into, as an earlier release
/// left one). It removes nothing: what another service's build or a
/// `prepare` (without `outputs` or `link`) wrote while the service's builds
/// ran stays.
#[test]
fn a_forced_build_builds_every_input_again_and_removes_nothing() {
    let r = repo();
    fs::write(r.path().join("src/a.txt"), "v1").unwrap();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();
    let svc = incremental_service();
    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    // Written while the build ran: by a `prepare`, and by another build.
    let module = snap.dir.join("web/node_modules/m.js");
    fs::create_dir_all(module.parent().unwrap()).unwrap();
    fs::write(&module, "module").unwrap();
    let cache = snap.dir.join("cache/c.bin");
    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, "cache").unwrap();
    let Outcome::Published { .. } = builder.wait(&mut run).unwrap() else {
        panic!("not published")
    };
    // The source changes, but its copy is older than the output.
    fs::write(r.path().join("src/a.txt"), "v2").unwrap();
    snap.sync().unwrap();
    fs::File::options()
        .write(true)
        .open(snap.dir.join("src/a.txt"))
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();

    let id1 = build_id(&snap.manifest, &svc).unwrap();
    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    let Outcome::Published { dir, .. } = builder.wait(&mut run).unwrap() else {
        panic!("not published")
    };
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap().trim(),
        "v1",
        "the incremental build kept the stale output"
    );

    let forced = format!("{id1}-2");
    let mut run = builder
        .start_forced("main", &snap, "s", &svc, forced.clone())
        .unwrap();
    let out = builder.wait(&mut run).unwrap();
    let Outcome::Published { id, dir, .. } = out else {
        panic!("{out:?}")
    };
    assert_eq!(id, forced);
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).unwrap().trim(),
        "v2",
        "the forced build built the source again"
    );
    assert_eq!(
        run.restamped, 2,
        "every input: src/a.txt, src/feature/b.txt"
    );
    assert!(cache.is_file(), "another build's output stays");
    assert!(module.is_file(), "what `prepare` made stays");
    assert!(snap.dir.join("src/a.txt").is_file());
}

#[test]
fn a_half_published_artifact_is_removed_on_start() {
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let tmp = layout.artifacts("s").join(".tmp-abc");
    fs::create_dir_all(&tmp).unwrap();
    let _b = Builder::new(layout, &Default::default()).unwrap();
    assert!(!tmp.exists());
}

/// F-28: where a build runs and what prepares it are part of how it is built.
#[test]
fn build_id_covers_cwd_and_prepare() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    snap.sync().unwrap();
    let id =
        |extra: &str| build_id(&snap.manifest, &service(&format!("{OK_BUILD}{extra}"))).unwrap();
    let base = id("watch = [\"src/**\"]\n");
    let ids = [
        id("watch = [\"src/**\"]\ncwd = \"src\"\n"),
        id("watch = [\"src/**\"]\ncwd = \"src/feature\"\n"),
        id("watch = [\"src/**\"]\nprepare = { run = \"npm ci\" }\n"),
        id("watch = [\"src/**\"]\nprepare = { run = \"npm install\" }\n"),
        id("watch = [\"src/**\"]\nprepare = { run = \"npm ci\", cwd = \"src\" }\n"),
        id("watch = [\"src/**\"]\nprepare = { run = \"npm ci\", inputs = [\"docs.md\"] }\n"),
    ];
    let mut all: Vec<&String> = ids.iter().collect();
    all.push(&base);
    all.sort();
    all.dedup();
    assert_eq!(all.len(), 7, "every variant has its own id: {ids:?} {base}");

    // The content of `prepare.inputs` counts, though `watch` does not match it.
    let with_inputs =
        "watch = [\"src/**\"]\nprepare = { run = \"npm ci\", inputs = [\"docs.md\"] }\n";
    let before = id(with_inputs);
    fs::write(r.path().join("docs.md"), "new lockfile").unwrap();
    snap.sync().unwrap();
    let after = build_id(
        &snap.manifest,
        &service(&format!("{OK_BUILD}{with_inputs}")),
    )
    .unwrap();
    assert_ne!(before, after);
}

/// A `${VAR}` in `build` or `output` counts as the build runs it: another
/// value is another build, `{repo}` (each lane's snapshot) is not.
#[test]
fn build_id_follows_the_expanded_build_line() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    snap.sync().unwrap();
    let svc = service(
        "build = \"tool --configuration ${DEVSTACK_TEST_BUILD_ID_CONFIG:-dev} {repo}\"\noutput = \"out\"\nrun = \"x\"\n",
    );
    let unset = build_id(&snap.manifest, &svc).unwrap();
    // SAFETY: the variable is this test's own; no other thread reads it.
    unsafe { std::env::set_var("DEVSTACK_TEST_BUILD_ID_CONFIG", "e2e") };
    let set = build_id(&snap.manifest, &svc).unwrap();
    // SAFETY: as above.
    unsafe { std::env::remove_var("DEVSTACK_TEST_BUILD_ID_CONFIG") };
    assert_ne!(unset, set);
    let dev =
        service("build = \"tool --configuration dev {repo}\"\noutput = \"out\"\nrun = \"x\"\n");
    assert_eq!(unset, build_id(&snap.manifest, &dev).unwrap());
    // Another lane, another snapshot path: the same id.
    let state2 = tempfile::tempdir().unwrap();
    let mut other = Snapshot::open(r.path(), &state2.path().join("lane-2")).unwrap();
    other.sync().unwrap();
    assert_eq!(unset, build_id(&other.manifest, &svc).unwrap());
}

/// F-27: removals come before copies, and a path may change its type.
#[test]
fn snapshot_follows_renames_and_type_changes() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    fs::write(r.path().join("Foo.cs"), "foo").unwrap();
    fs::write(r.path().join("node"), "a file").unwrap();
    fs::create_dir_all(r.path().join("tree/sub")).unwrap();
    fs::write(r.path().join("tree/sub/x"), "x").unwrap();
    snap.sync().unwrap();

    // Case-only rename, file -> directory, directory -> file.
    fs::rename(r.path().join("Foo.cs"), r.path().join("foo.cs")).unwrap();
    fs::remove_file(r.path().join("node")).unwrap();
    fs::create_dir_all(r.path().join("node")).unwrap();
    fs::write(r.path().join("node/inner"), "inner").unwrap();
    fs::remove_dir_all(r.path().join("tree/sub")).unwrap();
    fs::write(r.path().join("tree/sub"), "now a file").unwrap();
    snap.sync().unwrap();

    assert_eq!(fs::read_to_string(snap.dir.join("foo.cs")).unwrap(), "foo");
    assert!(snap.manifest.files.contains_key("foo.cs"));
    assert!(!snap.manifest.files.contains_key("Foo.cs"));
    assert_eq!(
        fs::read_to_string(snap.dir.join("node/inner")).unwrap(),
        "inner"
    );
    assert_eq!(
        fs::read_to_string(snap.dir.join("tree/sub")).unwrap(),
        "now a file"
    );
    // And the next sync has nothing to do.
    assert_eq!(snap.sync().unwrap().copied, 0);
}

/// F-29: a checked-out submodule's files are in the snapshot.
#[test]
fn snapshot_includes_checked_out_submodules() {
    let sub = tempfile::tempdir().unwrap();
    git(sub.path(), &["init", "-q"]);
    fs::write(sub.path().join("lib.txt"), "lib").unwrap();
    git(sub.path(), &["add", "lib.txt"]);
    git(
        sub.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qm",
            "lib",
        ],
    );
    let r = repo();
    git(
        r.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            &sub.path().to_string_lossy(),
            "vendor/lib",
        ],
    );
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    let files = snap.list().unwrap();
    assert!(
        files.contains(&"vendor/lib/lib.txt".to_string()),
        "{files:?}"
    );
    assert!(!files.contains(&"vendor/lib".to_string()), "{files:?}");
    snap.sync().unwrap();
    assert_eq!(
        fs::read_to_string(snap.dir.join("vendor/lib/lib.txt")).unwrap(),
        "lib"
    );
}

/// F-1: `build` and `output` are expanded like the rest of the stack file,
/// the same on every platform: `{repo}` is the snapshot, `${VAR}` comes from
/// the environment, `{{`/`}}` are braces.
#[test]
fn build_and_output_are_interpolated() {
    let r = repo();
    let state = tempfile::tempdir().unwrap();
    let layout = Layout::new(state.path());
    let mut snap = Snapshot::open(r.path(), &layout.lane("main")).unwrap();
    snap.sync().unwrap();
    let builder = Builder::new(layout.clone(), &Default::default()).unwrap();
    #[cfg(windows)]
    let cmd = "if not exist {repo}\\\\o2 mkdir {repo}\\\\o2 && echo ${DEVSTACK_TEST_UNSET:-fallback} > {repo}\\\\o2\\\\v.txt";
    #[cfg(not(windows))]
    let cmd = "mkdir -p {repo}/o2 && echo ${DEVSTACK_TEST_UNSET:-fallback} > {repo}/o2/v.txt";
    let svc = service(&format!(
        "build = \"{cmd}\"\noutput = \"{{repo}}/o2\"\nrun = \"x\"\n"
    ));
    let mut run = builder.start("main", &snap, "s", &svc).unwrap();
    let out = builder.wait(&mut run).unwrap();
    let Outcome::Published { dir, .. } = out else {
        panic!("{out:?}")
    };
    assert_eq!(
        fs::read_to_string(dir.join("v.txt")).unwrap().trim(),
        "fallback"
    );
}

/// F-31: std turns long absolute paths into `\\?\` paths itself, so a
/// snapshot deeper than 260 characters copies on Windows as anywhere.
#[test]
fn deep_paths_copy() {
    let r = tempfile::tempdir().unwrap(); // no git: git itself needs core.longpaths
    let deep: String = (0..12)
        .map(|i| format!("directory-level-{i:02}/"))
        .collect();
    fs::create_dir_all(r.path().join(&deep)).unwrap();
    fs::write(r.path().join(format!("{deep}leaf.txt")), "leaf").unwrap();
    let state = tempfile::tempdir().unwrap();
    let mut snap = Snapshot::open(r.path(), &state.path().join("lane")).unwrap();
    snap.sync().unwrap();
    let copy = snap.dir.join(format!("{deep}leaf.txt"));
    assert!(copy.to_string_lossy().len() > 260);
    assert_eq!(fs::read_to_string(copy).unwrap(), "leaf");
}
