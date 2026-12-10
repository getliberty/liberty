//! Interruptions and recovery boundaries in offline listener captures.

use liberty_import::ShadowError;
use serde_json::json;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::{check, doc, event, welcome};
use crate::support;

#[sqlx::test(migrations = false)]
async fn refuses_reset_partial_transactions_and_revision_gaps(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool, &connect).await;
    let mut partial = event("a", "second", Some("first"), "update");
    partial["transactionTotalEvents"] = json!(2);
    for last in [
        json!({"type":"reset"}),
        welcome(),
        partial,
        event("a", "second", Some("missing"), "update"),
    ] {
        let error = check(&store, &[welcome(), last], &[doc("a", "second")])
            .await
            .unwrap_err();
        assert!(matches!(error, ShadowError::Stream { .. }), "{error}");
        assert!(!error.to_string().contains("private content"));
    }
}

fn resumed(cursor: &str) -> serde_json::Value {
    json!({"type":"welcomeback","listenerName":"new","requestLastEventId":cursor})
}

#[sqlx::test(migrations = false)]
async fn resume_requires_exact_last_complete_cursor(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool.max_connections(1), &connect).await;
    let mut first = event("a", "second", Some("first"), "update");
    let mut last = event("b", "second", None, "appear");
    first["transactionTotalEvents"] = json!(2);
    last["transactionTotalEvents"] = json!(2);
    last["transactionCurrentEvent"] = json!(2);
    let cursor = "private opaque cursor@1";
    last["eventId"] = json!(cursor);
    let remove = event("a", "third", Some("second"), "disappear");
    let expected = [doc("b", "second")];
    let mut log = [welcome(), first, last, resumed(cursor), remove];

    let mut partial = log.clone();
    partial.swap(2, 3);
    partial[2] = resumed(partial[1]["eventId"].as_str().unwrap());
    assert!(matches!(
        check(&store, &partial, &expected).await,
        Err(ShadowError::Stream { event: 2, .. })
    ));
    for marker in [
        resumed("private opaque cursor@2"),
        resumed(log[1]["eventId"].as_str().unwrap()),
        json!({"type":"welcomeback","listenerName":"new"}),
        json!({"type":"disconnect","reason":"private"}),
        json!({"type":"channelError","message":"private"}),
        json!({"type":"reset","requestLastEventId":cursor}),
        welcome(),
    ] {
        log[3] = marker;
        let error = check(&store, &log, &expected).await.unwrap_err();
        assert!(matches!(error, ShadowError::Stream { event: 3, .. }));
        assert!(!format!("{error:?}").contains("private"));
    }

    // Retry from scratch on the same connection after each refused capture.
    log[3] = resumed(cursor);
    let report = check(&store, &log, &expected).await.unwrap();
    assert_eq!(
        (report.transactions, report.events, report.documents),
        (2, 3, 1)
    );
}

#[sqlx::test(migrations = false)]
async fn refuses_unusable_or_repeated_event_ids_even_when_documents_match(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool, &connect).await;
    let first = event("a", "second", Some("first"), "update");
    let next = event("a", "third", Some("second"), "update");
    let mut last = event("a", "fourth", Some("third"), "update");
    let repeated = first["eventId"].clone();
    for cursor in [json!(""), json!("private\n"), json!("\0private"), repeated] {
        last["eventId"] = cursor;
        let log = [welcome(), first.clone(), next.clone(), last.clone()];
        let error = check(&store, &log, &[doc("a", "fourth")])
            .await
            .unwrap_err();
        assert!(matches!(error, ShadowError::Stream { event: 3, .. }));
        assert!(!format!("{error:?}").contains("private"));
    }
}

#[sqlx::test(migrations = false)]
async fn resumes_cannot_repeat_or_bypass_revision_checks(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let store = support::store(pool, &connect).await;
    let first = event("a", "second", Some("first"), "update");
    let marker = resumed(first["eventId"].as_str().unwrap());
    for (log, record) in [
        (vec![welcome(), marker.clone(), first.clone()], 1),
        (
            vec![welcome(), first.clone(), marker.clone(), marker.clone()],
            3,
        ),
        (
            vec![
                welcome(),
                first,
                marker,
                event("a", "third", Some("missing"), "update"),
            ],
            3,
        ),
    ] {
        let error = check(&store, &log, &[doc("a", "second")])
            .await
            .unwrap_err();
        assert!(
            matches!(error, ShadowError::Stream {event,..} if event==record),
            "{error}"
        );
    }
}
