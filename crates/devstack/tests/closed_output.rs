//! A reader that closes the pipe early (`devstack status | head -1`) ends
//! the command quietly, on every platform.

use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_devstack");

/// The writing end of a pipe nobody reads any more.
fn closed_pipe() -> Stdio {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    writer.into()
}

/// `devstack check` on a stack file with this text.
fn check(text: &str, stdout: Stdio, stderr: Stdio) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("devstack.toml");
    std::fs::write(&file, text).unwrap();
    Command::new(BIN)
        .arg("-f")
        .arg(&file)
        .arg("check")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr)
        .spawn()
        .unwrap()
        .wait_with_output()
        .unwrap()
}

const GOOD: &str = "version = 1\n[stack]\nname = \"it\"\n[services.api]\nkind = \"static\"\nbuild = \"npm run build\"\noutput = \"site\"\nport = 20080\n";

#[test]
fn a_closed_stdout_ends_the_command_without_a_message() {
    let read = check(GOOD, Stdio::piped(), Stdio::piped());
    assert!(read.status.success(), "{read:?}");
    assert!(!read.stdout.is_empty(), "{read:?}");

    let out = check(GOOD, closed_pipe(), Stdio::piped());
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    // What a shell reports for a tool that SIGPIPE ended: cut short, so not 0.
    assert_eq!(out.status.code(), Some(141));
}

#[test]
fn a_closed_stderr_does_not_change_how_a_command_ends() {
    let read = check("version = ", Stdio::piped(), Stdio::piped());
    assert_eq!(read.status.code(), Some(1), "{read:?}");
    assert!(!read.stderr.is_empty(), "{read:?}");

    let out = check("version = ", Stdio::piped(), closed_pipe());
    assert_eq!(out.status.code(), Some(1));
}
