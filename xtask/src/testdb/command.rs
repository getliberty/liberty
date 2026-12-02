//! `cargo xtask testdb`: this checkout's test database server.

use std::io::Write as _;

use anyhow::Context as _;

use super::{Project, database_url, instance};
use crate::process::env_var;
use crate::workspace;

/// Arguments of `cargo xtask testdb`.
#[derive(Debug, clap::Args)]
pub struct Args {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, clap::Subcommand)]
enum Action {
    /// Start this checkout's test Postgres if needed; print its `DATABASE_URL` and project.
    Up,
    /// Print `export DATABASE_URL=...` for `eval "$(cargo xtask testdb env)"`; starts it if needed.
    Env,
    /// The nextest setup script (`.config/nextest.toml`): unless `DATABASE_URL` is set, start
    /// this checkout's test Postgres and hand its URL to the tests through `$NEXTEST_ENV`.
    NextestEnv,
    /// Remove this checkout's test Postgres and its data.
    Down,
    /// Remove the test Postgres servers of checkouts that no longer exist.
    Prune,
}

pub fn run(Args { action }: Args) -> anyhow::Result<()> {
    let root = workspace::root()?;
    let mut out = std::io::stdout().lock();
    match action {
        Action::Up => {
            writeln!(out, "{}", database_url(&root)?)?;
            writeln!(out, "project: {}", Project::of_checkout(&root).name())?;
        }
        Action::Env => {
            let url = database_url(&root)?;
            anyhow::ensure!(
                !url.contains('\''),
                "the database URL holds a single quote, which cannot be exported: {url}"
            );
            writeln!(out, "export DATABASE_URL='{url}'")?;
        }
        Action::NextestEnv => {
            let existing = env_var(DATABASE_URL)?;
            if let Some(line) = nextest_env_line(existing.as_deref(), || database_url(&root))? {
                let target = env_var(NEXTEST_ENV)?.with_context(|| {
                    format!(
                        "${NEXTEST_ENV} is unset: `testdb nextest-env` is nextest's setup \
                         script; in a shell use `eval \"$(cargo xtask testdb env)\"`"
                    )
                })?;
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(&target)
                    .with_context(|| format!("opening ${NEXTEST_ENV} ({target})"))?;
                file.write_all(line.as_bytes())
                    .with_context(|| format!("writing ${NEXTEST_ENV} ({target})"))?;
            }
        }
        Action::Down => instance::down(&root)?,
        Action::Prune => {
            for project in instance::prune(&root)? {
                writeln!(out, "removed {project}")?;
            }
        }
    }
    Ok(())
}

const DATABASE_URL: &str = "DATABASE_URL";
/// The file nextest reads a setup script's variables from.
const NEXTEST_ENV: &str = "NEXTEST_ENV";

/// The `$NEXTEST_ENV` line for the tests, or `None` when the caller already
/// chose a database (`cargo xtask verify`, or an exported `DATABASE_URL`).
fn nextest_env_line(
    existing: Option<&str>,
    url: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<Option<String>> {
    if existing.is_some() {
        return Ok(None);
    }
    let url = url().context(
        "starting this checkout's test Postgres for the tests that need DATABASE_URL; \
         run `cargo xtask setup --services` first if the dev password is missing",
    )?;
    anyhow::ensure!(!url.contains('\n'), "the database URL holds a line break");
    Ok(Some(format!("{DATABASE_URL}={url}\n")))
}

#[cfg(test)]
mod tests {
    use super::nextest_env_line;

    #[test]
    fn hands_the_test_server_url_to_nextest_unless_one_is_chosen() {
        let url = || Ok("postgres://u:p@127.0.0.1:1/d".to_owned());
        assert_eq!(
            nextest_env_line(None, url).expect("a line").as_deref(),
            Some("DATABASE_URL=postgres://u:p@127.0.0.1:1/d\n")
        );
        assert_eq!(nextest_env_line(Some("chosen"), url).expect("kept"), None);
        let error = nextest_env_line(None, || anyhow::bail!("no docker")).expect_err("fails");
        assert!(
            format!("{error:#}").contains("cargo xtask setup"),
            "{error:#}"
        );
    }
}
