//! `cargo xtask serve`: runs `liberty serve` locally on the dev port of
//! `deploy/dev/devenv.toml`, answering for `localhost` and for Sanity's API
//! hosts (so the interception harness can redirect `<projectId>.api.sanity.io`
//! here), with permissive dev CORS and no dev token (the dev token is only
//! served for `localhost` hosts; `cargo xtask dev` runs the dev login).

use std::process::Command;

use anyhow::{Context, bail};

use crate::devenv::DevEnv;
use crate::devenv::secrets::{self, DevPassword};
use crate::intercept::served_suffixes;

/// Arguments of `cargo xtask serve`.
#[derive(Debug, clap::Args)]
pub struct Args {}

pub fn run(_args: Args) -> anyhow::Result<()> {
    let root = crate::workspace::root()?;
    let password = secrets::load()?;
    let status = serve_command(crate::process::cargo(&root), &DevEnv::load()?, &password)
        .status()
        .context("failed to start cargo")?;
    if !status.success() {
        bail!("`liberty serve` exited with {status}");
    }
    Ok(())
}

/// The suffixes the dev server answers for: `localhost` plus the intercepted ones.
fn api_suffixes() -> String {
    served_suffixes().join(",")
}

/// `cargo run … liberty serve` with the dev environment.
fn serve_command(mut command: Command, env: &DevEnv, password: &DevPassword) -> Command {
    command
        .args([
            "run",
            "--package",
            "liberty-server",
            "--bin",
            "liberty",
            "--",
            "serve",
        ])
        .env("RUST_LOG", "info")
        .env("LIBERTY_API_SUFFIXES", api_suffixes())
        .env("LIBERTY_CORS_DEV_PERMISSIVE", "true")
        .env("LIBERTY_DATABASE_URL", env.database_url(password))
        .env("LIBERTY_LISTEN", env.listen().to_string())
        .env("LIBERTY_PUBLIC_CDN_URL", env.serve_public_cdn_url())
        .envs(env.blob_server_env());
    command
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use liberty_wire::hosts::LOCAL_API_SUFFIX;

    use super::*;
    use crate::intercept::INTERCEPT_SUFFIXES;

    fn env(command: &Command, key: &str) -> Option<String> {
        command
            .get_envs()
            .find(|(name, _)| *name == OsStr::new(key))
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
    }

    #[test]
    fn serve_answers_for_localhost_and_the_intercepted_sanity_hosts() {
        let devenv = DevEnv::defined().expect("devenv parses");
        let password = DevPassword::generate();
        let command = serve_command(
            crate::process::cargo(camino::Utf8Path::new(".")),
            &devenv,
            &password,
        );
        let suffixes = env(&command, "LIBERTY_API_SUFFIXES").expect("suffixes are set");
        let expected: Vec<&str> = std::iter::once(LOCAL_API_SUFFIX)
            .chain(INTERCEPT_SUFFIXES.iter().copied())
            .collect();
        assert_eq!(suffixes.split(',').collect::<Vec<_>>(), expected);
        assert_eq!(
            env(&command, "LIBERTY_CORS_DEV_PERMISSIVE").as_deref(),
            Some("true")
        );
        assert_eq!(
            env(&command, "LIBERTY_LISTEN"),
            Some(devenv.listen().to_string())
        );
        assert_eq!(
            env(&command, "LIBERTY_DATABASE_URL"),
            Some(devenv.database_url(&password))
        );
        assert_eq!(env(&command, "LIBERTY_BLOB_URL"), Some(devenv.blob_url()));
        assert_eq!(
            env(&command, "LIBERTY_PUBLIC_CDN_URL"),
            Some(devenv.serve_public_cdn_url())
        );
        assert_eq!(
            env(&command, "LIBERTY_S3_ACCESS_KEY"),
            Some(devenv.s3.access_key)
        );
        assert_eq!(
            env(&command, "LIBERTY_S3_SECRET_KEY"),
            Some(devenv.s3.secret_key)
        );
        assert_eq!(env(&command, "LIBERTY_DEV_TOKEN"), None);
    }
}
