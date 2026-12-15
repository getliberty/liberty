//! `liberty serve` stops cleanly on SIGTERM at any point after it starts,
//! not only once it serves: here while it is still connecting to its
//! database.

use std::process::Stdio;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use tokio::net::TcpListener;
use tokio::process::Command;

use super::harness::{ChildGuard, free_loopback_addr};

/// The database is a listener that accepts and never answers, so `serve`
/// stays in startup; once it has connected there, it is past installing
/// its signal handlers, and a SIGTERM must end it cleanly (exit 0), not
/// kill it.
#[tokio::test]
async fn sigterm_during_startup_exits_cleanly() {
    let database = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind the silent database");
    let url = format!(
        "postgres://liberty@{}/silent",
        database.local_addr().expect("silent database address")
    );
    let mut child = ChildGuard(Some(
        Command::new(env!("CARGO_BIN_EXE_liberty"))
            .args(["serve", "--listen", &free_loopback_addr().to_string()])
            .args(["--database-url", &url])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn liberty serve"),
    ));
    let (_connection, _) = tokio::time::timeout(Duration::from_secs(60), database.accept())
        .await
        .expect("liberty serve did not connect to its database within 60 s")
        .expect("accept the database connection");

    let proc = child.take();
    let raw_pid = proc.id().expect("child still running");
    let pid = Pid::from_raw(i32::try_from(raw_pid).expect("pid fits i32")).expect("valid pid");
    kill_process(pid, Signal::TERM).expect("send SIGTERM");
    let output = tokio::time::timeout(Duration::from_secs(10), proc.wait_with_output())
        .await
        .expect("liberty serve did not exit within 10 s of SIGTERM")
        .expect("wait on liberty serve");
    assert_eq!(
        output.status.code(),
        Some(0),
        "SIGTERM during startup must stop serve cleanly: {:?}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}
