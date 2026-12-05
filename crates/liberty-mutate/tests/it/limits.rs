//! The limits both semantics share: the work budget, range expansion and
//! document depth. Cost is asserted on counted work units
//! ([`liberty_mutate::Report`]), never on a clock, so these tests are
//! deterministic whatever the machine's load.

use liberty_mutate::{
    Error, ErrorClass, LimitKind, PatchOpKind, Semantics, apply_patch, apply_with_report,
    check_document_depth,
};
use liberty_value::{MAX_DEPTH, Object, Value as DocValue};
use serde_json::{Value, json};

use crate::content_lake::{BOTH, patch, run};
use crate::fixtures;

/// Applies `raw` to `doc`; the result and the work units it took.
fn work(doc: &Value, raw: Value, semantics: Semantics) -> (Value, u64) {
    let compiled = patch(raw).compile().expect("the patch compiles");
    let (result, report) =
        apply_with_report(fixtures::doc(doc), &compiled, semantics).expect("the patch applies");
    (fixtures::json(&result), report.work)
}

#[test]
fn a_huge_range_on_a_small_array_is_cheap() {
    let doc = json!({"_id": "a", "a": [{"n": 1}, {"n": 1}, {"n": 1}]});
    let raw = json!({"id": "a", "inc": {"a[0:999999].n": 1}});
    let (patched, spent) = work(&doc, raw, Semantics::ContentLake);
    assert_eq!(patched["a"], json!([{"n": 2}, {"n": 2}, {"n": 2}]));
    assert!(spent < 100, "{spent} units for three elements");
    let raw = json!({"id": "a", "unset": ["a[0:999999]"]});
    let (unset, spent) = work(&doc, raw, Semantics::ContentLake);
    assert_eq!(unset["a"], json!([]));
    assert!(spent < 100, "{spent} units for three elements");
}

fn items(n: usize) -> Value {
    json!({"_id": "a", "a": (0..n).map(|_| json!({"n": 0})).collect::<Vec<_>>()})
}

/// Work of `inc {path: 1}` on `items(n)`, after checking it reached the
/// last item.
fn inc_work(path: &str, n: usize, semantics: Semantics) -> u64 {
    let (patched, spent) = work(&items(n), json!({"id": "a", "inc": {path: 1}}), semantics);
    let last = patched["a"][n - 1]["n"].as_u64().expect("a number");
    assert!(last >= 1, "{path} did not reach the last item");
    spent
}

/// Linear work under `ContentLake`: `work(4n) <= 4 * work(n) + c`.
fn assert_linear(path: &str) {
    let small = inc_work(path, 1_000, Semantics::ContentLake);
    let large = inc_work(path, 4_000, Semantics::ContentLake);
    assert!(
        large <= 4 * small + 100,
        "{path}: {small} units for n, {large} for 4n"
    );
}

#[test]
fn a_range_lead_scales_linearly() {
    assert_linear("a[0:].n");
}

#[test]
fn recursive_descent_scales_linearly() {
    assert_linear("a..n");
}

/// The count would catch a quadratic: `@sanity/mutator` repeats a range
/// lead once per index.
#[test]
fn the_work_count_exposes_quadratic_behaviour() {
    let small = inc_work("a[0:].n", 100, Semantics::MutatorJs);
    let large = inc_work("a[0:].n", 400, Semantics::MutatorJs);
    assert!(large > 10 * small, "{small} units for n, {large} for 4n");
}

#[test]
fn mutator_js_quadratic_ranges_hit_the_work_budget() {
    let error = run(
        &items(4_000),
        json!({"id": "a", "inc": {"a[0:].n": 1}}),
        Semantics::MutatorJs,
    )
    .err();
    assert!(matches!(error, Some(Error::Limit { .. })), "{error:?}");
    assert_eq!(error.map(|e| e.class()), Some(ErrorClass::Apply));
}

/// A document nesting `levels` deep (the document object is level 1),
/// built in code: parsing and the `serde_json` conversion refuse more than
/// `MAX_DEPTH` levels, values built through the API are not checked.
fn nested(levels: usize) -> DocValue {
    let object = |key: &str, value: DocValue| {
        let mut map = Object::builder();
        map.insert(key, value);
        map.build()
    };
    let mut value = DocValue::Object(object("leaf", DocValue::from(0)));
    for _ in 1..levels {
        value = DocValue::Object(object("x", value));
    }
    if let DocValue::Object(map) = &mut value {
        map.insert("_id", DocValue::from("a"));
    }
    value
}

fn deep_path(levels: usize) -> String {
    let mut path = "x".to_owned();
    for _ in 2..levels {
        path.push_str(".x");
    }
    path + ".leaf"
}

fn apply_raw(doc: &DocValue, raw: Value, semantics: Semantics) -> Result<DocValue, Error> {
    apply_patch(doc, &patch(raw), semantics)
}

/// Whether `outcome` is the document-depth limit, located at an operation.
fn too_deep(outcome: &Result<DocValue, Error>) -> bool {
    matches!(
        outcome,
        Err(Error::Limit {
            op: Some(_),
            path: Some(_),
            kind: LimitKind::DocumentDepth,
        })
    )
}

/// Oracle case `document-depth-limit`.
#[test]
fn documents_at_the_depth_cap_are_patched() {
    let doc = nested(MAX_DEPTH);
    for semantics in BOTH {
        let raw = json!({"id": "a", "inc": {deep_path(MAX_DEPTH): 1}});
        let patched = apply_raw(&doc, raw, semantics).expect("the patch applies");
        let mut leaf = &patched;
        while let Some(next) = leaf.get("x") {
            leaf = next;
        }
        assert_eq!(leaf.get("leaf").and_then(DocValue::as_f64), Some(1.0));
        let recursive = json!({"id": "a", "set": {"..leaf": 7}});
        assert!(apply_raw(&doc, recursive, semantics).is_ok());
    }
}

#[test]
fn whole_documents_are_checked_at_the_entry_points() {
    assert!(check_document_depth(&nested(MAX_DEPTH)).is_ok());
    let refused = check_document_depth(&nested(MAX_DEPTH + 1));
    assert!(
        matches!(
            refused,
            Err(Error::Limit {
                op: None,
                path: None,
                kind: LimitKind::DocumentDepth
            })
        ),
        "{refused:?}"
    );
}

#[test]
fn nesting_past_the_cap_is_refused() {
    let at_cap = nested(MAX_DEPTH);
    for semantics in BOTH {
        // An input past the cap (one `check_document_depth` would refuse):
        // the walk refuses to step into its too-deep containers.
        let deep = nested(MAX_DEPTH + 1);
        let refused = apply_raw(&deep, json!({"id": "a", "set": {"..leaf": 1}}), semantics);
        assert!(too_deep(&refused), "{refused:?}");
        // A container placed at the bottom.
        let raw = json!({"id": "a", "set": {deep_path(MAX_DEPTH): {}}});
        assert!(too_deep(&apply_raw(&at_cap, raw, semantics)));
        // A path that creates its way past the bottom.
        let raw = json!({"id": "a", "set": {format!("{}.y", deep_path(MAX_DEPTH)): 1}});
        assert!(too_deep(&apply_raw(&at_cap, raw, semantics)));
        // Inserted items that nest too deep.
        let doc = nested(1);
        let item = Value::from(&nested(MAX_DEPTH));
        let raw = json!({"id": "a", "set": {"a": [1]}});
        let doc = apply_raw(&doc, raw, semantics).expect("the patch applies");
        let raw = json!({"id": "a", "insert": {"after": "a[0]", "items": [item]}});
        assert!(too_deep(&apply_raw(&doc, raw, semantics)));
    }
}

/// The typed errors name the operation and say which limit was hit.
#[test]
fn limit_errors_are_typed() {
    let error = run(
        &items(4_000),
        json!({"id": "a", "inc": {"a[0:].n": 1}}),
        Semantics::MutatorJs,
    )
    .err();
    assert!(
        matches!(
            &error,
            Some(Error::Limit {
                op: Some(PatchOpKind::Inc),
                path: Some(path),
                kind: LimitKind::WorkBudget,
            }) if path == "a[0:].n"
        ),
        "{error:?}"
    );
}

/// Under `ContentLake` a union naming one target many times is
/// de-duplicated in O(t log t), and the work count includes it: linear in
/// the number of targets, where a pairwise scan would be quadratic.
#[test]
fn target_deduplication_scales_linearly() {
    let union_work = |n: usize| {
        let names: Vec<String> = (0..n).map(|i| format!("k{}", i % 8)).collect();
        let path = format!("[{}]", names.join(","));
        let (_, spent) = work(
            &json!({"_id": "a"}),
            json!({"id": "a", "set": {path: 1}}),
            Semantics::ContentLake,
        );
        spent
    };
    let (small, large) = (union_work(500), union_work(2_000));
    assert!(
        large <= 4 * small + 100,
        "{small} units for n, {large} for 4n"
    );
}

/// Every O(n) array copy is charged, so the budget bounds all work: many
/// edits of one array (one flat copy) and an edit of a long array (its
/// amortised n / 16). Inserts and removals charge their builder's count.
/// (Writing an attribute of an array also charges n; the matcher never
/// delivers such a target from a parsed path.)
#[test]
fn array_copies_are_charged() {
    let n = 4_000;
    for (raw, at_least) in [
        (json!({"id": "a", "set": {"a[0:].n": 1}}), n),
        (json!({"id": "a", "set": {"a[7].n": 1}}), n / 16),
    ] {
        let (_, spent) = work(&items(n), raw.clone(), Semantics::ContentLake);
        let at_least = u64::try_from(at_least).expect("small");
        assert!(
            spent >= at_least,
            "{raw}: {spent} units, expected >= {at_least}"
        );
    }
}
