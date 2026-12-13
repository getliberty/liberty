//! Operator-pinned Studio sign-in. Read the confidential client secret
//! from a file once. Never expose it in flags, Debug or error chains.

use std::{
    fs::File,
    io::Read as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, ensure};
use clap::Args;
use liberty_auth::{OidcConfig, OidcProvider};
use liberty_core::AuthLimits;
use url::Url;
use zeroize::Zeroizing;

use crate::oidc::TokenClient;

#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct IdentityFlags {
    /// Enable one `OpenID Connect` provider for linked Studio users. Exact HTTPS issuer.
    #[arg(
        long = "oidc-issuer", env = "LIBERTY_OIDC_ISSUER",
        requires_all = [
            "oidc_client_id", "oidc_client_secret_file", "oidc_authorization_url",
            "oidc_token_url", "oidc_callback_origin", "oidc_jwks"
        ]
    )]
    issuer: Option<String>,
    /// Client ID registered for Studio browser login.
    #[arg(long, env = "LIBERTY_OIDC_CLIENT_ID", requires = "issuer")]
    oidc_client_id: Option<String>,
    /// File containing the client secret on one line.
    #[arg(long, env = "LIBERTY_OIDC_CLIENT_SECRET_FILE", requires = "issuer")]
    oidc_client_secret_file: Option<PathBuf>,
    /// Provider's HTTPS authorization endpoint.
    #[arg(long, env = "LIBERTY_OIDC_AUTHORIZATION_URL", requires = "issuer")]
    oidc_authorization_url: Option<String>,
    /// Provider's HTTPS token endpoint.
    #[arg(long, env = "LIBERTY_OIDC_TOKEN_URL", requires = "issuer")]
    oidc_token_url: Option<String>,
    /// Public HTTPS origin of the global API, without a path.
    #[arg(long, env = "LIBERTY_OIDC_CALLBACK_ORIGIN", requires = "issuer")]
    oidc_callback_origin: Option<String>,
    /// File containing public signing keys for the configured provider.
    #[arg(long, env = "LIBERTY_OIDC_JWKS", requires = "issuer")]
    oidc_jwks: Option<PathBuf>,
}

impl IdentityFlags {
    pub(crate) fn provider(&self) -> anyhow::Result<Option<OidcProvider>> {
        let Some(issuer) = &self.issuer else {
            return Ok(None);
        };
        let origin = self
            .oidc_callback_origin
            .as_deref()
            .context("missing callback origin")?;
        let url = Url::parse(origin).context("invalid callback origin")?;
        ensure!(
            url.scheme() == "https" && url.origin().ascii_serialization() == origin,
            "set --oidc-callback-origin to a canonical HTTPS origin without a path"
        );
        let callback_url = format!("{origin}{}", liberty_api::oidc_callback_path());
        let keys = public_keys(
            self.oidc_jwks
                .as_deref()
                .context("missing public key file")?,
        )?;
        let secret = Zeroizing::new(identity_file(
            self.oidc_client_secret_file
                .as_deref()
                .context("missing client secret file")?,
            "client secret",
        )?);
        let config = OidcConfig {
            issuer,
            client_id: self
                .oidc_client_id
                .as_deref()
                .context("missing client ID")?,
            client_secret: one_line(&secret)?,
            authorization_url: self
                .oidc_authorization_url
                .as_deref()
                .context("missing authorization URL")?,
            token_url: self
                .oidc_token_url
                .as_deref()
                .context("missing token URL")?,
            callback_url: &callback_url,
            jwks: &keys,
        };
        let limits = AuthLimits::DEFAULT;
        let client =
            TokenClient::new(limits.oidc_response_bytes).context("initialize token transport")?;
        Ok(Some(OidcProvider::new(&config, &limits, move |request| {
            client.clone().send(request)
        })?))
    }
}

fn one_line(bytes: &[u8]) -> anyhow::Result<&str> {
    let raw = std::str::from_utf8(bytes).context("client secret must be UTF-8")?;
    let value = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(raw);
    ensure!(
        !value.is_empty() && value.trim() == value && !value.contains(char::is_control),
        "expected one nonempty client secret line"
    );
    Ok(value)
}

pub(crate) fn public_keys(path: &Path) -> anyhow::Result<Vec<u8>> {
    identity_file(path, "public JWKS")
}

fn identity_file(path: &Path, description: &str) -> anyhow::Result<Vec<u8>> {
    let max = AuthLimits::DEFAULT.identity_file_bytes;
    let mut data = Vec::new();
    File::open(path)
        .with_context(|| format!("open {description} {}", path.display()))?
        .take(max + 1)
        .read_to_end(&mut data)
        .with_context(|| format!("read {description} {}", path.display()))?;
    ensure!(
        data.len() as u64 <= max,
        "{description} exceeds {max} bytes"
    );
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Cli, DB, parse};
    use clap::Parser;
    use liberty_auth::TestIssuer;

    #[test]
    fn disabled_by_default_partial_configuration_is_refused() {
        assert!(parse(&[]).oidc.provider().unwrap().is_none());
        for option in [
            "--oidc-issuer",
            "--oidc-client-id",
            "--oidc-client-secret-file",
            "--oidc-authorization-url",
            "--oidc-token-url",
            "--oidc-callback-origin",
            "--oidc-jwks",
        ] {
            assert!(Cli::try_parse_from(["liberty", DB[0], DB[1], option, "incomplete"]).is_err());
        }
    }

    #[test]
    fn provider_loads_local_files_and_uses_the_canonical_callback() {
        let files = tempfile::tempdir().unwrap();
        let secret = files.path().join("client-secret");
        let keys = files.path().join("keys");
        let sensitive = "not-for-debug-output";
        std::fs::write(&secret, format!("{sensitive}\n")).unwrap();
        std::fs::write(&keys, TestIssuer::new("one").unwrap().jwks()).unwrap();
        let config = parse(&[
            "--oidc-issuer",
            "https://issuer.example",
            "--oidc-client-id",
            "studio",
            "--oidc-client-secret-file",
            secret.to_str().unwrap(),
            "--oidc-authorization-url",
            "https://issuer.example/authorize",
            "--oidc-token-url",
            "https://issuer.example/token",
            "--oidc-callback-origin",
            "https://localhost",
            "--oidc-jwks",
            keys.to_str().unwrap(),
        ]);
        assert!(!format!("{config:?}").contains(sensitive));
        let provider = config.oidc.provider().unwrap().unwrap();
        assert_eq!(
            provider.callback().as_str(),
            "https://localhost/v1/auth/callback/oidc"
        );
        for bad in [vec![], vec![255], b"bad\nvalue".to_vec()] {
            std::fs::write(&secret, bad).unwrap();
            assert!(config.oidc.provider().is_err());
        }
    }
}
