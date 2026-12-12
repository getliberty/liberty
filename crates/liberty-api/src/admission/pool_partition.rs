//! How the store's pool is shared out ([`PoolPartition`], HARDEN-1 review
//! I2, audit `store/export-not-snapshot`): one knob, the pool size, plus
//! the export cap.
//!
//! An evaluation that reads documents holds one pooled connection from
//! its source's opening to its end, and an export holds one (its
//! snapshot) from its first page to its last, so the query slots and the
//! export slots together must not exceed the pool, or slot holders queue
//! for connections behind each other. They stay below it by a reserve, so
//! the endpoints that take a connection outside both (doc, mutate,
//! listen, dataset and project reads and writes) still get one while
//! every slot is busy: a burst of slow queries or exports cannot starve
//! writes. The reserve is `max(2, pool / 8)`: two connections on a small
//! pool, an eighth on a large one (4 of the default 32). Those endpoints
//! take one of the reserve's store slots before they ask the store
//! (`admission::store_slot`), so the reserve is what they share.
//!
//! The export slots are carved out of the rest, never out of the query
//! slots or the reserve: at most `HttpLimits::max_concurrent_exports`, and
//! at most a quarter of what the reserve leaves (at least one when it
//! leaves two), so however many exports stall, GROQ keeps
//! `pool − reserve − exports` connections. Default pool of 32: reserve 4,
//! exports 4, queries 24. A pool smaller than
//! [`PoolPartition::SMALLEST_WITH_EXPORTS`] serves no exports (503).
//! [`PoolPartition::of`] gives exports at most what the pool allows; a
//! caller taking the cap from an operator refuses a cap it would cut
//! (`liberty-server` does, at startup) instead of letting it shrink.
//! The scan and output memory budgets divide by the query slots
//! (`liberty-server`).

use std::num::NonZeroUsize;

/// How one pool's connections are shared out: `queries + exports +
/// reserve == pool` above the smallest pools (which keep one query slot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolPartition {
    queries: NonZeroUsize,
    exports: usize,
    reserve: NonZeroUsize,
}

impl PoolPartition {
    /// The smallest pool that gives an export slot.
    pub const SMALLEST_WITH_EXPORTS: u32 = 4;

    /// GROQ evaluations at once (the query slots).
    pub const fn queries(&self) -> NonZeroUsize {
        self.queries
    }

    /// `/data/export` streams at once (each holds its snapshot's
    /// connection); zero refuses every export.
    pub const fn exports(&self) -> usize {
        self.exports
    }

    /// Connections kept for work outside both (the store slots).
    pub const fn reserve(&self) -> NonZeroUsize {
        self.reserve
    }

    /// The partition of a pool of `pool_connections` with at most
    /// `max_exports` export slots. `O(1)`.
    pub const fn of(pool_connections: u32, max_exports: usize) -> Self {
        let eighth = pool_connections / 8;
        let reserve = if eighth > 2 { eighth } else { 2 };
        // Lossless: a `u32` fits a `usize` on every supported (32- and
        // 64-bit) target.
        let rest = pool_connections.saturating_sub(reserve) as usize;
        let exports = if rest < 2 {
            0
        } else {
            let quarter = if rest / 4 > 1 { rest / 4 } else { 1 };
            if max_exports < quarter {
                max_exports
            } else {
                quarter
            }
        };
        Self {
            // Zero left (a pool of 2 or fewer) becomes one.
            queries: NonZeroUsize::MIN
                .saturating_add(rest.saturating_sub(exports).saturating_sub(1)),
            exports,
            reserve: NonZeroUsize::MIN.saturating_add(reserve as usize - 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PoolPartition;

    #[test]
    fn exports_never_take_the_reserve_or_more_than_a_quarter() {
        let of = |pool, exports| {
            let p = PoolPartition::of(pool, exports);
            (p.queries.get(), p.exports, p.reserve.get())
        };
        assert_eq!(of(0, 4), (1, 0, 2));
        assert_eq!(of(2, 4), (1, 0, 2));
        assert_eq!(of(3, 4), (1, 0, 2));
        assert_eq!(of(4, 4), (1, 1, 2));
        assert_eq!(of(5, 4), (2, 1, 2));
        assert_eq!(of(8, 4), (5, 1, 2));
        assert_eq!(of(10, 4), (6, 2, 2));
        assert_eq!(of(32, 4), (24, 4, 4));
        assert_eq!(of(32, 0), (28, 0, 4));
        assert_eq!(of(64, 100), (42, 14, 8));
        let max = u32::MAX as usize;
        assert_eq!(of(u32::MAX, 4), (max - max / 8 - 4, 4, max / 8));
    }

    /// The three shares never pass the pool (above the smallest pools,
    /// which keep one query slot).
    #[test]
    fn the_smallest_pool_with_an_export_slot_is_named() {
        let smallest = PoolPartition::SMALLEST_WITH_EXPORTS;
        assert_eq!(PoolPartition::of(smallest, usize::MAX).exports(), 1);
        assert_eq!(PoolPartition::of(smallest - 1, usize::MAX).exports(), 0);
    }

    #[test]
    fn shares_add_up_to_the_pool() {
        for pool in [4, 5, 10, 16, 32, 64, 1000] {
            for exports in [0, 1, 4, 1000] {
                let p = PoolPartition::of(pool, exports);
                let sum = p.queries.get() + p.exports + p.reserve.get();
                assert_eq!(sum, pool as usize, "{pool} {exports}");
            }
        }
    }
}
