//! Atomic SQL writes of one history retention pass (human review: retention
//! deletes and boundary inserts): removes pruned log rows via exact primary-key
//! joins and obsolete snapshots, bulk-inserts surviving `createSquashed`
//! boundary rows in three set-based statements (firing `txn_seq_docs` ->
//! `liberty_write.assert_logged`), and advances `public.history_retention`.

use liberty_core::DocumentId;
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;

use super::batch::{RawTxn, SquashedBoundary};
use crate::error::StoreError;
use crate::log::invalid;

/// Atomically replaces `to_delete` with `boundaries` and advances
/// `public.history_retention` for dataset `ds` inside `tx`.
pub(super) async fn apply_prune(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    cutoff_seq: i64,
    pruned_before: OffsetDateTime,
    to_delete: &[RawTxn],
    boundaries: &[SquashedBoundary],
) -> Result<(), StoreError> {
    delete_pruned_rows(tx, ds, cutoff_seq, to_delete).await?;
    insert_boundaries(tx, ds, boundaries).await?;
    advance_watermark(tx, ds, cutoff_seq, pruned_before).await
}

/// Deletes `to_delete` rows from `txn_docs` (exact `(dataset_id, base_id, seq,
/// doc_id)` PK probe), `txn_seq`, `txn_index`, `txn_log`, and obsolete
/// `history_snapshots`.
async fn delete_pruned_rows(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    cutoff_seq: i64,
    to_delete: &[RawTxn],
) -> Result<(), StoreError> {
    let pk = DocPkKeys::from_slice(to_delete)?;
    let seqs: Vec<i64> = to_delete.iter().map(|r| r.seq).collect();
    let txn_ids: Vec<String> = to_delete.iter().map(|r| r.txn_id.clone()).collect();
    let times: Vec<OffsetDateTime> = to_delete.iter().map(|r| r.committed_at).collect();

    if !pk.ids.is_empty() {
        sqlx::query!(
            "DELETE FROM public.txn_docs d
              USING unnest($2::text[], $3::bigint[], $4::text[]) AS k(base_id, seq, doc_id)
              WHERE d.dataset_id = $1
                AND d.base_id = k.base_id
                AND d.seq = k.seq
                AND d.doc_id = k.doc_id",
            ds,
            &pk.bases,
            &pk.seqs,
            &pk.ids
        )
        .execute(&mut **tx)
        .await?;
    }
    sqlx::query!(
        "DELETE FROM public.txn_seq WHERE dataset_id = $1 AND seq = ANY($2)",
        ds,
        &seqs
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM public.txn_index WHERE dataset_id = $1 AND txn_id = ANY($2)",
        ds,
        &txn_ids
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM public.txn_log l
          USING unnest($2::text[], $3::timestamptz[]) AS d(txn_id, committed_at)
          WHERE l.dataset_id = $1 AND l.txn_id = d.txn_id AND l.committed_at = d.committed_at",
        ds,
        &txn_ids,
        &times
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "DELETE FROM public.history_snapshots WHERE dataset_id = $1 AND seq <= $2",
        ds,
        cutoff_seq
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Exact `(base_id, seq, doc_id)` primary-key columns of `public.txn_docs`,
/// extracted via the workspace's canonical [`DocumentId::base`].
struct DocPkKeys {
    bases: Vec<String>,
    seqs: Vec<i64>,
    ids: Vec<String>,
}

impl DocPkKeys {
    fn from_slice(to_delete: &[RawTxn]) -> Result<Self, StoreError> {
        let total: usize = to_delete.iter().map(|r| r.doc_ids.len()).sum();
        let mut bases = Vec::with_capacity(total);
        let mut seqs = Vec::with_capacity(total);
        let mut ids = Vec::with_capacity(total);
        for row in to_delete {
            for raw_id in &row.doc_ids {
                let parsed: DocumentId = raw_id
                    .parse()
                    .map_err(|e| invalid("txn_index.doc_ids", raw_id, e))?;
                bases.push(parsed.base().to_owned());
                seqs.push(row.seq);
                ids.push(raw_id.clone());
            }
        }
        Ok(Self { bases, seqs, ids })
    }
}

struct BoundaryColumns {
    seqs: Vec<i64>,
    txns: Vec<String>,
    times: Vec<OffsetDateTime>,
    doc_ids_json: Vec<String>,
    prev_revs_json: Vec<String>,
    mutations: Vec<String>,
    effects: Vec<String>,
}

impl BoundaryColumns {
    fn from_slice(boundaries: &[SquashedBoundary]) -> Result<Self, StoreError> {
        let len = boundaries.len();
        let mut cols = Self {
            seqs: Vec::with_capacity(len),
            txns: Vec::with_capacity(len),
            times: Vec::with_capacity(len),
            doc_ids_json: Vec::with_capacity(len),
            prev_revs_json: Vec::with_capacity(len),
            mutations: Vec::with_capacity(len),
            effects: Vec::with_capacity(len),
        };
        for b in boundaries {
            cols.seqs.push(b.seq);
            cols.txns.push(b.txn_id.clone());
            cols.times.push(b.committed_at);
            cols.doc_ids_json.push(
                serde_json::to_string(&b.doc_ids)
                    .map_err(|e| invalid("txn_index.doc_ids", &b.txn_id, e))?,
            );
            cols.prev_revs_json.push(
                serde_json::to_string(&b.prev_revs)
                    .map_err(|e| invalid("txn_index.prev_revs", &b.txn_id, e))?,
            );
            cols.mutations.push(b.mutations.clone());
            cols.effects.push(b.effects.clone());
        }
        Ok(cols)
    }
}

/// Bulk-inserts surviving `createSquashed` boundaries in three statements:
/// `txn_index`, `txn_log`, then `txn_seq` (whose trigger runs
/// `liberty_write.assert_logged` and populates `public.txn_docs`).
async fn insert_boundaries(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    boundaries: &[SquashedBoundary],
) -> Result<(), StoreError> {
    if boundaries.is_empty() {
        return Ok(());
    }
    let cols = BoundaryColumns::from_slice(boundaries)?;
    sqlx::query!(
        "INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
         SELECT $1, u.txn_id, u.committed_at, '0/0'::pg_lsn,
                ARRAY(SELECT jsonb_array_elements_text(u.doc_ids::jsonb)),
                ARRAY(SELECT jsonb_array_elements_text(u.prev_revs::jsonb))
           FROM unnest($2::text[], $3::timestamptz[], $4::text[], $5::text[])
             AS u(txn_id, committed_at, doc_ids, prev_revs)",
        ds,
        &cols.txns,
        &cols.times,
        &cols.doc_ids_json,
        &cols.prev_revs_json
    )
    .execute(&mut **tx)
    .await?;
    sqlx::query!(
        "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT $1, u.txn_id, u.committed_at, NULL, u.mutations::json, u.effects::json
           FROM unnest($2::text[], $3::timestamptz[], $4::text[], $5::text[])
             AS u(txn_id, committed_at, mutations, effects)",
        ds,
        &cols.txns,
        &cols.times,
        &cols.mutations,
        &cols.effects
    )
    .execute(&mut **tx)
    .await?;
    // Inserting into `txn_seq` fires `txn_seq_docs`, which runs
    // `liberty_write.assert_logged` and populates `public.txn_docs`.
    sqlx::query!(
        "INSERT INTO public.txn_seq (dataset_id, seq, txn_id)
         SELECT $1, s, t FROM unnest($2::bigint[], $3::text[]) AS u(s, t)",
        ds,
        &cols.seqs,
        &cols.txns
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn advance_watermark(
    tx: &mut Transaction<'_, Postgres>,
    ds: i32,
    cutoff_seq: i64,
    pruned_before: OffsetDateTime,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO public.history_retention (dataset_id, pruned_through_seq, pruned_before)
         VALUES ($1, $2, $3)
         ON CONFLICT (dataset_id) DO UPDATE
           SET pruned_through_seq = GREATEST(public.history_retention.pruned_through_seq, EXCLUDED.pruned_through_seq),
               pruned_before = coalesce(
                 GREATEST(public.history_retention.pruned_before, EXCLUDED.pruned_before),
                 EXCLUDED.pruned_before
               )",
        ds,
        cutoff_seq,
        pruned_before
    )
    .execute(&mut **tx)
    .await?;
    Ok(())
}
