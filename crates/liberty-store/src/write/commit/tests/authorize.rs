//! Write-authorization hook checks on the commit pipeline (M5-F1): every
//! planned attempt invokes [`WriteAuthorizer::check`] once before
//! `commit_txn`, including no-ops, dry-runs, locked commits, and contention
//! retries; a denial aborts the commit before any row is written.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use liberty_mutate::{Action, Document, IfExists, TxnPlan};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::fixture::{OPTIONS, lake, request};
use crate::catalog::DatasetHandle;
use crate::documents::ReadAccess;
use crate::store::Store;
use crate::write::{
    ActionBatch, Author, CommitBody, CommitError, CommitMode, CommitRequest, PurgeScope,
    WriteAuthorizer, WriteGrants,
};

#[derive(Debug)]
struct CountingAuthorizer {
    calls: Arc<AtomicUsize>,
    deny: bool,
}

impl WriteAuthorizer for CountingAuthorizer {
    fn check(
        &self,
        _plan: &TxnPlan<'_>,
        _purge: &PurgeScope,
        _grants: &WriteGrants,
    ) -> Result<(), CommitError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.deny {
            Err(CommitError::NotImplemented("denied by test authorizer"))
        } else {
            Ok(())
        }
    }
}

/// Injects one competing write on the first plan attempt so `commit_txn` sees a
/// stale revision guard and forces `Writer::commit` to re-plan and re-authorize.
#[derive(Debug)]
struct ContendingAuthorizer {
    calls: Arc<AtomicUsize>,
    connect: PgConnectOptions,
    ds: DatasetHandle,
}

impl WriteAuthorizer for ContendingAuthorizer {
    fn check(
        &self,
        _plan: &TxnPlan<'_>,
        _purge: &PurgeScope,
        _grants: &WriteGrants,
    ) -> Result<(), CommitError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            let connect = self.connect.clone();
            let ds = self.ds.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let pool = PgPoolOptions::new()
                        .max_connections(2)
                        .connect_lazy_with(connect);
                    let store = Store::from_pool(pool, OPTIONS).unwrap();
                    let race = request("t_race", r#"[{"patch":{"id":"a","set":{"raced":true}}}]"#);
                    store.commit(&ds, race).await.unwrap();
                });
            })
            .join()
            .unwrap();
        }
        Ok(())
    }
}

fn action_request(txn: &str, id: &str) -> CommitRequest {
    let doc = Document::from_client(
        format!(r#"{{"_id":"drafts.{id}","_type":"post"}}"#)
            .parse()
            .unwrap(),
    )
    .unwrap();
    let action = Action::Create {
        published: id.parse().unwrap(),
        document: doc,
        if_exists: IfExists::Fail,
    };
    CommitRequest {
        txn: txn.parse().unwrap(),
        author: Author::new("u1"),
        body: CommitBody::Actions(ActionBatch::new(vec![action])),
        mode: CommitMode::Commit,
        array_keys: liberty_mutate::ArrayKeys::AsSent,
        api_version: liberty_core::api_version!(2025, 2, 19),
        selection_memory: liberty_core::EvaluationMemory::DEFAULT,
        write_grants: WriteGrants::allow_all(),
        selection_access: ReadAccess::All,
    }
}

#[sqlx::test]
async fn commit_calls_authorize_once_per_plan(pool: PgPoolOptions, connect: PgConnectOptions) {
    let (_store, mut writer, ds) = lake(pool, &connect).await;
    let calls = Arc::new(AtomicUsize::new(0));
    writer.authorizer = Arc::new(CountingAuthorizer {
        calls: Arc::clone(&calls),
        deny: false,
    });
    let writer = Arc::new(writer);

    // 1. Mutation commit: called once.
    let req = request("t1", r#"[{"create":{"_id":"a","_type":"post"}}]"#);
    writer.commit(&ds, req).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 2. No-op mutation (`createIfNotExists` on existing doc): still authorizes once.
    let noop = request(
        "t_noop",
        r#"[{"createIfNotExists":{"_id":"a","_type":"post"}}]"#,
    );
    writer.commit(&ds, noop).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // 3. Optimistic actions commit: called once.
    writer.commit(&ds, action_request("t2", "b")).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 3);

    // 4. Dry-run commit: still authorizes the plan once.
    let mut dry = request("t3", r#"[{"create":{"_id":"c","_type":"post"}}]"#);
    dry.mode = CommitMode::DryRun;
    writer.commit(&ds, dry).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 4);

    // 5. Locked actions commit (`commit_retries = 0`): called once.
    let mut locked_writer = (*writer).clone();
    locked_writer.options.write.commit_retries = 0;
    Arc::new(locked_writer)
        .commit(&ds, action_request("t4", "d"))
        .await
        .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 5);
}

#[sqlx::test]
async fn denied_authorizer_aborts_before_commit_txn_and_retry_reauthorizes(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let (_store, writer, ds) = lake(pool, &connect).await;
    let base = Arc::new(writer);
    let seed = request("t_seed", r#"[{"create":{"_id":"a","_type":"post"}}]"#);
    base.commit(&ds, seed).await.unwrap();

    // 1. Denying authorizer aborts before `commit_txn` writes anything.
    let deny_calls = Arc::new(AtomicUsize::new(0));
    let mut denying = (*base).clone();
    denying.authorizer = Arc::new(CountingAuthorizer {
        calls: Arc::clone(&deny_calls),
        deny: true,
    });
    let denied = request("t_deny", r#"[{"create":{"_id":"e","_type":"post"}}]"#);
    assert!(Arc::new(denying).commit(&ds, denied).await.is_err());
    assert_eq!(deny_calls.load(Ordering::SeqCst), 1);
    let count: i64 = base
        .write_pool
        .run(async |conn| {
            sqlx::query_scalar("SELECT count(*) FROM documents WHERE dataset_id = $1 AND id = 'e'")
                .bind(ds.id)
                .fetch_one(conn)
                .await
        })
        .await
        .unwrap();
    assert_eq!(count, 0, "denied commit must not write");

    // 2. Contention retry: first attempt loses its rev guard, second plan re-authorizes.
    let retry_calls = Arc::new(AtomicUsize::new(0));
    let mut retrying = (*base).clone();
    retrying.authorizer = Arc::new(ContendingAuthorizer {
        calls: Arc::clone(&retry_calls),
        connect: connect.clone(),
        ds: ds.clone(),
    });
    let patch = request(
        "t_retry",
        r#"[{"patch":{"id":"a","set":{"retried":true}}}]"#,
    );
    Arc::new(retrying).commit(&ds, patch).await.unwrap();
    assert_eq!(retry_calls.load(Ordering::SeqCst), 2);
    let body: String = base
        .write_pool
        .run(async |conn| {
            sqlx::query_scalar("SELECT body FROM documents WHERE dataset_id = $1 AND id = 'a'")
                .bind(ds.id)
                .fetch_one(conn)
                .await
        })
        .await
        .unwrap();
    assert!(
        body.contains("\"raced\":true") && body.contains("\"retried\":true"),
        "{body}"
    );
}
