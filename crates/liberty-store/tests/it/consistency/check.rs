//! The history checker (spec §8.2a, plan W9): what each client was told,
//! checked against the sequenced log and the `documents` table once the
//! dataset is quiet. Every check is a property of the final state and of
//! the answers, so it holds whatever order the scheduler chose.
//!
//! 1. The log is gap-free: seq `1..=n`, each seq and each transaction id
//!    once in `txn_seq` (counted in SQL, not through the paged log), every
//!    committed transaction (`txn_index`) stamped, and nothing left in
//!    `txn_pending`.
//! 2. Every acknowledged transaction is in the log exactly once; a refused
//!    one, and an acknowledged one that changed nothing (a delete of a
//!    missing document), is not in it at all.
//! 3. Per document, the log is a chain: each entry's previous revision is
//!    the revision the entry before it left (or none).
//! 4. Replaying every document's `apply` effects in seq order gives
//!    exactly the rows of `documents`.
//! 5. `ifRevisionID`: an acknowledged write replaced the named revision;
//!    a mismatch is real, i.e. a logged transaction replaced the named
//!    revision (409 only for real mismatches).

use std::collections::{BTreeMap, HashMap, HashSet};

use liberty_mendoza::Patch;
use liberty_mutate::{ActionErrorKind, MutationErrorKind, Operation};
use liberty_store::{CommitError, CommitOutcome, LogEntry, Seq, apply_effect};
use liberty_value::Value;

use crate::commit::fixture::Lake;

/// What a client was told about one transaction it sent.
#[derive(Debug)]
pub(crate) struct Op {
    pub(crate) txn: String,
    /// `(document, revision)` an `ifRevisionID` named.
    pub(crate) if_revision: Option<(String, String)>,
    pub(crate) answer: Answer,
}

/// The answer, as the checker classes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Acked,
    /// Acknowledged, and its results say it changed nothing: every one is
    /// a delete of a missing document or a kept `createIfNotExists`.
    AckedNoop,
    /// 409 `transactionConflictError` (retries spent).
    Conflict,
    /// 409 `documentRevisionIDDoesNotMatchError`.
    RevisionMismatch,
    /// Refused by the state it met (a missing or existing document, an
    /// unpublished draft …): nothing written.
    Refused,
}

impl Op {
    /// Classes `result`; any other error (a store fault, an unknown
    /// outcome) fails the test: the history has no such answer.
    pub(crate) fn of(
        txn: String,
        if_revision: Option<(String, String)>,
        result: Result<CommitOutcome, CommitError>,
    ) -> Self {
        let answer = match result {
            Ok(CommitOutcome::Committed(receipt)) => {
                let changed = receipt.results().any(|result| match result.operation {
                    Operation::Delete => result.document.is_some(),
                    Operation::None => false,
                    Operation::Create | Operation::Update => true,
                });
                if changed {
                    Answer::Acked
                } else {
                    Answer::AckedNoop
                }
            }
            Err(CommitError::Conflict) => Answer::Conflict,
            Err(CommitError::Mutation(error)) => match error.kind {
                MutationErrorKind::RevisionMismatch(_) => Answer::RevisionMismatch,
                MutationErrorKind::NotFound | MutationErrorKind::AlreadyExists => Answer::Refused,
                other => panic!("{txn}: unexpected mutation error {other:?}"),
            },
            Err(CommitError::Action { kind, .. }) => match *kind {
                ActionErrorKind::NotFound { .. }
                | ActionErrorKind::AlreadyExists { .. }
                | ActionErrorKind::UnlistedDraft { .. } => Answer::Refused,
                other => panic!("{txn}: unexpected action error {other:?}"),
            },
            other => panic!("{txn}: unexpected answer {other:?}"),
        };
        Self {
            txn,
            if_revision,
            answer,
        }
    }
}

/// Runs every check against `ops`, the answers of every transaction sent
/// to `lake`'s dataset (setup included). Returns the number of logged
/// transactions.
pub(crate) async fn check(lake: &Lake, ops: &[Op]) -> usize {
    lake.sequenced().await;
    let log = whole_log(lake).await;
    let seqs: Vec<u64> = log.iter().map(|entry| entry.seq.get()).collect();
    assert_eq!(seqs, (1..=log.len() as u64).collect::<Vec<_>>(), "1. gap");
    assert_eq!(stamps(lake).await, Stamps::of(log.len()), "1. stamps");
    exactly_once(&log, ops);
    let replayed = replay(&log);
    assert_eq!(replayed.state, stored(lake).await, "4. replay differs");
    if_revision(&log, &replayed.replaced, ops);
    log.len()
}

/// What `txn_seq`, `txn_index` and `txn_pending` hold for the dataset,
/// counted in SQL.
#[derive(Debug, PartialEq, Eq, sqlx::FromRow)]
struct Stamps {
    seqs: i64,
    distinct_seqs: i64,
    distinct_txns: i64,
    max_seq: Option<i64>,
    committed: i64,
    pending: i64,
}

impl Stamps {
    /// A quiet dataset whose log has `n` entries.
    fn of(n: usize) -> Self {
        let n = i64::try_from(n).unwrap();
        Self {
            seqs: n,
            distinct_seqs: n,
            distinct_txns: n,
            max_seq: (n > 0).then_some(n),
            committed: n,
            pending: 0,
        }
    }
}

async fn stamps(lake: &Lake) -> Stamps {
    sqlx::query_as(
        "SELECT count(*) AS seqs, count(DISTINCT seq) AS distinct_seqs,
                count(DISTINCT txn_id) AS distinct_txns, max(seq) AS max_seq,
                (SELECT count(*) FROM txn_index WHERE dataset_id = $1) AS committed,
                (SELECT count(*) FROM txn_pending WHERE dataset_id = $1) AS pending
           FROM txn_seq WHERE dataset_id = $1",
    )
    .bind(lake.ds.id)
    .fetch_one(&lake.db)
    .await
    .unwrap()
}

/// Every sequenced transaction, in seq order.
async fn whole_log(lake: &Lake) -> Vec<LogEntry> {
    let mut log: Vec<LogEntry> = Vec::new();
    loop {
        let after = log.last().map_or(Seq::ORIGIN, |entry| entry.seq);
        let page = lake.store.log_since(&lake.ds, after, 500).await.unwrap();
        if page.is_empty() {
            return log;
        }
        log.extend(page);
    }
}

fn exactly_once(log: &[LogEntry], ops: &[Op]) {
    let mut logged: HashMap<String, usize> = HashMap::new();
    for entry in log {
        *logged.entry(entry.txn.to_string()).or_default() += 1;
    }
    let mut answered = HashSet::new();
    for op in ops {
        assert!(answered.insert(op.txn.as_str()), "{} sent twice", op.txn);
        let times = logged.get(&op.txn).copied().unwrap_or(0);
        let expected = usize::from(op.answer == Answer::Acked);
        assert_eq!(times, expected, "2. {} answered {:?}", op.txn, op.answer);
    }
    for txn in logged.keys() {
        assert!(answered.contains(txn.as_str()), "2. {txn} was never sent");
    }
}

/// The documents the log leaves, and every `(document, revision)` a
/// logged transaction replaced.
struct Replayed {
    state: BTreeMap<String, serde_json::Value>,
    replaced: HashSet<(String, String)>,
}

fn replay(log: &[LogEntry]) -> Replayed {
    let mut bodies: BTreeMap<String, Value> = BTreeMap::new();
    let mut replaced = HashSet::new();
    for entry in log {
        for doc in &entry.documents {
            let id = doc.id.to_string();
            let before = bodies.remove(&id).unwrap_or(Value::Null);
            let rev = before
                .get("_rev")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let previous = doc.previous_rev.as_ref().map(ToString::to_string);
            assert_eq!(previous, rev, "3. broken chain at {} ({id})", entry.txn);
            if let Some(rev) = rev {
                replaced.insert((id.clone(), rev));
            }
            let effects: Value = doc.effects.parse().unwrap();
            let apply = Patch::from_value(effects.get("apply").unwrap()).unwrap();
            let after = apply_effect(&before, &apply, &entry.txn.as_str().parse().unwrap())
                .unwrap_or_else(|error| panic!("4. {} on {id}: {error}", entry.txn));
            if !after.is_null() {
                bodies.insert(id, after);
            }
        }
    }
    let state = bodies
        .into_iter()
        .map(|(id, body)| (id, serde_json::from_str(&body.to_json_string()).unwrap()))
        .collect();
    Replayed { state, replaced }
}

/// The `documents` rows of the dataset, by id.
async fn stored(lake: &Lake) -> BTreeMap<String, serde_json::Value> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT id, body FROM documents WHERE dataset_id = $1")
            .bind(lake.ds.id)
            .fetch_all(&lake.db)
            .await
            .unwrap();
    rows.into_iter()
        .map(|(id, body)| (id, serde_json::from_str(&body).unwrap()))
        .collect()
}

fn if_revision(log: &[LogEntry], replaced: &HashSet<(String, String)>, ops: &[Op]) {
    let entries: HashMap<String, &LogEntry> = log
        .iter()
        .map(|entry| (entry.txn.to_string(), entry))
        .collect();
    for op in ops {
        let Some((id, named)) = &op.if_revision else {
            continue;
        };
        match op.answer {
            Answer::Acked => {
                let doc = entries[&op.txn]
                    .documents
                    .iter()
                    .find(|doc| doc.id.to_string() == *id)
                    .unwrap_or_else(|| panic!("5. {} did not write {id}", op.txn));
                let previous = doc.previous_rev.as_ref().map(ToString::to_string);
                assert_eq!(previous.as_ref(), Some(named), "5. {} on {id}", op.txn);
            }
            Answer::RevisionMismatch => assert!(
                replaced.contains(&(id.clone(), named.clone())),
                "5. {} refused {id}@{named}, which no transaction replaced",
                op.txn
            ),
            Answer::AckedNoop | Answer::Conflict | Answer::Refused => {}
        }
    }
}
