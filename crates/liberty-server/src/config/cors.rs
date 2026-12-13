//! The operator's CORS settings: the typed allowlist
//! `LIBERTY_CORS_ORIGINS` (`project=origin,…`), added to the origins each
//! project stores itself (`sanity cors add`; decision
//! `2026-12-17-cors-origins-from-the-database`), or, on a loopback bind
//! only, the dev switch that mirrors every origin. Only this list admits an
//! origin to the dev and OIDC login redirects.
//!
//! **Security (human review):** mirroring every origin with credentials
//! lets any web page read through a visitor's browser, so
//! `--cors-dev-permissive` is refused on a non-loopback bind and logged as
//! a warning when on (security audit 2026-12-03, SEC-5). The allowlist never
//! opens the global host (`liberty-api` `CorsPolicy`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::str::FromStr;

use clap::{ArgAction, Args};
use liberty_api::CorsPolicy;
use liberty_core::{Origin, OriginError, ProjectId, ProjectIdError};

/// The CORS flags.
#[derive(Debug, Clone, PartialEq, Eq, Args)]
pub(crate) struct CorsConfig {
    /// Comma-separated `project=origin` pairs: each lets `origin`
    /// (`http://localhost:3000`: scheme, host and optional port) call
    /// `project` with credentials, and receive its dev login; in addition
    /// to the origins the project stores (`sanity cors add`).
    #[arg(long, env = "LIBERTY_CORS_ORIGINS", value_delimiter = ',')]
    pub(crate) cors_origins: Vec<ProjectOrigin>,
    /// Mirror every origin with credentials. Local development only: refused
    /// unless `--listen` is a loopback address.
    #[arg(long, env = "LIBERTY_CORS_DEV_PERMISSIVE", action = ArgAction::Set, default_value_t = false)]
    pub(crate) cors_dev_permissive: bool,
}

/// One allowlist entry: a project and an origin it allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectOrigin {
    pub(crate) project: ProjectId,
    pub(crate) origin: Origin,
}

/// Why an `LIBERTY_CORS_ORIGINS` entry is unusable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProjectOriginError {
    /// No `=` between project and origin.
    NoProject(String),
    /// The project id is invalid (the entry, and why).
    InvalidProject(String, ProjectIdError),
    /// The origin is not one a browser sends (the entry, and why).
    InvalidOrigin(String, OriginError),
}

impl std::fmt::Display for ProjectOriginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoProject(entry) => write!(
                f,
                "{entry:?} is not `project=origin` (e.g. myproject=http://localhost:3000)"
            ),
            Self::InvalidProject(entry, error) => {
                write!(f, "{entry:?} names an invalid project id: {error}")
            }
            Self::InvalidOrigin(entry, problem) => write!(f, "{entry:?}: {problem}"),
        }
    }
}

impl std::error::Error for ProjectOriginError {}

impl FromStr for ProjectOrigin {
    type Err = ProjectOriginError;

    fn from_str(entry: &str) -> Result<Self, Self::Err> {
        let (project, origin) = entry
            .split_once('=')
            .ok_or_else(|| ProjectOriginError::NoProject(entry.to_owned()))?;
        let project = project
            .trim()
            .parse()
            .map_err(|error| ProjectOriginError::InvalidProject(entry.to_owned(), error))?;
        let origin = Origin::parse(origin.trim())
            .map_err(|problem| ProjectOriginError::InvalidOrigin(entry.to_owned(), problem))?;
        Ok(Self { project, origin })
    }
}

/// Why the CORS flags cannot be used together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CorsConfigError {
    /// The permissive switch on a non-loopback address.
    PermissiveOnPublicBind(SocketAddr),
    /// The permissive switch next to an allowlist it would silently void.
    PermissiveWithOrigins,
}

impl std::fmt::Display for CorsConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PermissiveOnPublicBind(listen) => write!(
                f,
                "LIBERTY_CORS_DEV_PERMISSIVE lets every web page read through a visitor's \
                 browser; it is refused on the non-loopback address {listen}. List the \
                 origins in LIBERTY_CORS_ORIGINS (project=origin,…) instead"
            ),
            Self::PermissiveWithOrigins => f.write_str(
                "LIBERTY_CORS_DEV_PERMISSIVE=true mirrors every origin; unset it or \
                 LIBERTY_CORS_ORIGINS",
            ),
        }
    }
}

impl std::error::Error for CorsConfigError {}

impl CorsConfig {
    /// The policy these flags describe for a server bound to `listen`.
    pub(crate) fn policy(&self, listen: SocketAddr) -> Result<CorsPolicy, CorsConfigError> {
        match (self.cors_dev_permissive, self.cors_origins.is_empty()) {
            (true, _) if !listen.ip().is_loopback() => {
                Err(CorsConfigError::PermissiveOnPublicBind(listen))
            }
            (true, true) => Ok(CorsPolicy::DevPermissive),
            (true, false) => Err(CorsConfigError::PermissiveWithOrigins),
            (false, _) => {
                let mut projects: BTreeMap<ProjectId, BTreeSet<Origin>> = BTreeMap::new();
                for entry in &self.cors_origins {
                    projects
                        .entry(entry.project.clone())
                        .or_default()
                        .insert(entry.origin.clone());
                }
                Ok(CorsPolicy::Allowlist(projects))
            }
        }
    }
}

#[cfg(test)]
mod tests;
