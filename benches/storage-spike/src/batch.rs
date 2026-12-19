//! Group commit: ONE writer task per dataset owns the `seq` row and commits whatever
//! transactions queued up while the previous batch was flushing, in one Postgres transaction
//! (one WAL flush). Each Liberty transaction still gets its own gap-free `seq`, its own log
//! row and its own `_rev` check; a failed `_rev` check rejects only that transaction.
//! One notify per batch (Postgres de-duplicates identical notifications in a transaction);
//! none when nothing committed.
//!
//! Spike-only simplifications the real store must handle: a statement error fails the whole
//! batch (retry the items one by one to isolate the bad one); a lost connection after commit
//! leaves the outcome unknown (clients need an idempotent transaction id to re-check); a hot
//! document deferred batch after batch could starve; exactly one writer per dataset must be
//! guaranteed cluster-wide (lease / advisory lock).

use std::collections::{HashSet, VecDeque};
use std::time::Instant;

use anyhow::{Context as _, Result, anyhow};
use sqlx::PgPool;
use tokio::sync::{mpsc, oneshot};

use crate::generate::{DATASET, PROJECT};
use crate::mutations::Prepared;

const MAX_BATCH: usize = 256;

const COMMIT_BATCH: &str = "WITH input AS (
    SELECT * FROM unnest($3::text[], $4::text[], $5::text[], $6::text[], $7::text[], $8::text[], $9::text[])
        WITH ORDINALITY AS i(id, old_rev, new_rev, type, doc, mutations, effects, ord)
), locked AS (
    SELECT i.* FROM input i
    JOIN documents d ON d.project = $1 AND d.dataset = $2 AND d.id = i.id AND d.rev = i.old_rev
    FOR UPDATE OF d
), ok AS (
    SELECT locked.*, row_number() OVER (ORDER BY ord) AS k FROM locked
), s AS (
    UPDATE dataset_seq SET seq = seq + (SELECT count(*) FROM ok)
    WHERE project = $1 AND dataset = $2 RETURNING seq - (SELECT count(*) FROM ok) AS base
), d AS (
    INSERT INTO documents (project, dataset, id, type, rev, seq, updated_at, doc)
    SELECT $1, $2, ok.id, ok.type, ok.new_rev, s.base + ok.k, now(), ok.doc::jsonb FROM ok, s
    ON CONFLICT (project, dataset, id) DO UPDATE
      SET rev = excluded.rev, seq = excluded.seq, updated_at = excluded.updated_at, doc = excluded.doc
    RETURNING 1
), t AS (
    INSERT INTO transactions (project, dataset, seq, committed_at, mutations, effects)
    SELECT $1, $2, s.base + ok.k, now(), ok.mutations::jsonb, ok.effects::jsonb FROM ok, s RETURNING 1
)
SELECT ok.ord, s.base + ok.k FROM ok, s
CROSS JOIN (SELECT pg_notify('liberty_spike', '') WHERE EXISTS (SELECT 1 FROM ok)) n";

/// A transaction's commit outcome: its `seq` and the batch's send time, `None` on a `_rev`
/// conflict, or the batch's error.
type Outcome = std::result::Result<Option<(i64, Instant)>, String>;
type Reply = oneshot::Sender<Outcome>;

/// Handle to the dataset writer; cloning it is cheap. The task ends when all handles drop.
#[derive(Clone)]
pub(crate) struct Writer {
    tx: mpsc::UnboundedSender<(Prepared, Reply)>,
}

impl Writer {
    pub(crate) fn spawn(pool: &PgPool) -> Writer {
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(writer_loop(pool.clone(), rx));
        Writer { tx }
    }

    /// Queues `p` and waits for its commit. `Ok(None)` = `_rev` conflict.
    pub(crate) async fn commit(&self, p: Prepared) -> Result<Option<(i64, Instant)>> {
        let (reply, rx) = oneshot::channel();
        self.tx.send((p, reply)).context("writer gone")?;
        rx.await?.map_err(|e| anyhow!(e))
    }
}

async fn writer_loop(pool: PgPool, mut rx: mpsc::UnboundedReceiver<(Prepared, Reply)>) {
    let mut carry: VecDeque<(Prepared, Reply)> = VecDeque::new();
    loop {
        if carry.is_empty() {
            match rx.recv().await {
                Some(item) => carry.push_back(item),
                None => return,
            }
        }
        while carry.len() < MAX_BATCH * 2 {
            match rx.try_recv() {
                Ok(item) => carry.push_back(item),
                Err(_) => break,
            }
        }
        // One write per document per batch; later writes to the same id wait for the next one.
        let (mut batch, mut seen, mut rest) = (Vec::new(), HashSet::new(), VecDeque::new());
        while let Some(item) = carry.pop_front() {
            if batch.len() < MAX_BATCH && seen.insert(item.0.id.clone()) {
                batch.push(item);
            } else {
                rest.push_back(item);
            }
        }
        carry = rest;
        let (items, replies): (Vec<Prepared>, Vec<Reply>) = batch.into_iter().unzip();
        let sent = Instant::now();
        match commit_batch(&pool, items).await {
            Ok(seqs) => {
                for (i, reply) in replies.into_iter().enumerate() {
                    answer(reply, Ok(seqs.get(i).copied().flatten().map(|s| (s, sent))));
                }
            }
            Err(e) => {
                for reply in replies {
                    answer(reply, Err(e.to_string()));
                }
            }
        }
    }
}

/// Commits the batch; returns per input position the assigned `seq` (`None` = `_rev` conflict).
/// Hands `outcome` to the transaction's caller. A closed channel means the caller dropped its
/// `commit` future: the batch stands either way, and nobody is left to tell.
fn answer(reply: Reply, outcome: Outcome) {
    if let Err(undelivered) = reply.send(outcome) {
        drop(undelivered);
    }
}

async fn commit_batch(pool: &PgPool, items: Vec<Prepared>) -> Result<Vec<Option<i64>>> {
    let n = items.len();
    let mut cols: [Vec<String>; 7] = Default::default();
    for p in items {
        for (col, v) in cols.iter_mut().zip([
            p.id,
            p.old_rev,
            p.new_rev,
            p.ty,
            p.doc,
            p.mutations,
            p.effects,
        ]) {
            col.push(v);
        }
    }
    let [id, old_rev, new_rev, ty, doc, mutations, effects] = cols;
    let rows: Vec<(i64, i64)> = sqlx::query_as(COMMIT_BATCH)
        .bind(PROJECT)
        .bind(DATASET)
        .bind(id)
        .bind(old_rev)
        .bind(new_rev)
        .bind(ty)
        .bind(doc)
        .bind(mutations)
        .bind(effects)
        .fetch_all(pool)
        .await?;
    let mut out = vec![None; n];
    for (ord, seq) in rows {
        if let Some(slot) = usize::try_from(ord - 1).ok().and_then(|i| out.get_mut(i)) {
            *slot = Some(seq);
        }
    }
    Ok(out)
}
