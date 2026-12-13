//! The TCP connection cap, checked against the process's file-descriptor
//! limit (security audit 2026-12-03, SEC-2, review round 1, I3 and I4).
//!
//! Each open connection holds a file descriptor, so a cap above what
//! `RLIMIT_NOFILE` allows never takes effect: `accept` fails with `EMFILE`
//! first. At start the server raises its soft limit to the hard limit (where
//! the OS allows; `rlimit` clamps to macOS's `kern.maxfilesperproc`), then
//! keeps [`FD_RESERVE`] plus the database pool for everything else. The
//! default cap ([`HttpLimits::max_connections`]) is lowered to what is left;
//! an explicit `LIBERTY_MAX_CONNECTIONS` above it is refused, as is one
//! that leaves a request or listener slot unreachable.

use std::io;

use clap::Args;
use liberty_api::{TrustedProxies, TrustedProxy};
use liberty_core::HttpLimits;

/// The same forwarding policy for the API and dedicated MCP listeners.
#[derive(Debug, Clone, PartialEq, Args)]
pub(crate) struct ProxyConfig {
    /// Comma-separated reverse proxies (addresses or CIDR networks) whose
    /// `X-Forwarded-For` names the client: their connections take no
    /// per-address connection permit, and each of their requests counts
    /// as its forwarded client for the per-address caps. Default: none
    /// (every connection's TCP peer is its client; the header is ignored).
    #[arg(long, env = "LIBERTY_TRUSTED_PROXIES", value_delimiter = ',')]
    pub(crate) trusted_proxies: Vec<TrustedProxy>,
}

impl ProxyConfig {
    pub(crate) fn trusted(&self) -> TrustedProxies {
        TrustedProxies::new(self.trusted_proxies.iter().copied())
    }
}

/// Descriptors kept for everything but client connections and the
/// database pool: stdio, the listening socket, Tokio's I/O driver, DNS,
/// files and log output.
const FD_RESERVE: u64 = 64;

/// How many files this process may hold open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileLimit(u64);

impl FileLimit {
    /// Raises the soft `RLIMIT_NOFILE` to the hard limit where allowed and
    /// returns the limit in effect.
    pub(crate) fn raise() -> io::Result<Self> {
        rlimit::increase_nofile_limit(u64::MAX).map(Self)
    }

    /// A limit of `open_files` (tests).
    #[cfg(test)]
    pub(crate) const fn new(open_files: u64) -> Self {
        Self(open_files)
    }
}

/// Why the connection cap cannot be used. Each message names what to set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionCapError {
    /// `LIBERTY_MAX_CONNECTIONS=0`: the server would accept nothing.
    Zero,
    /// The cap leaves a request or listener slot unreachable over HTTP/1.
    BelowSlots { cap: usize, needed: usize },
    /// An explicit cap above what the file-descriptor limit allows.
    AboveFileLimit {
        cap: usize,
        allowed: usize,
        open_files: u64,
    },
    /// The file-descriptor limit leaves fewer connections than the slots
    /// need, even for the default cap.
    FileLimitTooLow {
        allowed: usize,
        needed: usize,
        open_files: u64,
    },
}

impl std::fmt::Display for ConnectionCapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Zero => f.write_str(
                "LIBERTY_MAX_CONNECTIONS is 0, so the server would accept no connection; \
                 leave it unset for the default or set at least 1",
            ),
            Self::BelowSlots { cap, needed } => write!(
                f,
                "LIBERTY_MAX_CONNECTIONS ({cap}) must be at least {needed} \
                 (LIBERTY_MAX_LISTENERS + LIBERTY_MAX_CONCURRENT_REQUESTS + 1), or some \
                 request or listener slots can never be used; raise it or lower those"
            ),
            Self::AboveFileLimit {
                cap,
                allowed,
                open_files,
            } => write!(
                f,
                "LIBERTY_MAX_CONNECTIONS ({cap}) is above the {allowed} connections the \
                 file-descriptor limit allows ({open_files} open files, less the database \
                 pool and {FD_RESERVE} reserved); lower it or raise `ulimit -n`"
            ),
            Self::FileLimitTooLow {
                allowed,
                needed,
                open_files,
            } => write!(
                f,
                "the file-descriptor limit ({open_files} open files, after raising the soft \
                 limit to the hard limit) allows {allowed} connections, fewer than the {needed} \
                 that LIBERTY_MAX_LISTENERS + LIBERTY_MAX_CONCURRENT_REQUESTS + 1 need; raise \
                 `ulimit -n` or lower those"
            ),
        }
    }
}

impl std::error::Error for ConnectionCapError {}

/// The connection cap: `explicit` (`LIBERTY_MAX_CONNECTIONS`) or the
/// default lowered to what `files` allows, with `pool` database
/// connections, for the request and listener slots of `limits`.
pub(crate) fn connection_cap(
    explicit: Option<usize>,
    limits: &HttpLimits,
    pool: u32,
    files: FileLimit,
) -> Result<usize, ConnectionCapError> {
    let needed = limits
        .max_listeners
        .saturating_add(limits.max_concurrent_requests)
        .saturating_add(1);
    let spare = files.0.saturating_sub(u64::from(pool) + FD_RESERVE);
    // `None`: more descriptors than a usize counts (a 32-bit target), room
    // for every cap.
    let allowed = usize::try_from(spare).ok();
    let default = HttpLimits::DEFAULT.max_connections;
    let cap = match (explicit, allowed) {
        (Some(0), _) => return Err(ConnectionCapError::Zero),
        (Some(cap), Some(allowed)) if cap > allowed => {
            return Err(ConnectionCapError::AboveFileLimit {
                cap,
                allowed,
                open_files: files.0,
            });
        }
        (Some(cap), _) => cap,
        (None, Some(allowed)) if allowed < needed => {
            return Err(ConnectionCapError::FileLimitTooLow {
                allowed,
                needed,
                open_files: files.0,
            });
        }
        (None, Some(allowed)) => default.min(allowed),
        (None, None) => default,
    };
    if cap < needed {
        return Err(ConnectionCapError::BelowSlots { cap, needed });
    }
    Ok(cap)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: HttpLimits = HttpLimits {
        max_listeners: 100,
        max_concurrent_requests: 50,
        ..HttpLimits::DEFAULT
    };

    const PLENTY: FileLimit = FileLimit(1 << 20);

    #[test]
    fn the_default_is_lowered_to_the_file_limit() {
        assert_eq!(
            connection_cap(None, &LIMITS, 32, PLENTY),
            Ok(HttpLimits::DEFAULT.max_connections)
        );
        let tight = FileLimit::new(1000);
        assert_eq!(connection_cap(None, &LIMITS, 32, tight), Ok(1000 - 32 - 64));
    }

    #[test]
    fn zero_is_refused_naming_the_variable() {
        let error = connection_cap(Some(0), &LIMITS, 32, PLENTY).unwrap_err();
        assert_eq!(error, ConnectionCapError::Zero);
        assert!(
            error.to_string().contains("LIBERTY_MAX_CONNECTIONS"),
            "{error}"
        );
    }

    #[test]
    fn a_cap_below_the_slots_is_refused() {
        assert_eq!(connection_cap(Some(151), &LIMITS, 32, PLENTY), Ok(151));
        let error = connection_cap(Some(150), &LIMITS, 32, PLENTY).unwrap_err();
        assert_eq!(
            error,
            ConnectionCapError::BelowSlots {
                cap: 150,
                needed: 151
            }
        );
        assert!(
            error.to_string().contains("LIBERTY_MAX_LISTENERS"),
            "{error}"
        );
    }

    #[test]
    fn a_cap_above_the_file_limit_is_refused() {
        let files = FileLimit::new(500);
        let error = connection_cap(Some(1000), &LIMITS, 32, files).unwrap_err();
        assert!(matches!(
            error,
            ConnectionCapError::AboveFileLimit { cap: 1000, .. }
        ));
        assert!(error.to_string().contains("ulimit -n"), "{error}");
        let low = connection_cap(None, &LIMITS, 32, FileLimit::new(200)).unwrap_err();
        assert!(
            matches!(low, ConnectionCapError::FileLimitTooLow { .. }),
            "{low}"
        );
    }

    #[test]
    fn raising_the_limit_reports_the_limit_in_effect() {
        let raised = FileLimit::raise().unwrap();
        let (soft, _hard) = rlimit::getrlimit(rlimit::Resource::NOFILE).unwrap();
        assert_eq!(raised, FileLimit::new(soft));
    }
}
