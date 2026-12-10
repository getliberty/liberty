//! Whether a hook's URL may be stored: its host resolved once through the
//! [`HostResolver`] port, every address asked of the [`NetworkPolicy`]
//! (MGMT-R §2.9: Sanity answers 400 "Hostname not allowed" for a private
//! address and "Hostname not resolvable: <host>" for a name without
//! one). [`check_reach`] is for the person creating the hook; delivery
//! decides again with [`allowed_addresses`] on every attempt and connects
//! only to the addresses it checked, since DNS answers change.
//!
//! **Security (human review):** the SSRF guard, at creation and at send.

use std::net::IpAddr;
use std::time::Duration;

use futures_util::future::BoxFuture;
use url::Host;

use super::network::{AddressClass, NetworkPolicy, Reach};
use super::target_url::TargetUrl;

/// How long one resolution may take before the host counts as not
/// resolvable: the call holds a database transaction meanwhile.
pub const RESOLVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Where host names resolve.
pub trait HostResolver: Send + Sync {
    /// The addresses of `host` (a DNS name, never an address literal).
    fn resolve<'a>(&'a self, host: &'a str) -> BoxFuture<'a, Result<Vec<IpAddr>, LookupFailure>>;
}

/// Why a host name has no address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LookupFailure {
    /// The lookup answered no address.
    #[error("no address")]
    NoAddress,
    /// The lookup took longer than [`RESOLVE_TIMEOUT`].
    #[error("lookup timed out after {} s", RESOLVE_TIMEOUT.as_secs())]
    TimedOut,
    /// The resolver failed: its message.
    #[error("lookup failed: {0}")]
    Failed(String),
}

/// `Elapsed` carries nothing but the fact.
impl From<tokio::time::error::Elapsed> for LookupFailure {
    fn from(_: tokio::time::error::Elapsed) -> Self {
        Self::TimedOut
    }
}

/// The operating system's resolver (`getaddrinfo` on tokio's blocking
/// pool), bounded by [`RESOLVE_TIMEOUT`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl HostResolver for SystemResolver {
    fn resolve<'a>(&'a self, host: &'a str) -> BoxFuture<'a, Result<Vec<IpAddr>, LookupFailure>> {
        Box::pin(async move {
            let lookup = tokio::net::lookup_host((host, 0));
            let addresses = tokio::time::timeout(RESOLVE_TIMEOUT, lookup)
                .await
                .map_err(LookupFailure::from)?
                .map_err(|error| LookupFailure::Failed(error.to_string()))?;
            Ok(addresses.map(|address| address.ip()).collect())
        })
    }
}

/// Why a URL may not be stored. Names the host, never the rest of the URL.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Unreachable {
    /// An address of the host is not public and no allowed network holds
    /// it.
    #[error("Hostname not allowed")]
    NotAllowed(AddressClass),
    /// The host resolves to no address.
    #[error("Hostname not resolvable: {host}")]
    NotResolvable {
        /// The host, as the URL names it.
        host: String,
        /// Why.
        #[source]
        why: LookupFailure,
    },
}

/// Whether `url`'s host may be reached under `policy`: every address it
/// resolves to must be public or allowed. An address literal is judged
/// without a lookup.
pub async fn check_reach(
    url: &TargetUrl,
    policy: &NetworkPolicy,
    resolver: &dyn HostResolver,
) -> Result<(), Unreachable> {
    allowed_addresses(url, policy, resolver).await.map(drop)
}

/// The addresses of `url`'s host, resolved now, when every one is public
/// or allowed: the only addresses a delivery may connect to (resolving
/// again for each attempt and connecting to what was checked closes DNS
/// rebinding). An address literal is judged without a lookup.
pub async fn allowed_addresses(
    url: &TargetUrl,
    policy: &NetworkPolicy,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, Unreachable> {
    let addresses = match url.host() {
        Some(Host::Ipv4(ip)) => vec![IpAddr::V4(ip)],
        Some(Host::Ipv6(ip)) => vec![IpAddr::V6(ip)],
        None => {
            return Err(Unreachable::NotResolvable {
                host: String::new(),
                why: LookupFailure::NoAddress,
            });
        }
        Some(Host::Domain(name)) => resolver
            .resolve(name)
            .await
            .and_then(|found| {
                if found.is_empty() {
                    Err(LookupFailure::NoAddress)
                } else {
                    Ok(found)
                }
            })
            .map_err(|why| Unreachable::NotResolvable {
                host: name.to_owned(),
                why,
            })?,
    };
    if let Some(class) = addresses
        .iter()
        .find_map(|address| match policy.decide(*address) {
            Reach::Refused(class) => Some(class),
            Reach::Public | Reach::Allowed => None,
        })
    {
        return Err(Unreachable::NotAllowed(class));
    }
    Ok(addresses)
}
