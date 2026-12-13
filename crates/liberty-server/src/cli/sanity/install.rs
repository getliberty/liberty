//! Typed [`Install`], HTTPS URL validation, and [`InstallError`].
//! Human review: token handling.

use std::path::PathBuf;

use clap::Args;
use thiserror::Error;
use url::Url;

use super::token_file::MAX_TOKEN_FILE_BYTES;

/// Shared CLI flags identifying a Liberty install (`liberty sanity` and
/// `liberty env`).
#[derive(Debug, Clone, Args)]
pub(crate) struct InstallArgs {
    /// Base HTTPS URL of the Liberty install (e.g. `https://lake.example.com`).
    #[arg(long, env = "LIBERTY_URL", hide_env_values = true)]
    pub(crate) url: String,
    /// Isolated per-install `HOME` directory (created `0700` if missing;
    /// defaults to `<config>/liberty/installs/<host>/home`).
    #[arg(long, env = "LIBERTY_SANITY_HOME", hide_env_values = true)]
    pub(crate) home: Option<PathBuf>,
    /// Path to a `0600` file containing the Bearer token for `SANITY_AUTH_TOKEN`.
    #[arg(long, env = "LIBERTY_TOKEN_FILE", hide_env_values = true)]
    pub(crate) token_file: Option<PathBuf>,
}

/// Target Liberty install passed to [`super::env::SanityCliEnv::for_install`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Install {
    pub(crate) url: String,
    pub(crate) home: Option<PathBuf>,
    pub(crate) token_file: Option<PathBuf>,
}

impl Install {
    pub(crate) fn from_args(args: InstallArgs) -> Self {
        Self {
            url: args.url,
            home: args.home,
            token_file: args.token_file,
        }
    }
}

/// A validated, normalized `https://` install base URL without trailing `/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstallUrl {
    normalized: String,
    slug: String,
}

impl InstallUrl {
    pub(crate) fn parse(raw: &str) -> Result<Self, InstallError> {
        let parsed = Url::parse(raw).map_err(|source| InstallError::InvalidUrl {
            reason: source.to_string(),
        })?;
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(InstallError::CredentialsInUrl);
        }
        match parsed.scheme() {
            "https" => {}
            "http" => {
                return Err(InstallError::InsecureScheme {
                    origin: parsed.origin().ascii_serialization(),
                });
            }
            other => {
                return Err(InstallError::UnsupportedScheme {
                    scheme: other.to_owned(),
                });
            }
        }
        let host = parsed.host_str().ok_or(InstallError::MissingHost)?;
        if parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(InstallError::UnexpectedQueryOrFragment);
        }
        if !parsed.path().is_empty() && parsed.path() != "/" {
            return Err(InstallError::UnexpectedPath);
        }
        let slug = host_slug(host, parsed.port())?;
        let normalized = parsed.as_str().trim_end_matches('/').to_owned();
        Ok(Self { normalized, slug })
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.normalized
    }

    pub(crate) fn slug(&self) -> &str {
        &self.slug
    }
}

fn host_slug(host: &str, port: Option<u16>) -> Result<String, InstallError> {
    let mut slug: String = host
        .chars()
        .map(|ch| {
            let lower = ch.to_ascii_lowercase();
            if lower.is_ascii_alphanumeric() || matches!(lower, '-' | '.') {
                lower
            } else {
                '_'
            }
        })
        .collect();
    if let Some(port) = port {
        slug.push('_');
        slug.push_str(&port.to_string());
    }
    if slug.is_empty() || matches!(slug.as_str(), "." | "..") {
        return Err(InstallError::MissingHost);
    }
    Ok(slug)
}

/// Errors produced when validating an [`Install`], preparing its isolated
/// `0700` `HOME`, or reading its `0600` token file. Never embeds token material.
#[derive(Debug, Error)]
pub(crate) enum InstallError {
    #[error("invalid install URL ({reason}); pass an `https://` URL via `--url` or `LIBERTY_URL`")]
    InvalidUrl { reason: String },
    #[error(
        "install URL must not contain a username or password; pass the token via `--token-file`"
    )]
    CredentialsInUrl,
    #[error(
        "refusing insecure `http://` install URL `{origin}`: Sanity CLI (including `migration run`) \
         requires `https://`; configure TLS (`liberty serve --tls-cert ... --tls-key ...`) or \
         place an HTTPS reverse proxy in front of Liberty, then pass an `https://` URL"
    )]
    InsecureScheme { origin: String },
    #[error("unsupported install URL scheme `{scheme}://`; pass an `https://` URL")]
    UnsupportedScheme { scheme: String },
    #[error("install URL must include a host name")]
    MissingHost,
    #[error("install URL must not include a query string or fragment")]
    UnexpectedQueryOrFragment,
    #[error("install URL must not include a path; pass only `https://host[:port]`")]
    UnexpectedPath,
    #[error(
        "cannot derive an isolated HOME directory (neither `XDG_CONFIG_HOME` nor `HOME` is set); \
         pass `--home <dir>` or set `LIBERTY_SANITY_HOME`"
    )]
    CannotDeriveHome,
    #[error("cannot resolve current working directory: {source}")]
    CurrentDir {
        #[source]
        source: std::io::Error,
    },
    #[error("cannot create isolated HOME directory `{}`: {source}", path.display())]
    CreateHome {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "isolated HOME path `{}` must be a directory (not a file or symlink)",
        path.display()
    )]
    HomeNotDirectory { path: PathBuf },
    #[error(
        "isolated HOME directory `{}` is owned by uid {owner}, expected {expected}",
        path.display()
    )]
    HomeWrongOwner {
        path: PathBuf,
        owner: u32,
        expected: u32,
    },
    #[error(
        "isolated HOME directory `{}` has mode {mode:04o} (must be private `0700`); \
         fix with `chmod 700 {}`",
        path.display(),
        path.display()
    )]
    HomePermissionsTooOpen { path: PathBuf, mode: u32 },
    #[error("isolated HOME path `{}` is not valid UTF-8", path.display())]
    HomeNotUtf8 { path: PathBuf },
    #[error("token file `{}` does not exist", path.display())]
    TokenMissing { path: PathBuf },
    #[error("token path `{}` must be a regular file", path.display())]
    TokenNotAFile { path: PathBuf },
    #[error(
        "token file `{}` is owned by uid {owner}, expected {expected} or root",
        path.display()
    )]
    TokenWrongOwner {
        path: PathBuf,
        owner: u32,
        expected: u32,
    },
    #[error(
        "token file `{}` has mode {mode:04o} (group or others can access it); \
         fix with `chmod 600 {}`",
        path.display(),
        path.display()
    )]
    TokenPermissionsTooOpen { path: PathBuf, mode: u32 },
    #[error(
        "cannot verify token file permissions on `{}` on this platform",
        path.display()
    )]
    TokenPermissionsUncheckable { path: PathBuf },
    #[error("cannot read token file `{}`: {source}", path.display())]
    TokenRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "token file `{}` exceeds the {MAX_TOKEN_FILE_BYTES}-byte limit",
        path.display()
    )]
    TokenTooLarge { path: PathBuf },
    #[error("token file `{}` is not valid UTF-8", path.display())]
    TokenNotUtf8 { path: PathBuf },
    #[error(
        "token file `{}` is empty; write a single Bearer token to it",
        path.display()
    )]
    TokenEmpty { path: PathBuf },
    #[error(
        "token file `{}` contains a NUL byte or multiple lines; expected a single-line token",
        path.display()
    )]
    TokenInvalid { path: PathBuf },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_url_normalizes_https_and_rejects_http_and_credentials() {
        let ok = InstallUrl::parse("https://Lake.Agency.Example:443/").unwrap();
        assert_eq!(ok.as_str(), "https://lake.agency.example");
        assert_eq!(ok.slug(), "lake.agency.example");

        let custom_port = InstallUrl::parse("https://lake.example:8443/").unwrap();
        assert_eq!(custom_port.as_str(), "https://lake.example:8443");
        assert_eq!(custom_port.slug(), "lake.example_8443");

        let http_err = InstallUrl::parse("http://lake.example/?token=SECRET_Q#frag").unwrap_err();
        assert!(matches!(http_err, InstallError::InsecureScheme { .. }));
        assert!(!http_err.to_string().contains("SECRET_Q"));
        assert!(!format!("{http_err:?}").contains("SECRET_Q"));
        assert!(!http_err.to_string().contains("frag"));

        assert!(matches!(
            InstallUrl::parse("https://lake.example/subpath"),
            Err(InstallError::UnexpectedPath)
        ));

        let cred_err = InstallUrl::parse("https://user:supersecret@lake.example").unwrap_err();
        assert!(matches!(cred_err, InstallError::CredentialsInUrl));
        assert!(!cred_err.to_string().contains("supersecret"));
        assert!(!format!("{cred_err:?}").contains("supersecret"));
    }
}
