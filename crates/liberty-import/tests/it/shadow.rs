//! Replay operator-provided listener captures against isolated PostgreSQL state.

mod compare;
mod interrupt;

use std::{fs, path::Path};

use liberty_core::ImportLimits;
use liberty_import::{ShadowError, ShadowReport, rehearse_shadow};
use liberty_store::Store;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

fn doc(id: &str, rev: &str) -> Value {
    json!({"_id":id,"_rev":rev,"_type":"post","title":"private content"})
}

fn welcome() -> Value {
    json!({"type":"welcome","listenerName":"all"})
}

fn event(id: &str, rev: &str, previous: Option<&str>, transition: &str) -> Value {
    json!({"type":"mutation","documentId":id,"eventId":format!("{rev}#{id}@opaque"),
        "transactionId":rev,"identity":"author","timestamp":"2026-01-01T00:00:00Z",
        "visibility":"transaction","transition":transition,
        "transactionTotalEvents":1,"transactionCurrentEvent":1,"previousRev":previous,
        "resultRev":rev,"result":(transition!="disappear").then(||doc(id,rev))})
}

fn write(path: &Path, rows: &[Value]) {
    fs::write(
        path,
        rows.iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
}

async fn check(
    store: &Store,
    events: &[Value],
    expected: &[Value],
) -> Result<ShadowReport, ShadowError> {
    check_with(
        store,
        &[doc("a", "first")],
        events,
        expected,
        ImportLimits::DEFAULT,
    )
    .await
}

async fn check_with(
    store: &Store,
    baseline: &[Value],
    events: &[Value],
    expected: &[Value],
    limits: ImportLimits,
) -> Result<ShadowReport, ShadowError> {
    let dir = tempfile::tempdir().unwrap();
    let [base, log, final_state] =
        ["snapshot", "events", "expected"].map(|file| dir.path().join(format!("{file}.ndjson")));
    write(&base, baseline);
    write(&log, events);
    write(&final_state, expected);
    rehearse_shadow(store, &base, &log, &final_state, limits).await
}

#[sqlx::test(migrations = false)]
async fn replay_keeps_complete_transactions_and_compares_full_bodies(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = super::support::store(pool, &connect).await;
    let mut update = event("a", "second", Some("first"), "update");
    let mut insert = event("drafts.b", "second", None, "appear");
    update["transactionTotalEvents"] = json!(2);
    insert["transactionTotalEvents"] = json!(2);
    insert["transactionCurrentEvent"] = json!(2);
    let events = [
        welcome(),
        update,
        insert,
        event("a", "third", Some("second"), "disappear"),
    ];
    let expected = doc("drafts.b", "second");
    let report = check(&store, &events, std::slice::from_ref(&expected))
        .await
        .unwrap();
    assert_eq!(
        (report.transactions, report.events, report.documents),
        (2, 3, 1)
    );
    let mut changed = expected;
    changed["title"] = json!("drift");
    assert!(matches!(
        check(&store, &events, &[changed]).await,
        Err(ShadowError::Mismatch { .. })
    ));
    assert!(matches!(
        check(&store, &events, &[]).await,
        Err(ShadowError::Unmatched { .. })
    ));
}

#[sqlx::test(migrations = false)]
async fn only_an_exact_singleton_can_overlap_the_snapshot(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = super::support::store(pool, &connect).await;
    let overlap = event("a", "first", Some("older"), "update");
    let expected = [doc("a", "first")];
    let report = check(&store, &[welcome(), overlap.clone()], &expected)
        .await
        .unwrap();
    assert_eq!(
        (report.transactions, report.events, report.documents),
        (1, 1, 1)
    );
    let mut drift = overlap.clone();
    drift["result"]["title"] = json!("different");
    let unrelated = event("b", "next", None, "appear");
    for log in [
        vec![],
        vec![overlap.clone()],
        vec![welcome(), drift],
        vec![welcome(), overlap.clone(), unrelated, overlap],
        vec![
            welcome(),
            event("b", "deletion", Some("missing"), "disappear"),
        ],
    ] {
        let error = check(&store, &log, &expected).await.unwrap_err();
        assert!(matches!(error, ShadowError::Stream { .. }), "{error}");
    }
}

#[sqlx::test(migrations = false)]
async fn malformed_transitions_never_replay(pool: PgPoolOptions, connect: PgConnectOptions) {
    let store = super::support::store(pool, &connect).await;
    let update = event("a", "second", Some("first"), "update");
    for (field, value) in [
        ("transactionTotalEvents", json!(0)),
        ("transactionCurrentEvent", json!(0)),
        ("transactionCurrentEvent", json!(2)),
        ("transactionId", json!("different")),
        ("resultRev", json!("private content")),
        ("result", doc("b", "second")),
        ("result", doc("a", "different")),
        ("result", Value::Null),
        ("previous", doc("b", "first")),
        ("previousRev", Value::Null),
        ("transition", json!("appear")),
        ("transition", json!("disappear")),
    ] {
        let mut malformed = update.clone();
        malformed[field] = value;
        let error = check(&store, &[welcome(), malformed], &[doc("a", "second")])
            .await
            .unwrap_err();
        assert!(
            matches!(error, ShadowError::Stream { .. }),
            "{field}: {error}"
        );
        assert!(!format!("{error:?}").contains("private content"));
    }
}

#[sqlx::test(migrations = false)]
async fn repeated_document_and_changing_transaction_are_ambiguous(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = super::support::store(pool, &connect).await;
    let mut deletion = event("a", "second", Some("first"), "disappear");
    deletion["transactionTotalEvents"] = json!(2);
    for (id, revision, total) in [("a", "second", 2), ("b", "other", 2), ("b", "second", 3)] {
        let mut insertion = event(id, revision, None, "appear");
        insertion["transactionTotalEvents"] = json!(total);
        insertion["transactionCurrentEvent"] = json!(2);
        let log = [welcome(), deletion.clone(), insertion];
        let error = check(&store, &log, &[doc(id, revision)]).await.unwrap_err();
        assert!(
            matches!(error, ShadowError::Stream { event: 2, .. }),
            "{error}"
        );
    }
}

#[sqlx::test(migrations = false)]
async fn opening_identity_and_bounds_apply_across_batches(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = super::support::store(pool, &connect).await;
    let limits = ImportLimits {
        pipeline_bytes: 1,
        ..ImportLimits::DEFAULT
    };
    let documents = [doc("a", "first"), doc("b", "first")];
    let verify = async |base: &[Value], expected: &[Value]| {
        check_with(&store, base, &[welcome()], expected, limits).await
    };
    let report = verify(&documents, &documents).await.unwrap();
    assert_eq!(report.documents, 2);
    let duplicates = [documents[0].clone(), documents[0].clone()];
    assert!(matches!(
        verify(&[], &[]).await,
        Err(ShadowError::EmptyBaseline)
    ));
    assert!(matches!(
        verify(&duplicates, &documents).await,
        Err(ShadowError::Storage { .. })
    ));
    assert!(matches!(
        verify(&documents, &duplicates).await,
        Err(ShadowError::Mismatch { line: 2 })
    ));
    for field in ["_id", "_rev", "_type"] {
        let mut invalid = documents[0].clone();
        invalid[field] = json!("");
        assert!(matches!(
            verify(&[invalid], &[]).await,
            Err(ShadowError::Document { line: 1, .. })
        ));
    }
    let tiny = ImportLimits {
        max_document_bytes: 2,
        ..limits
    };
    let error = check_with(&store, &documents, &[welcome()], &documents, tiny)
        .await
        .unwrap_err();
    assert!(matches!(error, ShadowError::Input { .. }), "{error}");
}

#[sqlx::test(migrations = false)]
async fn refuses_asset_entries_and_oversized_transactions(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    use super::support::{Export, sha1_of};

    let store = super::support::store(pool, &connect).await;
    let snapshot = [doc("a", "first")];
    let input = Export::new(&[snapshot[0].to_string()]).asset(
        "files",
        &format!("{}.txt", sha1_of(b"private")),
        b"private",
    );
    let path = input.path();
    let error = rehearse_shadow(&store, path, path, path, ImportLimits::DEFAULT)
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            ShadowError::Input {
                input: "opening snapshot",
                ..
            }
        ),
        "{error}"
    );
    let log = [welcome(), event("a", "second", Some("first"), "update")];
    let limits = ImportLimits {
        chunk_bytes: 1,
        ..ImportLimits::DEFAULT
    };
    let error = check_with(&store, &snapshot, &log, &[doc("a", "second")], limits)
        .await
        .unwrap_err();
    assert!(
        matches!(error, ShadowError::Stream { event: 1, .. }),
        "{error}"
    );
}
