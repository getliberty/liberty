//! The local services of `deploy/dev/compose.yaml` (PostgreSQL and `RustFS`).

use std::io::Write as _;
use std::process::Command;

use anyhow::Context as _;
use camino::Utf8Path;
use serde::Deserialize;

use super::command::Step;
use crate::devenv::secrets::DevPassword;
use crate::devenv::{COMPOSE_FILE, DevEnv, check_cargo_env};
use crate::process as exec;

/// The blob bucket's lifecycle rule (deploy/README.md), in `rc`'s import
/// format, relative to the workspace root.
const LIFECYCLE_FILE: &str = "deploy/bucket-lifecycle.json";

/// What `rc bucket lifecycle rule export` prints once the rule is set.
const LIFECYCLE_APPLIED: &str = "abortIncompleteMultipartUploadDays";

/// One line of `docker compose ps --format json`.
#[derive(Debug, Deserialize)]
struct Container {
    #[serde(rename = "Service")]
    service: String,
    #[serde(rename = "State")]
    state: String,
    #[serde(rename = "Health", default)]
    health: String,
    #[serde(rename = "Publishers", default)]
    publishers: Vec<Publisher>,
}

/// A port a container publishes on the host.
#[derive(Debug, Deserialize)]
struct Publisher {
    #[serde(rename = "URL", default)]
    url: String,
    #[serde(rename = "PublishedPort", default)]
    published_port: u16,
}

/// The only host address the dev services may publish on.
const LOOPBACK: &str = "127.0.0.1";

/// `docker compose` on our compose file, with the variables it interpolates
/// from `deploy/dev/devenv.toml` and the dev password.
fn compose(root: &Utf8Path, env: &DevEnv, password: &DevPassword) -> Command {
    let mut command = crate::process::tool("docker");
    command
        .current_dir(root)
        .args(["compose", "-f", COMPOSE_FILE])
        .envs(env.compose_env(password));
    command
}

/// Parses `docker compose ps --format json` (one JSON object per line).
fn containers(ps: &str) -> anyhow::Result<Vec<Container>> {
    ps.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line)
                .with_context(|| format!("parsing a `docker compose ps` line: {line}"))
        })
        .collect()
}

/// The services to recreate, from `ps --all`: a container that publishes a
/// port on an address other than the loopback (created before
/// `compose.yaml` bound every port to 127.0.0.1, reachable from the
/// network), and a stopped one, whose binding `ps` cannot show and which
/// `--no-recreate` would restart as it was created.
fn exposed_services(ps: &str) -> anyhow::Result<Vec<String>> {
    let mut exposed: Vec<String> = containers(ps)?
        .into_iter()
        .filter(|c| {
            c.state != "running"
                || c.publishers
                    .iter()
                    .any(|p| p.published_port != 0 && p.url != LOOPBACK)
        })
        .map(|c| c.service)
        .collect();
    exposed.sort();
    exposed.dedup();
    Ok(exposed)
}

/// The `docker compose` arguments that recreate `services` from the compose
/// file; their named volumes, and so their data, stay.
fn recreate_args(services: &[String]) -> Vec<&str> {
    let mut args = vec!["up", "-d", "--wait", "--force-recreate"];
    args.extend(services.iter().map(String::as_str));
    args
}

/// Whether every service in `services` (one per line) runs and, when it has a
/// healthcheck, is healthy, according to `ps` (one JSON object per line).
fn all_healthy(services: &str, ps: &str) -> anyhow::Result<bool> {
    let containers = containers(ps)?;
    Ok(services
        .lines()
        .map(str::trim)
        .filter(|service| !service.is_empty())
        .all(|service| {
            containers.iter().any(|c| {
                c.service == service
                    && c.state == "running"
                    && (c.health.is_empty() || c.health == "healthy")
            })
        }))
}

/// Starts the services of our compose file (by name, so containers of other
/// services in the same compose project are never touched) and waits until
/// they are healthy. An existing container is started as it is, never
/// recreated (`--no-recreate`): a changed service definition, such as
/// `deploy/dev/postgres.conf`, is reported by [`super::pg_config`] and
/// applied only by `--recreate-postgres`. The one exception: a container
/// that publishes a port beyond the loopback is recreated (volume kept).
pub(super) fn ensure(
    root: &Utf8Path,
    env: &DevEnv,
    password: &DevPassword,
) -> anyhow::Result<Step> {
    check_cargo_env(root)?;
    let compose = || compose(root, env, password);
    let services = exec::output(compose().args(["config", "--services"]))?;
    let ps = || exec::output(compose().args(["ps", "--all", "--format", "json"]));
    let exposed = exposed_services(&ps()?)?;
    if !exposed.is_empty() {
        writeln!(
            std::io::stdout(),
            "recreating {} (data volumes kept): stopped, or published beyond {LOOPBACK} \
             and reachable from the network",
            exposed.join(", ")
        )?;
        exec::run(compose().args(recreate_args(&exposed)))?;
    }
    if all_healthy(&services, &ps()?)? {
        return Ok(if exposed.is_empty() {
            Step::Satisfied
        } else {
            Step::Done
        });
    }
    exec::run(
        compose()
            .args(["up", "-d", "--wait", "--no-recreate"])
            .args(services.lines().map(str::trim).filter(|s| !s.is_empty())),
    )?;
    Ok(Step::Done)
}

/// Applies the abort-incomplete-multipart-upload rule to the dev bucket
/// (inside the `RustFS` container, with its `rc` client), unless it is set.
pub(super) fn ensure_bucket_lifecycle(
    root: &Utf8Path,
    env: &DevEnv,
    password: &DevPassword,
) -> anyhow::Result<Step> {
    let rc = |script: &str, argument: &str| {
        exec::output(
            compose(root, env, password)
                .args(["exec", "-T", "rustfs", "sh", "-c", script, "sh"])
                .arg(argument),
        )
    };
    let current = rc(
        r#"rc bucket lifecycle rule export "local/$LIBERTY_S3_BUCKET""#,
        "",
    )?;
    if current.contains(LIFECYCLE_APPLIED) {
        return Ok(Step::Satisfied);
    }
    let rule = std::fs::read_to_string(root.join(LIFECYCLE_FILE))
        .with_context(|| format!("reading {LIFECYCLE_FILE}"))?;
    rc(
        r#"printf '%s' "$1" > /tmp/liberty-lifecycle.json && rc bucket lifecycle rule import "local/$LIBERTY_S3_BUCKET" /tmp/liberty-lifecycle.json"#,
        &rule,
    )?;
    Ok(Step::Done)
}

/// Recreates the `postgres` container from the current compose file (its
/// data volume stays), so it runs with `deploy/dev/postgres.conf`.
pub(super) fn recreate_postgres(
    root: &Utf8Path,
    env: &DevEnv,
    password: &DevPassword,
) -> anyhow::Result<()> {
    exec::run(compose(root, env, password).args(recreate_args(&[POSTGRES.to_owned()])))
}

/// The `postgres` service's name in the compose file.
pub(super) const POSTGRES: &str = "postgres";

/// `psql` inside the `postgres` container, as the dev user on `database`
/// (the container's local socket, so no password travels).
pub fn psql(root: &Utf8Path, env: &DevEnv, password: &DevPassword, database: &str) -> Command {
    let mut command = compose(root, env, password);
    command.args([
        "exec",
        "-T",
        POSTGRES,
        "psql",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
    ]);
    command.args([env.postgres.user.as_str(), "-d", database]);
    command
}

#[cfg(test)]
mod tests {
    use super::{COMPOSE_FILE, all_healthy, exposed_services, recreate_args};
    use crate::workspace;

    /// Every way `compose` publishes a port that is not on the loopback:
    /// a short-syntax entry without `127.0.0.1:`, a long-syntax `host_ip`
    /// other than it, a long-syntax mapping without `host_ip`, or host
    /// networking. Also returns how many published entries it saw.
    fn exposures(compose: &str) -> (Vec<String>, usize) {
        let mut exposed = Vec::new();
        let mut published = 0;
        let mut in_ports = false;
        let mut pending_long: Option<String> = None;
        for line in compose.lines().map(str::trim) {
            if line.starts_with("network_mode:") && line.contains("host") {
                exposed.push(line.to_owned());
            }
            if line.starts_with("ports:") {
                in_ports = true;
                continue;
            }
            if !in_ports {
                continue;
            }
            if let Some(entry) = line.strip_prefix("- ") {
                if let Some(open) = pending_long.take() {
                    exposed.push(open);
                }
                if entry.starts_with("target:") || entry.starts_with("published:") {
                    published += 1;
                    pending_long = Some(entry.to_owned());
                } else {
                    published += 1;
                    if !entry.trim_matches('"').starts_with("127.0.0.1:") {
                        exposed.push(entry.to_owned());
                    }
                }
            } else if let Some(ip) = line.strip_prefix("host_ip:") {
                let open = pending_long.take().unwrap_or_default();
                if ip.trim().trim_matches('"') != "127.0.0.1" {
                    exposed.push(format!("{open} host_ip:{ip}"));
                }
            } else if line.contains(':')
                && !line.starts_with("target:")
                && !line.starts_with("published:")
                && !line.starts_with("protocol:")
            {
                if let Some(open) = pending_long.take() {
                    exposed.push(open);
                }
                in_ports = false;
            }
        }
        if let Some(open) = pending_long {
            exposed.push(open);
        }
        (exposed, published)
    }

    /// Postgres and `RustFS`, and the test overlay, are reachable from this
    /// machine only.
    #[test]
    fn every_service_port_is_published_on_the_loopback_only() {
        let root = workspace::root().expect("workspace root");
        for file in [COMPOSE_FILE, "deploy/dev/compose.test.yaml"] {
            let compose = std::fs::read_to_string(root.join(file)).expect("compose file");
            let (exposed, published) = exposures(&compose);
            assert!(published > 0, "{file} publishes no port");
            assert!(exposed.is_empty(), "{file}: {exposed:?}");
        }
    }

    #[test]
    fn the_port_scan_catches_every_exposure() {
        let (exposed, published) = exposures(concat!(
            "services:\n  a:\n    ports:\n      - \"5432:5432\"\n      - \"127.0.0.1:1:1\"\n",
            "  b:\n    ports: !override\n      - target: 80\n        published: 8080\n",
            "  c:\n    ports:\n      - target: 81\n        host_ip: 0.0.0.0\n",
            "  d:\n    network_mode: host\n",
        ));
        assert_eq!(published, 4);
        assert_eq!(exposed.len(), 4, "{exposed:?}");
    }

    /// A container created before the loopback bind publishes on every
    /// interface; it alone is recreated, with its volume kept.
    #[test]
    fn exposed_containers_are_found_and_recreated_alone() {
        let ps = concat!(
            r#"{"Service":"postgres","State":"running","Publishers":[{"URL":"0.0.0.0","TargetPort":5432,"PublishedPort":55432},{"URL":"::","TargetPort":5432,"PublishedPort":55432}]}"#,
            "\n",
            r#"{"Service":"rustfs","State":"running","Publishers":[{"URL":"127.0.0.1","TargetPort":9000,"PublishedPort":59000},{"URL":"","TargetPort":9001,"PublishedPort":0}]}"#
        );
        let stopped = r#"{"Service":"rustfs","State":"exited","Publishers":[]}"#;
        assert_eq!(exposed_services(stopped).expect("parses"), ["rustfs"]);
        let exposed = exposed_services(ps).expect("parses");
        assert_eq!(exposed, ["postgres"]);
        assert_eq!(
            recreate_args(&exposed),
            ["up", "-d", "--wait", "--force-recreate", "postgres"]
        );
        let rebound = ps
            .replace("0.0.0.0", "127.0.0.1")
            .replace("\"::\"", "\"127.0.0.1\"");
        assert_eq!(
            exposed_services(&rebound).expect("parses"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn healthy_only_when_every_service_runs_healthy() {
        let up = concat!(
            r#"{"Service":"postgres","State":"running","Health":"healthy"}"#,
            "\n",
            r#"{"Service":"rustfs","State":"running","Health":"healthy"}"#
        );
        assert!(all_healthy("postgres\nrustfs\n", up).unwrap());
        let starting = up.replace(r#""Health":"healthy"}"#, r#""Health":"starting"}"#);
        assert!(!all_healthy("postgres\nrustfs\n", &starting).unwrap());
        assert!(!all_healthy("postgres\nrustfs\nextra\n", up).unwrap());
        assert!(!all_healthy("postgres\n", "").unwrap());
        assert!(all_healthy("postgres\n", "not json").is_err());
    }
}
