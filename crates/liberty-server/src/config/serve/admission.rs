//! [`AdmissionError`]: admission caps that cannot work together, refused at
//! startup (audit row `api/admission-limits-unvalidated`), beyond the rules
//! between limit fields alone (`liberty_core::Limits::check`): the
//! direct peers' reserve, which only matters with trusted proxies, and the
//! export slots, which need the pool's partition. Each message names the
//! flags, the value that works and how to get there.

use liberty_api::PoolPartition;
use liberty_core::HttpLimits;

/// Why the admission flags would refuse requests no client can avoid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum AdmissionError {
    /// With trusted proxies, `direct_connection_reserve` leaves the
    /// proxies no connection (at or above `max_connections`) or keeps none
    /// for direct peers (0).
    #[error(
        "LIBERTY_DIRECT_CONNECTION_RESERVE ({reserve}) must be at least 1 and below the \
         connection cap ({max_connections}, LIBERTY_MAX_CONNECTIONS) when \
         LIBERTY_TRUSTED_PROXIES is set: the proxies share the connections above it, direct \
         peers (probes, operators) keep it"
    )]
    ReserveOutsideConnectionCap {
        /// `HttpLimits::direct_connection_reserve`.
        reserve: usize,
        /// `HttpLimits::max_connections`.
        max_connections: usize,
    },
    /// Exports are on but the pool is too small to give them a slot
    /// (`PoolPartition`).
    #[error(
        "LIBERTY_DB_MAX_CONNECTIONS={pool} leaves no export slot; raise it to ≥{smallest} or \
         set LIBERTY_MAX_CONCURRENT_EXPORTS=0 (exports then answer 503)"
    )]
    NoExportSlot {
        /// The pool's connections.
        pool: u32,
        /// The smallest pool with an export slot.
        smallest: u32,
    },
    /// More exports than the pool gives them (`PoolPartition`).
    #[error(
        "LIBERTY_MAX_CONCURRENT_EXPORTS={requested} does not fit \
         LIBERTY_DB_MAX_CONNECTIONS={pool}: the pool keeps a reserve of {reserve} and gives \
         exports at most a quarter of the other {rest}, so at most {most}; lower \
         LIBERTY_MAX_CONCURRENT_EXPORTS to {most} or raise LIBERTY_DB_MAX_CONNECTIONS"
    )]
    TooManyExports {
        /// `HttpLimits::max_concurrent_exports`.
        requested: usize,
        /// The pool's connections.
        pool: u32,
        /// `PoolPartition::reserve` of the pool.
        reserve: usize,
        /// The pool less its reserve.
        rest: usize,
        /// The most export slots the pool gives.
        most: usize,
    },
}

/// Checks the reserve kept for direct peers when proxies are trusted (the
/// rules between limit fields alone are `Limits::check`'s).
pub(super) fn check(http: &HttpLimits, proxied: bool) -> Result<(), AdmissionError> {
    let reserve = http.direct_connection_reserve;
    if proxied && (reserve == 0 || reserve >= http.max_connections) {
        return Err(AdmissionError::ReserveOutsideConnectionCap {
            reserve,
            max_connections: http.max_connections,
        });
    }
    Ok(())
}

/// Fit the default to the pool. Only an explicit zero may disable exports,
/// and an explicit positive cap must fit in full.
pub(super) fn export_limit(cap: Option<usize>, pool: u32) -> Result<usize, AdmissionError> {
    let requested = cap.unwrap_or(super::DEFAULT.max_concurrent_exports);
    let partition = PoolPartition::of(pool, requested);
    let slots = partition.exports();
    if slots == requested || (cap.is_none() && slots > 0) {
        return Ok(slots);
    }
    if slots == 0 {
        return Err(AdmissionError::NoExportSlot {
            pool,
            smallest: PoolPartition::SMALLEST_WITH_EXPORTS,
        });
    }
    Err(AdmissionError::TooManyExports {
        requested,
        pool,
        reserve: partition.reserve().get(),
        // A pool with an export slot has a query slot per connection left.
        rest: partition.queries().get() + slots,
        most: slots,
    })
}
