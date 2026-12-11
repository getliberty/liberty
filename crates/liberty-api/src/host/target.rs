//! Maps the request `Host` header to the project (or global API) it
//! addresses.

use std::fmt;

use liberty_core::{ProjectId, ProjectIdError};
use liberty_wire::hosts::{HostName, Within};

use super::config::HostConfig;

/// What a request's `Host` header addresses. The host middleware inserts it
/// into the request extensions; handlers read it through
/// [`ProjectHost`](crate::ProjectHost).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostTarget {
    /// `<projectId>.<suffix>`.
    Project(ProjectId),
    /// The bare `<suffix>`.
    Global,
    /// An asset CDN host ([`HostConfig::cdn_hosts`]). It serves only the
    /// CDN routes, whose project is the path's (`framework::scoped`).
    Cdn,
}

impl HostTarget {
    /// Only a project API host selects a project. CDN requests authenticate
    /// against their path, and the global API has no host project.
    pub(crate) fn project(&self) -> Option<&ProjectId> {
        match self {
            Self::Project(project) => Some(project),
            Self::Global | Self::Cdn => None,
        }
    }
}

impl fmt::Display for HostTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Project(id) => write!(f, "project:{id}"),
            Self::Global => f.write_str("global"),
            Self::Cdn => f.write_str("cdn"),
        }
    }
}

/// Why a `Host` header does not address anything this server serves.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    /// The request has neither a `Host` header nor an absolute URI.
    #[error("request has no host")]
    Missing,
    /// The `Host` header and the request target's authority (HTTP/2
    /// `:authority`, an absolute-form target) name different hosts.
    #[error("the Host header and the request target name different hosts")]
    Conflict,
    /// A routing header (`Host`, `X-Sanity-Project-ID`) is not UTF-8.
    #[error("the {header} header is not valid UTF-8")]
    NotUtf8 {
        /// The header name.
        header: &'static str,
        /// Where the bytes stop being UTF-8.
        #[source]
        error: std::str::Utf8Error,
    },
    /// The host ends in none of the configured suffixes.
    #[error("host does not end in a configured API suffix")]
    UnknownSuffix,
    /// The label before the suffix is not a valid project id.
    #[error("host has an invalid project id: {0}")]
    InvalidProject(#[from] ProjectIdError),
}

/// Resolves a `Host` header value (port, case and trailing dot are ignored),
/// matching the borrowed name ([`HostName`]); only a project id is copied.
/// The CDN host is checked first, so a configured parent suffix
/// (`sanity.io`) never reads it as project `cdn`.
pub fn parse_host(host: &str, config: &HostConfig) -> Result<HostTarget, HostError> {
    let host = HostName::parse(host);
    if is_cdn_host(host, config) {
        return Ok(HostTarget::Cdn);
    }
    for suffix in config.suffixes() {
        match host.within(suffix) {
            Some(Within::Itself) => return Ok(HostTarget::Global),
            Some(Within::Below(project)) => return Ok(HostTarget::Project(project_id(project)?)),
            None => {}
        }
    }
    Err(HostError::UnknownSuffix)
}

/// Whether `host` is one of the configured CDN hosts. O(CDN hosts), no
/// allocation.
fn is_cdn_host(host: HostName<'_>, config: &HostConfig) -> bool {
    config
        .cdn_hosts()
        .iter()
        .any(|cdn| host.within(cdn) == Some(Within::Itself))
}

/// The project id of a host label; DNS names are case-insensitive, ids are
/// lowercase.
fn project_id(label: &str) -> Result<ProjectId, ProjectIdError> {
    if label.bytes().any(|b| b.is_ascii_uppercase()) {
        label.to_ascii_lowercase().parse()
    } else {
        label.parse()
    }
}

/// The header that names the project of a request on the global host
/// (`api.sanity.io` + `X-Sanity-Project-ID: <projectId>`).
pub const PROJECT_ID_HEADER: &str = "x-sanity-project-id";

/// Resolves a request: its `Host` header, then, on the global host, its
/// [`PROJECT_ID_HEADER`]. On a project host the header is ignored.
pub fn resolve_target(
    host: &str,
    project_header: Option<&str>,
    config: &HostConfig,
) -> Result<HostTarget, HostError> {
    match (parse_host(host, config)?, project_header) {
        (HostTarget::Global, Some(project)) => Ok(HostTarget::Project(project.trim().parse()?)),
        (target, _) => Ok(target),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(id: &str) -> HostTarget {
        HostTarget::Project(id.parse().unwrap())
    }

    fn sanity() -> HostConfig {
        HostConfig::new(["localhost", "api.sanity.work", "api.sanity.io"]).unwrap()
    }

    #[test]
    fn routes_project_subdomain() {
        let target = parse_host("e2eproj1.localhost:7350", &HostConfig::default());
        assert_eq!(target, Ok(project("e2eproj1")));
    }

    #[test]
    fn accepts_configured_sanity_suffixes() {
        let cfg = sanity();
        assert_eq!(
            parse_host("e2eproj1.api.sanity.work", &cfg),
            Ok(project("e2eproj1"))
        );
        assert_eq!(
            parse_host("e2eproj1.api.sanity.io", &cfg),
            Ok(project("e2eproj1"))
        );
        assert_eq!(parse_host("api.sanity.work", &cfg), Ok(HostTarget::Global));
        assert_eq!(parse_host("localhost:7350", &cfg), Ok(HostTarget::Global));
    }

    #[test]
    fn the_cdn_sibling_of_an_api_suffix_is_the_cdn_host() {
        let cfg = HostConfig::new(["localhost", "api.sanity.io", "sanity.io"]).unwrap();
        for host in ["cdn.sanity.io", "CDN.Sanity.IO:443", "cdn.sanity.io."] {
            assert_eq!(parse_host(host, &cfg), Ok(HostTarget::Cdn), "{host}");
        }
        // Only the sibling itself: not a project below it, not another parent.
        assert!(matches!(
            parse_host("p1.cdn.sanity.io", &cfg),
            Err(HostError::InvalidProject(_))
        ));
        assert_eq!(
            parse_host("cdn.sanity.work", &cfg),
            Err(HostError::UnknownSuffix)
        );
        // Only Sanity's API suffixes bring a CDN host: no `api.` → `cdn.`
        // derivation for any other suffix.
        assert_eq!(
            parse_host("cdn.localhost", &HostConfig::default()),
            Ok(project("cdn"))
        );
        let lake = HostConfig::new(["api.lake.test"]).unwrap();
        assert_eq!(
            parse_host("cdn.lake.test", &lake),
            Err(HostError::UnknownSuffix)
        );
        // Explicit custom CDN hosts route to HostTarget::Cdn, even under a
        // configured parent API suffix, and match exact hosts only.
        let custom = HostConfig::new(["localhost", "lake.test"])
            .unwrap()
            .with_cdn_hosts(["cdn.lake.test", "media.other.test"])
            .unwrap();
        for host in ["cdn.lake.test", "CDN.LAKE.TEST:443", "media.other.test."] {
            assert_eq!(parse_host(host, &custom), Ok(HostTarget::Cdn), "{host}");
        }
        assert_eq!(
            parse_host("p1.media.other.test", &custom),
            Err(HostError::UnknownSuffix)
        );
        assert!(matches!(
            parse_host("p1.cdn.lake.test", &custom),
            Err(HostError::InvalidProject(_))
        ));
    }

    #[test]
    fn default_does_not_answer_for_sanity_hosts() {
        assert_eq!(
            parse_host("e2eproj1.api.sanity.io", &HostConfig::default()),
            Err(HostError::UnknownSuffix)
        );
    }

    #[test]
    fn prefers_the_longest_matching_suffix() {
        let cfg = HostConfig::new(["sanity.io", "api.sanity.io"]).unwrap();
        assert_eq!(parse_host("p1.api.sanity.io", &cfg), Ok(project("p1")));
        assert_eq!(parse_host("api.sanity.io", &cfg), Ok(HostTarget::Global));
    }

    #[test]
    fn normalizes() {
        let cfg = HostConfig::default();
        for host in [
            "E2EPROJ1.localhost:7350",
            "e2eproj1.localhost.",
            "E2EPROJ1.localhost:7350.",
            "e2eproj1.localhost",
        ] {
            assert_eq!(parse_host(host, &cfg), Ok(project("e2eproj1")), "{host}");
        }
    }

    #[test]
    fn rejects_unknown_suffix() {
        let cfg = HostConfig::default();
        assert_eq!(
            parse_host("e2eproj1.evil.com", &cfg),
            Err(HostError::UnknownSuffix)
        );
        assert_eq!(
            parse_host("evillocalhost", &cfg),
            Err(HostError::UnknownSuffix)
        );
        assert_eq!(parse_host("", &cfg), Err(HostError::UnknownSuffix));
    }

    #[test]
    fn project_header_names_the_project_on_the_global_host() {
        let cfg = sanity();
        assert_eq!(
            resolve_target("api.sanity.io", Some("e2eproj1"), &cfg),
            Ok(project("e2eproj1"))
        );
        assert_eq!(
            resolve_target("api.sanity.io", None, &cfg),
            Ok(HostTarget::Global)
        );
        assert!(matches!(
            resolve_target("api.sanity.io", Some("bad_id"), &cfg),
            Err(HostError::InvalidProject(_))
        ));
    }

    #[test]
    fn project_host_wins_over_the_header() {
        assert_eq!(
            resolve_target("p1.localhost", Some("p2"), &HostConfig::default()),
            Ok(project("p1"))
        );
        assert_eq!(
            resolve_target("evil.com", Some("p1"), &HostConfig::default()),
            Err(HostError::UnknownSuffix)
        );
    }

    #[test]
    fn rejects_invalid_project() {
        let cfg = HostConfig::default();
        for host in ["bad_id.localhost", "a.b.localhost", ".localhost"] {
            assert!(
                matches!(parse_host(host, &cfg), Err(HostError::InvalidProject(_))),
                "{host}"
            );
        }
    }
}
