-- Per-member checkpoint of one document family (dataset $1, base_id $2) right
-- before log position $3 (`seq < $3`), for bounded events paging (EB1).
--
-- A loose index scan over `txn_docs_doc_seq` (migration 0072) finds the k
-- distinct `doc_id`s of the family in O(k log W) index-only probes instead of
-- scanning all W writes. Per member, one index-only probe reads the earliest
-- write at `seq >= $3` (its `prev_rev` is the exact state right before $3), or
-- when none exists, the latest write at `seq < $3` and whether its `txn_log`
-- effect deletes it. Total: O(k log W) index probes + at most k `txn_log` PK
-- lookups.
WITH RECURSIVE members(doc_id) AS (
  (SELECT d.doc_id
     FROM public.txn_docs d
    WHERE d.dataset_id = $1 AND d.base_id = $2 AND d.seq < $3
    ORDER BY d.doc_id ASC
    LIMIT 1)
  UNION ALL
  SELECT (SELECT d.doc_id
            FROM public.txn_docs d
           WHERE d.dataset_id = $1 AND d.base_id = $2 AND d.doc_id > m.doc_id AND d.seq < $3
           ORDER BY d.doc_id ASC
           LIMIT 1)
    FROM members m
   WHERE m.doc_id IS NOT NULL
)
SELECT m.doc_id AS "doc_id!",
       after_w.prev_rev AS "next_prev?",
       before_w.txn_id AS "last_txn?",
       CASE WHEN after_w.prev_rev IS NULL AND before_w.txn_id IS NOT NULL THEN
         (SELECT (l.effects::json -> m.doc_id -> 'apply' ->> 0) = '0'
                 AND json_typeof(l.effects::json -> m.doc_id -> 'apply' -> 1) = 'null'
            FROM public.txn_log l
           WHERE l.dataset_id = $1
             AND l.txn_id = before_w.txn_id
             AND l.committed_at = before_w.committed_at)
       END AS last_deletes
  FROM members m
  LEFT JOIN LATERAL (
       SELECT d.prev_rev
         FROM public.txn_docs d
        WHERE d.dataset_id = $1 AND d.base_id = $2 AND d.doc_id = m.doc_id
          AND d.seq >= $3
        ORDER BY d.seq ASC
        LIMIT 1) after_w ON true
  LEFT JOIN LATERAL (
       SELECT d.txn_id, d.committed_at
         FROM public.txn_docs d
        WHERE d.dataset_id = $1 AND d.base_id = $2 AND d.doc_id = m.doc_id
          AND d.seq < $3
        ORDER BY d.seq DESC
        LIMIT 1) before_w ON after_w.prev_rev IS NULL
 WHERE m.doc_id IS NOT NULL
 ORDER BY m.doc_id ASC
