//! The parity check (G8's offline checker, WPD B5): after a run, drain the
//! queue, then per dataset
//! - seqs are dense from 1 (no gap),
//! - every acknowledged transaction is in `txn_seq`,
//! - no 409 `documentRevisionIDDoesNotMatch` went to a committed transaction,
//! - replaying `txn_log` in seq order from the generated seed (applying
//!   each document's mendoza `apply` effect) gives exactly the stored body
//!   bytes and `rev` of every touched document, and every `prev_revs` entry
//!   is the document's revision at that point (chains intact),
//! - under L-text-shadow, every touched document's `idx` equals the shadow
//!   projection of its replayed body (`layout::shadow`, compared as jsonb).
//!
//! A run whose check fails has no valid numbers.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow};
use liberty_value::Value;
use sqlx::PgPool;

use crate::layout::{self, Layout};
use crate::setup::docgen::{SEED_TXN, seed_doc, seed_index};

/// What the check found; [`Parity::passed`] decides.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Parity {
    pub(crate) transactions: u64,
    pub(crate) documents: u64,
    pub(crate) pending_left: i64,
    pub(crate) seq_gaps: i64,
    pub(crate) acked_missing: i64,
    pub(crate) wrong_409: i64,
    pub(crate) broken_chains: u64,
    pub(crate) replay_mismatches: u64,
    pub(crate) shadow_mismatches: i64,
}

impl Parity {
    /// Whether every G8 invariant held.
    pub(crate) fn passed(&self) -> bool {
        self.pending_left == 0
            && self.seq_gaps == 0
            && self.acked_missing == 0
            && self.wrong_409 == 0
            && self.broken_chains == 0
            && self.replay_mismatches == 0
            && self.shadow_mismatches == 0
    }

    /// The report line.
    pub(crate) fn line(&self) -> String {
        format!(
            "parity {}: {} transactions replayed over {} documents; pending left {}, seq gaps {}, acked missing {}, wrong 409s {}, broken chains {}, replay mismatches {}, shadow mismatches {}",
            if self.passed() { "PASS" } else { "FAIL" },
            self.transactions,
            self.documents,
            self.pending_left,
            self.seq_gaps,
            self.acked_missing,
            self.wrong_409,
            self.broken_chains,
            self.replay_mismatches,
            self.shadow_mismatches
        )
    }
}

/// What the clients were told, for the acknowledgement checks.
#[derive(Debug, Default, Clone)]
pub(crate) struct Answers {
    /// Transactions answered "committed" or "already exists".
    pub(crate) committed: Vec<String>,
    /// Transactions answered `documentRevisionIDDoesNotMatch`.
    pub(crate) mismatched: Vec<String>,
}

/// Checks every dataset in `datasets`.
pub(crate) async fn check(pool: &PgPool, datasets: &[i32], answers: &Answers) -> Result<Parity> {
    let mut out = Parity::default();
    let layout: String = sqlx::query_scalar("SELECT current_setting('liberty_write.layout')")
        .fetch_one(pool)
        .await
        .context("the database's layout (install_layout sets it)")?;
    let shadow = layout == Layout::LTextShadow.sql_name();
    for &ds in datasets {
        drain(pool, ds).await?;
        let (pending, count, lo, hi): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM txn_pending WHERE dataset_id = $1),
                    count(*), coalesce(min(seq), 1), coalesce(max(seq), 0)
               FROM txn_seq WHERE dataset_id = $1",
        )
        .bind(ds)
        .fetch_one(pool)
        .await?;
        out.pending_left += pending;
        out.seq_gaps += (hi - lo + 1 - count) + (lo - 1);
        let (missing, wrong): (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM unnest($2::text[]) a(t)
                      WHERE NOT EXISTS (SELECT 1 FROM txn_seq s WHERE s.dataset_id = $1 AND s.txn_id = a.t)
                        AND EXISTS (SELECT 1 FROM txn_index i WHERE i.dataset_id = $1 AND i.txn_id = a.t)),
                    (SELECT count(*) FROM unnest($3::text[]) m(t)
                      WHERE EXISTS (SELECT 1 FROM txn_index i WHERE i.dataset_id = $1 AND i.txn_id = m.t))",
        )
        .bind(ds)
        .bind(&answers.committed)
        .bind(&answers.mismatched)
        .fetch_one(pool)
        .await?;
        out.acked_missing += missing;
        out.wrong_409 += wrong;
        replay(pool, ds, shadow, &mut out).await?;
    }
    // Acknowledged but not even in `txn_index` (of any dataset): lost.
    let lost: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM unnest($1::text[]) a(t)
          WHERE NOT EXISTS (SELECT 1 FROM txn_index i WHERE i.txn_id = a.t)",
    )
    .bind(&answers.committed)
    .fetch_one(pool)
    .await?;
    out.acked_missing += lost;
    Ok(out)
}

/// Runs the sequencer until the queue of `ds` is empty (D*; a no-op for A).
async fn drain(pool: &PgPool, ds: i32) -> Result<()> {
    loop {
        let stamped: i64 =
            sqlx::query_scalar("SELECT stamped FROM liberty_write.sequence($1, 5000)")
                .bind(ds)
                .fetch_one(pool)
                .await
                .context("draining the queue before the check")?;
        if stamped == 0 {
            return Ok(());
        }
    }
}

type LogRow = (String, Vec<String>, Vec<String>, String);

async fn replay(pool: &PgPool, ds: i32, shadow: bool, out: &mut Parity) -> Result<()> {
    let rows: Vec<LogRow> = sqlx::query_as(
        "SELECT s.txn_id, i.doc_ids, i.prev_revs, l.effects::text
           FROM txn_seq s
           JOIN txn_index i USING (dataset_id, txn_id)
           JOIN txn_log l ON (l.dataset_id, l.txn_id, l.committed_at) = (i.dataset_id, i.txn_id, i.committed_at)
          WHERE s.dataset_id = $1 AND s.txn_id <> $2
          ORDER BY s.seq",
    )
    .bind(ds)
    .bind(SEED_TXN)
    .fetch_all(pool)
    .await?;
    let mut state: HashMap<String, (String, Value)> = HashMap::new();
    for (txn, doc_ids, prev_revs, effects) in rows {
        out.transactions += 1;
        let effects =
            Value::from_slice(effects.as_bytes()).with_context(|| format!("effects of {txn}"))?;
        for (doc, prev) in doc_ids.iter().zip(&prev_revs) {
            if !state.contains_key(doc) {
                let n = seed_index(doc).ok_or_else(|| anyhow!("{doc} is not a seed document"))?;
                state.insert(doc.clone(), (SEED_TXN.to_owned(), seed_doc(n)?));
            }
            let entry = state
                .get_mut(doc)
                .ok_or_else(|| anyhow!("{doc} vanished from the replay state"))?;
            if entry.0 != *prev {
                out.broken_chains += 1;
            }
            let apply = effects
                .get(doc)
                .and_then(|e| e.get("apply"))
                .ok_or_else(|| anyhow!("{txn} has no effect for {doc}"))?;
            let patch = liberty_mendoza::Patch::from_value(apply)
                .with_context(|| format!("effect of {txn} on {doc}"))?;
            entry.1 = liberty_mendoza::apply_patch(&entry.1, &patch)
                .with_context(|| format!("applying {txn} to {doc}"))?;
            entry.0.clone_from(&txn);
        }
    }
    let ids: Vec<String> = state.keys().cloned().collect();
    let stored: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT id, rev, body::text FROM documents WHERE dataset_id = $1 AND id = ANY($2)",
    )
    .bind(ds)
    .bind(&ids)
    .fetch_all(pool)
    .await?;
    out.documents += u64::try_from(ids.len())?;
    let found = stored.len();
    for (id, rev, body) in stored {
        let matches = state
            .get(&id)
            .is_some_and(|(r, v)| *r == rev && v.to_json_string() == body);
        if !matches {
            out.replay_mismatches += 1;
        }
    }
    out.replay_mismatches += u64::try_from(ids.len() - found)?;
    if shadow {
        let expected: Vec<String> = ids
            .iter()
            .map(|id| {
                state
                    .get(id)
                    .map(|(_, body)| layout::shadow(body).to_json_string())
            })
            .collect::<Option<_>>()
            .ok_or_else(|| anyhow!("a replayed document vanished"))?;
        let wrong: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM unnest($2::text[], $3::text[]) AS u(id, shadow)
               LEFT JOIN documents d ON d.dataset_id = $1 AND d.id = u.id
              WHERE d.idx IS DISTINCT FROM u.shadow::jsonb",
        )
        .bind(ds)
        .bind(&ids)
        .bind(&expected)
        .fetch_one(pool)
        .await?;
        out.shadow_mismatches += wrong;
    }
    Ok(())
}
