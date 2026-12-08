//! Perspective overlays in SQL against the Rust reference (task R2).
//!
//! Each case stores a few documents and checks that a full scan through
//! `PgSource` (pushdown on and off) presents exactly what the Rust
//! `overlay` presents, in the same order and with the same key order, and
//! that the result is the expected one.

use liberty_core::Perspective;
use liberty_groq::{DocumentSource, ScanRequest, Value};
use liberty_store::{ReadAccess, overlay};
use serde_json::{Value as Json, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::dataset::{Fixture, with_source, with_system};

/// The presented documents of a full scan, as JSON text.
pub(super) fn scan_text(source: &dyn DocumentSource, request: &ScanRequest) -> Vec<String> {
    let scan = source.scan(request).unwrap_or_else(|e| panic!("{e}"));
    scan.docs
        .map(|doc| doc.unwrap_or_else(|e| panic!("{e}")).to_json().to_string())
        .collect()
}

/// Stores `docs`, checks SQL (on and off) against the Rust overlay and
/// returns the presented `(_id, _originalId)` pairs.
async fn presented(
    fixture: &Fixture,
    docs: &[Json],
    perspective: &str,
    access: ReadAccess,
) -> Vec<(String, Option<String>)> {
    let perspective: Perspective = perspective.parse().unwrap();
    let expected: Vec<String> = overlay(
        docs.iter().map(Value::from).collect(),
        &perspective,
        &access,
    )
    .unwrap()
    .iter()
    .map(|doc| doc.to_json().to_string())
    .collect();
    for store in [&fixture.on, &fixture.off] {
        let actual = with_source(
            store,
            &fixture.dataset,
            &perspective,
            access.clone(),
            |source| scan_text(source, &ScanRequest::everything()),
        )
        .await;
        assert_eq!(actual, expected, "{perspective} / {access:?}");
    }
    expected
        .iter()
        .map(|text| {
            let doc: Json = serde_json::from_str(text).unwrap();
            (
                doc["_id"].as_str().unwrap().to_owned(),
                doc["_originalId"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

fn pair(id: &str, original: Option<&str>) -> (String, Option<String>) {
    (id.to_owned(), original.map(str::to_owned))
}

async fn store(fixture: &Fixture, docs: &[(&str, Json)]) -> Vec<Json> {
    let docs: Vec<Json> = docs
        .iter()
        .map(|(id, doc)| with_system(id, doc.clone()))
        .collect();
    fixture.insert(&docs).await;
    docs
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn published_hides_drafts_and_versions(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let docs = store(
        &fixture,
        &[
            ("a", json!({})),
            ("drafts.a", json!({})),
            ("versions.rA.a", json!({})),
            ("drafts.b", json!({})),
            ("_.releases.rA", json!({})),
        ],
    )
    .await;
    assert_eq!(
        presented(&fixture, &docs, "published", ReadAccess::All).await,
        [pair("_.releases.rA", None), pair("a", None)]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn drafts_overlay_rewrites_id_and_sets_original_id(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    let docs = store(
        &fixture,
        &[
            ("a", json!({"v": 1})),
            ("drafts.a", json!({"v": 2})),
            ("drafts.b", json!({"v": 3})),
            ("c", json!({"v": 4})),
            ("versions.rA.c", json!({"v": 5})),
        ],
    )
    .await;
    assert_eq!(
        presented(&fixture, &docs, "drafts", ReadAccess::All).await,
        [
            pair("a", Some("drafts.a")),
            pair("b", Some("drafts.b")),
            pair("c", Some("c")),
        ]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stack_first_release_wins(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let docs = store(
        &fixture,
        &[
            ("a", json!({})),
            ("drafts.a", json!({})),
            ("versions.rA.a", json!({})),
            ("versions.rB.a", json!({})),
            ("versions.rB.b", json!({})),
            ("drafts.b", json!({})),
        ],
    )
    .await;
    assert_eq!(
        presented(&fixture, &docs, "rA,rB,drafts", ReadAccess::All).await,
        [
            pair("a", Some("versions.rA.a")),
            pair("b", Some("versions.rB.b"))
        ]
    );
    assert_eq!(
        presented(&fixture, &docs, "rB,rA,drafts", ReadAccess::All).await,
        [
            pair("a", Some("versions.rB.a")),
            pair("b", Some("versions.rB.b"))
        ]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn stack_without_drafts_ignores_drafts(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let docs = store(
        &fixture,
        &[
            ("a", json!({})),
            ("drafts.a", json!({})),
            ("drafts.b", json!({})),
            ("versions.rA.c", json!({})),
        ],
    )
    .await;
    assert_eq!(
        presented(&fixture, &docs, "rA", ReadAccess::All).await,
        [pair("a", Some("a")), pair("c", Some("versions.rA.c"))]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn system_delete_winner_hides_document(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let docs = store(
        &fixture,
        &[
            ("a", json!({})),
            ("versions.rA.a", json!({"_system": {"delete": true}})),
            ("b", json!({})),
            ("versions.rA.b", json!({"_system": {"delete": false}})),
        ],
    )
    .await;
    assert_eq!(
        presented(&fixture, &docs, "rA,drafts", ReadAccess::All).await,
        [pair("b", Some("versions.rA.b"))]
    );
    // A lower layer never resurfaces under a deleting winner.
    assert_eq!(
        presented(&fixture, &docs, "published", ReadAccess::All).await,
        [pair("a", None), pair("b", None)]
    );
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn public_access_hides_dotted_ids(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let docs = store(
        &fixture,
        &[
            ("a", json!({})),
            ("drafts.a", json!({})),
            ("drafts.b", json!({})),
            ("_.releases.rA", json!({})),
        ],
    )
    .await;
    assert_eq!(
        presented(&fixture, &docs, "raw", ReadAccess::PublicRootIds).await,
        [pair("a", None)]
    );
    // The hidden draft neither shows nor shadows its published document.
    assert_eq!(
        presented(&fixture, &docs, "drafts", ReadAccess::PublicRootIds).await,
        [pair("a", Some("a"))]
    );
    assert_eq!(
        presented(&fixture, &docs, "raw", ReadAccess::Nothing).await,
        []
    );
}
