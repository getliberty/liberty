-- Documents as a sequenced transaction left them (`log::document_after`),
-- in one statement, so one snapshot.
--
-- When a periodic snapshot exists at or above $3 (`history_snapshots`,
-- migration 0073), `snap` is materialised once per id (O(log S) forward PK probe):
-- part 0 returns that nearest snapshot, and part 1 reads ONLY `[$3, snap.seq]`
-- from `txn_docs` joined directly to `txn_log` via `txn_docs_doc_seq`'s
-- covering `committed_at` (no `txn_index` lookup, no `documents` or
-- `txn_pending` scan, and 0 rows on an exact hit `snap.seq = $3`). Otherwise
-- part 0 (`seq = 0`) is the current row (`public.documents`) and part 2 is
-- every sequenced write from $3 on plus pending transactions.
--
-- The transaction itself is a row too (the walk checks that it wrote the
-- document), with an empty text: it is not reverted, so its effects stay
-- unread.
--
-- $1 dataset id, $2 document ids in request order, $3 the transaction's seq.
-- Discover pending keys once per batch. Only a walk without a snapshot
-- demands this CTE. Keep just the matching metadata here. Fetch effects
-- below, after checking the individual ID and its snapshot.
WITH pending AS MATERIALIZED (
    SELECT p.hint_lsn, i.txn_id, i.committed_at, i.doc_ids
      FROM public.txn_pending p JOIN public.txn_index i USING (dataset_id, txn_id)
     WHERE p.dataset_id = $1 AND i.doc_ids && $2::text[]
)
SELECT u.part AS "part!", u.seq AS "seq!", u.txn_id AS "txn_id!", u.text AS "text!",
       requested.ord AS "ord!"
  FROM unnest($2::text[]) WITH ORDINALITY AS requested(id, ord)
 CROSS JOIN LATERAL (
        WITH snap AS MATERIALIZED (
          SELECT s.seq, s.txn_id, s.body
            FROM public.history_snapshots s
           WHERE s.dataset_id = $1 AND s.doc_id = requested.id AND s.seq >= $3
           ORDER BY s.seq ASC
           LIMIT 1
        )
        SELECT 0 AS part, 0 AS pending, s.seq, NULL::pg_lsn AS lsn,
               s.txn_id, s.body AS text
          FROM snap s
        UNION ALL
        SELECT 1, 0, w.seq, NULL::pg_lsn, w.txn_id,
               CASE WHEN w.seq > $3 THEN (l.effects::json -> requested.id -> 'revert')::text ELSE '' END
          FROM snap s
          JOIN public.txn_docs w
            ON w.dataset_id = $1 AND w.base_id = liberty_sql.base_id(requested.id)
           AND w.doc_id = requested.id AND w.seq >= $3 AND w.seq <= s.seq
          JOIN public.txn_log l
            ON l.dataset_id = $1 AND l.txn_id = w.txn_id AND l.committed_at = w.committed_at
         WHERE s.seq > $3
        UNION ALL
        SELECT 0, 0, 0::bigint, NULL::pg_lsn, d.rev, d.body
          FROM public.documents d
         WHERE d.dataset_id = $1 AND d.id = requested.id
           AND NOT EXISTS (SELECT 1 FROM snap)
        UNION ALL
        SELECT 2, later.pending, later.seq, later.lsn, later.txn_id,
               CASE WHEN later.pending = 1 OR later.seq > $3 THEN (l.effects::json -> requested.id -> 'revert')::text ELSE '' END
          FROM (SELECT 0 AS pending, w.seq, NULL::pg_lsn AS lsn, w.txn_id, w.committed_at
                  FROM public.txn_docs w
                 WHERE w.dataset_id = $1 AND w.base_id = liberty_sql.base_id(requested.id)
                   AND w.doc_id = requested.id AND w.seq >= $3
                   AND NOT EXISTS (SELECT 1 FROM snap)
                UNION ALL
                SELECT 1, 0, p.hint_lsn, p.txn_id, p.committed_at
                  FROM pending p
                 WHERE requested.id = ANY (p.doc_ids)
                   AND NOT EXISTS (SELECT 1 FROM snap)) later
          JOIN public.txn_log l
            ON l.dataset_id = $1 AND l.txn_id = later.txn_id AND l.committed_at = later.committed_at
         WHERE NOT EXISTS (SELECT 1 FROM snap)
) u
 ORDER BY requested.ord, u.part, u.pending, u.seq, u.lsn, u.txn_id
