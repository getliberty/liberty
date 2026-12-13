//! [`SanityCliEnv`]: single source of truth for the four environment variables
//! passed to `@sanity/cli` and printed by `liberty env`. Human review: token
//! handling.

use std::fmt;
use std::io::Write as _;

use anyhow::Context as _;
use clap::Args;
use zeroize::Zeroizing;

use super::home::prepare_home;
use super::install::{Install, InstallArgs, InstallError, InstallUrl};
use super::token_file::{TokenSecret, read_token_file};

pub(crate) const VAR_INTERNAL_ENV: &str = "SANITY_INTERNAL_ENV";
pub(crate) const VAR_HOME: &str = "HOME";
pub(crate) const VAR_AUTH_TOKEN: &str = "SANITY_AUTH_TOKEN";
pub(crate) const VAR_TELEMETRY_DISABLED: &str = "SANITY_TELEMETRY_DISABLED";
const TELEMETRY_DISABLED_VALUE: &str = "1";

/// Flags of `liberty env`.
#[derive(Debug, Clone, Args)]
pub(crate) struct EnvArgs {
    #[command(flatten)]
    pub(crate) install: InstallArgs,
}

/// The isolated environment computed for one [`Install`].
///
/// Both `liberty sanity` (child process env) and `liberty env` (POSIX shell
/// `export` lines) read [`Self::entries`], keeping one source of truth.
/// [`fmt::Debug`] always redacts `SANITY_AUTH_TOKEN`.
pub(crate) struct SanityCliEnv {
    url: InstallUrl,
    home: String,
    token: Option<TokenSecret>,
}

impl SanityCliEnv {
    /// Validates `install`, creates/checks its `0700` `HOME`, reads its `0600`
    /// token file when configured, and builds the isolated environment.
    pub(crate) fn for_install(install: &Install) -> Result<Self, InstallError> {
        let url = InstallUrl::parse(&install.url)?;
        let home = prepare_home(install.home.as_deref(), &url)?;
        let token = install
            .token_file
            .as_deref()
            .map(read_token_file)
            .transpose()?;
        Ok(Self { url, home, token })
    }

    /// The exact `(key, value)` environment pairs for this install:
    /// `SANITY_INTERNAL_ENV`, `HOME`, `SANITY_AUTH_TOKEN` (when a token file
    /// was configured), and `SANITY_TELEMETRY_DISABLED`.
    pub(crate) fn entries(&self) -> Vec<(&'static str, &str)> {
        let mut pairs = Vec::with_capacity(4);
        pairs.push((VAR_INTERNAL_ENV, self.url.as_str()));
        pairs.push((VAR_HOME, self.home.as_str()));
        if let Some(token) = &self.token {
            pairs.push((VAR_AUTH_TOKEN, token.expose_secret()));
        }
        pairs.push((VAR_TELEMETRY_DISABLED, TELEMETRY_DISABLED_VALUE));
        pairs
    }

    pub(crate) fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// Renders POSIX shell-safe `export KEY='VALUE'` lines from [`Self::entries`]
    /// into a pre-sized zeroized buffer (no reallocation copies of the token).
    /// When no token file was configured, emits `unset SANITY_AUTH_TOKEN` so an
    /// ambient token in the caller's shell cannot leak to Liberty.
    pub(crate) fn render_shell(&self) -> Zeroizing<String> {
        let entries = self.entries();
        // Upper bound: each `'` expands 1 byte -> 4 bytes (`'\''`).
        let cap: usize = entries
            .iter()
            .map(|(k, v)| 10 + k.len() + v.len() * 4)
            .sum::<usize>()
            + 32;
        let mut out = Zeroizing::new(String::with_capacity(cap));
        for (key, value) in entries {
            out.push_str("export ");
            out.push_str(key);
            out.push('=');
            push_shell_single_quoted(&mut out, value);
            out.push('\n');
        }
        if !self.has_token() {
            out.push_str("unset ");
            out.push_str(VAR_AUTH_TOKEN);
            out.push('\n');
        }
        out
    }
}

impl fmt::Debug for SanityCliEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SanityCliEnv")
            .field("sanity_internal_env", &self.url.as_str())
            .field("home", &self.home)
            .field("sanity_auth_token", &self.token)
            .field("sanity_telemetry_disabled", &TELEMETRY_DISABLED_VALUE)
            .finish()
    }
}

/// Appends `value` as a POSIX single-quoted literal (`'` escaped as `'\''`).
fn push_shell_single_quoted(out: &mut String, value: &str) {
    out.push('\'');
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
}

/// Runs `liberty env`: prints POSIX shell `export` lines to stdout.
pub(crate) fn run_env(args: EnvArgs) -> anyhow::Result<()> {
    let install = Install::from_args(args.install);
    let env = SanityCliEnv::for_install(&install)?;
    let rendered = env.render_shell();
    let mut stdout = std::io::stdout().lock();
    stdout
        .write_all(rendered.as_bytes())
        .context("writing shell exports to stdout")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn for_install_returns_exactly_four_vars_and_redacts_debug() {
        let tmp = TempDir::new().unwrap();
        let token_path = tmp.path().join("tok");
        fs::write(&token_path, "olsk_super_secret_token\n").unwrap();
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();

        let install = Install {
            url: "https://lake.example.com/".to_owned(),
            home: Some(tmp.path().join("iso")),
            token_file: Some(token_path),
        };
        let env = SanityCliEnv::for_install(&install).unwrap();
        let keys: Vec<&str> = env.entries().into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            keys,
            vec![
                "SANITY_INTERNAL_ENV",
                "HOME",
                "SANITY_AUTH_TOKEN",
                "SANITY_TELEMETRY_DISABLED",
            ]
        );
        let debug = format!("{env:?}");
        assert!(debug.contains("[redacted]"), "{debug}");
        assert!(!debug.contains("olsk_super_secret_token"), "{debug}");
    }

    #[test]
    fn shell_single_quoting_escapes_embedded_quotes() {
        let mut out = String::new();
        push_shell_single_quoted(&mut out, "a'b$c`d\"e");
        assert_eq!(out, "'a'\\''b$c`d\"e'");
    }
}
