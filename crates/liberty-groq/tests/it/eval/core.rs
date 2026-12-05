//! Evaluator core through the public API: literals, operators, short-circuit,
//! validation errors and parameter binding. Written from the GROQ spec and
//! groq-js behaviour.

use liberty_groq::{
    Error, LimitExceeded, MemorySource, Mode, ValidationKind, Value, evaluate_at, parse,
};
use serde_json::{Value as Json, json};

use crate::harness::{Run, eval, rejected as validation};

fn eval_with(query: &str, params: Json) -> Result<Json, Error> {
    Run::default()
        .params(params)
        .json(query, &MemorySource::default())
}

#[test]
fn literals() {
    assert_eq!(eval("null"), json!(null));
    assert_eq!(eval("true"), json!(true));
    assert_eq!(eval("1.5"), json!(1.5));
    assert_eq!(eval("'a\\nb'"), json!("a\nb"));
    assert_eq!(eval("[1, [2], {}]"), json!([1, [2], {}]));
    assert_eq!(eval("{'a': 1, 'b': [true]}"), json!({"a": 1, "b": [true]}));
}

#[test]
fn arithmetic_and_null_propagation() {
    assert_eq!(eval("1 + 2 * 3 - 4 / 2"), json!(5));
    assert_eq!(eval("2 ** 3 % 5"), json!(3));
    assert_eq!(eval("-(1 + 1)"), json!(-2));
    assert_eq!(eval("'a' + 'b'"), json!("ab"));
    assert_eq!(eval("[1] + [2]"), json!([1, 2]));
    assert_eq!(eval("{'a': 1} + {'b': 2}"), json!({"a": 1, "b": 2}));
    assert_eq!(eval("1 + null"), json!(null));
    assert_eq!(eval("1 + 'a'"), json!(null));
    assert_eq!(eval("+'a'"), json!(null));
    assert_eq!(eval("1 / 0"), json!(null));
}

#[test]
fn comparison_logic_and_membership() {
    assert_eq!(eval("1 == 1.0"), json!(true));
    assert_eq!(eval("null == null"), json!(true));
    assert_eq!(eval("[1] == [1]"), json!(false));
    assert_eq!(eval("1 < 'a'"), json!(null));
    assert_eq!(eval("'a' < 'b'"), json!(true));
    assert_eq!(eval("!true"), json!(false));
    assert_eq!(eval("!null"), json!(null));
    assert_eq!(eval("null && false"), json!(false));
    assert_eq!(eval("null || true"), json!(true));
    assert_eq!(eval("null && true"), json!(null));
    assert_eq!(eval("2 in [1, 2]"), json!(true));
    assert_eq!(eval("2 in 1..2"), json!(true));
    assert_eq!(eval("2 in 1...2"), json!(false));
    assert_eq!(eval("'Hello world' match 'wor*'"), json!(true));
}

/// groq-js compares JavaScript strings, by UTF-16 code unit: U+1F600 (the
/// surrogate pair D83D DE00) sorts before U+FFFD although its code point is
/// larger.
#[test]
fn strings_compare_and_order_by_utf16_code_unit() {
    let params = json!({"bmp": "\u{FFFD}", "astral": "\u{1F600}", "low": "\u{D7FF}"});
    let eval =
        |query: &str| eval_with(query, params.clone()).unwrap_or_else(|e| panic!("{query}: {e}"));
    assert_eq!(eval("$bmp < $astral"), json!(false));
    assert_eq!(eval("$bmp > $astral"), json!(true));
    assert_eq!(eval("$astral <= $bmp"), json!(true));
    assert_eq!(eval("$low < $astral"), json!(true));
    assert_eq!(eval("$astral in $low..$bmp"), json!(true));
    assert_eq!(
        eval("[$bmp, 'z', $astral, $low, ''] | order(@)"),
        json!(["", "z", "\u{D7FF}", "\u{1F600}", "\u{FFFD}"])
    );
    assert_eq!(
        eval("[$bmp, $astral] | order(@ desc)"),
        json!(["\u{FFFD}", "\u{1F600}"])
    );
}

#[test]
fn splats() {
    assert_eq!(eval("[1, ...[2, 3], ...4, ...null]"), json!([1, 2, 3]));
    assert_eq!(
        eval("{'a': 1, ...{'a': 2, 'b': 3}, ...'x', true => {'c': 4}, null => {'d': 5}}"),
        json!({"a": 2, "b": 3, "c": 4})
    );
}

#[test]
fn parameters_are_bound_at_evaluation() {
    assert_eq!(
        eval_with("$a + $b", json!({"a": 1, "b": 2})).ok(),
        Some(json!(3))
    );
    assert_eq!(
        eval_with("$t match $p", json!({"t": "foo bar", "p": "ba*"})).ok(),
        Some(json!(true))
    );
    match eval_with("1 + $p", json!({})) {
        Err(Error::Validation { kind, span }) => {
            assert_eq!(kind, ValidationKind::UndefinedParameter);
            assert_eq!(span, 4..6);
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[test]
fn short_circuit_skips_the_right_side() {
    let documents = (0..50)
        .map(|i| Value::from(json!({"_id": format!("d{i}")})))
        .collect();
    let source = MemorySource::new(documents);
    let query = "$left && [...*] == []";
    let mut run = Run::default().param("left", json!(false));
    run.cx.limits.max_steps = 20;
    // The right side would scan 50 documents, more than the 20 steps allowed.
    assert_eq!(run.value(query, &source).ok(), Some(Value::Bool(false)));
    let run = run.param("left", json!(true));
    assert!(matches!(
        run.value(query, &source),
        Err(Error::Limit(LimitExceeded::Steps { limit: 20 }))
    ));
}

#[test]
fn unknown_functions_and_namespaces() {
    assert_eq!(
        validation("nope(1)"),
        (ValidationKind::UnknownFunction, 0..4)
    );
    assert_eq!(
        validation("nope::f(1)"),
        (ValidationKind::UnknownNamespace, 0..4)
    );
    assert_eq!(
        validation("string::nope(1)").0,
        ValidationKind::UnknownFunction
    );
    assert_eq!(validation("score(1)").0, ValidationKind::UnknownFunction);
    assert_eq!(
        validation("[] | nope(1)").0,
        ValidationKind::UnknownFunction
    );
    assert_eq!(
        validation("[] | x::order(1)").0,
        ValidationKind::UnknownNamespace
    );
}

#[test]
fn arity_is_checked_against_the_function_table() {
    let (kind, span) = validation("defined(1, 2)");
    assert_eq!(span, 0..13);
    match kind {
        ValidationKind::Arity { expected, got } => {
            assert_eq!(expected.to_string(), "1");
            assert_eq!(got, 2);
        }
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        validation("identity(1)").0,
        ValidationKind::Arity { .. }
    ));
    assert!(matches!(
        validation("round()").0,
        ValidationKind::Arity { .. }
    ));
    assert!(matches!(
        validation("releases::all(1)").0,
        ValidationKind::Arity { .. }
    ));
    assert!(matches!(
        validation("[] | order()").0,
        ValidationKind::Arity { .. }
    ));
}

#[test]
fn call_sites_and_modes() {
    assert_eq!(
        validation("boost(1, 2)"),
        (ValidationKind::BoostOutsideScore, 0..11)
    );
    assert_eq!(
        validation("{'a': boost(a, 3)}").0,
        ValidationKind::BoostOutsideScore
    );
    assert_eq!(
        validation("[] | order(boost(a, 1))").0,
        ValidationKind::BoostOutsideScore
    );
    assert_eq!(
        validation("[] | score(a desc)").0,
        ValidationKind::OrderDirectionOutsideOrder
    );
    assert_eq!(
        validation("defined(a => 1)").0,
        ValidationKind::PairOutsideSelect
    );
    assert_eq!(
        validation("*[0] | score(a == 1)").0,
        ValidationKind::ScoreBaseNotCollection
    );
    assert_eq!(
        validation("*{foo} | score(a == 1)").0,
        ValidationKind::ScoreBaseNotCollection
    );
    assert!(parse("*[_type == 'a'][0..-1] | score(a == 1)").is_ok());
    assert!(parse("$p | score(a == 1)").is_ok());
    assert_eq!(validation("before()").0, ValidationKind::UnknownFunction);
    assert_eq!(validation("{1}").0, ValidationKind::UnnamedObjectAttribute);
}

#[test]
fn delta_mode_reads_before_and_after() {
    let mut run = Run::default().mode(Mode::Delta);
    run.cx.after = Some(Value::from(json!({"a": 1})));
    let value = run.json("[before(), after()]", &MemorySource::default());
    assert_eq!(value.ok(), Some(json!([null, {"a": 1}])));
}

#[test]
fn evaluate_at_binds_the_root_as_this() {
    // groq-js `evaluate(tree, {root})`: `@` and bare attributes read `root`
    // at the top level; folding must not have read them as null.
    let query = parse("{_id, 'kind': @._type, 'big': n > 1}").unwrap_or_else(|e| panic!("{e}"));
    let root = Value::from(json!({"_id": "a", "_type": "post", "n": 2}));
    let run = Run::default();
    let value = evaluate_at(&query, &MemorySource::default(), &run.cx, &root).map(|v| v.to_json());
    assert_eq!(
        value.ok(),
        Some(json!({"_id": "a", "kind": "post", "big": true}))
    );
    let unbound = run
        .evaluate(&query, &MemorySource::default())
        .map(|v| v.to_json());
    assert_eq!(
        unbound.ok(),
        Some(json!({"_id": null, "kind": null, "big": null}))
    );
}

#[test]
fn unsupported_functions_fail_at_evaluation() {
    match eval_with("text::query('x')", json!({})) {
        Err(Error::Unsupported { function, span }) => {
            assert_eq!(function, "text::query");
            assert_eq!(span, 0..16);
        }
        other => panic!("unexpected {other:?}"),
    }
}
