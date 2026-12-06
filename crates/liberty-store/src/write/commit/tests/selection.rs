//! Query selections against a concurrent writer (review S1).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{OPTIONS, lake, request};
use crate::pool::{PoolObserver, Statement, StatementEvent, StatementOutcome};
use crate::write::commit::attempt::Attempt;
use crate::write::commit::read::read;
use crate::write::plan::plan;
use crate::write::{CommitBytes, WritePool};

#[derive(Debug, Default)]
struct Commits(Mutex<Vec<StatementOutcome>>);

impl PoolObserver for Commits {
    fn on_acquire(&self, _: &'static str, _: Duration) {}
    fn on_timeout(&self, _: &'static str) {}
    fn on_statement(&self, event: &StatementEvent<'_>) {
        if event.summary == Statement::CommitTxn.summary() {
            assert_eq!(event.pool, WritePool::Commit.name());
            assert_eq!(
                event.rows,
                (event.outcome == StatementOutcome::Succeeded).then_some(1)
            );
            self.0.lock().unwrap().push(event.outcome);
        }
    }
}

/// S1 (review of W4): a document a selection picked in its snapshot and
/// changed before the commit is guarded by the revision the selection
/// judged, so the commit fails its guard (and re-plans) instead of
/// deleting a document that no longer matches.
#[sqlx::test]
async fn a_selected_document_changed_after_the_selection_snapshot_is_not_written(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (store, mut writer, ds) = lake(pool, &connect).await;
    let commits = Arc::new(Commits::default());
    let store = store.with_pool_observer(commits.clone());
    // Observe both independent writers on the same database.
    writer.commit_statements = store.writer.commit_statements.clone();
    let create = r#"[{"create":{"_id":"p","_type":"post","status":"draft"}}]"#;
    store.commit(&ds, request("t1", create)).await.unwrap();
    let delete = r#"[{"delete":{"query":"*[status == \"draft\"]"}}]"#;
    let limits = OPTIONS.write;
    let (attempt, author, _) = Attempt::of(request("t3", delete)).unwrap();
    let selections = writer.selections(&ds, &attempt).await.unwrap();
    let publish = r#"[{"patch":{"id":"p","set":{"status":"published"}}}]"#;
    store.commit(&ds, request("t2", publish)).await.unwrap();

    let mut budget = CommitBytes::new(limits.max_commit_bytes);
    let rows = writer
        .write_pool
        .run(async |conn| read(conn, ds.id, Some("t3"), attempt.read_set(), &mut budget).await)
        .await
        .unwrap();
    let txn = attempt.txn.clone();
    let input = move || plan(attempt.input(rows, budget, &limits), Some(selections));
    let planned = tokio::task::spawn_blocking(input).await.unwrap().unwrap();
    let written = writer
        .write_pool
        .run(async |conn| {
            writer
                .call_commit_txn(conn, ds.id, &txn, &author, &planned.args)
                .await
        })
        .await;
    assert!(written.is_err(), "the published post must not be deleted");
    assert_eq!(
        *commits.0.lock().unwrap(),
        [
            StatementOutcome::Succeeded,
            StatementOutcome::Succeeded,
            StatementOutcome::Failed
        ]
    );
    let body: Option<String> = writer
        .write_pool
        .run(async |conn| {
            sqlx::query_scalar("SELECT body FROM documents WHERE dataset_id = $1 AND id = 'p'")
                .bind(ds.id)
                .fetch_optional(conn)
                .await
        })
        .await
        .unwrap();
    assert!(body.is_some_and(|body| body.contains("published")));
}
