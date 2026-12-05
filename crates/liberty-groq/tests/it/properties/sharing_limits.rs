//! Generated queries under tight limits (`eval::reuse`): sharing may only
//! help. Whenever the unshared run passes, the shared one passes with the
//! same result (under random step and output limits, and with each of
//! steps, outputs and bytes set to exactly what the unshared run needs),
//! and every reuse is still charged the outputs it hands out. The queries,
//! the source and the runs: `sharing.rs`.

use liberty_core::{Limits, QueryLimits};
use liberty_groq::{Error, LimitExceeded, MemorySource, Query, Sharing};
use proptest::prelude::*;

use super::sharing::{FUNCTIONS, body, parse, query, run, source};
use super::tight::{Tight, limited};

/// The smallest `max_output_values` under which `query` passes with `$p`
/// (every other limit the default), by binary search; `None` when it hits
/// another limit or fails.
fn fewest_outputs(query: &Query, p: i64, source: &MemorySource) -> Option<u64> {
    let passes = |max_output_values| {
        let limits = QueryLimits {
            max_output_values,
            ..Limits::DEFAULT.query
        };
        match run(query, p, limits, source) {
            Ok(_) => Some(true),
            Err(Error::Limit(LimitExceeded::OutputSize { .. })) => Some(false),
            Err(_) => None,
        }
    };
    let (mut low, mut high) = (0_u64, Limits::DEFAULT.query.max_output_values);
    if passes(low)? {
        return Some(low);
    }
    if !passes(high)? {
        return None;
    }
    // Invariant: `low` fails, `high` passes.
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if passes(mid)? {
            high = mid;
        } else {
            low = mid;
        }
    }
    Some(high)
}

/// The outer elements `every_reuse_is_charged_its_outputs` projects (at
/// most; the source has fewer `b` documents).
const ELEMENTS: usize = 8;

/// The most outputs `body` needs, unshared, on any one of the first
/// [`ELEMENTS`] `b` documents, beyond what the same projection with `null`
/// for `body` needs: evaluated where the property reuses it, so its `^`
/// reads that document, as in the projection (at the root, `^` reads
/// nothing and a branch that evaluates a shared subquery may never run).
/// `None` when one fails or hits another limit.
fn fewest_outputs_per_element(body: &str, p: i64, source: &MemorySource) -> Option<u64> {
    let fewest = |index: usize, q: &str| {
        let one = format!("{FUNCTIONS} *[_type == 'b'][{index}] {{'q': ({q})}}");
        fewest_outputs(&parse(&one, Sharing::Off).ok()?, p, source)
    };
    (0..ELEMENTS).try_fold(0, |most, index| {
        let body = fewest(index, body)?.saturating_sub(fewest(index, "null")?);
        Some(most.max(body))
    })
}

/// Every reuse is charged at least the outputs it hands out. The body `q`
/// sits in a projection over the `b` documents, where its shared subqueries
/// are reused once per element (and per element of its own scans); with
/// the output limit as the only constraint, the shared run may need fewer
/// outputs than the unshared one only by the transient values of one
/// evaluation of `q` (at most what `q` needs for one element,
/// [`fewest_outputs_per_element`]), not by what the reuses hand out (which
/// a free reuse would save once per use). Queries that do not parse, fail
/// or hit another limit are not checked.
fn reuses_are_charged(body: &str, p: i64) -> Result<(), TestCaseError> {
    let reused =
        format!("{FUNCTIONS} *[_type == 'b'] | order(_id) [0...{ELEMENTS}] {{'q': ({body})}}");
    let (Ok(on), Ok(off)) = (parse(&reused, Sharing::On), parse(&reused, Sharing::Off)) else {
        return Ok(());
    };
    let source = source();
    let (Some(alone), Some(on), Some(off)) = (
        fewest_outputs_per_element(body, p, &source),
        fewest_outputs(&on, p, &source),
        fewest_outputs(&off, p, &source),
    ) else {
        return Ok(());
    };
    prop_assert!(
        on <= off && off - on <= alone,
        "{} with $p = {}: {} outputs shared, {} unshared, {} for the body on one element",
        reused,
        p,
        on,
        off,
        alone
    );
    Ok(())
}

/// Regression (seed `b88e31d1…` in `proptest-regressions`): `^._id` is
/// defined only inside the projection, so the shared `count(…)` and the
/// transient values of its `order()` exist only there. Measured at the
/// root, the body needed 0 outputs, and the 2 the shared run saves by
/// building the count once looked like a free reuse.
#[test]
fn a_body_reading_its_element_is_measured_on_that_element() {
    let body = "*[n in select(defined(^._id) => count(*[$p in 1..2]| order(n desc)), \
                *[references(^._id)])] | order(_id)._id";
    if let Err(error) = reuses_are_charged(body, 1) {
        panic!("{error}");
    }
}

/// Sharing never makes `query` fail under `limits` where the unshared run
/// passes, nor changes its result or its error. Queries that do not parse,
/// or whose unshared run hits a limit, are not checked.
fn sharing_passes_where_unshared_passes(
    query: &str,
    p: i64,
    limits: QueryLimits,
) -> Result<(), TestCaseError> {
    let (Ok(on), Ok(off)) = (parse(query, Sharing::On), parse(query, Sharing::Off)) else {
        return Ok(());
    };
    let source = source();
    let off = run(&off, p, limits, &source);
    if matches!(off, Err(Error::Limit(_))) {
        return Ok(());
    }
    let on = run(&on, p, limits, &source);
    // `Error` is not `PartialEq`; its debug form names the variant and data.
    prop_assert_eq!(
        format!("{on:?}"),
        format!("{off:?}"),
        "{} with $p = {} under {:?}",
        query,
        p,
        limits
    );
    Ok(())
}

/// Regression (found by `sharing_never_fails_a_limit_the_unshared_run_passes`):
/// the shared run failed `max_output_values = 4` where the unshared run
/// returned `["a2"]`. The indexed filters read their term keys from cells
/// held in the cache allowance (`max_output_values` units, `eval::reuse`);
/// the shared run's own cell for the outer `[^._id, 'a2']` took part of it,
/// the innermost key no longer fit, and that filter charged the key's
/// outputs again for every document. The join now holds its keys itself.
#[test]
fn a_shared_subquery_under_an_indexed_filter_fits_the_unshared_outputs() {
    let query = "fn t::f($d) = $d{_id, n, 'k': *[_type == 'b'][0]._id}; \
                 *[_id in [^._id, 'a2'] && defined(count(*[r._ref in [^._id, 'a2'] \
                 && n in count(*[_id in [^._id, 'a2']].p[]{v, 'm': n})]))] | order(_id)._id";
    let limits = QueryLimits {
        max_steps: 121,
        max_output_values: 4,
        ..Limits::DEFAULT.query
    };
    if let Err(error) = sharing_passes_where_unshared_passes(query, 0, limits) {
        panic!("{error}");
    }
}

/// Regression (found by `sharing_passes_each_limit_at_exactly_the_unshared_need`):
/// the folded constants `{'p':1}` and `{'p':2}` hold more bytes than the
/// limit. The unshared run never charged a byte, so it never checked and
/// passed; the shared run's reuse charged zero outputs, which checked, and
/// failed. Both now fail as the evaluation starts (`Budget::resume`).
#[test]
fn constants_over_the_byte_limit_fail_with_sharing_on_and_off() {
    let query = "*[false && *[diff::changedAny({'p':1}, {'p':2}, anywhere(defined(n)))]]";
    let limits = QueryLimits {
        memory: liberty_core::EvaluationMemory {
            output: 0,
            ..liberty_core::EvaluationMemory::DEFAULT
        },
        ..Limits::DEFAULT.query
    };
    let source = source();
    let runs = [Sharing::On, Sharing::Off].map(|sharing| match parse(query, sharing) {
        Ok(parsed) => limited(&parsed, 0, limits, &source),
        Err(error) => format!("parse error: {error:?}"),
    });
    assert_eq!(runs[0], runs[1]);
    assert_eq!(runs[0], "error: Limit(OutputBytes { limit: 0 })");
}

/// Regression (found by `sharing_passes_each_limit_at_exactly_the_unshared_need`):
/// the shared run needed 93 steps, the unshared 88. Sharing made the
/// innermost predicate `^._id in 1..2` a cell; the planner, reading the
/// filter around it again, saw the cell's node one scope too far out
/// (`lower::hoist::walk`), took the conjunct for a constant and did not
/// plan the `references()` filter, which then charged its `&&` nodes.
#[test]
fn a_shared_function_call_under_a_references_filter_fits_the_unshared_steps() {
    let query = "fn t::f($d) = $d{_id, n, 'k': *[_type == 'b'][0]._id}; \
                 *[_type == 'b'] | order(_id) {'x': t::f(*[references('a', 'a1') \
                 && (_type == 'a' && t::f(*[^._id in 1..2][0]) == $p)][0])}";
    let limits = QueryLimits {
        max_steps: 88,
        ..Limits::DEFAULT.query
    };
    if let Err(error) = sharing_passes_where_unshared_passes(query, 0, limits) {
        panic!("{error}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// Sharing never makes a query fail where the unshared run passes, nor
    /// changes its result or its error; it may only pass where the unshared
    /// run hits a limit.
    #[test]
    fn sharing_never_fails_a_limit_the_unshared_run_passes(
        query in query(),
        p in 0_i64..2,
        max_steps in 1_u64..3_000,
        max_output_values in 0_u64..80,
    ) {
        let limits = QueryLimits { max_steps, max_output_values, ..Limits::DEFAULT.query };
        sharing_passes_where_unshared_passes(&query, p, limits)?;
    }

    /// Every reuse is charged at least the outputs it hands out:
    /// [`reuses_are_charged`].
    #[test]
    fn every_reuse_is_charged_its_outputs(body in body(), p in 0_i64..2) {
        reuses_are_charged(&body, p)?;
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// Each of steps, outputs and bytes set to exactly what the unshared
    /// run needs (every other limit the default), the shared run passes
    /// with the same result. The byte limit is also the join's index
    /// allowance (`eval::join`), which both runs draw on.
    #[test]
    fn sharing_passes_each_limit_at_exactly_the_unshared_need(
        query in query(),
        p in 0_i64..2,
    ) {
        let (Ok(on), Ok(off)) = (parse(&query, Sharing::On), parse(&query, Sharing::Off)) else {
            return Ok(());
        };
        let source = source();
        let base = Limits::DEFAULT.query;
        for tight in Tight::ALL {
            let Some(least) = tight.least(base, &off, p, &source) else {
                continue;
            };
            let limits = tight.at(base, least);
            prop_assert_eq!(
                limited(&on, p, limits, &source),
                limited(&off, p, limits, &source),
                "{} with $p = {} under {:?} = {}", query, p, tight, least
            );
        }
    }
}
