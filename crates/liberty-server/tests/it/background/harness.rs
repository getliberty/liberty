//! Process helpers for a running server, including shutdown and actions.

use std::net::TcpListener;
use std::time::Duration;

use rustix::process::{Pid, Signal, kill_process};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
use tokio::process::Child;

pub(super) use crate::cli::harness::{run_checked as run_cli, url_of};

pub(crate) fn free_loopback_addr() -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr")
}

/// POSTs one `/data/actions` request to the dev project `p1` on the server at
/// `addr` and asserts it is accepted.
pub(super) async fn post_action(
    addr: std::net::SocketAddr,
    token: &str,
    payload: serde_json::Value,
) {
    let url = format!("http://{addr}/v2025-02-19/data/actions/d1");
    let host = format!("p1.localhost:{}", addr.port());
    let auth = format!("Bearer {token}");
    let status = tokio::task::spawn_blocking(move || {
        ureq::post(&url)
            .header("Host", &host)
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .send(payload.to_string())
            .expect("POST /data/actions")
            .status()
    })
    .await
    .expect("spawn_blocking join");
    assert_eq!(status, 200, "POST /data/actions was refused");
}

pub(crate) struct ChildGuard(pub(crate) Option<Child>);

impl ChildGuard {
    /// Keep stdout open while the server is running.
    pub(super) async fn wait_ready(&mut self) -> BufReader<tokio::process::ChildStdout> {
        // Wait for `liberty listening` on stdout with a strict async deadline.
        let stdout = self.child_mut().stdout.take().expect("stdout piped");
        let mut reader = BufReader::new(stdout);
        let ready_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let mut line = String::new();
        loop {
            line.clear();
            let read = tokio::time::timeout_at(ready_deadline, reader.read_line(&mut line)).await;
            match read {
                Ok(Ok(n)) if n > 0 && line.contains("liberty listening") => break,
                Ok(Ok(n)) if n > 0 => {}
                other => {
                    let stderr = if let Some(mut err_pipe) = self.child_mut().stderr.take() {
                        let mut buf = String::new();
                        match tokio::time::timeout(
                            Duration::from_secs(1),
                            err_pipe.read_to_string(&mut buf),
                        )
                        .await
                        {
                            Ok(Ok(_)) => buf,
                            Ok(Err(err)) => format!("<stderr read error: {err}>"),
                            Err(_) => "<stderr read timed out>".to_owned(),
                        }
                    } else {
                        String::new()
                    };
                    panic!(
                        "liberty serve failed to start before deadline ({other:?}); last stdout={line:?}; stderr={stderr}"
                    );
                }
            }
        }

        reader
    }

    pub(crate) async fn terminate(mut self) {
        // Send SIGTERM and assert clean exit within bounded timeout.
        let mut proc = self.take();
        let raw_pid = proc.id().expect("child still running");
        let pid = Pid::from_raw(i32::try_from(raw_pid).expect("pid fits i32")).expect("valid pid");
        kill_process(pid, Signal::TERM).expect("send SIGTERM");

        let status = tokio::time::timeout(Duration::from_secs(5), proc.wait())
            .await
            .expect("liberty serve did not exit cleanly within 5s after SIGTERM")
            .expect("wait on liberty serve");
        assert!(
            status.success(),
            "liberty serve exited with non-zero status on SIGTERM: {status:?}"
        );
    }

    fn child_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child present")
    }

    pub(super) fn take(&mut self) -> Child {
        self.0.take().expect("child present")
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take()
            && let Err(err) = child.start_kill()
            && err.kind() != std::io::ErrorKind::InvalidInput
            && !std::thread::panicking()
        {
            panic!("failed to kill liberty serve child: {err}");
        }
    }
}
