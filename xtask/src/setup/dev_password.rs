//! The dev Postgres password (`crate::devenv::secrets`): created before the
//! services start, and rotated in the running server, over the container's
//! local socket (which needs no old password).
//!
//! When the data volume exists but the password file does not (another
//! machine account's file, a deleted file, a volume from before generated
//! passwords), nothing is assumed about the volume's password: setup starts
//! the server and rotates it at once.

use anyhow::Context as _;
use camino::Utf8Path;
use serde::Deserialize;

use super::command::Step;
use super::services::{self, POSTGRES, psql};
use crate::devenv::secrets::{self, DevPassword};
use crate::devenv::{COMPOSE_FILE, DevEnv};
use crate::process as exec;

/// Where the dev Postgres keeps its data, inside the container.
const DATA_DIR: &str = "/var/lib/postgresql";

/// The password, created first when missing (rotating the server's role
/// when its volume already exists).
pub(super) fn ensure(root: &Utf8Path, env: &DevEnv) -> anyhow::Result<(DevPassword, Step)> {
    let path = secrets::path()?;
    if path.exists() {
        return Ok((secrets::load_from(&path)?, Step::Satisfied));
    }
    let password = DevPassword::generate();
    secrets::ensure_dir(&path)?;
    let rotated = data_volume_exists(root)?;
    if rotated {
        services::ensure(root, env, &password)?;
        set_role_password(root, env, &password)?;
    }
    if !secrets::create(&path, &password)? {
        // Another setup recorded its password first.
        anyhow::ensure!(
            !rotated,
            "another setup recorded a dev Postgres password while this one set the \
             server's; run `cargo xtask setup --rotate-dev-password` to make them agree"
        );
        return Ok((secrets::load_from(&path)?, Step::Satisfied));
    }
    Ok((password, Step::Done))
}

/// Prepare the scratch Postgres credential without starting the shared
/// development stack or rotating a password on an existing data volume.
pub(crate) fn demo_password(root: &Utf8Path) -> anyhow::Result<()> {
    let path = secrets::path()?;
    if !path.exists() {
        anyhow::ensure!(
            !data_volume_exists(root)?,
            "existing dev volume has no local password file; review it before running `cargo xtask setup --services` to reset its password"
        );
        secrets::create(&path, &DevPassword::generate())?;
    }
    secrets::load_from(&path).map(drop)
}

/// Gives the running server's role a fresh password and records it.
pub(super) fn rotate(root: &Utf8Path, env: &DevEnv) -> anyhow::Result<DevPassword> {
    let password = DevPassword::generate();
    let path = secrets::path()?;
    secrets::ensure_dir(&path)?;
    set_role_password(root, env, &password)?;
    secrets::replace(&path, &password).context(
        "the dev Postgres role already has a new password that was not recorded; \
         run `cargo xtask setup --rotate-dev-password` again",
    )?;
    Ok(password)
}

/// `ALTER ROLE` through `psql` on stdin, never argv (`ps` shows argv).
fn set_role_password(root: &Utf8Path, env: &DevEnv, password: &DevPassword) -> anyhow::Result<()> {
    exec::run_with_stdin(
        &mut psql(root, env, password, &env.postgres.database),
        &alter_role_sql(password),
    )
    .context("setting the dev Postgres password")
}

/// The statement; the literal needs no escaping because a `DevPassword` is
/// ASCII letters and digits only. The server receives it in clear text (acceptable
/// for the loopback dev server).
fn alter_role_sql(password: &DevPassword) -> String {
    format!(
        "ALTER ROLE CURRENT_USER PASSWORD '{}';\n",
        password.expose()
    )
}

/// What `docker compose config --no-interpolate --format json` prints that
/// this module reads.
#[derive(Deserialize)]
struct Config {
    name: String,
    services: std::collections::BTreeMap<String, Service>,
}

#[derive(Deserialize)]
struct Service {
    #[serde(default)]
    volumes: Vec<Mount>,
}

#[derive(Deserialize)]
struct Mount {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    source: String,
    target: String,
}

/// Whether the dev Postgres data volume exists. The project and volume names
/// come from the compose file (no variables needed), the answer from the
/// labels compose puts on the volumes it creates.
fn data_volume_exists(root: &Utf8Path) -> anyhow::Result<bool> {
    let text = exec::output(
        crate::process::tool("docker")
            .current_dir(root)
            .args(["compose", "-f", COMPOSE_FILE, "config", "--no-interpolate"])
            .args(["--format", "json"]),
    )?;
    let (project, volume) = data_volume(&text)?;
    let found = exec::output(crate::process::tool("docker").args([
        "volume",
        "ls",
        "--quiet",
        "--filter",
        &format!("label=com.docker.compose.project={project}"),
        "--filter",
        &format!("label=com.docker.compose.volume={volume}"),
    ]))?;
    Ok(!found.trim().is_empty())
}

/// The compose project and the named volume mounted at the Postgres data dir.
fn data_volume(config: &str) -> anyhow::Result<(String, String)> {
    let config: Config =
        serde_json::from_str(config).with_context(|| format!("parsing {COMPOSE_FILE}'s config"))?;
    let volume = config
        .services
        .get(POSTGRES)
        .and_then(|service| {
            service
                .volumes
                .iter()
                .find(|mount| mount.kind == "volume" && mount.target == DATA_DIR)
        })
        .map(|mount| mount.source.clone())
        .with_context(|| format!("{COMPOSE_FILE} mounts no named volume at {DATA_DIR}"))?;
    Ok((config.name, volume))
}

#[cfg(test)]
mod tests {
    use super::{alter_role_sql, data_volume};
    use crate::devenv::secrets::DevPassword;

    #[test]
    fn finds_the_project_and_the_data_volume_in_the_compose_config() {
        let config = r#"{"name":"liberty","services":{
            "postgres":{"volumes":[
                {"type":"bind","source":"/x/postgres.conf","target":"/etc/postgresql/postgresql.conf"},
                {"type":"volume","source":"postgres-data","target":"/var/lib/postgresql"}]},
            "rustfs":{"volumes":[{"type":"volume","source":"rustfs-data","target":"/data"}]}}}"#;
        assert_eq!(
            data_volume(config).expect("found"),
            ("liberty".to_owned(), "postgres-data".to_owned())
        );
        let without = r#"{"name":"liberty","services":{"postgres":{}}}"#;
        assert!(data_volume(without).is_err());
    }

    /// The literal is safe only because a password can never hold a quote,
    /// a backslash or a semicolon: parsing refuses them.
    #[test]
    fn the_rotation_statement_quotes_a_password_that_cannot_break_out() {
        let password = DevPassword::generate();
        assert_eq!(
            alter_role_sql(&password),
            format!(
                "ALTER ROLE CURRENT_USER PASSWORD '{}';\n",
                password.expose()
            )
        );
        for bad in ["a'b", "a\\b", "a;b", "a b", ""] {
            assert!(DevPassword::try_from(bad.to_owned()).is_err(), "{bad:?}");
        }
    }
}
