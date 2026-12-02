//! Starting, finding and removing a checkout's test server through
//! `docker compose`. Only the `postgres` service of the test project is ever
//! touched; no command here removes orphans or names the shared project.

use std::net::{Ipv4Addr, TcpListener};
use std::process::Command;

use anyhow::Context as _;
use camino::Utf8Path;

use super::lock;
use super::project::{Project, stale_projects};
use crate::devenv::secrets::{self, DevPassword};
use crate::devenv::{COMPOSE_FILE, DevEnv};
use crate::process::{output, run_quiet};

const COMPOSE_TEST_FILE: &str = "deploy/dev/compose.test.yaml";
const SERVICE: &str = "postgres";
const SERVICE_PORT: &str = "5432";
/// The label `compose.test.yaml` puts on the container: the checkout path.
const CHECKOUT_LABEL: &str = "dev.liberty.checkout";
/// Attempts to start on a port that another process took in between.
const START_ATTEMPTS: u8 = 3;

/// The `DATABASE_URL` of `root`'s test server, starting the server if needed.
/// Serialised per checkout, so concurrent runs in one checkout start it once.
pub(super) fn ensure(root: &Utf8Path) -> anyhow::Result<String> {
    let project = Project::of_checkout(root);
    let _lock = lock::acquire(root, &project)?;
    let mut env = DevEnv::load()?;
    let password = secrets::load()?;
    let mut last_error = None;
    for _ in 0..START_ATTEMPTS {
        // A running server keeps its port: changing it would recreate the
        // container under a test run that is using it.
        env.postgres.port = match published_port(root, &env, &password, &project)? {
            Some(port) => port,
            None => free_port()?,
        };
        match up(root, &env, &password, &project) {
            Ok(()) => return Ok(env.database_url(&password)),
            Err(error) if is_port_conflict(&error) => last_error = Some(error),
            Err(error) => return Err(start_failed(error, &project)),
        }
    }
    Err(start_failed(
        last_error.unwrap_or_else(|| anyhow::anyhow!("no start attempt ran")),
        &project,
    ))
}

fn start_failed(error: anyhow::Error, project: &Project) -> anyhow::Error {
    error.context(format!(
        "starting the test Postgres of compose project {}; is Docker running? \
         `cargo xtask testdb down` removes a half-started one",
        project.name()
    ))
}

/// Whether `up` failed because the chosen host port was taken in between
/// (the only failure a new port can fix).
fn is_port_conflict(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}");
    ["port is already allocated", "address already in use"]
        .iter()
        .any(|marker| text.contains(marker))
}

/// Removes `root`'s test server and its data.
pub(super) fn down(root: &Utf8Path) -> anyhow::Result<()> {
    remove(root, &Project::of_checkout(root))
}

/// Removes the test server of another `checkout` (the worktree reaper),
/// with `root`'s compose files.
pub fn down_checkout(root: &Utf8Path, checkout: &Utf8Path) -> anyhow::Result<()> {
    remove(root, &Project::of_checkout(checkout))
}

/// Removes the test servers of checkouts that no longer exist; returns their
/// projects.
pub(super) fn prune(root: &Utf8Path) -> anyhow::Result<Vec<String>> {
    let format = format!(
        "{{{{.Label \"{CHECKOUT_LABEL}\"}}}}\t{{{{.Label \"com.docker.compose.project\"}}}}"
    );
    let listing = output(crate::process::tool("docker").args([
        "ps",
        "-a",
        "--filter",
        &format!("label={CHECKOUT_LABEL}"),
        "--format",
        &format,
    ]))?;
    // A checkout on an unmounted volume looks removed: its server is removed
    // too (throw-away data; the next run starts a new one).
    let stale = stale_projects(&listing, Utf8Path::exists);
    for project in &stale {
        remove(root, project)?;
    }
    Ok(stale.iter().map(|p| p.name().to_owned()).collect())
}

/// Removes `project`'s containers and volumes (never orphans). Uses the same
/// compose files and working directory as every other command, so a compose
/// file of the caller's directory is never picked up; `root` is only the
/// source of those files, whichever checkout `project` belongs to.
fn remove(root: &Utf8Path, project: &Project) -> anyhow::Result<()> {
    let env = DevEnv::load()?;
    let password = secrets::load()?;
    run_quiet(compose(root, &env, &password, project).args(["down", "--volumes"]))
}

/// The compose command of `project`: the dev compose file with the test
/// overlay, every variable they interpolate set (the clone's dev password
/// too, so a test server starts with it).
fn compose(root: &Utf8Path, env: &DevEnv, password: &DevPassword, project: &Project) -> Command {
    let mut command = crate::process::tool("docker");
    command
        .current_dir(root)
        .args(["compose", "--progress", "quiet", "-p", project.name()])
        .args(["-f", COMPOSE_FILE, "-f", COMPOSE_TEST_FILE])
        .envs(env.compose_env(password))
        .env("LIBERTY_TEST_CHECKOUT", root.as_str());
    command
}

/// Starts the server (a no-op when it already runs with this configuration)
/// and waits until it is healthy.
fn up(
    root: &Utf8Path,
    env: &DevEnv,
    password: &DevPassword,
    project: &Project,
) -> anyhow::Result<()> {
    output(compose(root, env, password, project).args(["up", "-d", "--wait", SERVICE])).map(drop)
}

/// The host port of the running server, or `None` when it is not running.
fn published_port(
    root: &Utf8Path,
    env: &DevEnv,
    password: &DevPassword,
    project: &Project,
) -> anyhow::Result<Option<u16>> {
    let out = compose(root, env, password, project)
        .args(["port", SERVICE, SERVICE_PORT])
        .output()
        .context("running `docker compose port` (is Docker running?)")?;
    if !out.status.success() {
        // `port` fails exactly when the service has no running container;
        // `up` then reports any real problem (no Docker, bad compose file).
        return Ok(None);
    }
    parse_port(&String::from_utf8_lossy(&out.stdout)).map(Some)
}

/// `127.0.0.1:55999` (as `docker compose port` prints it) to the port.
fn parse_port(text: &str) -> anyhow::Result<u16> {
    let malformed = || format!("`docker compose port` printed {text:?}, not host:port");
    let (_, port) = text.trim().rsplit_once(':').with_context(malformed)?;
    port.parse().with_context(malformed)
}

/// A loopback port nobody listens on now. Another process may take it before
/// compose binds it; [`ensure`] then tries again.
fn free_port() -> anyhow::Result<u16> {
    let listener =
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).context("finding a free loopback port")?;
    Ok(listener
        .local_addr()
        .context("reading the free port")?
        .port())
}

#[cfg(test)]
mod tests {
    use super::parse_port;

    #[test]
    fn the_port_is_read_from_host_and_port() {
        assert_eq!(parse_port("127.0.0.1:55999\n").expect("port"), 55999);
        assert_eq!(parse_port("[::1]:7").expect("port"), 7);
        assert!(parse_port("nonsense").is_err());
        assert!(parse_port("host:notaport").is_err());
    }
}
