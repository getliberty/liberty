//! What a run's refused hosts mean for the stage: refused-inert hosts
//! ([`HostPolicy::RefusedInert`]) are expected, every other refusal fails it.

use std::{collections::BTreeSet, fmt, sync::PoisonError};

use anyhow::Context as _;
use camino::Utf8Path;

use super::{hosts::HostPolicy, proxy::ProxyHandle};

/// A refused-inert host and why refusing it is fine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpectedRefusal {
    pub host: String,
    pub reason: &'static str,
}

impl fmt::Display for ExpectedRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (expected: {})", self.host, self.reason)
    }
}

/// The hosts a run refused, split by [`HostPolicy`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Refusals {
    /// Refused-inert hosts: expected, the stage passes.
    pub expected: Vec<ExpectedRefusal>,
    /// Every other refused host: the suite tried to reach the real service,
    /// which fails the stage.
    pub unexpected: Vec<String>,
}

impl Refusals {
    /// The hosts the Node DNS shim refused, as it logged them to `shim_log`
    /// (one per line).
    pub fn logged(shim_log: &Utf8Path) -> anyhow::Result<Self> {
        Ok(Self::classify(logged_hosts(shim_log)?))
    }

    /// Every host a run refused: the ones the DNS shim logged to `shim_log`
    /// and the ones whose TLS handshake `proxy` refused. A proxy that could
    /// not write its log is an error.
    pub fn of_run(shim_log: &Utf8Path, proxy: &ProxyHandle) -> anyhow::Result<Self> {
        proxy.check_log()?;
        let mut hosts = logged_hosts(shim_log)?;
        hosts.extend(
            proxy
                .refused_hosts
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
                .cloned(),
        );
        Ok(Self::classify(hosts))
    }

    /// Splits `hosts` by policy, keeping their order.
    pub fn classify(hosts: impl IntoIterator<Item = String>) -> Self {
        let mut refusals = Self::default();
        for host in hosts {
            match HostPolicy::of(&host) {
                Some(HostPolicy::RefusedInert { reason }) => {
                    refusals.expected.push(ExpectedRefusal { host, reason });
                }
                Some(HostPolicy::Serve | HostPolicy::ServePreview) | None => {
                    refusals.unexpected.push(host);
                }
            }
        }
        refusals
    }

    /// Every refused host, one line each: the unexpected ones by name, then
    /// the expected ones with their reason.
    pub fn lines(&self) -> impl Iterator<Item = String> + '_ {
        self.unexpected
            .iter()
            .cloned()
            .chain(self.expected.iter().map(ExpectedRefusal::to_string))
    }

    /// Whether no host was refused.
    pub fn is_empty(&self) -> bool {
        self.expected.is_empty() && self.unexpected.is_empty()
    }

    /// The refused hosts on one line, `none` when there are none.
    pub fn summary(&self) -> String {
        let lines: Vec<String> = self.lines().collect();
        if lines.is_empty() {
            "none".to_owned()
        } else {
            lines.join(", ")
        }
    }
}

fn logged_hosts(shim_log: &Utf8Path) -> anyhow::Result<BTreeSet<String>> {
    let logged = std::fs::read_to_string(shim_log)
        .with_context(|| format!("reading the refused-hosts log {shim_log}"))?;
    Ok(logged.split_whitespace().map(str::to_owned).collect())
}

#[cfg(test)]
mod tests {
    use super::Refusals;

    #[test]
    fn only_refusals_without_a_policy_are_unexpected() {
        let refusals = Refusals::classify(
            [
                "core.sanity-cdn.com",
                "sentry.sanity.io",
                "design-system-static.sanity.io",
            ]
            .map(str::to_owned),
        );
        assert_eq!(refusals.unexpected, ["sentry.sanity.io"]);
        let lines: Vec<String> = refusals.lines().collect();
        assert_eq!(lines[0], "sentry.sanity.io");
        assert!(
            lines[1].starts_with("core.sanity-cdn.com (expected: bridge.js"),
            "{lines:?}"
        );
        assert!(
            lines[2].starts_with("design-system-static.sanity.io (expected: "),
            "{lines:?}"
        );
    }
}
