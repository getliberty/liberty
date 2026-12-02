//! The typed dev environment, parsed from `deploy/dev/devenv.toml` (compiled
//! into xtask), with the values every consumer derives from it.

use std::net::{Ipv4Addr, SocketAddr};

use anyhow::Context as _;
use serde::Deserialize;

use super::secrets::DevPassword;

/// The definition, relative to the workspace root; its text is compiled in.
pub const DEVENV_PATH: &str = "deploy/dev/devenv.toml";

/// The dev compose services (Postgres, `RustFS`), relative to the workspace
/// root: `setup` starts them, `testdb` layers its test overlay over them.
pub const COMPOSE_FILE: &str = "deploy/dev/compose.yaml";

/// The documents the dev dataset is seeded with, relative to the workspace
/// root: `cargo xtask dev` imports them into an empty dev dataset, the Studio
/// e2e stage into its run's dataset.
pub const SEED_DOCUMENTS_PATH: &str = "deploy/dev/seed/e2e.ndjson";

const TEXT: &str = include_str!("../../../deploy/dev/devenv.toml");

/// Environment variables that override a service port for one shell.
const PG_PORT_ENV: &str = "LIBERTY_PG_PORT";
const S3_PORT_ENV: &str = "LIBERTY_S3_PORT";
const S3_CONSOLE_PORT_ENV: &str = "LIBERTY_S3_CONSOLE_PORT";
/// Overrides the dev Studio's port (`cargo xtask dev`).
pub const STUDIO_PORT_ENV: &str = "LIBERTY_STUDIO_PORT";

/// The local development environment.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevEnv {
    pub server: Server,
    pub identity: Identity,
    pub studio: Studio,
    pub(crate) console: Console,
    pub postgres: Postgres,
    pub s3: S3,
}

/// The dev Studio of `cargo xtask dev`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Studio {
    pub port: u16,
}

/// Separate loopback listeners for Vite and the console API.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Console {
    pub(crate) port: u16,
    pub(crate) api_port: u16,
}

/// The local Liberty server.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Server {
    pub port: u16,
}

/// The project, dataset and session token the dev Studio and the e2e suite
/// use, and the dev user the token acts as.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    pub project: String,
    pub dataset: String,
    pub token: String,
    pub user_id: String,
    pub user_name: String,
    pub user_email: String,
}

/// The PostgreSQL service of `deploy/dev/compose.yaml`. Its password is
/// generated per user, never defined here (`super::secrets`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Postgres {
    pub port: u16,
    pub user: String,
    /// The default database (`DATABASE_URL`; tests create theirs beside it).
    pub database: String,
    /// The database `cargo xtask dev` creates, seeds and serves.
    pub dev_database: String,
}

/// The S3-compatible object store (`RustFS`) of `deploy/dev/compose.yaml`.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3 {
    pub port: u16,
    pub console_port: u16,
    pub access_key: String,
    pub secret_key: String,
    pub bucket: String,
}

impl DevEnv {
    /// The definition with the port overrides of this process's environment.
    pub fn load() -> anyhow::Result<Self> {
        Self::parse(TEXT, crate::process::env_var)
    }

    /// The definition as written in `deploy/dev/devenv.toml`, without the
    /// overrides of any environment: what a checked copy must agree with.
    pub fn defined() -> anyhow::Result<Self> {
        Self::parse(TEXT, |_| Ok(None))
    }

    /// Parses `text`, then applies the port overrides `lookup` returns.
    pub fn parse(
        text: &str,
        lookup: impl Fn(&str) -> anyhow::Result<Option<String>>,
    ) -> anyhow::Result<Self> {
        let mut env: Self =
            toml::from_str(text).with_context(|| format!("parsing {DEVENV_PATH}"))?;
        for (key, port) in [
            (PG_PORT_ENV, &mut env.postgres.port),
            (S3_PORT_ENV, &mut env.s3.port),
            (S3_CONSOLE_PORT_ENV, &mut env.s3.console_port),
            (STUDIO_PORT_ENV, &mut env.studio.port),
            ("LIBERTY_CONSOLE_PORT", &mut env.console.port),
            ("LIBERTY_CONSOLE_API_PORT", &mut env.console.api_port),
        ] {
            if let Some(value) = lookup(key)? {
                *port = value
                    .trim()
                    .parse()
                    .with_context(|| format!("${key}={value:?} is not a port (0..=65535)"))?;
            }
        }
        Ok(env)
    }

    /// Where the dev server listens: loopback only.
    pub fn listen(&self) -> SocketAddr {
        SocketAddr::from((Ipv4Addr::LOCALHOST, self.server.port))
    }

    /// The origin browsers use for the dev server of `cargo xtask dev`,
    /// `https://localhost:<port>/`: it serves TLS there, so browsers speak
    /// HTTP/2 to it, which Studio's listen streams need.
    pub fn liberty_url(&self) -> anyhow::Result<url::Url> {
        let text = format!("https://localhost:{}", self.server.port);
        url::Url::parse(&text).with_context(|| format!("the dev server URL {text}"))
    }

    /// The origin the intercept proxy forwards to, `http://127.0.0.1:<port>`.
    pub fn proxy_upstream(&self) -> String {
        format!("http://{}", self.listen())
    }

    /// `postgres://<user>:<password>@127.0.0.1:<port>/<database>`: the IPv4
    /// loopback, like the server listener, so no client tries `::1` first.
    pub fn database_url(&self, password: &DevPassword) -> String {
        self.database_url_of(&self.postgres.database, password)
    }

    /// [`DevEnv::database_url`] for the dev database of `cargo xtask dev`.
    pub fn dev_database_url(&self, password: &DevPassword) -> String {
        self.database_url_of(&self.postgres.dev_database, password)
    }

    fn database_url_of(&self, database: &str, password: &DevPassword) -> String {
        let pg = &self.postgres;
        format!(
            "postgres://{}:{}@127.0.0.1:{}/{database}",
            pg.user,
            password.expose(),
            pg.port
        )
    }

    /// The dev Studio's origin, `http://localhost:<port>`: where the browser
    /// opens it, and the dev project's one CORS origin.
    pub fn studio_origin(&self) -> String {
        format!("http://localhost:{}", self.studio.port)
    }

    /// The base URL clients load assets from in `cargo xtask dev`, matching
    /// [`Self::liberty_url`] without a trailing slash
    /// (`https://localhost:<port>`).
    pub fn dev_public_cdn_url(&self) -> String {
        format!("https://localhost:{}", self.server.port)
    }

    /// The base URL clients load assets from in `cargo xtask serve` (plain
    /// HTTP on loopback, `http://localhost:<port>`).
    pub fn serve_public_cdn_url(&self) -> String {
        format!("http://localhost:{}", self.server.port)
    }

    /// The dev `RustFS` blob store URL for `LIBERTY_BLOB_URL`, derived from
    /// `deploy/dev/devenv.toml` `[s3]` (loopback endpoint with
    /// `allow_http=true` and `RustFS`'s default `us-east-1` signing region).
    pub fn blob_url(&self) -> String {
        format!(
            "s3://{}?endpoint={}&allow_http=true&region=us-east-1",
            self.s3.bucket,
            self.s3_endpoint()
        )
    }

    /// The environment variables `liberty serve` needs to store uploaded
    /// blobs in the dev `RustFS`: `LIBERTY_BLOB_URL`,
    /// `LIBERTY_S3_ACCESS_KEY` and `LIBERTY_S3_SECRET_KEY`.
    pub fn blob_server_env(&self) -> Vec<(&'static str, String)> {
        vec![
            ("LIBERTY_BLOB_URL", self.blob_url()),
            ("LIBERTY_S3_ACCESS_KEY", self.s3.access_key.clone()),
            ("LIBERTY_S3_SECRET_KEY", self.s3.secret_key.clone()),
        ]
    }

    /// The `liberty serve` environment of `cargo xtask dev`: the dev
    /// database, the loopback listener, the dev login for the dev user in
    /// the dev project, the Studio's origin as that project's CORS origin,
    /// and the dev `RustFS` blob store with the TLS server as public CDN URL.
    /// No token: the server generates one per start and only the dev login
    /// hands it out (security audit 2026-12-03, SEC-3).
    pub fn dev_server_env(&self, password: &DevPassword) -> Vec<(&'static str, String)> {
        let id = &self.identity;
        let mut env = vec![
            ("LIBERTY_DATABASE_URL", self.dev_database_url(password)),
            ("LIBERTY_LISTEN", self.listen().to_string()),
            ("LIBERTY_DEV_LOGIN", "true".to_owned()),
            ("LIBERTY_DEV_USER_ID", id.user_id.clone()),
            ("LIBERTY_DEV_USER_NAME", id.user_name.clone()),
            ("LIBERTY_DEV_USER_EMAIL", id.user_email.clone()),
            ("LIBERTY_DEV_PROJECT", id.project.clone()),
            (
                "LIBERTY_CORS_ORIGINS",
                format!("{}={}", id.project, self.studio_origin()),
            ),
            ("LIBERTY_PUBLIC_CDN_URL", self.dev_public_cdn_url()),
        ];
        env.extend(self.blob_server_env());
        env
    }

    /// The variables `deploy/dev/compose.yaml` interpolates.
    pub fn compose_env(&self, password: &DevPassword) -> Vec<(&'static str, String)> {
        let (pg, s3) = (&self.postgres, &self.s3);
        vec![
            (PG_PORT_ENV, pg.port.to_string()),
            ("LIBERTY_PG_USER", pg.user.clone()),
            ("LIBERTY_PG_PASSWORD", password.expose().to_owned()),
            ("LIBERTY_PG_DATABASE", pg.database.clone()),
            (S3_PORT_ENV, s3.port.to_string()),
            (S3_CONSOLE_PORT_ENV, s3.console_port.to_string()),
            ("LIBERTY_S3_ACCESS_KEY", s3.access_key.clone()),
            ("LIBERTY_S3_SECRET_KEY", s3.secret_key.clone()),
            ("LIBERTY_S3_BUCKET", s3.bucket.clone()),
        ]
    }

    /// What a shell needs to run Liberty and its tests against the dev
    /// services: `DATABASE_URL`, the server's listen address and the S3
    /// client settings.
    pub fn shell_env(&self, password: &DevPassword) -> Vec<(&'static str, String)> {
        let mut env = vec![
            ("DATABASE_URL", self.database_url(password)),
            ("LIBERTY_LISTEN", self.listen().to_string()),
        ];
        env.extend(self.s3_client_env());
        env
    }

    /// The dev `RustFS` S3 endpoint on this machine.
    pub fn s3_endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.s3.port)
    }

    /// Where an S3 client reaches the dev `RustFS` (IPv4 loopback, like
    /// the database) and its access key: what the blob store tests of
    /// `liberty-assets` read.
    pub fn s3_client_env(&self) -> Vec<(&'static str, String)> {
        let s3 = &self.s3;
        vec![
            ("LIBERTY_S3_ENDPOINT", self.s3_endpoint()),
            ("LIBERTY_S3_ACCESS_KEY", s3.access_key.clone()),
            ("LIBERTY_S3_SECRET_KEY", s3.secret_key.clone()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::{DevEnv, DevPassword, TEXT};

    /// An environment without overrides.
    const NONE: fn(&str) -> anyhow::Result<Option<String>> = |_| Ok(None);

    #[test]
    fn the_definition_parses_and_derives_every_value() {
        let env = DevEnv::parse(TEXT, NONE).expect("devenv.toml parses");
        assert_eq!(env.listen().ip().to_string(), "127.0.0.1");
        assert_eq!(env.listen().port(), env.server.port);
        let url = env.liberty_url().expect("a URL");
        assert_eq!(url.scheme(), "https");
        assert_eq!(url.port(), Some(env.server.port));
        let password = DevPassword::generate();
        let url = env.database_url(&password);
        assert!(
            url.starts_with(&format!(
                "postgres://{}:{}@",
                env.postgres.user,
                password.expose()
            )),
            "{url}"
        );
        assert!(url.ends_with(&format!(":{}/{}", env.postgres.port, env.postgres.database)));
    }

    #[test]
    fn a_port_override_applies_everywhere_and_must_be_a_port() {
        let env = DevEnv::parse(TEXT, |key| {
            Ok((key == "LIBERTY_PG_PORT").then(|| "15432".to_owned()))
        })
        .expect("override applies");
        assert_eq!(env.postgres.port, 15432);
        let password = DevPassword::generate();
        assert!(env.database_url(&password).contains(":15432/"));
        assert!(
            env.compose_env(&password)
                .contains(&("LIBERTY_PG_PORT", "15432".to_owned()))
        );
        let error = DevEnv::parse(TEXT, |_| Ok(Some("nope".to_owned()))).unwrap_err();
        assert!(format!("{error:#}").contains("is not a port"), "{error:#}");
    }

    #[test]
    fn the_studio_port_override_moves_the_cors_origin_with_it() {
        let env = DevEnv::parse(TEXT, |key| {
            Ok((key == super::STUDIO_PORT_ENV).then(|| "4444".to_owned()))
        })
        .expect("override applies");
        assert_eq!(env.studio_origin(), "http://localhost:4444");
        let password = DevPassword::generate();
        let served = env.dev_server_env(&password);
        let get = |key| {
            served
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.as_str())
        };
        let origins = format!("{}=http://localhost:4444", env.identity.project);
        assert_eq!(get("LIBERTY_CORS_ORIGINS"), Some(origins.as_str()));
        assert_eq!(
            get("LIBERTY_DATABASE_URL"),
            Some(env.dev_database_url(&password).as_str())
        );
        assert!(
            env.dev_database_url(&password)
                .ends_with(&format!("/{}", env.postgres.dev_database))
        );
        // The server generates the token; none is configured.
        assert_eq!(get("LIBERTY_DEV_TOKEN"), None);
        // Blob storage and public CDN URL are wired for Studio uploads.
        assert_eq!(get("LIBERTY_BLOB_URL"), Some(env.blob_url().as_str()));
        assert_eq!(
            get("LIBERTY_PUBLIC_CDN_URL"),
            Some(env.dev_public_cdn_url().as_str())
        );
        assert_eq!(
            get("LIBERTY_S3_ACCESS_KEY"),
            Some(env.s3.access_key.as_str())
        );
        assert_eq!(
            get("LIBERTY_S3_SECRET_KEY"),
            Some(env.s3.secret_key.as_str())
        );
        liberty_assets::BlobConfig::from_url(&env.blob_url()).expect("blob URL parses");
        liberty_assets::PublicCdnUrl::new(&env.dev_public_cdn_url()).expect("dev CDN URL parses");
        liberty_assets::PublicCdnUrl::new(&env.serve_public_cdn_url())
            .expect("serve CDN URL parses");
    }

    #[test]
    fn the_s3_port_override_moves_the_blob_url() {
        let env = DevEnv::parse(TEXT, |key| {
            Ok((key == super::S3_PORT_ENV).then(|| "19000".to_owned()))
        })
        .expect("override applies");
        assert!(
            env.blob_url().contains("http://127.0.0.1:19000"),
            "{}",
            env.blob_url()
        );
        liberty_assets::BlobConfig::from_url(&env.blob_url()).expect("overridden blob URL parses");
    }

    /// The compose services start with the generated password, the
    /// one every client URL carries; nothing in devenv.toml supplies one.
    #[test]
    fn the_compose_env_carries_the_generated_password() {
        let env = DevEnv::parse(TEXT, NONE).expect("devenv.toml parses");
        let password = DevPassword::generate();
        let compose = env.compose_env(&password);
        assert!(compose.contains(&("LIBERTY_PG_PASSWORD", password.expose().to_owned())));
        assert!(
            env.shell_env(&password)
                .contains(&("DATABASE_URL", env.database_url(&password)))
        );
        let with_password = TEXT.replace("[postgres]\n", "[postgres]\npassword = \"liberty\"\n");
        assert_ne!(with_password, TEXT);
        assert!(DevEnv::parse(&with_password, NONE).is_err());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let text = format!("{TEXT}\n[extra]\nx = 1\n");
        assert!(DevEnv::parse(&text, NONE).is_err());
    }
}
