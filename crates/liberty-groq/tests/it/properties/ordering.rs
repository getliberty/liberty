//! `order()` cut to a window: `[a...b]` and `[n]` find only the first
//! elements, which are those of the whole order, at the whole order's cost.

use liberty_groq::MemorySource;
use proptest::prelude::*;
use serde_json::{Value as Json, json};

use crate::harness::Run;

/// Elements with few distinct keys (ties), missing and mixed-type ones, and
/// a number of their own to tell equal ones apart.
fn items() -> impl Strategy<Value = Vec<Json>> {
    let key = || {
        prop_oneof![
            Just(None),
            Just(Some(json!(null))),
            (0..4).prop_map(|n| Some(json!(n))),
            "[ab]{1,2}".prop_map(|text| Some(json!(text))),
        ]
    };
    prop::collection::vec((key(), key()), 0..150).prop_map(|keys| {
        let item = |(id, (a, b)): (usize, (Option<Json>, Option<Json>))| {
            let mut item = json!({"id": id});
            if let Some(a) = a {
                item["a"] = a;
            }
            if let Some(b) = b {
                item["b"] = b;
            }
            item
        };
        keys.into_iter().enumerate().map(item).collect()
    })
}

fn eval(query: &str, items: &[Json], max_steps: Option<u64>) -> Result<Json, String> {
    let mut run = Run::default().param("items", json!(items));
    if let Some(max_steps) = max_steps {
        run.cx.limits.max_steps = max_steps;
    }
    let outcome = run.outcome(query, &MemorySource::default());
    match serde_json::from_str(&outcome) {
        Ok(value) => Ok(value),
        Err(_) => Err(outcome),
    }
}

proptest! {
    #[test]
    fn a_window_of_an_order_is_that_part_of_the_whole(
        items in items(),
        keys in prop::sample::select(vec!["a", "a desc", "a, b desc", "b desc, a"]),
        from in 0_usize..12,
        len in 0_usize..12,
    ) {
        let whole = eval(&format!("$items | order({keys})"), &items, None).unwrap();
        let whole = whole.as_array().unwrap();
        let window: Vec<_> = whole.iter().skip(from).take(len).cloned().collect();
        let to = from + len;
        prop_assert_eq!(
            eval(&format!("$items | order({keys})[{from}...{to}]"), &items, None),
            Ok(json!(window))
        );
        let element = whole.get(from).cloned().unwrap_or(json!(null));
        prop_assert_eq!(
            eval(&format!("$items | order({keys})[{from}]"), &items, None),
            Ok(element)
        );
    }
}

/// The fewest steps each query needs, measured when the whole array was
/// sorted: finding fewer elements is charged as before.
#[test]
fn a_window_costs_the_steps_of_the_whole_order() {
    let items: Vec<_> = (0..500_u64)
        .map(|i| json!({"n": (i * 7919) % 97, "t": format!("Title {}", (i * 7919) % 50)}))
        .collect();
    for (query, fewest) in [
        ("$items | order(n desc)[0...20]", 5024),
        ("$items | order(n)[3]", 5004),
        ("$items | order(t, n)[2...5]", 10_009),
        ("$items | order(n)[0...20]{n}", 5084),
        ("$items | order(n)[0...20][0]", 5025),
        ("count($items | order(n)[0...3])", 5010),
    ] {
        assert!(eval(query, &items, Some(fewest)).is_ok(), "{query}");
        assert!(eval(query, &items, Some(fewest - 1)).is_err(), "{query}");
    }
}
