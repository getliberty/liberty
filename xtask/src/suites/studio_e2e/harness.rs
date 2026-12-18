//! The interception harness for one Studio e2e session: the test CA, the Node
//! DNS shim, the Playwright config overlay, the environment every Node
//! process of the suite gets, the TLS-terminating reverse proxy, and the run
//! options.

use std::{io::ErrorKind, net::SocketAddr, time::Duration};

use anyhow::{Context as _, anyhow};
use camino::{Utf8Path, Utf8PathBuf};

use tokio::process::Command;

use crate::devenv::DevEnv;
use crate::intercept::{self, E2eSession, ProxyConfig, ProxyHandle, TestCa, apply_env, node_env};

/// Port of the TLS-terminating reverse proxy (default 443). Chromium maps the
/// intercepted names to it, and the Node DNS shim rewrites port 443 of their
/// connections to it, so any port serves both.
const PROXY_PORT: &str = "LIBERTY_E2E_PROXY_PORT";
/// Overall bound of one Playwright run, in minutes.
const TIMEOUT_MINUTES: &str = "LIBERTY_E2E_TIMEOUT_MINUTES";
/// Playwright `--workers`.
const WORKERS: &str = "LIBERTY_E2E_WORKERS";
/// Playwright `--retries`; 0 by default for scoring runs. With retries, a
/// test that passes only on a retry is scored `Flaky`, never `Pass`.
const RETRIES: &str = "LIBERTY_E2E_RETRIES";

/// The `SANITY_E2E_*` variables the suite reads: the Studio bakes them in
/// when it is built (upstream's `dev/studio-e2e-testing/turbo.json` names
/// them as the build's inputs) and the tests read them too. The session
/// sets each one or removes it, so none leaks in from the parent
/// environment: the build, its key and the tests see the same values.
pub(super) const STUDIO_VARS: &[&str] = &[
    "SANITY_E2E_PROJECT_ID",
    "SANITY_E2E_DATASET",
    "SANITY_E2E_DATASET_CHROMIUM",
    "SANITY_E2E_DATASET_FIREFOX",
];

/// The port the Studio and its clients use for the intercepted hosts.
const HTTPS_PORT: u16 = 443;

/// Run options, read from `LIBERTY_E2E_*` variables (the adapter trait
/// carries no per-source options).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::suites) struct Options {
    pub(in crate::suites) proxy_port: u16,
    pub(super) timeout: Duration,
    pub(super) workers: u16,
    pub(super) retries: u16,
}

impl Options {
    pub(in crate::suites) fn from_env() -> anyhow::Result<Self> {
        for key in [PROXY_PORT, TIMEOUT_MINUTES, WORKERS, RETRIES] {
            if let Err(std::env::VarError::NotUnicode(value)) = std::env::var(key) {
                anyhow::bail!("{key}={} is not UTF-8", value.display());
            }
        }
        // Unset (the only error left) means the default.
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub(super) fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> anyhow::Result<Self> {
        let number = |key: &str, default: u16| -> anyhow::Result<u16> {
            lookup(key).map_or(Ok(default), |value| {
                value
                    .trim()
                    .parse()
                    .with_context(|| format!("{key}={value:?} is not a number in 0..=65535"))
            })
        };
        Ok(Self {
            proxy_port: number(PROXY_PORT, HTTPS_PORT)?,
            timeout: Duration::from_mins(u64::from(number(TIMEOUT_MINUTES, 45)?)),
            workers: number(WORKERS, 4)?.max(1),
            retries: number(RETRIES, 0)?,
        })
    }

    /// Whether the proxy listens on another port than the clients dial (443).
    pub(super) fn port_rewritten(&self) -> bool {
        self.proxy_port != HTTPS_PORT
    }
}

/// Keeps a Playwright process alive on an unhandled rejection. Upstream's
/// `helpers/sanityClient.ts` `withDefaultClient` fires `void client.delete(...)`
/// while test files are collected; when that request fails (Liberty does not
/// implement it yet, or only Chromium can reach the proxy) the rejection would
/// kill `playwright test --list` and the run's main process.
///
/// Guarantee: this never turns a failing test into a passing one. The flag only
/// changes Node's default for a process with no `unhandledRejection` listener
/// (the runner's main process, while collecting). Playwright's test workers
/// install their own listener, which still fires under `warn` and fails the
/// test that was running; a rejection outside any test fails the run as a
/// top-level error, which every not-run case reports as an `Error`.
const WARN_ON_UNHANDLED_REJECTIONS: &str = "--unhandled-rejections=warn";

/// The generated files and environment of a session.
pub(super) struct Harness {
    /// Which session this is: it names the overlay, listing and
    /// refused-hosts log the session writes.
    pub(super) session: E2eSession,
    pub(super) ca: TestCa,
    /// Environment for every Playwright invocation: the dev identity, the DNS
    /// shim and rejection mode (`NODE_OPTIONS`) and the test CA
    /// (`NODE_EXTRA_CA_CERTS`), and where the DNS shim records refused hosts.
    pub(super) env: Vec<(&'static str, String)>,
    /// The file the Node DNS shim appends refused Sanity-owned hosts to.
    pub(super) refused_log: Utf8PathBuf,
}

impl Harness {
    /// Gives `command` the session environment: every proxy variable removed,
    /// then `NO_PROXY=*` so nothing proxies, then the harness variables, and
    /// every [`STUDIO_VARS`] entry the session does not set removed.
    pub(super) fn apply(&self, command: &mut Command) {
        apply_env(command.as_std_mut(), &self.env);
        remove_unset_studio_vars(command.as_std_mut(), &self.env);
    }

    /// Empties the session's refused-hosts log; called once at the start of
    /// a discovery and of a run, each of which reports its own refusals.
    pub(super) fn reset_refused_log(&self) -> anyhow::Result<()> {
        let log = &self.refused_log;
        std::fs::write(log, "").with_context(|| format!("resetting {log}"))
    }
}

fn remove_unset_studio_vars(command: &mut std::process::Command, env: &[(&'static str, String)]) {
    for var in STUDIO_VARS {
        if !env.iter().any(|(set, _)| set == var) {
            command.env_remove(var);
        }
    }
}

/// Writes the test CA, the DNS shim and `session`'s overlay and returns the
/// session environment. A run's Chromium and Node go to its proxy port; a
/// discovery has no proxy, so Node keeps port 443, where nothing of the
/// harness listens, and the shim still refuses every other Sanity host.
///
/// With the environment active, a Node-side request to a served host goes to
/// loopback port 443 and never to the real service, even when no proxy listens
/// there, and any other Sanity-owned host is refused and appended to
/// `artifacts/refused-hosts.log` (kept; see [`Harness::reset_refused_log`]).
pub(super) fn prepare(
    e2e_dir: &Utf8Path,
    artifacts: &Utf8Path,
    session: E2eSession,
) -> anyhow::Result<Harness> {
    std::fs::create_dir_all(artifacts).with_context(|| format!("creating {artifacts}"))?;
    let refused_log = session.refused_log(artifacts);
    let node = node_env(
        session.proxy_port().unwrap_or(HTTPS_PORT),
        &refused_log,
        &[WARN_ON_UNHANDLED_REJECTIONS],
    )?;
    intercept::write_playwright_overlay(e2e_dir, &node.ca, session)?;
    // The suite runs as the dev identity of `deploy/dev/devenv.toml`.
    let identity = DevEnv::load()?.identity;
    let mut env = vec![
        ("SANITY_E2E_PROJECT_ID", identity.project),
        ("SANITY_E2E_DATASET", identity.dataset),
        ("SANITY_E2E_SESSION_TOKEN", identity.token),
        // As upstream CI runs the suite: Playwright's `webServer` serves the
        // built Studio (`node --run start`, see `studio_build`), not the Vite
        // dev server, and never reuses a server it did not start.
        ("CI", "true".to_owned()),
    ];
    env.extend(node.vars);
    Ok(Harness {
        session,
        ca: node.ca,
        env,
        refused_log,
    })
}

/// Starts the TLS-terminating reverse proxy with `ca` on `127.0.0.1:<port>`,
/// forwarding to `upstream`. Binding failures get an actionable message;
/// there is no silent fallback to another port. Shared with the
/// `@sanity/client` integration suite.
pub(in crate::suites) async fn start_proxy(
    ca: &TestCa,
    port: u16,
    upstream: &crate::harness::Server,
    log_dir: &Utf8Path,
    preview_dir: Option<Utf8PathBuf>,
) -> anyhow::Result<ProxyHandle> {
    let listen = SocketAddr::from(([127, 0, 0, 1], port));
    let config = ProxyConfig {
        listen,
        upstream: upstream.origin(),
        log_path: log_dir.join("proxy.log"),
        preview_dir,
    };
    let proxy = if upstream.scheme == hyper::http::uri::Scheme::HTTPS {
        intercept::start_session_proxy(ca, config).await
    } else {
        intercept::start_proxy(ca, config).await
    };
    proxy.map_err(|error| explain_bind_error(error, listen))
}

fn explain_bind_error(error: anyhow::Error, listen: SocketAddr) -> anyhow::Error {
    let kind = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<std::io::Error>())
        .map(std::io::Error::kind);
    let other_port = "or set LIBERTY_E2E_PROXY_PORT to a free high port (Chromium and the \
                      Node DNS shim both send the intercepted hosts there)";
    let hint = match kind {
        Some(ErrorKind::PermissionDenied) => format!(
            "binding {listen} needs permission. macOS allows unprivileged binds to 443 unless a \
             sandbox denies them; on Linux run `sudo sysctl net.ipv4.ip_unprivileged_port_start=443` or grant the \
             binary `cap_net_bind_service` with setcap, {other_port}"
        ),
        Some(ErrorKind::AddrInUse) => format!(
            "{listen} is already in use by another process (find it with `lsof -nP -iTCP:{} \
             -sTCP:LISTEN`, e.g. a local reverse proxy or a docker port mapping); stop it, \
             {other_port}",
            listen.port()
        ),
        _ => return error.context("starting the TLS-terminating reverse proxy"),
    };
    anyhow!("{error:#}\n{hint}")
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::time::Duration;

    use super::{Options, remove_unset_studio_vars};

    #[test]
    fn a_studio_variable_the_session_does_not_set_never_comes_from_the_parent() {
        let mut command = std::process::Command::new("true");
        // As if inherited: an explicit value the removal must override.
        command.env("SANITY_E2E_DATASET_CHROMIUM", "from-the-parent");
        let env = vec![("SANITY_E2E_PROJECT_ID", "e2eproj1".to_owned())];
        remove_unset_studio_vars(&mut command, &env);
        let envs: Vec<(&OsStr, Option<&OsStr>)> = command.get_envs().collect();
        assert!(
            envs.contains(&(OsStr::new("SANITY_E2E_DATASET_CHROMIUM"), None)),
            "{envs:?}"
        );
        assert!(
            envs.contains(&(OsStr::new("SANITY_E2E_DATASET"), None)),
            "{envs:?}"
        );
        assert!(
            !envs
                .iter()
                .any(|(key, _)| *key == OsStr::new("SANITY_E2E_PROJECT_ID")),
            "a variable the session sets is left to `apply_env`: {envs:?}"
        );
    }

    #[test]
    fn options_default_and_parse_from_the_environment() {
        let defaults = Options::from_lookup(|_| None).unwrap();
        assert_eq!(defaults.proxy_port, 443);
        assert_eq!(defaults.workers, 4);
        assert_eq!(defaults.retries, 0, "scoring runs do not retry by default");
        assert_eq!(defaults.timeout, Duration::from_mins(45));

        let custom = Options::from_lookup(|key| match key {
            "LIBERTY_E2E_PROXY_PORT" => Some("8443".into()),
            "LIBERTY_E2E_TIMEOUT_MINUTES" => Some("5".into()),
            "LIBERTY_E2E_RETRIES" => Some("2".into()),
            _ => None,
        })
        .unwrap();
        assert_eq!(custom.proxy_port, 8443);
        assert_eq!(custom.timeout, Duration::from_mins(5));
        assert_eq!(custom.retries, 2);

        assert!(Options::from_lookup(|_| Some("nope".into())).is_err());
    }
}
