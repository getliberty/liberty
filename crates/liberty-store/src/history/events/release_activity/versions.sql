-- Bounded batch of version document create/delete writes for one release
-- (`versions.<r>.` .. `versions.<r>/`) strictly before keyset cursor ($4, $5),
-- newest first (`history::events::release_activity`).
-- Uses `txn_docs_doc_time (dataset_id, doc_id, ...)` range scan on the release
-- prefix and joins `txn_log` for the mendoza `apply` (create) or `revert`
-- (delete) patch to extract `_type` and enforce body-dependent read grants.
SELECT d.seq AS "seq!", d.txn_id AS "txn_id!", d.committed_at AS "committed_at!",
       l.author, d.doc_id AS "doc_id!", d.prev_rev AS "prev_rev!",
       CASE
         WHEN d.prev_rev = '' THEN (l.effects::json -> d.doc_id -> 'apply')::text
         ELSE (l.effects::json -> d.doc_id -> 'revert')::text
       END AS effect_patch
  FROM public.txn_docs d
  JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = d.txn_id AND l.committed_at = d.committed_at
 WHERE d.dataset_id = $1
   AND d.doc_id >= $2
   AND d.doc_id < $3
   AND (d.seq < $4 OR (d.seq = $4 AND d.doc_id < $5))
   AND d.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
   AND (
     d.prev_rev = ''
     OR (
       (l.effects::json -> d.doc_id -> 'apply' ->> 0) = '0'
       AND json_typeof(l.effects::json -> d.doc_id -> 'apply' -> 1) = 'null'
     )
   )
 ORDER BY d.seq DESC, d.doc_id DESC
 LIMIT $6
