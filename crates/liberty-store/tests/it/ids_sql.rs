//! `liberty_sql.base_id`/`liberty_sql.variant` (the generated
//! `documents.base_id`/`variant` columns) against core `DocumentId`, their
//! Rust original, for every id core accepts. The expected column spelling
//! of a variant is the store's `perspective::rank::variant_name` (crate
//! private, so restated here as the test's oracle).

use liberty_core::{DocumentId, DocumentVariant};
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::TestRunner;
use sqlx::PgPool;

/// Ids built from the shapes that matter: draft and version prefixes
/// (complete, truncated or nested), system ids and dotted bases.
fn ids() -> impl Strategy<Value = String> {
    let prefix = proptest::sample::select(vec![
        "",
        "drafts.",
        "versions.r.",
        "versions.rA-1.",
        "versions.",
        "versions.r",
        "versions.drafts.",
        "_.releases.",
        "drafts.versions.r.",
        "versions.r.drafts.",
    ]);
    let segment = "[a-zA-Z0-9_-]{0,6}";
    let base = proptest::collection::vec(segment, 1..4).prop_map(|parts| parts.join("."));
    (prefix, base).prop_map(|(prefix, base)| format!("{prefix}{base}"))
}

const CASES: usize = 4_000;

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn sql_base_id_and_variant_match_core_document_id(pool: PgPool) {
    let mut runner = TestRunner::deterministic();
    let strategy = ids();
    let mut cases: Vec<(String, DocumentId)> = Vec::with_capacity(CASES);
    let mut fixed = [
        "a",
        "drafts.a",
        "versions.r.x",
        "versions.r",
        "_.releases.r",
        "a.b.c",
    ]
    .map(str::to_owned)
    .to_vec();
    while cases.len() < CASES {
        let text = fixed
            .pop()
            .unwrap_or_else(|| strategy.new_tree(&mut runner).unwrap().current());
        // The SQL mirrors core for valid ids only; invalid ids are never stored.
        if let Ok(id) = text.parse::<DocumentId>() {
            cases.push((text, id));
        }
    }
    let texts: Vec<&str> = cases.iter().map(|(text, _)| text.as_str()).collect();
    // One statement for every case.
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT liberty_sql.base_id(id), liberty_sql.variant(id)
         FROM unnest($1::text[]) WITH ORDINALITY AS t(id, ord) ORDER BY ord",
    )
    .bind(&texts)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), cases.len());
    for ((text, id), (base, variant)) in cases.iter().zip(&rows) {
        let expected_variant = match id.variant() {
            DocumentVariant::Published => "",
            DocumentVariant::Draft => "drafts",
            DocumentVariant::Version(release) => release.as_ref(),
        };
        assert_eq!(
            (base.as_str(), variant.as_str()),
            (id.base(), expected_variant),
            "id {text:?}"
        );
    }
}
