//! What a commit refuses before the database, and how it answers when
//! the database keeps refusing (retries, lock timeouts).

use std::time::{Duration, Instant};

use liberty_core::{Backoff, DocumentTypeError, Jitter, KeyColumnBounds, WriteLimits};
use liberty_mutate::{InvalidDocument, MutationErrorKind};
use liberty_store::{CommitError, CommitOutcome, InvalidWrite, StoreOptions};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{Connection as _, PgConnection};

use super::actions::flow::publish;
use super::fixture::Lake;
use crate::fixture::OPTIONS;
use crate::gate::hold_dataset_lock;

/// S6 (review of W4): a commit whose stored reads (named documents, then
/// selected ones) and writes pass `WriteLimits::max_commit_bytes` is the
/// client's 400, refused before planning or before the write.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn a_commit_over_its_byte_budget_is_refused(pool: PgPoolOptions, connect: PgConnectOptions) {
    let write = WriteLimits {
        max_commit_bytes: 1024,
        ..WriteLimits::DEFAULT
    };
    let options = StoreOptions { write, ..OPTIONS };
    let lake = Lake::with_options(pool, &connect, &options).await;
    let text = "x".repeat(500);
    for id in ["a", "b"] {
        let create = format!(r#"[{{"create":{{"_id":"{id}","_type":"t","s":"{text}"}}}}]"#);
        lake.commit(&format!("c-{id}"), &create).await.unwrap();
    }
    let too_large = |outcome| {
        matches!(
            outcome,
            Err(CommitError::Invalid(InvalidWrite::TooLarge { limit: 1024 }))
        )
    };
    let named = r#"[{"patch":{"id":"a","set":{"n":1}}},{"patch":{"id":"b","set":{"n":1}}}]"#;
    assert!(too_large(lake.commit("t1", named).await), "named reads");
    let selected = r#"[{"patch":{"query":"*[defined(s)]","set":{"n":1}}}]"#;
    assert!(
        too_large(lake.commit("t2", selected).await),
        "selected reads"
    );
    let written = format!(r#"[{{"create":{{"_id":"c","_type":"t","s":"{text}{text}"}}}}]"#);
    assert!(too_large(lake.commit("t3", &written).await), "writes");
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn nul_in_a_written_string_or_key_is_refused_before_commit(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    for body in [
        r#"{"_id":"a","_type":"t","x":"a\u0000b"}"#,
        r#"{"_id":"a","_type":"t","k\u0000":1}"#,
    ] {
        let refused = lake
            .commit("t1", &format!(r#"[{{"create":{body}}}]"#))
            .await;
        assert!(
            matches!(
                refused,
                Err(CommitError::Invalid(InvalidWrite::NulCharacter { .. }))
            ),
            "{refused:?}"
        );
    }
    assert_eq!(lake.body("a").await, None);
}

/// Invalid writes are checked in document id order, even when the
/// request is reversed. Only decoded U+0000 is invalid.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn nul_validation_preserves_error_order_and_literal_escapes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    let invalid = r#"[{"create":{"_id":"b","_type":"t","x":[{"key\u0000":1}]}},
                      {"create":{"_id":"a","_type":"t","x":[{"key":"\u0000"}]}}]"#;
    let refused = lake.commit("t1", invalid).await;
    assert!(
        matches!(
            refused,
            Err(CommitError::Invalid(InvalidWrite::NulCharacter { ref id })) if id.to_string() == "a"
        ),
        "{refused:?}"
    );
    let literal = r#"[{"create":{"_id":"a","_type":"t","x":[{"key\\u0000":"\\u0000"}]}}]"#;
    lake.commit("t1", literal).await.unwrap();
    let body = lake.body("a").await.unwrap();
    assert!(body.contains(r#""key\\u0000":"\\u0000""#), "{body}");
    assert_eq!(lake.body("b").await, None);
}

#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn overlong_type_and_transaction_id_are_invalid_not_store_errors(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Lake::new(pool, &connect).await;
    // A `_type` is `DocumentType`'s rule, applied by planning to every
    // written body (here one a patch makes), before the encoder.
    let long_type = "t".repeat(KeyColumnBounds::MAX_TYPE_BYTES + 1);
    lake.commit("t0", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    let refused = lake
        .commit(
            "t1",
            &format!(r#"[{{"patch":{{"id":"a","set":{{"_type":"{long_type}"}}}}}}]"#),
        )
        .await;
    assert!(
        matches!(
            &refused,
            Err(CommitError::Mutation(error)) if matches!(
                error.kind,
                MutationErrorKind::InvalidDocument(InvalidDocument::InvalidType(
                    DocumentTypeError::TooLong { limit: KeyColumnBounds::MAX_TYPE_BYTES }
                ))
            )
        ),
        "{refused:?}"
    );
    let long_txn = "x".repeat(KeyColumnBounds::MAX_TRANSACTION_ID_BYTES + 1);
    let refused = lake
        .commit(&long_txn, r#"[{"create":{"_id":"b","_type":"t"}}]"#)
        .await;
    assert!(
        matches!(
            refused,
            Err(CommitError::Invalid(InvalidWrite::TransactionIdTooLong {
                limit: KeyColumnBounds::MAX_TRANSACTION_ID_BYTES
            }))
        ),
        "{refused:?}"
    );
}

/// A guard that keeps failing (`OL001`, as a racing writer causes) is
/// retried from the read `commit_retries` times, then answers conflict.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn internal_race_retries_then_conflict(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    create_a(&lake).await;
    let answer = always_stale_patch(&lake).await;
    assert!(matches!(answer, Err(CommitError::Conflict)), "{answer:?}");
    let attempts: i64 = sqlx::query_scalar("SELECT last_value FROM attempts")
        .fetch_one(&lake.db)
        .await
        .unwrap();
    assert_eq!(attempts, 4, "one attempt and three retries");
}

/// Each retry, and only a retry, first waits `commit_retry_pause`: a
/// first attempt that lands waits none, three retries at least three.
/// (Bounds with a whole pause of slack: under load an attempt alone can
/// take most of a second.)
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn each_retry_waits_one_pause(pool: PgPoolOptions, connect: PgConnectOptions) {
    let pause = Duration::from_secs(1);
    let write = WriteLimits {
        commit_retry_pause: Backoff::doubling(pause, pause).with_jitter(Jitter::None),
        ..WriteLimits::DEFAULT
    };
    let options = StoreOptions { write, ..OPTIONS };
    let lake = Lake::with_options(pool, &connect, &options).await;
    let first = create_a(&lake).await;
    assert!(first < pause, "a first attempt waits no pause: {first:?}");
    let start = Instant::now();
    let answer = always_stale_patch(&lake).await;
    let waited = start.elapsed();
    assert!(matches!(answer, Err(CommitError::Conflict)), "{answer:?}");
    assert!(waited >= 3 * pause, "{waited:?}");
}

/// Creates `a` (one attempt: nothing races it) and returns how long the
/// commit took.
async fn create_a(lake: &Lake) -> Duration {
    let start = Instant::now();
    lake.commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await
        .unwrap();
    start.elapsed()
}

/// Makes every update of a document fail its guard (`OL001`, as a racing
/// writer causes; counted in the sequence `attempts`), then patches `a`.
async fn always_stale_patch(lake: &Lake) -> Result<CommitOutcome, CommitError> {
    sqlx::raw_sql(
        "CREATE SEQUENCE attempts;
         CREATE FUNCTION always_stale() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN PERFORM nextval('public.attempts');
               RAISE EXCEPTION 'stale' USING ERRCODE = 'OL001'; END $$;
         CREATE TRIGGER always_stale BEFORE UPDATE ON documents
           FOR EACH ROW EXECUTE FUNCTION always_stale();",
    )
    .execute(&lake.db)
    .await
    .unwrap();
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"x":1}}}]"#)
        .await
}

/// A row lock held past `commit_lock_timeout` (2 s) answers conflict, and
/// the transaction id stays free for the client's retry.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn lock_timeout_is_transaction_conflict(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    create_a(&lake).await;
    let mut holder = PgConnection::connect_with(&connect).await.unwrap();
    sqlx::raw_sql("BEGIN; SELECT 1 FROM documents WHERE id = 'a' FOR UPDATE;")
        .execute(&mut holder)
        .await
        .unwrap();
    let start = Instant::now();
    let answer = lake
        .commit("t2", r#"[{"patch":{"id":"a","set":{"x":1}}}]"#)
        .await;
    assert!(matches!(answer, Err(CommitError::Conflict)), "{answer:?}");
    assert!(start.elapsed() >= Duration::from_secs(2));
    sqlx::raw_sql("ROLLBACK")
        .execute(&mut holder)
        .await
        .unwrap();
    lake.commit("t2", r#"[{"patch":{"id":"a","set":{"x":1}}}]"#)
        .await
        .unwrap();
}

/// With no retries, an action's only attempt is the locked one: it locks
/// before it reads, so a lock timeout looks its transaction id up (C2): a
/// taken id answers `TransactionExists`, a free one conflict and stays free.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn locked_action_lock_timeout_answers_conflict_or_the_taken_id(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let write = WriteLimits {
        commit_retries: 0,
        ..WriteLimits::DEFAULT
    };
    let options = StoreOptions { write, ..OPTIONS };
    let lake = Lake::with_options(pool, &connect, &options).await;
    lake.commit("t1", r#"[{"create":{"_id":"drafts.a","_type":"t"}}]"#)
        .await
        .unwrap();
    let holder = hold_dataset_lock(&connect, lake.ds.id).await;
    let fresh = lake.act("t2", vec![publish("a", None)]).await;
    assert!(matches!(fresh, Err(CommitError::Conflict)), "{fresh:?}");
    let taken = lake.act("t1", vec![publish("a", None)]).await;
    assert!(
        matches!(taken, Err(CommitError::TransactionExists)),
        "{taken:?}"
    );
    drop(holder);
    lake.act("t2", vec![publish("a", None)]).await.unwrap();
    assert!(lake.body("a").await.is_some());
}

/// Only the error chain may expose the database message to a trusted caller.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn malformed_write_retains_its_private_cause(pool: PgPoolOptions, connect: PgConnectOptions) {
    use std::error::Error as _;

    let lake = Lake::new(pool, &connect).await;
    sqlx::raw_sql(
        "CREATE FUNCTION refuse_call() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'private document value' USING ERRCODE = '22023'; END $$;
         CREATE TRIGGER refuse_call BEFORE INSERT ON documents
           FOR EACH ROW EXECUTE FUNCTION refuse_call();",
    )
    .execute(&lake.db)
    .await
    .unwrap();
    let answer = lake
        .commit("t1", r#"[{"create":{"_id":"a","_type":"t"}}]"#)
        .await;
    let Err(CommitError::Store(error)) = answer else {
        panic!("expected a store error")
    };
    assert!(!error.to_string().contains("private document value"));
    assert!(!format!("{error:?}").contains("private document value"));
    assert!(!format!("{error:#?}").contains("private document value"));
    let cause = error.source().expect("retain the SQLx cause");
    let driver = cause.downcast_ref::<sqlx::Error>().unwrap();
    let database = driver.as_database_error().unwrap();
    assert_eq!(database.message(), "private document value");
    assert_eq!(error.error_type().to_string(), "22023");
}
