//! Which host suffixes the server answers for, normalized once.

use liberty_wire::hosts::{LOCAL_API_SUFFIX, sanity_cdn_host};
use thiserror::Error;

/// The host suffixes the server answers for: `<projectId>.<suffix>`
/// addresses a project, the bare `<suffix>` the global API.
///
/// Suffixes are stored lowercase, without a trailing dot, de-duplicated and
/// longest first, so overlapping suffixes (`sanity.io`, `api.sanity.io`)
/// resolve to the most specific one.
///
/// The asset CDN hosts start with each Sanity API suffix's CDN host
/// (`liberty_wire::hosts::SANITY_HOSTS`) and may be extended with explicit
/// custom CDN hosts via [`HostConfig::with_cdn_hosts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostConfig {
    suffixes: Vec<String>,
    cdn_hosts: Vec<String>,
}

/// Why a host suffix or CDN host list is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostConfigError {
    /// No suffix was given.
    #[error("at least one API host suffix is required")]
    NoSuffixes,
    /// A suffix is empty or not a dotted list of `[a-z0-9-]` labels.
    #[error("invalid API host suffix {0:?}")]
    InvalidSuffix(String),
    /// A CDN host is empty or not a dotted list of `[a-z0-9-]` labels.
    #[error("invalid CDN host {0:?}")]
    InvalidCdnHost(String),
    /// A CDN host equals a configured API suffix, which would hide the global
    /// API routes on that suffix.
    #[error("CDN host {0:?} is also a configured API suffix (API hosts already serve CDN paths)")]
    CdnHostMatchesApiSuffix(String),
}

impl HostConfig {
    /// Normalizes and validates `suffixes`.
    pub fn new<I, S>(suffixes: I) -> Result<Self, HostConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut normalized = suffixes
            .into_iter()
            .map(|suffix| {
                normalize_host(suffix.as_ref())
                    .ok_or_else(|| HostConfigError::InvalidSuffix(suffix.as_ref().to_owned()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        normalized.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        normalized.dedup();
        if normalized.is_empty() {
            return Err(HostConfigError::NoSuffixes);
        }
        let cdn_hosts = normalized
            .iter()
            .filter_map(|suffix| sanity_cdn_host(suffix).map(str::to_owned))
            .collect();
        Ok(Self {
            suffixes: normalized,
            cdn_hosts,
        })
    }

    /// Adds explicit asset CDN hosts in addition to any derived from Sanity
    /// API suffixes. Each host is normalized lowercase without trailing dots
    /// and de-duplicated in insertion order. Refuses invalid host names and
    /// any host that equals a configured API suffix (which already serves
    /// global API routes and CDN paths).
    pub fn with_cdn_hosts<I, S>(mut self, hosts: I) -> Result<Self, HostConfigError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for raw in hosts {
            let host = normalize_host(raw.as_ref())
                .ok_or_else(|| HostConfigError::InvalidCdnHost(raw.as_ref().to_owned()))?;
            if self.suffixes.iter().any(|suffix| suffix == &host) {
                return Err(HostConfigError::CdnHostMatchesApiSuffix(host));
            }
            if !self.cdn_hosts.contains(&host) {
                self.cdn_hosts.push(host);
            }
        }
        Ok(self)
    }

    /// The suffixes, longest first.
    pub fn suffixes(&self) -> &[String] {
        &self.suffixes
    }

    /// The asset CDN hosts: each configured Sanity API suffix's CDN host,
    /// followed by any explicit CDN hosts added via [`Self::with_cdn_hosts`].
    pub fn cdn_hosts(&self) -> &[String] {
        &self.cdn_hosts
    }
}

impl Default for HostConfig {
    /// `localhost` only: the product never answers for Sanity's own hosts
    /// unless configured to (the interception harness passes those).
    fn default() -> Self {
        Self {
            suffixes: vec![LOCAL_API_SUFFIX.to_owned()],
            cdn_hosts: Vec::new(),
        }
    }
}

fn normalize_host(host: &str) -> Option<String> {
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
    let valid_label = |label: &str| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    lower.split('.').all(valid_label).then_some(lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_localhost_only() {
        assert_eq!(HostConfig::default().suffixes(), ["localhost"]);
    }

    #[test]
    fn lowercases_strips_trailing_dots_and_dedups() {
        let config = HostConfig::new(["Lake.Test.", "lake.test", "localhost"]).unwrap();
        assert_eq!(config.suffixes(), ["lake.test", "localhost"]);
    }

    #[test]
    fn orders_longest_first() {
        let config = HostConfig::new(["sanity.io", "api.sanity.io", "localhost"]).unwrap();
        assert_eq!(
            config.suffixes(),
            ["api.sanity.io", "localhost", "sanity.io"]
        );
    }

    #[test]
    fn a_sanity_api_suffix_brings_its_cdn_host() {
        let config = HostConfig::new(["localhost", "API.sanity.io", "lake.test"]).unwrap();
        assert_eq!(config.cdn_hosts(), ["cdn.sanity.io"]);
        assert_eq!(HostConfig::default().cdn_hosts(), &[] as &[String]);
    }

    #[test]
    fn with_cdn_hosts_normalizes_dedups_and_preserves_order() {
        let config = HostConfig::new(["localhost", "api.sanity.work"])
            .unwrap()
            .with_cdn_hosts([
                "CDN.Example.Test.",
                "cdn.sanity.work",
                "cdn.example.test",
                "media.example.test",
            ])
            .unwrap();
        assert_eq!(
            config.cdn_hosts(),
            ["cdn.sanity.work", "cdn.example.test", "media.example.test"]
        );
    }

    #[test]
    fn with_cdn_hosts_rejects_invalid_and_api_suffix_overlap() {
        let base = HostConfig::new(["localhost", "api.example.test"]).unwrap();
        for bad in [
            "",
            ".",
            "a..b",
            "a b",
            "a_b",
            "*.cdn.test",
            "cdn.test:443",
            "cdn.test/path",
        ] {
            assert_eq!(
                base.clone().with_cdn_hosts([bad]),
                Err(HostConfigError::InvalidCdnHost(bad.to_owned())),
                "{bad:?}"
            );
        }
        assert_eq!(
            base.clone().with_cdn_hosts(["LocalHost."]),
            Err(HostConfigError::CdnHostMatchesApiSuffix(
                "localhost".to_owned()
            ))
        );
        assert_eq!(
            base.with_cdn_hosts(["api.example.test"]),
            Err(HostConfigError::CdnHostMatchesApiSuffix(
                "api.example.test".to_owned()
            ))
        );
    }

    #[test]
    fn rejects_an_empty_list() {
        assert_eq!(
            HostConfig::new(Vec::<String>::new()),
            Err(HostConfigError::NoSuffixes)
        );
    }

    #[test]
    fn rejects_invalid_suffixes() {
        for bad in ["", ".", "a..b", "a b", "a_b", "*.x"] {
            assert_eq!(
                HostConfig::new([bad]),
                Err(HostConfigError::InvalidSuffix(bad.to_owned())),
                "{bad:?}"
            );
        }
    }
}
