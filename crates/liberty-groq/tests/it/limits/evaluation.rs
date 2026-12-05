//! Evaluation limits and the deadline (M1b Task 6): each
//! [`LimitExceeded`] variant triggers, the defaults never do on ordinary
//! queries, and a limit never changes a successful result.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use liberty_core::{Limits, QueryLimits};
use liberty_groq::{Deadline, Error, LimitExceeded, MemorySource, Value};
use serde_json::{Value as Json, json};

use crate::harness::Run;

fn documents(n: usize) -> MemorySource {
    MemorySource::new(
        (0..n)
            .map(|i| Value::from(json!({"_id": format!("d{i}"), "n": i, "tags": ["a", "b"]})))
            .collect(),
    )
}

fn run(query: &str, source: &MemorySource, limits: QueryLimits) -> Result<Json, Error> {
    Run::default().limits(limits).json(query, source)
}

fn limits(max_steps: u64, max_output_values: u64) -> QueryLimits {
    QueryLimits {
        max_steps,
        max_output_values,
        ..Limits::DEFAULT.query
    }
}

#[test]
fn steps_bound_a_cross_join() {
    let source = documents(300);
    let query = "count(*[count(*[n > ^.n]) > 0])";
    assert_eq!(
        run(query, &source, Limits::DEFAULT.query).ok(),
        Some(json!(299))
    );
    assert!(matches!(
        run(query, &source, limits(10_000, u64::MAX)),
        Err(Error::Limit(LimitExceeded::Steps { limit: 10_000 }))
    ));
}

#[test]
fn output_size_bounds_a_large_projection() {
    let source = documents(1_000);
    let query = "*{_id, n, tags}";
    assert!(run(query, &source, Limits::DEFAULT.query).is_ok());
    assert!(matches!(
        run(query, &source, limits(u64::MAX, 500)),
        Err(Error::Limit(LimitExceeded::OutputSize { limit: 500 }))
    ));
}

/// A filter predicate's value is only tested for `true` and then dropped:
/// what it materialises is transient and does not count towards the output
/// size, which bounds values alive in the result.
#[test]
fn predicate_temporaries_do_not_count_as_output() {
    let source = documents(200);
    // Each of the 200 predicates materialises a 200-element array.
    let query = "count(*[_id in *[]._id])";
    assert_eq!(
        run(query, &source, limits(u64::MAX, 1_000)).ok(),
        Some(json!(200))
    );
    // The same arrays kept in the result do count.
    assert!(matches!(
        run(
            "*{'ids': *[_id != ^._id]._id}",
            &source,
            limits(u64::MAX, 1_000)
        ),
        Err(Error::Limit(LimitExceeded::OutputSize { limit: 1_000 }))
    ));
}

/// A call that reduces its arguments to a scalar holds none of what they
/// materialised: per element only the scalar stays alive, so the count is
/// O(n), not O(n²).
#[test]
fn scalar_results_release_their_arguments() {
    let source = documents(1_000);
    // Each of the 1000 sums materialises up to 1000 numbers (correlated,
    // so never shared): 500 500 temporaries in all.
    let query = "*{'s': math::sum(*[n <= ^.n].n), 'c': length(*[n <= ^.n]._id)}";
    let result = run(query, &source, limits(u64::MAX, 10_000));
    assert!(result.is_ok(), "{result:?}");
    // The uncorrelated form is shared: its one value counts once.
    assert!(
        run(
            "*{'s': math::sum(*[].n)}",
            &source,
            limits(u64::MAX, 10_000)
        )
        .is_ok()
    );
}

struct Flag(AtomicBool);

impl Deadline for Flag {
    fn expired(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[test]
fn an_expired_deadline_stops_evaluation() {
    let source = documents(5_000);
    let query = "*[n >= 0]";
    let mut run = Run::default();
    run.cx.deadline = Some(Arc::new(Flag(AtomicBool::new(true))));
    assert!(matches!(
        run.value(query, &source),
        Err(Error::Limit(LimitExceeded::Deadline))
    ));
    run.cx.deadline = Some(Arc::new(Flag(AtomicBool::new(false))));
    assert!(run.value(query, &source).is_ok());
}

#[test]
fn limits_never_change_a_successful_result() {
    let source = documents(50);
    for query in [
        "*[n > 10] | order(n desc)[0...5]{_id}",
        "count(*[_id in *[n < 5]._id])",
        "*[0..3]{'all': *[n < 2]._id, tags}",
    ] {
        let generous = run(query, &source, Limits::DEFAULT.query);
        let mut tight = limits(1, 1);
        // Widen the tight limits until the query succeeds; the result must
        // equal the generous one at every limit that succeeds.
        let mut tries = 0;
        let narrow = loop {
            match run(query, &source, tight) {
                Ok(value) => break value,
                Err(Error::Limit(_)) if tries < 64 => {
                    tight = limits(tight.max_steps * 2, tight.max_output_values * 2);
                    tries += 1;
                }
                Err(other) => panic!("{query}: {other}"),
            }
        };
        assert_eq!(generous.ok(), Some(narrow), "{query}");
    }
}
