//! What the commands print. These macros take the place of the standard ones
//! in this crate (`#[macro_use]` in `main.rs`, before every other module):
//! those panic when the reader has closed the pipe (`devstack status | head`).
//!
//! - stdout closed: nobody reads on, so the command ends without a message,
//!   with the exit code a shell reports for a tool that SIGPIPE ended.
//! - stderr closed: the message is lost, the command goes on; its exit code
//!   still says how it went.

use std::fmt::Arguments;
use std::io::{ErrorKind, Write as _};

/// 128 + SIGPIPE, on Windows too: the output was cut short, and so perhaps
/// was the work, which 0 would hide.
const CLOSED_PIPE_EXIT: i32 = 141;

/// Carried up the stack to [`run`] when stdout's reader is gone.
struct ClosedPipe;

macro_rules! print {
    ($($arg:tt)*) => { $crate::out::to_stdout(format_args!($($arg)*)) };
}

macro_rules! println {
    () => { $crate::out::to_stdout(format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::out::to_stdout(format_args!("{}\n", format_args!($($arg)*)))
    };
}

macro_rules! eprint {
    ($($arg:tt)*) => { $crate::out::to_stderr(format_args!($($arg)*)) };
}

macro_rules! eprintln {
    () => { $crate::out::to_stderr(format_args!("\n")) };
    ($($arg:tt)*) => {
        $crate::out::to_stderr(format_args!("{}\n", format_args!($($arg)*)))
    };
}

pub fn to_stdout(text: Arguments) {
    match std::io::stdout().write_fmt(text) {
        Ok(()) => {}
        // Unwinds without the panic hook's message, so that what the command
        // holds (locks, temporary files) is still let go.
        Err(e) if e.kind() == ErrorKind::BrokenPipe => {
            std::panic::resume_unwind(Box::new(ClosedPipe))
        }
        Err(e) => panic!("failed printing to stdout: {e}"),
    }
}

pub fn to_stderr(text: Arguments) {
    let _ = std::io::stderr().write_fmt(text);
}

/// Runs the command; ends the process when it stopped at a closed stdout.
pub fn run<T>(command: fn() -> T) -> T {
    match std::panic::catch_unwind(command) {
        Ok(result) => result,
        Err(cause) if cause.is::<ClosedPipe>() => std::process::exit(CLOSED_PIPE_EXIT),
        Err(cause) => std::panic::resume_unwind(cause),
    }
}
