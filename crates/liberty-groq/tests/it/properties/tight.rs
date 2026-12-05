//! Runs under tight limits: a [`Tight`] limit set to exactly what one run
//! needs, on top of base limits, and the check that the faster run of a
//! [`Pair`] passes it with the same result. Used by the index
//! (`joins.rs`, `cells.rs`) and sharing (`sharing_limits.rs`) properties.

use liberty_core::{Limits, QueryLimits};
use liberty_groq::{Indexing, MemorySource, Query, Sharing};
use proptest::prelude::*;
use serde_json::json;

use super::joins::join_source;
use crate::harness::{Run, describe};

/// `query`'s outcome with `$p` under `limits`, comparable by text.
pub(crate) fn limited(query: &Query, p: i64, limits: QueryLimits, source: &MemorySource) -> String {
    describe(
        Run::default()
            .param("p", json!(p))
            .limits(limits)
            .evaluate(query, source),
    )
}

/// A limit the tight properties set to exactly what a run needs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Tight {
    Steps,
    Outputs,
    Bytes,
}

impl Tight {
    /// Every limit the tight properties set.
    pub(crate) const ALL: [Self; 3] = [Self::Steps, Self::Outputs, Self::Bytes];

    /// `base` with this one at `value`.
    pub(crate) fn at(self, base: QueryLimits, value: u64) -> QueryLimits {
        let mut limits = base;
        match self {
            Self::Steps => limits.max_steps = value,
            Self::Outputs => limits.max_output_values = value,
            Self::Bytes => limits.memory.output = value,
        }
        limits
    }

    /// The least value under which `query` passes with `$p` on top of
    /// `base`: doubling, then bisecting. `None` when it fails under `base`.
    pub(crate) fn least(
        self,
        base: QueryLimits,
        query: &Query,
        p: i64,
        source: &MemorySource,
    ) -> Option<u64> {
        let passes = |value| !limited(query, p, self.at(base, value), source).starts_with("error");
        if limited(query, p, base, source).starts_with("error") {
            return None;
        }
        if passes(0) {
            return Some(0);
        }
        let mut high = 1_u64;
        while !passes(high) {
            high *= 2;
        }
        // Invariant: `low` fails, `high` passes.
        let mut low = high / 2;
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            if passes(mid) {
                high = mid;
            } else {
                low = mid;
            }
        }
        Some(high)
    }
}

/// A run with the index, and the run it may never fail a limit against:
/// the same sharing without the index, or neither sharing nor the index.
pub(crate) type Pair = ((Sharing, Indexing), (Sharing, Indexing));

/// Every [`Pair`] the tight property draws from.
pub(crate) const PAIRS: [Pair; 3] = [
    ((Sharing::On, Indexing::On), (Sharing::On, Indexing::Off)),
    ((Sharing::Off, Indexing::On), (Sharing::Off, Indexing::Off)),
    ((Sharing::On, Indexing::On), (Sharing::Off, Indexing::Off)),
];

/// With each of steps, outputs and bytes set to exactly what `naive`
/// needs (every other limit the default), `fast` passes `query` with the
/// same result, on [`join_source`]`(extra)`. Queries that do not parse are
/// not checked.
pub(crate) fn passes_where_naive_passes(
    query: &str,
    extra: usize,
    p: i64,
    pair: Pair,
) -> Result<(), TestCaseError> {
    passes_within(query, (extra, p), pair, Limits::DEFAULT.query, &Tight::ALL)
}

/// [`passes_where_naive_passes`] with each of `tights` set on top of
/// `base` instead of the defaults.
pub(crate) fn passes_within(
    query: &str,
    (extra, p): (usize, i64),
    (fast, naive): Pair,
    base: QueryLimits,
    tights: &[Tight],
) -> Result<(), TestCaseError> {
    let (Some(on), Some(off)) = (
        parsed(query, fast.0, fast.1),
        parsed(query, naive.0, naive.1),
    ) else {
        return Ok(());
    };
    let source = join_source(extra);
    for &tight in tights {
        let Some(least) = tight.least(base, &off, p, &source) else {
            continue;
        };
        let limits = tight.at(base, least);
        prop_assert_eq!(
            limited(&on, p, limits, &source),
            limited(&off, p, limits, &source),
            "{} with $p = {} under {:?} = {} ({:?} against {:?})",
            query,
            p,
            tight,
            least,
            fast,
            naive
        );
    }
    Ok(())
}

/// `query` parsed with `sharing` and `indexing`; `None` when it does not
/// parse (the same either way).
fn parsed(query: &str, sharing: Sharing, indexing: Indexing) -> Option<Query> {
    Run::default()
        .sharing(sharing)
        .indexing(indexing)
        .parse(query)
        .ok()
}
