//! The generated queries: filters of every translated shape and parts left
//! as residual, orders, windows and indexes, compared pushed and unpushed.

use proptest::prelude::*;

use super::source::{Pushing, documents, outcome};

fn path() -> BoxedStrategy<&'static str> {
    prop::sample::select(vec!["_type", "_id", "n", "s", "o.k", "missing", "arr"]).boxed()
}

fn constant() -> BoxedStrategy<&'static str> {
    prop::sample::select(vec![
        "'a'", "'b'", "'a1'", "1", "2", "1.5", "null", "true", "'1'", "$t",
    ])
    .boxed()
}

fn leaf() -> BoxedStrategy<String> {
    let op = prop::sample::select(vec!["==", "!=", "<", "<=", ">", ">="]);
    prop_oneof![
        (path(), op.clone(), constant()).prop_map(|(p, op, c)| format!("{p} {op} {c}")),
        (constant(), op, path()).prop_map(|(c, op, p)| format!("{c} {op} {p}")),
        (path(), prop::collection::vec(constant(), 0..3))
            .prop_map(|(p, cs)| format!("{p} in [{}]", cs.join(", "))),
        prop::sample::select(vec![
            "_id in path('drafts.**')",
            "_id in path('a*')",
            "s in path('a')",
            "defined(o)",
            "defined(o.k)",
            "true",
            "false",
            "references('a1')",
            "count(arr) > 0",
            "s match 'a*'",
            "@ match text::query('a*')",
            "[@, _id] match text::query('*')",
            "missing match text::query('')",
            "n == o.k",
            "_type in [[1]]",
        ])
        .prop_map(str::to_owned),
    ]
    .boxed()
}

fn filter() -> BoxedStrategy<String> {
    leaf()
        .prop_recursive(3, 12, 2, |inner| {
            prop_oneof![
                inner.clone().prop_map(|f| format!("!({f})")),
                (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a}) && ({b})")),
                (inner.clone(), inner).prop_map(|(a, b)| format!("({a}) || ({b})")),
            ]
        })
        .boxed()
}

/// `order(…)` keys over mixed-type, missing and nested values, some
/// descending, some ties (`_type`), so the stable tie-break matters.
fn order() -> BoxedStrategy<String> {
    let key = (path(), any::<bool>()).prop_map(|(p, desc)| {
        if desc {
            format!("{p} desc")
        } else {
            p.to_owned()
        }
    });
    prop::collection::vec(key, 1..3)
        .prop_map(|keys| keys.join(", "))
        .boxed()
}

fn query() -> BoxedStrategy<String> {
    (filter(), order(), 0_usize..10, 0_usize..5, 0_usize..6)
        .prop_map(|(f, o, shape, a, b)| match shape {
            0 => format!("*[{f}]._id"),
            1 => format!("*[{f}][{a}...{b}]{{_id}}"),
            2 => format!("*[{f}][{a}..{b}]._id"),
            3 => format!("count(*[{f}][{a}...{b}])"),
            4 => format!("*[{f}][{a}]._id"),
            5 => format!("*[{f}] | order({o})._id"),
            6 => format!("*[{f}] | order({o}) [{a}...{b}]{{_id}}"),
            7 => format!("(*[{f}] | order({o}))[{a}]._id"),
            8 => format!("*[{f}] | order({o}) [{a}..{b}]._id"),
            _ => format!("[count(*[{f}]), *[{a}..{b}]._id, *[{f}] | order(n) [0...2]._id]"),
        })
        .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// Pushing a scan's constraints and slice never changes a result.
    #[test]
    fn pushdown_never_changes_a_generated_result(query in query()) {
        let reference = documents();
        let pushing = Pushing(documents());
        prop_assert_eq!(outcome(&query, &pushing), outcome(&query, &reference), "{}", query);
    }
}
