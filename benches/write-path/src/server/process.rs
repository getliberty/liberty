//! Running the server tools (`docker compose`, `pg_ctl`, `pg_test_fsync`):
//! a failure names the step and carries the tool's stderr.

use anyhow::{Context, Result, bail};
use tokio::process::Command;

/// Runs `cmd`, failing with its stderr.
pub(crate) async fn run(cmd: Command, what: &str) -> Result<()> {
    capture(cmd, what).await.map(drop)
}

/// Runs `cmd` and returns its stdout, failing with its stderr.
pub(crate) async fn capture(mut cmd: Command, what: &str) -> Result<String> {
    let out = cmd
        .output()
        .await
        .with_context(|| format!("{what}: cannot start"))?;
    if !out.status.success() {
        bail!(
            "{what} failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
