//! Random GROQ queries, `PgSource` vs `MemorySource` (task R2).
//!
//! Queries come from a small grammar (`*[filter] | order(…) [slice]
//! {projection}` with `->`) and run through the real evaluator, once over
//! `PgSource` (pushdown on and off) and once over a `MemorySource` holding
//! the Rust overlay of the same stored documents. Results (or the fact of
//! an error) must be equal. Until the M1b evaluator pushes `ScanRequest`s,
//! this exercises presentation, scan order and `get` for `->`; afterwards
//! it exercises pushdown end to end with no change here.

use liberty_core::Perspective;
use liberty_groq::{DateTime, EvalContext, MemorySource, Value, evaluate, parse};
use liberty_store::{ReadAccess, Store, overlay};
use proptest::prelude::*;
use proptest::sample::select;
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::sync::Arc;
use tokio::runtime::Handle;

use super::dataset::{Fixture, open_blocking, proptest};
use super::pushdown_props::{PERSPECTIVES, document};

const FILTERS: [&str; 10] = [
    "_type == \"t1\"",
    "n > 0",
    "defined(s)",
    "_id in path(\"drafts.**\")",
    "!(n == null)",
    "s < \"b\"",
    "true",
    "o.x == 1",
    "_originalId != _id",
    "ref->n >= 0",
];
const ORDERS: [&str; 4] = [
    "",
    " | order(n desc)",
    " | order(_updatedAt asc, _id desc)",
    " | order(s)",
];
const SLICES: [&str; 4] = ["", "[0...2]", "[1..3]", "[0]"];
const PROJECTIONS: [&str; 3] = [
    "",
    "{_id, n, \"r\": ref->_id, \"o\": _originalId}",
    "{\"t\": ref->{_type, s}}",
];

fn query() -> impl Strategy<Value = String> {
    (
        select(FILTERS.as_slice()),
        select(["&&", "||"].as_slice()),
        select(FILTERS.as_slice()),
        select(ORDERS.as_slice()),
        select(SLICES.as_slice()),
        select(PROJECTIONS.as_slice()),
    )
        .prop_map(|(a, op, b, order, slice, projection)| {
            format!("*[{a} {op} {b}]{order}{slice}{projection}")
        })
}

/// A random document, sometimes referencing a base id.
fn referencing_document() -> impl Strategy<Value = Json> {
    (
        document(),
        proptest::option::of(select(["a", "b", "c", "x"].as_slice())),
    )
        .prop_map(|(mut doc, target)| {
            if let Some(target) = target {
                doc["ref"] = json!({"_ref": target});
            }
            doc
        })
}

/// The query's result as JSON text, or its error message.
fn run(query: &str, source: &dyn liberty_groq::DocumentSource) -> Result<String, String> {
    let query = parse(query).unwrap_or_else(|e| panic!("{query}: {e}"));
    evaluate(&query, source, &EvalContext::new(DateTime::EPOCH))
        .map(|value| value.to_json().to_string())
        .map_err(|error| error.to_string())
}

fn pg(store: &Store, fixture: &Fixture, p: &Perspective, query: &str) -> Result<String, String> {
    let source = open_blocking(store, &fixture.dataset, p, ReadAccess::All);
    run(query, &source)
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn pg_source_evaluates_like_memory_source(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Arc::new(Fixture::new(pool, connect).await);
    let runtime = Handle::current();
    let case = || {
        (
            proptest::collection::vec(referencing_document(), 0..10),
            select(PERSPECTIVES.as_slice()),
            proptest::collection::vec(query(), 1..5),
        )
    };
    proptest(128, case, move |(docs, perspective, queries)| {
        let mut docs = docs;
        docs.sort_by(|a, b| a["_id"].as_str().cmp(&b["_id"].as_str()));
        docs.dedup_by(|a, b| a["_id"] == b["_id"]);
        runtime.block_on(async {
            fixture.clear().await;
            fixture.insert(&docs).await;
        });
        let perspective: Perspective = perspective.parse().unwrap();
        let presented = overlay(
            docs.iter().map(Value::from).collect(),
            &perspective,
            &ReadAccess::All,
        )
        .unwrap();
        let memory = MemorySource::new(presented);
        for query in &queries {
            let expected = run(query, &memory);
            prop_assert_eq!(
                pg(&fixture.on, &fixture, &perspective, query),
                expected.clone(),
                "on: {}",
                query
            );
            prop_assert_eq!(
                pg(&fixture.off, &fixture, &perspective, query),
                expected,
                "off: {}",
                query
            );
        }
        Ok(())
    })
    .await;
}
