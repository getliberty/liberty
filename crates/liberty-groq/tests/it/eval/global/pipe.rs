//! `order()` and `score()`.

use liberty_groq::{Error, MemorySource, RuntimeKind};
use serde_json::json;

use super::harness::{eval, setup};

/// Constant predicates are scored like any other: folding never turns a
/// scored `&&`, `||`, `match` or `boost()` into a plain boolean.
#[test]
fn constant_score_predicates_are_scored_not_folded() {
    assert_eq!(eval("[{}] | score(true && true)"), json!([{"_score": 2}]));
    let bm25 = |freq: f64| freq * 2.2 / (freq + 1.2);
    assert_eq!(
        eval("[{}] | score('a a b' match 'a')"),
        json!([{"_score": bm25(2.0)}])
    );
    assert_eq!(
        eval("[{}] | score(boost(true || false, 2))"),
        json!([{"_score": 3}])
    );
}

#[test]
fn order_sorts_by_the_total_order() {
    assert_eq!(eval("[3, 1, 2] | order(@)"), json!([1, 2, 3]));
    assert_eq!(eval("[3, 1, 2] | order(@ asc)"), json!([1, 2, 3]));
    assert_eq!(eval("[3, 1, 2] | order(@ desc)"), json!([3, 2, 1]));
    assert_eq!(
        eval("[true, 'b', null, 1, 'a', dateTime('2020-01-01T00:00:00Z')] | order(@)"),
        json!(["2020-01-01T00:00:00Z", 1, "a", "b", true, null])
    );
}

#[test]
fn order_is_stable_and_uses_later_keys_for_ties() {
    assert_eq!(
        eval("[[2], [1], {}, null] | order(@)"),
        json!([[2], [1], {}, null])
    );
    assert_eq!(
        eval("[[2], [1], {}] | order(@ desc)"),
        json!([[2], [1], {}])
    );
    assert_eq!(
        eval("[3, 1, 2, 0] | order(@ > 1 desc, @)"),
        json!([2, 3, 0, 1])
    );
    assert_eq!(
        eval("[3, 1, 2, 0] | order(@ > 1, @ desc)"),
        json!([1, 0, 3, 2])
    );
}

#[test]
fn order_of_a_non_array_is_null() {
    assert_eq!(eval("1 | order(@)"), json!(null));
    assert_eq!(eval("{'a': 1} | order(@)"), json!(null));
    assert_eq!(eval("[] | order(@)"), json!([]));
}

#[test]
fn score_starts_at_zero_and_drops_non_objects() {
    // groq-js `pipeFunctions.ts`: the start value is 0 (the spec says 1.0;
    // see the M1b plan, open question 3).
    assert_eq!(
        eval("[{}, 1, 'a', null] | score(false)"),
        json!([{"_score": 0}])
    );
    assert_eq!(eval("[{}] | score(true, true)"), json!([{"_score": 2}]));
    assert_eq!(
        eval("[{'_score': 'x'}] | score(true)"),
        json!([{"_score": 1}])
    );
    assert_eq!(eval("1 | score(true)"), json!(null));
}

#[test]
fn score_combines_or_and_and_boost() {
    let doc = "[{'x': [{'_ref': 'a'}, {'_ref': 'b'}]}, {'_ref': 'a'}]";
    assert_eq!(
        eval(&format!(
            "{doc} | score(references('a') || references('b'))"
        )),
        json!([
            {"x": [{"_ref": "a"}, {"_ref": "b"}], "_score": 2},
            {"_ref": "a", "_score": 1},
        ])
    );
    assert_eq!(
        eval(&format!(
            "{doc} | score(references('a') && references('b'))"
        )),
        json!([
            {"x": [{"_ref": "a"}, {"_ref": "b"}], "_score": 2},
            {"_ref": "a", "_score": 0},
        ])
    );
    assert_eq!(
        eval(&format!("{doc} | score(boost(references('b'), 5))")),
        json!([
            {"x": [{"_ref": "a"}, {"_ref": "b"}], "_score": 6},
            {"_ref": "a", "_score": 0},
        ])
    );
    assert_eq!(
        eval(&format!("{doc} | score(boost(references('a'), 'x'))")),
        json!([
            {"x": [{"_ref": "a"}, {"_ref": "b"}], "_score": 0},
            {"_ref": "a", "_score": 0},
        ])
    );
}

#[test]
fn boost_inside_another_operator_fails_when_evaluated() {
    let result = setup().json("[{}] | score(!boost(true, 1))", &MemorySource::default());
    assert!(
        matches!(
            result,
            Err(Error::Runtime {
                kind: RuntimeKind::BoostAsValue,
                ..
            })
        ),
        "{result:?}"
    );
}
