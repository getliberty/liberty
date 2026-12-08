//! `liberty_sql.groq_sort_key_exact` (the spelling the planner emits, the same
//! bytes as `groq_sort_key`) and `liberty_sql.groq_number` against
//! their Rust originals (task R2): `total_compare` over the value a JSON
//! text parses to, and JavaScript's number parsing (Rust's `f64` parser is
//! correctly rounded too: beyond `f64::MAX` it gives ±infinity, below the
//! smallest subnormal ±0).
//!
//! A number beyond `f64` (`1e400`) has no GROQ value (a `Value` holds
//! finite numbers only, and the store refuses to read such a body); SQL
//! sorts it as ±infinity among the numbers, which the reference here
//! models with the parsed `f64`.

use std::cmp::Ordering;

use liberty_groq::{Value, total_compare};
use liberty_value::compare_utf16;
use proptest::prelude::*;
use serde_json::Value as Json;
use sqlx::PgPool;
use tokio::runtime::Handle;

use super::dataset::proptest;

/// One input: JSON text, or `None` for a missing attribute (SQL `NULL`).
type Input = Option<String>;

const SPECIAL_NUMBERS: [&str; 12] = [
    "0",
    "-0",
    "-0.0",
    "1e308",
    "1e400",
    "-1e400",
    "1e-400",
    "9007199254740993",
    "-9007199254740993",
    "5e-324",
    "1.7976931348623157e308",
    "0.1",
];

fn number() -> impl Strategy<Value = String> {
    prop_oneof![
        proptest::sample::select(SPECIAL_NUMBERS.as_slice()).prop_map(str::to_owned),
        any::<i64>().prop_map(|n| n.to_string()),
        any::<f64>()
            .prop_filter("finite", |n| n.is_finite())
            .prop_map(|n| format!("{n:e}")),
        (-3i32..4).prop_map(|n| n.to_string()),
    ]
}

fn string() -> impl Strategy<Value = String> {
    let chars = prop_oneof![
        proptest::char::range('a', 'e'),
        proptest::char::range('\u{E000}', '\u{E002}'),
        proptest::char::range('\u{FFFD}', '\u{FFFF}'),
        Just('\u{1F600}'),
        Just('é'),
    ];
    proptest::collection::vec(chars, 0..4)
        .prop_map(|chars| Json::String(chars.into_iter().collect()).to_string())
}

fn input() -> impl Strategy<Value = Input> {
    prop_oneof![
        3 => number().prop_map(Some),
        3 => string().prop_map(Some),
        1 => prop_oneof![Just("true"), Just("false"), Just("null"), Just("[]"), Just("[1]"),
                         Just("{}"), Just("{\"a\":1}")]
            .prop_map(|text| Some(text.to_owned())),
        1 => Just(None),
    ]
}

/// The reference value of an input: a GROQ value, or an out-of-range
/// number as its JavaScript `f64`.
enum Reference {
    Value(Value),
    Number(f64),
}

fn reference(input: &Input) -> Reference {
    let Some(text) = input else {
        return Reference::Value(Value::Null);
    };
    match serde_json::from_str::<Json>(text) {
        Ok(json) => Reference::Value(Value::from(json)),
        Err(_) => Reference::Number(text.parse::<f64>().expect("only big numbers fail")),
    }
}

fn compare(a: &Reference, b: &Reference) -> Ordering {
    let number = |r: &Reference| match r {
        Reference::Number(n) => Some(*n),
        Reference::Value(value) => value.as_number(),
    };
    if let (Some(a), Some(b)) = (number(a), number(b)) {
        return a.partial_cmp(&b).expect("no NaN");
    }
    // Different kinds: any number of the right sign stands in for ±inf.
    let value = |r: &Reference| match r {
        Reference::Number(n) => Value::Number(n.signum() * f64::MAX),
        Reference::Value(value) => value.clone(),
    };
    total_compare(&value(a), &value(b))
}

/// The keys the planner spells (`groq_sort_key_exact`), each checked to be
/// the same bytes as the inlined `groq_sort_key` it wraps.
async fn sort_keys(pool: &PgPool, inputs: &[Input]) -> Vec<Vec<u8>> {
    let rows: Vec<(Vec<u8>, Vec<u8>)> = sqlx::query_as(
        "SELECT liberty_sql.groq_sort_key_exact(v::jsonb), liberty_sql.groq_sort_key(v::jsonb)
         FROM unnest($1::text[]) WITH ORDINALITY AS t(v, i) ORDER BY i",
    )
    .bind(inputs)
    .fetch_all(pool)
    .await
    .unwrap();
    rows.into_iter()
        .map(|(exact, inlined)| {
            assert_eq!(exact, inlined);
            exact
        })
        .collect()
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn groq_sort_key_orders_like_total_compare(pool: PgPool) {
    let runtime = Handle::current();
    let inputs = || proptest::collection::vec(input(), 1..24);
    proptest(128, inputs, move |inputs| {
        let keys = runtime.block_on(sort_keys(&pool, &inputs));
        let references: Vec<Reference> = inputs.iter().map(reference).collect();
        for (i, a) in references.iter().enumerate() {
            for (j, b) in references.iter().enumerate() {
                prop_assert_eq!(
                    keys[i].cmp(&keys[j]),
                    compare(a, b),
                    "{:?} vs {:?}",
                    inputs[i],
                    inputs[j]
                );
            }
        }
        Ok(())
    })
    .await;
}

/// Text over the characters where code point and UTF-16 order differ
/// (U+E000..U+FFFF against astral ones).
fn utf16_text() -> impl Strategy<Value = String> {
    let chars = prop_oneof![
        proptest::char::range('a', 'b'),
        proptest::char::range('\u{D7FF}', '\u{E001}'),
        proptest::char::range('\u{EFFF}', '\u{F000}'),
        proptest::char::range('\u{FFFD}', '\u{FFFF}'),
        proptest::char::range('\u{10000}', '\u{10001}'),
        Just('\u{1F600}'),
        Just('\u{10FFFF}'),
        Just('é'),
        any::<char>().prop_filter("text cannot hold U+0000", |c| *c != '\0'),
    ];
    proptest::collection::vec(chars, 0..10).prop_map(String::from_iter)
}

/// The remap of design §3 rule 3 spelled out byte by byte: the bytes the
/// SQL must produce exactly.
fn remapped(text: &str) -> Vec<u8> {
    text.bytes()
        .map(|byte| match byte {
            0xEE => 0xF5,
            0xEF => 0xF6,
            other => other,
        })
        .collect()
}

/// `liberty_sql.utf16_order_bytes` is the remap, and its byte order is
/// `liberty_value::compare_utf16`, the evaluator's string order: the SQL
/// and the Rust side of string order cannot drift apart.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn utf16_order_bytes_orders_like_compare_utf16(pool: PgPool) {
    let runtime = Handle::current();
    let inputs = || proptest::collection::vec(utf16_text(), 1..16);
    proptest(128, inputs, move |texts| {
        let keys: Vec<Vec<u8>> = runtime
            .block_on(
                sqlx::query_scalar(
                    "SELECT liberty_sql.utf16_order_bytes(v)
                     FROM unnest($1::text[]) WITH ORDINALITY AS t(v, i) ORDER BY i",
                )
                .bind(&texts)
                .fetch_all(&pool),
            )
            .unwrap();
        for (i, a) in texts.iter().enumerate() {
            prop_assert_eq!(&keys[i], &remapped(a), "{:?}", a);
            for (j, b) in texts.iter().enumerate() {
                prop_assert_eq!(
                    keys[i].cmp(&keys[j]),
                    compare_utf16(a, b),
                    "{:?} vs {:?}",
                    a,
                    b
                );
            }
        }
        Ok(())
    })
    .await;
}

/// `liberty_sql.groq_sort_key_bytes` computes the key's length without
/// building it (0043): it must stay the key's real length for every kind,
/// a missing attribute and multi-byte, U+E000..U+FFFF and astral text.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn groq_sort_key_bytes_is_the_key_length(pool: PgPool) {
    let runtime = Handle::current();
    let any_input = prop_oneof![
        input(),
        utf16_text().prop_map(|text| Some(Json::String(text).to_string())),
    ];
    proptest(
        128,
        move || proptest::collection::vec(any_input.clone(), 1..24),
        move |inputs| {
            let rows: Vec<(i32, i32)> = runtime
                .block_on(
                    sqlx::query_as(
                        "SELECT liberty_sql.groq_sort_key_bytes(v::jsonb),
                            octet_length(liberty_sql.groq_sort_key(v::jsonb))
                     FROM unnest($1::text[]) WITH ORDINALITY AS t(v, i) ORDER BY i",
                    )
                    .bind(&inputs)
                    .fetch_all(&pool),
                )
                .unwrap();
            for (input, (bytes, key)) in inputs.iter().zip(rows) {
                prop_assert_eq!(bytes, key, "{:?}", input);
            }
            Ok(())
        },
    )
    .await;
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn groq_number_parses_like_javascript(pool: PgPool) {
    let runtime = Handle::current();
    proptest(256, number, move |text| {
        let sql: Option<f64> = runtime
            .block_on(
                sqlx::query_scalar("SELECT liberty_sql.groq_number($1::jsonb)")
                    .bind(&text)
                    .fetch_one(&pool),
            )
            .unwrap();
        let expected = text.parse::<f64>().unwrap();
        // jsonb has no negative zero; GROQ compares -0 equal to 0 anyway.
        prop_assert_eq!(sql, Some(expected), "{}", text);
        Ok(())
    })
    .await;
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn groq_number_is_null_for_non_numbers(pool: PgPool) {
    let values: Vec<Option<f64>> = sqlx::query_scalar(
        "SELECT liberty_sql.groq_number(v::jsonb)
         FROM unnest(ARRAY['\"1\"', 'true', 'null', '[1]', '{}']) WITH ORDINALITY AS t(v, i)
         ORDER BY i",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(values, [None; 5]);
}
