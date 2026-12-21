//! The operator's indexes: created, found again and dropped, what reads
//! them, and that they change no result.

use liberty_core::Perspective;
use liberty_groq::{CompareOp, Constraint, Residual, ScanRequest};
use liberty_store::{Coverage, DocumentIndex, DocumentIndexes, SqlPlanner, Store};
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::sync::Arc;

use super::super::dataset::{Fixture, with_system};
use super::cases::{Case, Outcome, bulk, compare, list, order, outcome, string};

fn index(text: &str) -> DocumentIndex {
    text.parse().unwrap()
}

async fn created(store: &Store, texts: &[&str]) -> DocumentIndexes {
    for text in texts {
        assert!(store.create_document_index(&index(text)).await.unwrap());
    }
    let existing = store.document_indexes().await.unwrap();
    assert_eq!(existing.len(), texts.len());
    existing.iter().collect()
}

/// The names of the indexes and statistics `documents` has.
async fn objects(fixture: &Fixture) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT indexrelid::regclass::text FROM pg_index WHERE indrelid = 'documents'::regclass
         UNION ALL SELECT stxname::text FROM pg_statistic_ext WHERE stxrelid = 'documents'::regclass
         ORDER BY 1",
    )
    .fetch_all(&fixture.pool)
    .await
    .unwrap()
}

fn filter(constraints: Vec<Constraint>) -> ScanRequest {
    ScanRequest {
        constraints,
        residual: Residual::None,
        order: Vec::new(),
        slice: None,
    }
}

async fn scan(
    fixture: &Fixture,
    indexes: &DocumentIndexes,
    perspective: Perspective,
    request: ScanRequest,
) -> Outcome {
    let planner = Some(Arc::new(SqlPlanner::new(indexes.clone())) as _);
    let case = Case {
        request,
        perspective,
        planner,
    };
    let outcome = outcome(fixture, case).await;
    assert!(outcome.fallback.is_none(), "{}", outcome.sql);
    outcome
}

fn assert_reads(outcome: &Outcome, index: &str) {
    for plan in [&outcome.plan, &outcome.generic_plan] {
        assert!(plan.contains(index), "no {index} in:\n{plan}");
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn indexes_are_created_once_listed_and_dropped_whole(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    let before = objects(&fixture).await;
    let store = &fixture.on;
    for text in ["slug.current", "references()", "_createdAt desc"] {
        let index = index(text);
        assert!(store.create_document_index(&index).await.unwrap());
        assert!(!store.create_document_index(&index).await.unwrap());
        assert_eq!(
            store.document_indexes().await.unwrap(),
            std::slice::from_ref(&index)
        );
        assert!(store.drop_document_index(&index).await.unwrap());
        assert!(!store.drop_document_index(&index).await.unwrap());
        assert_eq!(objects(&fixture).await, before, "{text}");
    }
}

/// A build that was interrupted left an index without its comment: it does
/// not count, and the next build replaces it.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_unfinished_build_does_not_count_and_is_replaced(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    let (store, title) = (&fixture.on, index("title"));
    store.create_document_index(&title).await.unwrap();
    let whole = objects(&fixture).await;
    let name = whole.iter().find(|name| name.contains("on_title")).unwrap();
    let interrupt = format!("COMMENT ON INDEX {name} IS NULL; DROP INDEX {name}_long");
    sqlx::raw_sql(sqlx::AssertSqlSafe(interrupt))
        .execute(&fixture.pool)
        .await
        .unwrap();
    assert_eq!(store.document_indexes().await.unwrap(), []);
    assert!(store.create_document_index(&title).await.unwrap());
    assert_eq!(objects(&fixture).await, whole);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn one_attribute_index_serves_equality_and_order(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let indexes = created(&fixture.on, &["title desc", "n"]).await;
    let title = |text: &str| compare(&["title"], CompareOp::Eq, string(text));
    let one = compare(&["_type"], CompareOp::Eq, string("t3"));
    let number = compare(&["n"], CompareOp::Eq, liberty_groq::Scalar::Number(33.0));
    for perspective in [
        Perspective::Raw,
        Perspective::Published,
        Perspective::Drafts,
    ] {
        for constraints in [
            vec![one.clone(), title("title 7")],
            vec![title("title 7")],
            vec![Constraint::Or(vec![title("title 7"), title("title 9")])],
            vec![Constraint::And(vec![one.clone(), title("title 7")])],
        ] {
            let read = scan(&fixture, &indexes, perspective.clone(), filter(constraints)).await;
            assert_eq!(read.coverage, Coverage::FilteredOrdered);
            assert_reads(&read, "documents_on_title_");
        }
        let read = scan(
            &fixture,
            &indexes,
            perspective,
            filter(vec![number.clone()]),
        )
        .await;
        assert_reads(&read, "documents_on_n_");
    }
    let request = list(Vec::new(), order("title", true));
    let read = scan(&fixture, &indexes, Perspective::Raw, request).await;
    assert_reads(&read, "documents_on_title_");
}

/// What the key index cannot answer alone is still found: a value too long
/// for it, null (also a missing attribute), and a mix with another path.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn values_outside_the_key_index_are_found(pool: PgPoolOptions, connect: PgConnectOptions) {
    let fixture = Fixture::new(pool, connect).await;
    let long = "x".repeat(5000);
    let docs = [
        with_system("long", json!({"_type": "t", "title": long})),
        with_system("null", json!({"_type": "t", "title": null})),
        with_system("none", json!({"_type": "t", "n": 1})),
        with_system("list", json!({"_type": "t", "title": ["a"]})),
        with_system("a", json!({"_type": "t", "title": "a"})),
    ];
    fixture.insert(&docs).await;
    let indexes = created(&fixture.on, &["title", "n"]).await;
    let title = |value| compare(&["title"], CompareOp::Eq, value);
    let n = compare(&["n"], CompareOp::Eq, liberty_groq::Scalar::Number(1.0));
    for constraint in [
        title(string(&long)),
        title(liberty_groq::Scalar::Null),
        Constraint::Or(vec![title(string("a")), title(string(&long))]),
        Constraint::Or(vec![title(string("a")), n]),
        Constraint::Not(Box::new(title(string("a")))),
    ] {
        // `outcome` compares the rows with an unpushed scan's.
        scan(
            &fixture,
            &indexes,
            Perspective::Raw,
            filter(vec![constraint]),
        )
        .await;
    }
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn references_reads_its_index_and_misses_none(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let fixture = Fixture::new(pool, connect).await;
    bulk(&fixture).await;
    let nested = json!({"_type": "t", "a": [{"b": {"_ref": "doc7", "_weak": true}}]});
    let docs = [
        with_system("weak", nested),
        with_system(
            "long",
            json!({"_type": "t", "a": {"_ref": "y".repeat(9000)}}),
        ),
        with_system("mention", json!({"_type": "t", "text": "doc7"})),
        with_system("odd", json!({"_type": "t", "a": {"_ref": "é\"\\"}})),
    ];
    fixture.insert(&docs).await;
    // Valid JSON may spell any character as an escape.
    sqlx::query(r#"UPDATE documents SET body = replace(body, '"é', '"\u00e9') WHERE id = 'odd';"#)
        .execute(&fixture.pool)
        .await
        .unwrap();
    let indexes = created(&fixture.on, &["references()"]).await;
    let references = |ids: &[&str]| {
        let ids = ids.iter().map(|id| Arc::from(*id)).collect();
        filter(vec![Constraint::References(ids)])
    };
    let long = "y".repeat(9000);
    for ids in [&["doc7"][..], &["none", "doc7"], &[&long], &["é\"\\"]] {
        for perspective in [Perspective::Raw, Perspective::Drafts] {
            let read = scan(&fixture, &indexes, perspective.clone(), references(ids)).await;
            assert_reads(&read, "documents_on_references_");
            let none = DocumentIndexes::default();
            scan(&fixture, &none, perspective, references(ids)).await;
        }
    }
}
