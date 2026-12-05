//! What pushing costs: every step limit gives the pushed and the unpushed
//! scan the same outcome, and a legacy order is never pushed.

use liberty_groq::{GroqVersion, MemorySource, Value};
use serde_json::json;

use super::source::{Pushing, documents, limited};
use crate::harness::Run;

/// A pushed slice charges the positions it skips as the unpushed scan
/// does (a read each, and a pass of the slice for `[a...b]`), so every
/// step limit gives both the same outcome.
#[test]
fn a_pushed_slice_costs_the_steps_of_the_unpushed_scan() {
    let reference = documents();
    let pushing = Pushing(documents());
    for query in [
        "*[3...5]._id",
        "*[3..5]._id",
        "*[0...10]._id",
        "*[2...2]",
        "*[4]._id",
        "*[0]._id",
        "*[9]._id",
    ] {
        for max_steps in 0..80 {
            assert_eq!(
                limited(query, &pushing, max_steps),
                limited(query, &reference, max_steps),
                "{query} at {max_steps} steps"
            );
        }
    }
}

/// A pushed order skips the sort, so it never costs more steps than the
/// unpushed one: every step limit the unpushed query passes, the pushed
/// one passes with the same result.
#[test]
fn a_pushed_order_never_costs_more_steps() {
    let reference = documents();
    let pushing = Pushing(documents());
    for query in [
        "*[_type == 'a'] | order(n desc) [0...2]._id",
        "*[_type == 'a'] | order(s, n)._id",
        "*[_type == 'a'] | order(n)[1]._id",
        "*[_type == 'a' && count(arr) > 0] | order(n) [0...1]._id",
        "*[_type in ['a', 'b']] | order(o.k desc) [1..3]._id",
    ] {
        for max_steps in 0..200 {
            let unpushed = limited(query, &reference, max_steps);
            if !unpushed.starts_with("error") {
                assert_eq!(
                    limited(query, &pushing, max_steps),
                    unpushed,
                    "{query} at {max_steps} steps"
                );
            }
        }
    }
}

/// An offset deep into a large dataset fails the step limit pushed or not:
/// the database's work to skip it is charged (SEC-15).
#[test]
fn a_huge_pushed_offset_fails_the_step_limit() {
    let many = || {
        MemorySource::new(
            (0..300)
                .map(|n| Value::from(json!({"_id": format!("d{n}"), "_type": "x"})))
                .collect(),
        )
    };
    let (pushing, reference) = (Pushing(many()), many());
    for query in ["*[_type == 'x'][250...251]._id", "*[250]._id"] {
        let expected = limited(query, &reference, 200);
        assert!(expected.contains("Steps"), "{query}: {expected}");
        assert_eq!(limited(query, &pushing, 200), expected, "{query}");
    }
}

/// Legacy GROQ orders by its own rules (strings before numbers, code
/// points), which a source ordering by `total_compare` does not follow:
/// its `order()` is never pushed, so a pushing source changes nothing.
/// The expected orders are the legacy rule's (null < boolean < string <
/// number), written out: under GROQ 1.x rules `b2` (`true`) would sort
/// after every number.
#[test]
fn a_legacy_order_is_not_pushed() {
    let legacy = Run::default().version(GroqVersion::Legacy);
    for (query, expected) in [
        (
            "*[_type in ['a', 'b']] | order(n)._id",
            r#"["b2","a3","drafts.b9","a1","b1","a2","versions.r.a2","drafts.a1"]"#,
        ),
        (
            "*[_type in ['a', 'b']] | order(n desc) [0...3]._id",
            r#"["drafts.a1","a2","versions.r.a2"]"#,
        ),
        ("(*[_type in ['a', 'b']] | order(s))[1]._id", r#""b2""#),
    ] {
        assert_eq!(legacy.outcome(query, &documents()), expected, "{query}");
        assert_eq!(
            legacy.outcome(query, &Pushing(documents())),
            expected,
            "{query}"
        );
    }
}
