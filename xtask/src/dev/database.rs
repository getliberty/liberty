//! The dev database: created when missing, migrated and seeded through the
//! `liberty` binary itself (`liberty migrate`, `liberty seed`), so the
//! dev loop exercises the same commands an operator runs.

use anyhow::{Context as _, bail};
use camino::{Utf8Path, Utf8PathBuf};

use super::command::{DevDatabase, Mode};
use crate::devenv::secrets::DevPassword;
use crate::devenv::{DevEnv, SEED_DOCUMENTS_PATH};
use crate::{process, setup};

/// Builds `liberty` in `mode`'s profile and returns its path under `target`.
pub(super) fn build(root: &Utf8Path, target: &Utf8Path, mode: Mode) -> anyhow::Result<Utf8PathBuf> {
    let mut cargo = process::cargo(root);
    cargo.args(["build", "--package", "liberty-server", "--bin", "liberty"]);
    let profile = match mode {
        Mode::Dev => "debug",
        Mode::Release => {
            cargo.arg("--release");
            "release"
        }
    };
    process::run(&mut cargo)?;
    Ok(target.join(profile).join("liberty"))
}

/// Creates the dev database when missing, then migrates and seeds it.
pub(super) fn prepare(
    root: &Utf8Path,
    env: &DevEnv,
    password: &DevPassword,
    liberty: &Utf8Path,
    database: DevDatabase,
) -> anyhow::Result<()> {
    if database == DevDatabase::Fresh {
        drop_database(root, env, password)?;
    }
    create(root, env, password)?;
    let url = env.dev_database_url(password);
    let mut migrate = process::tool(liberty);
    migrate
        .arg("migrate")
        .env("LIBERTY_DATABASE_URL", &url)
        .env("RUST_LOG", "info");
    process::run(&mut migrate)?;
    let id = &env.identity;
    let mut seed = process::tool(liberty);
    seed.args([
        "seed",
        "--project",
        &id.project,
        "--dataset",
        &id.dataset,
        "--documents",
    ])
    .arg(root.join(SEED_DOCUMENTS_PATH))
    .env("LIBERTY_DATABASE_URL", &url)
    .env("RUST_LOG", "info");
    process::run(&mut seed)
}

/// The dev database's name, checked to be a plain identifier so it can be
/// written into SQL unquoted-safe.
fn dev_database(env: &DevEnv) -> anyhow::Result<&str> {
    let name = env.postgres.dev_database.as_str();
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        bail!("postgres.dev_database {name:?} in deploy/dev/devenv.toml must be [a-z0-9_]");
    }
    if name == env.postgres.database {
        bail!(
            "postgres.dev_database and postgres.database in deploy/dev/devenv.toml are both \
             {name:?}: the dev database must be its own database"
        );
    }
    Ok(name)
}

/// `DROP DATABASE … WITH (FORCE)` for the dev database (its open
/// connections are closed), run from the maintenance database.
fn drop_database(root: &Utf8Path, env: &DevEnv, password: &DevPassword) -> anyhow::Result<()> {
    let name = dev_database(env)?;
    let mut drop = setup::psql(root, env, password, &env.postgres.database);
    drop.args([
        "-c",
        &format!("DROP DATABASE IF EXISTS \"{name}\" WITH (FORCE)"),
    ]);
    process::run(&mut drop).with_context(|| format!("dropping the dev database {name}"))
}

/// `CREATE DATABASE` for the dev database unless it exists.
fn create(root: &Utf8Path, env: &DevEnv, password: &DevPassword) -> anyhow::Result<()> {
    let name = dev_database(env)?;
    let mut exists = setup::psql(root, env, password, &env.postgres.database);
    exists.args([
        "-AtX",
        "-c",
        &format!("SELECT 1 FROM pg_database WHERE datname = '{name}'"),
    ]);
    let listed = process::output(&mut exists).context("listing the dev databases")?;
    if listed.trim() == "1" {
        return Ok(());
    }
    let mut create = setup::psql(root, env, password, &env.postgres.database);
    create.args(["-c", &format!("CREATE DATABASE \"{name}\"")]);
    process::run(&mut create)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(dev_database: &str) -> DevEnv {
        let mut env = DevEnv::defined().unwrap();
        env.postgres.dev_database = dev_database.to_owned();
        env
    }

    #[test]
    fn the_dev_database_name_is_a_plain_identifier_of_its_own() {
        let env = env_with("liberty_dev");
        assert_eq!(dev_database(&env).unwrap(), "liberty_dev");
        for bad in ["", "Dev", "dev-db", "dev\"; DROP DATABASE postgres; --"] {
            assert!(
                dev_database(&env_with(bad)).is_err(),
                "{bad:?} was accepted"
            );
        }
        let maintenance = env_with("x").postgres.database.clone();
        assert!(
            dev_database(&env_with(&maintenance)).is_err(),
            "the maintenance database must never be the one --fresh drops"
        );
    }
}
