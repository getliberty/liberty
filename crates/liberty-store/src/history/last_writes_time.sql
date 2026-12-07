-- For each id $2 of dataset $1, the newest sequenced transaction committed
-- at or before $3 (inclusive) that wrote it (`history::documents_at` for
-- `HistoryPoint::Time`, HB3); ids not written by then, or timestamps at or
-- before the dataset's retention watermark (`history_retention.pruned_before`),
-- are absent. One O(log n) index-only probe per id on `txn_docs_doc_time`
-- (migration 0072), zero heap fetches and zero filtered rows in both custom
-- and generic plans.
SELECT q.id AS "id!", w.seq AS "seq!", w.txn_id AS "txn_id!"
  FROM unnest($2::text[]) WITH ORDINALITY AS q(id, ord)
 CROSS JOIN LATERAL (
       SELECT d.seq, d.txn_id
         FROM public.txn_docs d
        WHERE d.dataset_id = $1 AND d.doc_id = q.id AND d.committed_at <= $3
          AND d.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
        ORDER BY d.committed_at DESC, d.seq DESC
        LIMIT 1) w
 WHERE NOT EXISTS (
       SELECT 1
         FROM public.history_retention r
        WHERE r.dataset_id = $1
          AND r.pruned_before IS NOT NULL
          AND $3 <= r.pruned_before)
 ORDER BY q.ord
