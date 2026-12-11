//! Against a real Docker engine. Opt-in (`#[ignore]`d): `DEVSTACK_DOCKER_TESTS=1`
//! and `-- --include-ignored` (Linux containers required; CI runs it on Linux
//! only).

use devstack_compose::{Docker, Group};
use std::time::Duration;

#[test]
#[ignore = "needs Docker with Linux containers: DEVSTACK_DOCKER_TESTS=1, --include-ignored"]
fn up_ps_published_ports_and_parked_services() {
    if std::env::var("DEVSTACK_DOCKER_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set DEVSTACK_DOCKER_TESTS=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("deploy.yml"),
        r#"services:
  api:
    image: busybox:1.37
    environment: { DB_URL: "http://db:5432/x", MODE: "${MODE:-prod}" }
    depends_on: [db]
  db:
    image: busybox:1.37
    command: ["sh", "-c", "trap 'exit 0' TERM; while true; do sleep 1; done"]
    healthcheck: { test: ["CMD", "true"], interval: 1s }
"#,
    )
    .unwrap();
    // The dev overlay parks the application container and publishes the database.
    std::fs::write(dir.path().join("dev.yml"), "services:\n  api:\n    profiles: [container-app]\n  db:\n    ports: [\"127.0.0.1::5432\"]\n").unwrap();
    std::fs::write(dir.path().join(".env"), "MODE=dev\n").unwrap();
    let project = format!("devstack-test-{}", std::process::id());
    let g = Group {
        name: "app".into(),
        project: project.clone(),
        files: vec![dir.path().join("deploy.yml"), dir.path().join("dev.yml")],
        env_files: vec![dir.path().join(".env")],
        networks: vec![format!("{project}-edge")],
        services: vec!["db".into()],
        dir: dir.path().into(),
        env: Default::default(),
    };
    let docker = Docker::default();
    docker.validate(&g).unwrap();

    // The parked service is visible to config (ADR-0014) with the env file applied.
    let model = docker.config(&g).unwrap();
    assert_eq!(
        model.services["api"].environment["MODE"].as_deref(),
        Some("dev")
    );

    let result = (|| {
        docker.up(&g, Duration::from_secs(60))?;
        let ps = docker.ps(&g)?;
        Ok::<_, devstack_compose::ComposeError>(ps)
    })();
    let ps = result.as_ref().map(|v| v.clone());
    let _ = docker.down(&g);
    let _ = std::process::Command::new("docker")
        .args(["network", "rm", &format!("{project}-edge")])
        .output();

    let ps = ps.unwrap();
    assert_eq!(
        ps.len(),
        1,
        "only the selected service runs (--no-deps, parked api): {ps:?}"
    );
    assert!(ps[0].is_ready());
    let addr = ps[0].published(5432).expect("db publishes 5432");
    assert!(addr.starts_with("127.0.0.1:"), "{addr}");
}

/// A container built from a `build` section runs what its sources say after
/// `build` and `recreate`, not its first image (#662); a plain `restart`
/// keeps the first image.
#[test]
#[ignore = "needs Docker with Linux containers: DEVSTACK_DOCKER_TESTS=1, --include-ignored"]
fn a_built_container_runs_its_changed_sources_after_build_and_recreate() {
    if std::env::var("DEVSTACK_DOCKER_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set DEVSTACK_DOCKER_TESTS=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("mock.Dockerfile"),
        "FROM busybox:1.37\nCOPY msg /msg\nCMD [\"sh\", \"-c\", \"cat /msg; trap 'exit 0' TERM; while true; do sleep 1; done\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("compose.yml"),
        "services:\n  mock:\n    build: { context: ., dockerfile: mock.Dockerfile }\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("msg"), "first-answer\n").unwrap();
    let project = format!("devstack-build-{}", std::process::id());
    let g = Group {
        name: "app".into(),
        project: project.clone(),
        files: vec![dir.path().join("compose.yml")],
        env_files: Vec::new(),
        networks: Vec::new(),
        services: vec!["mock".into()],
        dir: dir.path().into(),
        env: Default::default(),
    };
    let docker = Docker::default();
    assert!(docker.config(&g).unwrap().services["mock"].build.is_some());
    let says = |docker: &Docker| -> String {
        // The output of the container that runs now: its first line.
        std::thread::sleep(Duration::from_secs(2));
        docker.logs(&g, "mock", 1, None).unwrap_or_default()
    };
    let result = (|| {
        docker.up(&g, Duration::from_secs(60))?;
        let first = says(&docker);
        std::fs::write(dir.path().join("msg"), "second-answer\n").unwrap();
        docker.restart(&g, "mock")?;
        let restarted = says(&docker);
        docker.build(&g, "mock", false)?;
        docker.recreate(&g, "mock")?;
        let rebuilt = says(&docker);
        Ok::<_, devstack_compose::ComposeError>((first, restarted, rebuilt))
    })();
    let _ = docker.remove(&g);
    let _ = std::process::Command::new("docker")
        .args(["image", "rm", &format!("{project}-mock")])
        .output();
    let (first, restarted, rebuilt) = result.unwrap();
    assert!(first.contains("first-answer"), "{first}");
    assert!(
        restarted.contains("first-answer"),
        "a restart keeps the image: {restarted}"
    );
    assert!(rebuilt.contains("second-answer"), "{rebuilt}");
}

/// `remove` says when a volume stays: Compose ends `down --volumes` with
/// success while another container still uses one, and a caller that took
/// that for gone forgot a lane's data that was still there.
#[test]
#[ignore = "needs Docker with Linux containers: DEVSTACK_DOCKER_TESTS=1, --include-ignored"]
fn remove_fails_while_a_volume_is_still_in_use() {
    if std::env::var("DEVSTACK_DOCKER_TESTS").as_deref() != Ok("1") {
        eprintln!("skipped: set DEVSTACK_DOCKER_TESTS=1");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("compose.yml"),
        "services:\n  db:\n    image: alpine:3\n    command: [\"sleep\", \"infinity\"]\n    volumes: [\"data:/data\"]\nvolumes:\n  data:\n",
    )
    .unwrap();
    let project = format!("devstack-kept-{}", std::process::id());
    let g = Group {
        name: "app".into(),
        project: project.clone(),
        files: vec![dir.path().join("compose.yml")],
        env_files: Vec::new(),
        networks: Vec::new(),
        services: vec!["db".into()],
        dir: dir.path().into(),
        env: Default::default(),
    };
    let docker = Docker::default();
    let volume = format!("{project}_data");
    let blocker = format!("{project}-blocker");
    let docker_cli = |args: &[&str]| {
        std::process::Command::new("docker")
            .args(args)
            .output()
            .unwrap()
    };
    docker.up(&g, Duration::from_secs(60)).unwrap();
    // Someone else's container holds the volume.
    let mount = format!("{volume}:/d");
    let held = docker_cli(&[
        "run", "-d", "--name", &blocker, "-v", &mount, "alpine:3", "sleep", "infinity",
    ]);
    let kept = docker.remove(&g);
    let _ = docker_cli(&["rm", "-f", &blocker]);
    let gone = docker.remove(&g);
    assert!(held.status.success(), "{held:?}");
    let e = kept
        .expect_err("a volume in use is not removed")
        .to_string();
    assert!(e.contains(&volume), "{e}");
    gone.unwrap();
}
