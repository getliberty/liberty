//! `liberty sanity`: discovers the `sanity` binary (`./node_modules/.bin/sanity`
//! walking up, then `PATH`), spawns it with [`SanityCliEnv`], inherits stdio,
//! and propagates the child's exact exit code.

use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};

use anyhow::Context as _;
use clap::Args;
use thiserror::Error;

use super::env::{SanityCliEnv, VAR_AUTH_TOKEN};
use super::install::{Install, InstallArgs};

#[cfg(windows)]
const SANITY_BIN_NAME: &str = "sanity.cmd";
#[cfg(not(windows))]
const SANITY_BIN_NAME: &str = "sanity";

/// Errors produced when locating or spawning the `sanity` binary.
#[derive(Debug, Error)]
pub(crate) enum RunError {
    #[error("cannot inspect binary `{}`: {source}", path.display())]
    InspectBinary {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "explicit `--sanity-bin` `{}` does not exist or is not an executable file",
        path.display()
    )]
    ExplicitBinaryInvalid { path: PathBuf },
    #[error(
        "could not find the `sanity` binary in `./node_modules/.bin/sanity` (or parent \
         directories) or on `PATH`; install `@sanity/cli` or pass `--sanity-bin <path>`"
    )]
    SanityBinaryNotFound,
    #[error("failed to spawn `{}`: {source}", binary.display())]
    SpawnFailed {
        binary: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Flags and passthrough arguments of `liberty sanity`.
#[derive(Debug, Clone, Args)]
pub(crate) struct SanityArgs {
    #[command(flatten)]
    pub(crate) install: InstallArgs,

    /// Explicit path to the `sanity` binary (otherwise searches
    /// `./node_modules/.bin/sanity` walking up, then `PATH`).
    #[arg(long, env = "LIBERTY_SANITY_BIN", hide_env_values = true)]
    pub(crate) sanity_bin: Option<PathBuf>,

    /// Arguments passed verbatim to the `sanity` binary (place after `--`).
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        value_name = "ARGS"
    )]
    pub(crate) args: Vec<String>,
}

/// Runs `liberty sanity` and returns the child's exit code.
pub(crate) fn run_sanity(args: SanityArgs) -> anyhow::Result<ExitCode> {
    let install = Install::from_args(args.install);
    let env = SanityCliEnv::for_install(&install)?;
    let cwd = std::env::current_dir().context("reading current working directory")?;
    let path_env = std::env::var_os("PATH");
    let binary = resolve_sanity_binary(args.sanity_bin.as_deref(), &cwd, path_env.as_deref())?;
    Ok(spawn_sanity(&binary, &env, &args.args)?)
}

/// Locates `sanity`: explicit override first, then `node_modules/.bin/sanity`
/// walking up from `cwd`, then `PATH`.
pub(crate) fn resolve_sanity_binary(
    explicit: Option<&Path>,
    cwd: &Path,
    path_env: Option<&OsStr>,
) -> Result<PathBuf, RunError> {
    if let Some(bin) = explicit {
        if probe_executable(bin)? {
            return Ok(bin.to_owned());
        }
        return Err(RunError::ExplicitBinaryInvalid {
            path: bin.to_owned(),
        });
    }
    for dir in cwd.ancestors() {
        let candidate = dir.join("node_modules").join(".bin").join(SANITY_BIN_NAME);
        if probe_executable(&candidate)? {
            return Ok(candidate);
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(SANITY_BIN_NAME);
            if probe_executable(&candidate)? {
                return Ok(candidate);
            }
        }
    }
    Err(RunError::SanityBinaryNotFound)
}

fn probe_executable(candidate: &Path) -> Result<bool, RunError> {
    match fs::metadata(candidate) {
        Ok(meta) => is_executable_file(candidate, &meta),
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::NotFound | ErrorKind::NotADirectory | ErrorKind::PermissionDenied
            ) =>
        {
            Ok(false)
        }
        Err(source) => Err(RunError::InspectBinary {
            path: candidate.to_owned(),
            source,
        }),
    }
}

#[cfg(unix)]
fn is_executable_file(candidate: &Path, meta: &Metadata) -> Result<bool, RunError> {
    if !meta.is_file() {
        return Ok(false);
    }
    match rustix::fs::accessat(
        rustix::fs::CWD,
        candidate,
        rustix::fs::Access::EXEC_OK,
        rustix::fs::AtFlags::EACCESS,
    ) {
        Ok(()) => Ok(true),
        Err(
            rustix::io::Errno::ACCESS
            | rustix::io::Errno::NOENT
            | rustix::io::Errno::NOTDIR
            | rustix::io::Errno::PERM,
        ) => Ok(false),
        Err(errno) => Err(RunError::InspectBinary {
            path: candidate.to_owned(),
            source: std::io::Error::from(errno),
        }),
    }
}

#[cfg(not(unix))]
fn is_executable_file(_candidate: &Path, meta: &Metadata) -> Result<bool, RunError> {
    Ok(meta.is_file())
}

/// Spawns `binary` with `env` applied, inheriting stdio and returning its
/// exact exit code.
pub(crate) fn spawn_sanity(
    binary: &Path,
    env: &SanityCliEnv,
    args: &[String],
) -> Result<ExitCode, RunError> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    if !env.has_token() {
        // Never leak an ambient Sanity token from the parent shell into Liberty.
        cmd.env_remove(VAR_AUTH_TOKEN);
    }
    cmd.envs(env.entries());
    let status = cmd.status().map_err(|source| RunError::SpawnFailed {
        binary: binary.to_owned(),
        source,
    })?;
    Ok(exit_code_from_status(status))
}

fn exit_code_from_status(status: ExitStatus) -> ExitCode {
    if let Some(code) = status.code() {
        return match u8::try_from(code) {
            Ok(byte) => ExitCode::from(byte),
            Err(overflow) => {
                tracing::debug!(code, error = %overflow, "child exit code outside 0..=255");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return match u8::try_from(signal) {
                Ok(sig) => ExitCode::from(128u8.saturating_add(sig)),
                Err(overflow) => {
                    tracing::debug!(signal, error = %overflow, "child signal outside u8");
                    ExitCode::FAILURE
                }
            };
        }
    }
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::*;

    fn make_exec(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn binary_discovery_prefers_explicit_then_local_then_path() {
        let tmp = TempDir::new().unwrap();
        let workspace = tmp.path().join("ws");
        let nested = workspace.join("a/b");
        fs::create_dir_all(&nested).unwrap();

        let local = workspace.join("node_modules/.bin/sanity");
        let on_path = tmp.path().join("bin/sanity");
        let explicit = tmp.path().join("custom/sanity");
        make_exec(&local);
        make_exec(&on_path);
        make_exec(&explicit);

        let path_env = on_path.parent().unwrap().as_os_str();
        assert_eq!(
            resolve_sanity_binary(Some(&explicit), &nested, Some(path_env)).unwrap(),
            explicit
        );
        assert_eq!(
            resolve_sanity_binary(None, &nested, Some(path_env)).unwrap(),
            local
        );
        fs::remove_file(&local).unwrap();
        assert_eq!(
            resolve_sanity_binary(None, &nested, Some(path_env)).unwrap(),
            on_path
        );
        assert!(matches!(
            resolve_sanity_binary(None, &nested, None),
            Err(RunError::SanityBinaryNotFound)
        ));
    }
}
