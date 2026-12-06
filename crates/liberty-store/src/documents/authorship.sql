-- Single-snapshot authorship check for `Store::is_draft_exclusively_authored_by`.
-- Captures the live `documents.rev` and walks `txn_id -> prev_rev` across both
-- sequenced (`txn_docs`) and unsequenced (`txn_pending` -> `txn_index` -> `txn_log`)
-- rows back to the current incarnation's creation (`prev_rev = ''`).
WITH RECURSIVE
live AS (
  SELECT doc.rev
    FROM public.documents doc
   WHERE doc.dataset_id = $1 AND doc.id = $2
),
revisions AS MATERIALIZED (
  SELECT d.txn_id, d.author, d.prev_rev
    FROM public.txn_docs d
   WHERE d.dataset_id = $1
     AND d.base_id = liberty_sql.base_id($2)
     AND d.doc_id = $2
  UNION ALL
  SELECT p.txn_id,
         l.author,
         i.prev_revs[array_position(i.doc_ids, $2)] AS prev_rev
    FROM public.txn_pending p
    JOIN public.txn_index i
      ON i.dataset_id = p.dataset_id AND i.txn_id = p.txn_id
    JOIN public.txn_log l
      ON l.dataset_id = i.dataset_id
     AND l.txn_id = i.txn_id
     AND l.committed_at = i.committed_at
   WHERE p.dataset_id = $1
     AND $2 = ANY(i.doc_ids)
     AND NOT EXISTS (
       SELECT 1 FROM public.txn_docs d
        WHERE d.dataset_id = $1
          AND d.base_id = liberty_sql.base_id($2)
          AND d.doc_id = $2
          AND d.txn_id = p.txn_id
     )
),
chain(txn_id, author, prev_rev, depth) AS (
  SELECT r.txn_id, r.author, r.prev_rev, 1
    FROM live
    JOIN revisions r ON r.txn_id = live.rev
  UNION ALL
  SELECT r.txn_id, r.author, r.prev_rev, c.depth + 1
    FROM chain c
    JOIN revisions r ON r.txn_id = c.prev_rev
   WHERE c.prev_rev <> ''
     AND c.author IS NOT DISTINCT FROM $3
     AND c.depth < 10000
)
SELECT
  (SELECT rev FROM live) AS "rev?",
  count(*) AS "total!",
  COALESCE(bool_and(author IS NOT DISTINCT FROM $3), false) AS "all_match!",
  COALESCE(bool_or(prev_rev = ''), false) AS "has_creation!"
FROM chain
