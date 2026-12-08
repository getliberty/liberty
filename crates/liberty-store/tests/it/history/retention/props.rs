//! Property test proving that snapshot-accelerated rollback produces the exact
//! same document state at every revision as rolling back from HEAD.

use std::num::NonZeroU32;
use std::time::Duration;

use liberty_core::{AclMode, DatasetScope, HistoryLimits};
use liberty_store::{
    Author, CommitMode, DatasetHandle, HistoryPoint, ReadAccess, run_history_maintenance_once,
};
use liberty_value::Value;
use proptest::prelude::*;
use proptest::strategy::ValueTree as _;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

use crate::commit::fixture::{Lake, request};
use crate::history::support::ids;

fn json_values(docs: &[Value]) -> Vec<serde_json::Value> {
    docs.iter()
        .map(|doc| serde_json::from_str(&doc.to_json_string()).unwrap())
        .collect()
}

/// Canonical raw JSON text (object keys sorted, exact raw number text and
/// array element order preserved) so parity checks both values and number
/// formatting without depending on mendoza's forward-vs-revert key insertion order.
fn canonical_raw_json(docs: &[Value]) -> Vec<String> {
    fn sort_keys(v: &Value) -> Value {
        match v {
            Value::Object(obj) => {
                let mut entries: Vec<(&str, Value)> = obj
                    .iter()
                    .map(|(k, val)| (k.as_str(), sort_keys(val)))
                    .collect();
                entries.sort_by_key(|(a, _)| *a);
                let mut out = liberty_value::Object::new();
                for (k, val) in entries {
                    out.insert(k, val);
                }
                Value::Object(out)
            }
            Value::Array(arr) => Value::Array(arr.iter().map(sort_keys).collect()),
            other => other.clone(),
        }
    }
    docs.iter()
        .map(|doc| sort_keys(doc).to_json_string())
        .collect()
}

#[derive(Debug, Clone)]
enum Op {
    SetNum(i64),
    SetTag(String),
    UnsetTag,
    Delete,
}

fn ops_strategy() -> impl Strategy<Value = (u32, Vec<Op>)> {
    let op = prop_oneof![
        4 => (-50_i64..50_i64).prop_map(Op::SetNum),
        3 => "[a-z]{1,8}".prop_map(Op::SetTag),
        1 => Just(Op::UnsetTag),
        2 => Just(Op::Delete),
    ];
    (1_u32..=7_u32, prop::collection::vec(op, 2..=24))
}

fn mutation_for(op: &Op, alive: bool) -> (String, bool) {
    match op {
        Op::SetNum(n) if alive => (
            format!(r#"[{{"patch":{{"id":"d","set":{{"n":{n}}}}}}}]"#),
            true,
        ),
        Op::SetNum(n) => (
            format!(r#"[{{"create":{{"_id":"d","_type":"t","n":{n}}}}}]"#),
            true,
        ),
        Op::SetTag(tag) if alive => (
            format!(r#"[{{"patch":{{"id":"d","set":{{"tag":"{tag}"}}}}}}]"#),
            true,
        ),
        Op::SetTag(tag) => (
            format!(r#"[{{"create":{{"_id":"d","_type":"t","tag":"{tag}"}}}}]"#),
            true,
        ),
        Op::UnsetTag if alive => (r#"[{"patch":{"id":"d","unset":["tag"]}}]"#.to_owned(), true),
        Op::Delete if alive => (r#"[{"delete":{"id":"d"}}]"#.to_owned(), false),
        Op::UnsetTag | Op::Delete => (
            r#"[{"create":{"_id":"d","_type":"t","n":0}}]"#.to_owned(),
            true,
        ),
    }
}

async fn new_dataset(lake: &Lake, case: usize) -> DatasetHandle {
    let scope = DatasetScope {
        project: "p1".parse().unwrap(),
        dataset: format!("prop-{case}").parse().unwrap(),
    };
    lake.store
        .catalog()
        .create_dataset(&scope, AclMode::Public, None, "u1")
        .await
        .unwrap();
    lake.store.dataset(&scope).await.unwrap()
}

async fn wait_sequenced(lake: &Lake, ds: &DatasetHandle) {
    for _ in 0..100 {
        let pending: i64 = sqlx::query_scalar(
            "SELECT (SELECT count(*) FROM public.txn_pending WHERE dataset_id = $1)
                  + (SELECT count(*) FROM public.sequencer_pending_flush WHERE dataset_id = $1)",
        )
        .bind(ds.id)
        .fetch_one(&lake.db)
        .await
        .unwrap();
        if pending == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("dataset {} did not sequence", ds.id);
}

async fn seed_ops(lake: &Lake, ds: &DatasetHandle, ops: &[Op]) -> Vec<String> {
    let mut alive = false;
    let mut txns = Vec::with_capacity(ops.len());
    for (idx, op) in ops.iter().enumerate() {
        let txn = format!("p{:03}", idx + 1);
        let (mutations, next_alive) = mutation_for(op, alive);
        alive = next_alive;
        let mut commit = request(&txn, &mutations, CommitMode::Commit);
        commit.author = Author::new("u1");
        lake.store.commit(ds, commit).await.unwrap();
        txns.push(txn);
    }
    wait_sequenced(lake, ds).await;
    txns
}

async fn check_snapshot_parity(lake: &Lake, case: usize, every: u32, ops: &[Op]) {
    let ds = new_dataset(lake, case).await;
    let txns = seed_ops(lake, &ds, ops).await;

    let target = ids(&["d"]);
    let mut baseline = Vec::with_capacity(txns.len());
    for txn in &txns {
        let docs = lake
            .store
            .documents_at(
                &ds,
                ReadAccess::All,
                &target,
                &HistoryPoint::Revision(txn.parse().unwrap()),
            )
            .await
            .unwrap();
        baseline.push(docs);
    }
    let baseline_last = lake
        .store
        .documents_at(&ds, ReadAccess::All, &target, &HistoryPoint::LastRevision)
        .await
        .unwrap();

    let limits = HistoryLimits {
        maintenance_period: Duration::from_secs(60),
        snapshot_every: NonZeroU32::new(every),
        ..HistoryLimits::DEFAULT
    };
    while run_history_maintenance_once(&lake.store, limits)
        .await
        .unwrap()
        .has_more
    {}

    for (txn, expected) in txns.iter().zip(&baseline) {
        let actual = lake
            .store
            .documents_at(
                &ds,
                ReadAccess::All,
                &target,
                &HistoryPoint::Revision(txn.parse().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(
            json_values(&actual),
            json_values(expected),
            "snapshot walk diverged from rollback walk at {txn} (snapshot_every={every})"
        );
        assert_eq!(
            canonical_raw_json(&actual),
            canonical_raw_json(expected),
            "canonical raw JSON / number text diverged at {txn} (snapshot_every={every})"
        );
    }
    let actual_last = lake
        .store
        .documents_at(&ds, ReadAccess::All, &target, &HistoryPoint::LastRevision)
        .await
        .unwrap();
    assert_eq!(
        json_values(&actual_last),
        json_values(&baseline_last),
        "lastRevision parity"
    );
    assert_eq!(
        canonical_raw_json(&actual_last),
        canonical_raw_json(&baseline_last),
        "lastRevision raw JSON parity"
    );
}

/// Property: for random create/update/unset/delete/re-create histories and
/// snapshot cadences, snapshot-accelerated rollback equals full rollback from
/// HEAD at every revision.
#[sqlx::test(migrator = "crate::fixture::MIGRATOR")]
async fn snapshot_walk_equals_roll_back_walk(pool: PgPoolOptions, connect: PgConnectOptions) {
    let lake = Lake::new(pool, &connect).await;
    let mut runner = proptest::test_runner::TestRunner::new(ProptestConfig {
        cases: 20,
        ..ProptestConfig::default()
    });
    let strategy = ops_strategy();
    for case in 0..20 {
        let tree = strategy.new_tree(&mut runner).unwrap();
        let (every, ops) = tree.current();
        check_snapshot_parity(&lake, case, every, &ops).await;
    }
}
