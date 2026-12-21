//! Child-process runner with a hard timeout — the fix for the installer
//! hanging forever on "Đang cài đặt RustDesk" (Korea machine, v1.2.2).
//!
//! The old code used `Command::output()` with piped stdout/stderr and no
//! timeout. `rustdesk --silent-install` / `--install-service` spawn
//! long-lived children (the RustDesk service / tray) that inherit the pipe
//! handles, so `output()` never sees EOF and blocks forever even though
//! the install itself finished.
//!
//! Rules here:
//! - stdin/stdout/stderr are `Stdio::null()` unless the caller explicitly
//!   needs captured stdout (`run_capture_timeout`, used for `--get-id`).
//! - Every child is polled with `try_wait` and killed at the deadline.
//! - `run_until` also polls a success predicate (e.g. "rustdesk.exe now
//!   exists", "service now exists"): as soon as it holds, the direct child
//!   is killed and success is reported, without waiting for it to exit.
//!   Grandchildren (the actual RustDesk service) are deliberately left
//!   alone — killing only the direct child is what we want there.
//! - Captured stdout is drained on a reader thread and collected through a
//!   channel with a bounded wait, so a grandchild holding the pipe open
//!   cannot block the caller either (the reader thread is then detached;
//!   the installer/agent processes are short-lived).

use std::{
    io::{self, Read},
    process::{Command, ExitStatus, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub struct RunOutcome {
    /// Exit status if the child exited on its own before the deadline.
    pub status: Option<ExitStatus>,
    /// True when the deadline hit and we killed the child.
    pub timed_out: bool,
    /// True when the success predicate held before the child exited
    /// (we killed the child and report success).
    pub early_success: bool,
    /// Captured stdout (`run_capture_timeout` only; empty otherwise).
    pub stdout: Vec<u8>,
}

impl RunOutcome {
    pub fn success(&self) -> bool {
        self.early_success
            || self.status.map(|s| s.success()).unwrap_or(false)
    }
}

fn spawn_null(cmd: &str, args: &[&str]) -> io::Result<std::process::Child> {
    Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

/// Run `cmd args` with null stdio, killing it after `timeout`.
pub fn run_timeout(cmd: &str, args: &[&str], timeout: Duration) -> io::Result<RunOutcome> {
    run_until(cmd, args, timeout, &mut || false)
}

/// Run `cmd args` with null stdio. Poll `done` while waiting: if it turns
/// true before the child exits, kill the child and report
/// `early_success`. If the child exits first, report its status (callers
/// re-check their predicate afterwards). Killed at `timeout` either way.
pub fn run_until(
    cmd: &str,
    args: &[&str],
    timeout: Duration,
    done: &mut dyn FnMut() -> bool,
) -> io::Result<RunOutcome> {
    let mut child = spawn_null(cmd, args)?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(RunOutcome {
                status: Some(status),
                timed_out: false,
                early_success: false,
                stdout: Vec::new(),
            });
        }
        if done() {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(RunOutcome {
                status: None,
                timed_out: false,
                early_success: true,
                stdout: Vec::new(),
            });
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(RunOutcome {
                status: None,
                timed_out: true,
                early_success: false,
                stdout: Vec::new(),
            });
        }
        thread::sleep(POLL);
    }
}

/// Run `cmd args` capturing stdout, killing it after `timeout`.
/// stderr is null (never piped: a chatty child must not block on a full
/// stderr pipe, and we never display it).
pub fn run_capture_timeout(
    cmd: &str,
    args: &[&str],
    timeout: Duration,
) -> io::Result<RunOutcome> {
    let mut child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    if let Some(mut pipe) = child.stdout.take() {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = tx.send(buf);
        });
    }
    let deadline = Instant::now() + timeout;
    let (status, timed_out) = loop {
        if let Some(status) = child.try_wait()? {
            break (Some(status), false);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break (None, true);
        }
        thread::sleep(POLL);
    };
    // Bounded collect: if a grandchild inherited the pipe, the reader
    // thread stays blocked; do not wait for it beyond this grace period.
    let stdout = rx.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    Ok(RunOutcome {
        status,
        timed_out,
        early_success: false,
        stdout,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// A child that sleeps ~10s, per platform (tests run on Linux here and
    /// on the Windows CI runner via `cargo test -p remote-common`).
    fn sleeper() -> (&'static str, Vec<&'static str>) {
        #[cfg(unix)]
        {
            ("/bin/sh", vec!["-c", "sleep 10"])
        }
        #[cfg(windows)]
        {
            ("ping.exe", vec!["-n", "11", "127.0.0.1"])
        }
    }

    #[test]
    fn timeout_kills_long_child() {
        let (cmd, args) = sleeper();
        let start = Instant::now();
        let out = run_timeout(cmd, &args, Duration::from_millis(400)).unwrap();
        assert!(out.timed_out, "expected timed_out, got {out:?}");
        assert!(!out.success());
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "killed too late: {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn early_success_kills_child() {
        let (cmd, args) = sleeper();
        let start = Instant::now();
        let mut polls = 0;
        let out = run_until(cmd, &args, Duration::from_secs(30), &mut || {
            polls += 1;
            polls >= 3
        })
        .unwrap();
        assert!(out.early_success && out.success() && !out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn capture_reads_stdout_and_times_out() {
        #[cfg(unix)]
        let (cmd, args) = ("/bin/sh", vec!["-c", "echo hello-remote"]);
        #[cfg(windows)]
        let (cmd, args) = ("cmd.exe", vec!["/C", "echo hello-remote"]);
        let out = run_capture_timeout(cmd, &args, Duration::from_secs(10)).unwrap();
        assert!(out.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains("hello-remote"));

        let (cmd, args) = sleeper();
        let start = Instant::now();
        let out = run_capture_timeout(cmd, &args, Duration::from_millis(400)).unwrap();
        assert!(out.timed_out);
        assert!(start.elapsed() < Duration::from_secs(6));
    }
}
