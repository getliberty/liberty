//! Jepsen-style histories (plan W9): clients on two nodes send seeded
//! random transactions against one small set of document families at
//! once, every answer is recorded, and `check` judges the history against
//! the log and `documents`. The operations are seeded, so a failure names
//! a reproducible workload; the interleaving is the scheduler's, and the
//! checks hold for every interleaving.

use std::sync::Arc;

use std::collections::HashMap;
use std::convert::Infallible;

use liberty_mutate::Action;
use liberty_store::{
    ActionBatch, CommitBody, CommitError, CommitMode, CommitOutcome, DocumentBody, Store,
};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use super::check::{Answer, Op, check};
use super::prefix::every_kind_once;
use super::workload::{BASES, IDS, SEED, Seeded, Workload, action};
use crate::commit::fixture::{Lake, node, request};
use crate::fixture::doc;
use crate::gate::{Gate, Lock};

/// One client: `ops` seeded transactions of `workload` through `store`,
/// each answer recorded.
async fn client(
    lake: Arc<Lake>,
    store: Store,
    workload: Workload,
    client: usize,
    ops: usize,
) -> Vec<Op> {
    let mut rng = Seeded(SEED + client as u64);
    let mut seen: HashMap<&str, String> = HashMap::new();
    let mut history = Vec::with_capacity(ops);
    for n in 0..ops {
        let txn = format!("c{client}-{n}");
        let id = rng.pick(&IDS);
        let base = rng.pick(&BASES);
        let (if_revision, result) = match rng.below(workload.kinds()) {
            0 => {
                let inc = format!(r#"[{{"patch":{{"id":"{id}","inc":{{"n":1}}}}}}]"#);
                (None, commit(&lake, &store, &txn, &inc).await)
            }
            // The revision named is the one read now or, half the time,
            // the one this client read last: stale, so mismatches happen.
            1 | 2 => {
                let fresh = rev_of(&lake, id).await;
                let named = if rng.below(2) == 0 {
                    seen.get(id).cloned().or_else(|| fresh.clone())
                } else {
                    fresh.clone()
                };
                if let Some(rev) = fresh {
                    seen.insert(id, rev);
                }
                let Some(rev) = named else {
                    continue;
                };
                let set = format!(
                    r#"[{{"patch":{{"id":"{id}","ifRevisionID":"{rev}","set":{{"by":{client}}}}}}}]"#
                );
                let result = commit(&lake, &store, &txn, &set).await;
                (Some((id.to_owned(), rev)), result)
            }
            3 => {
                let put = format!(r#"[{{"createOrReplace":{{"_id":"{id}","_type":"t","n":0}}}}]"#);
                (None, commit(&lake, &store, &txn, &put).await)
            }
            4 => {
                let delete = format!(r#"[{{"delete":{{"id":"{id}"}}}}]"#);
                (None, commit(&lake, &store, &txn, &delete).await)
            }
            kind => (None, act(&lake, &store, &txn, action(kind, base)).await),
        };
        history.push(Op::of(txn, if_revision, result));
    }
    history
}

pub(super) async fn commit(
    lake: &Lake,
    store: &Store,
    txn: &str,
    mutations: &str,
) -> Result<CommitOutcome, CommitError> {
    store
        .commit(&lake.ds, request(txn, mutations, CommitMode::Commit))
        .await
}

pub(super) async fn act(
    lake: &Lake,
    store: &Store,
    txn: &str,
    action: Action,
) -> Result<CommitOutcome, CommitError> {
    let mut request = request(txn, "[]", CommitMode::Commit);
    request.body = CommitBody::Actions(ActionBatch::new(vec![action]));
    store.commit(&lake.ds, request).await
}

/// The current `_rev` of `id`, if it exists.
pub(super) async fn rev_of(lake: &Lake, id: &str) -> Option<String> {
    sqlx::query_scalar("SELECT rev FROM documents WHERE dataset_id = $1 AND id = $2")
        .bind(lake.ds.id)
        .bind(id)
        .fetch_optional(&lake.db)
        .await
        .unwrap()
}

/// The documents every history starts from, committed as `setup`.
async fn setup(lake: &Lake) -> Op {
    let setup = r#"[{"create":{"_id":"drafts.a","_type":"t","n":0}},
                    {"create":{"_id":"b","_type":"t","n":0}}]"#;
    Op::of("setup".to_owned(), None, lake.commit("setup", setup).await)
}

/// Runs `clients` clients of `ops` transactions each at once,
/// alternating between two nodes, and returns every answer.
async fn clients(
    lake: &Arc<Lake>,
    connect: &PgConnectOptions,
    workload: Workload,
    clients: usize,
    ops: usize,
) -> Vec<Op> {
    let other = node(connect);
    let tasks: Vec<_> = (0..clients)
        .map(|i| {
            let store = if i % 2 == 0 {
                lake.store.clone()
            } else {
                other.clone()
            };
            tokio::spawn(client(Arc::clone(lake), store, workload, i, ops))
        })
        .collect();
    let mut history = Vec::with_capacity(clients * ops);
    for task in tasks {
        history.extend(task.await.unwrap());
    }
    history
}

/// Conflicting patches with and without `ifRevisionID`, replaces,
/// deletes and every document and version action on two families, from
/// 8 clients on two nodes.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn conflicting_writes_and_actions_on_two_nodes_keep_every_invariant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    let lake = Arc::new(Lake::new(pool, &connect).await);
    let mut history = vec![setup(&lake).await];
    // Non-vacuity, deterministic: every operation kind acknowledged once,
    // sequentially, before the clients race (it asserts each step).
    history.extend(every_kind_once(&lake).await);
    history.extend(clients(&lake, &connect, Workload::Mixed, 8, 16).await);
    let logged = check(&lake, &history).await;
    let acked = history
        .iter()
        .filter(|op| op.answer == Answer::Acked)
        .count();
    assert_eq!(logged, acked);
}

/// A 10,000-document import (one transaction, its own writer) while
/// clients patch documents it replaces: the import and every edit are
/// each whole and in one chain per document. A [`Gate`] stops the import
/// in its first `COPY`, after it replaced the clients' documents, and
/// opens only once a client waits on the import. The separate
/// `import_resume::invariants` histories cover creates, actions and
/// opposite document order across batches.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn an_import_in_parallel_with_edits_keeps_every_invariant(
    pool: PgPoolOptions,
    connect: PgConnectOptions,
) {
    const DOCUMENTS: usize = 10_000;
    let lake = Arc::new(Lake::new(pool, &connect).await);
    let mut history = vec![setup(&lake).await];
    let docs: Vec<Result<DocumentBody, Infallible>> = (0..DOCUMENTS)
        .map(|i| {
            let id = match i {
                0 => "a".to_owned(),
                1 => "drafts.a".to_owned(),
                2 => "b".to_owned(),
                3 => "drafts.b".to_owned(),
                i => format!("imported-{i}"),
            };
            Ok(doc(&id, r#","n":100"#))
        })
        .collect();
    let gate = Gate::hold(&connect, &lake.db, "documents").await;
    let importing = Arc::clone(&lake);
    let import = tokio::spawn(async move {
        importing
            .store
            .import(&importing.ds, docs, "importer")
            .await
    });
    let importer = Gate::waiter(&lake.db, Lock::Gate, || import.is_finished())
        .await
        .expect("the import reaches its COPY");
    Gate::disarm(&lake.db).await;
    let (editing, to) = (Arc::clone(&lake), connect.clone());
    let edits = tokio::spawn(async move { clients(&editing, &to, Workload::Patches, 4, 12).await });
    let blocked = Gate::waiter(&lake.db, Lock::HeldBy(importer), || edits.is_finished()).await;
    assert!(blocked.is_some(), "no client met the import");
    gate.open().await;
    history.extend(edits.await.unwrap());
    let report = import.await.unwrap().unwrap();
    assert_eq!(report.documents, DOCUMENTS);
    history.push(Op {
        txn: report.transaction.to_string(),
        if_revision: None,
        answer: Answer::Acked,
    });
    check(&lake, &history).await;
}
