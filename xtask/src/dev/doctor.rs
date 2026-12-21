//! Read-only checks for the local Console. Only fixed labels and remediation
//! reach stdout: tool errors, endpoints and environment values stay private.

use serde::Serialize;

use super::{certificate, console};
use crate::{devenv::DevEnv, process, testdb};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Emit one JSON report on stdout. Failed checks still exit nonzero.
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Check {
    name: &'static str,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix: Option<&'static str>,
}

impl Check {
    fn new(name: &'static str, ok: bool, fix: &'static str) -> Self {
        Self {
            name,
            ok,
            fix: (!ok).then_some(fix),
        }
    }
}

#[derive(Serialize)]
struct Report {
    ok: bool,
    checks: Vec<Check>,
}

impl Report {
    fn new(checks: Vec<Check>) -> Self {
        Self {
            ok: checks.iter().all(|check| check.ok),
            checks,
        }
    }

    fn print(&self, mut out: impl std::io::Write, json: bool) -> anyhow::Result<()> {
        if json {
            serde_json::to_writer(&mut out, self)?;
            writeln!(out)?;
        } else {
            for check in &self.checks {
                match check.fix {
                    Some(fix) => writeln!(out, "FAIL  {} — {fix}", check.name)?,
                    None => writeln!(out, "  OK  {}", check.name)?,
                }
            }
        }
        Ok(())
    }
}

/// Avoid invoking a package-manager shim that could download pnpm.
fn pnpm_on_path() -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::env::var_os("PATH").is_some_and(|path| {
        std::env::split_paths(&path).any(|dir| {
            dir.join("pnpm")
                .metadata()
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
    })
}

/// Only probe the local socket. A Docker context may point to a remote host.
async fn docker_socket() -> bool {
    let Ok(endpoint) = process::output(process::tool("docker").args([
        "context",
        "inspect",
        "--format",
        "{{.Endpoints.docker.Host}}",
    ])) else {
        return false;
    };
    let Some(socket) = endpoint.trim().strip_prefix("unix://") else {
        return false;
    };
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::net::UnixStream::connect(socket),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}

async fn inspect() -> Report {
    let ports = if let Ok(env) = DevEnv::load() {
        console::check_console_ports(&env).await.is_ok()
    } else {
        false
    };
    Report::new(vec![
        Check::new(
            "Docker Compose",
            process::output(process::tool("docker").args(["compose", "version"])).is_ok(),
            "Install Docker with the Compose plugin.",
        ),
        Check::new(
            "Local Docker socket",
            docker_socket().await,
            "Start Docker and select a local Unix socket context with docker context use.",
        ),
        Check::new(
            "Node.js",
            process::output(process::tool("node").arg("--version")).is_ok(),
            "Install Node.js and add node to PATH.",
        ),
        Check::new(
            "pnpm on PATH",
            pnpm_on_path(),
            "Install the pnpm version pinned in apps/console/package.json.",
        ),
        Check::new(
            "mkcert local CA",
            certificate::has_local_ca(),
            "Install mkcert and run mkcert -install.",
        ),
        Check::new(
            "No external test database override",
            std::env::var_os(testdb::EXTERNAL_URL_ENV).is_none(),
            "Unset LIBERTY_TEST_DATABASE_URL before starting the Console.",
        ),
        Check::new(
            "Local port configuration",
            ports,
            "Check dev port overrides and select free, distinct LIBERTY_CONSOLE_PORT and LIBERTY_CONSOLE_API_PORT values.",
        ),
    ])
}

pub(crate) fn run(Args { json }: Args) -> anyhow::Result<()> {
    let report = tokio::runtime::Runtime::new()?.block_on(inspect());
    report.print(std::io::stdout().lock(), json)?;
    anyhow::ensure!(report.ok, "Console prerequisite checks failed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Check, Report};

    #[test]
    fn reports_every_check_and_only_needed_fixes() -> anyhow::Result<()> {
        let report = Report::new(vec![
            Check::new("first", false, "repair"),
            Check::new("second", true, "unused"),
        ]);
        let mut output = Vec::new();
        report.print(&mut output, true)?;
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output)?,
            serde_json::json!({
                "ok": false,
                "checks": [{"name": "first", "ok": false, "fix": "repair"}, {"name": "second", "ok": true}]
            })
        );
        output.clear();
        report.print(&mut output, false)?;
        assert_eq!(
            String::from_utf8(output)?,
            "FAIL  first — repair\n  OK  second\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn rejects_invalid_console_ports() -> anyhow::Result<()> {
        let mut env = crate::devenv::DevEnv::defined()?;
        env.console.api_port = env.console.port;
        assert!(super::console::check_console_ports(&env).await.is_err());
        env.console.api_port = 0;
        assert!(super::console::check_console_ports(&env).await.is_err());
        Ok(())
    }

    #[test]
    fn all_checks_pass() {
        assert!(Report::new(vec![Check::new("test", true, "unused")]).ok);
    }
}
