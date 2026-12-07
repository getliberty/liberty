-- Durable sequenced writes of document $3 (published base $2) in dataset $1
-- strictly after its latest snapshot `seq` ($4), oldest first, with each
-- write's `apply` patch (`txn_docs_doc_seq` index scan + PK join to
-- `txn_log`), bounded to $5 rows per document per pass.
WITH page AS MATERIALIZED (
  SELECT d.seq, d.txn_id, d.prev_rev, d.committed_at
    FROM public.txn_docs d
   WHERE d.dataset_id = $1
     AND d.base_id = $2
     AND d.doc_id = $3
     AND d.seq > $4
   ORDER BY d.seq ASC
   LIMIT $5
)
SELECT p.seq AS "seq!", p.txn_id AS "txn_id!", p.prev_rev AS "prev_rev!",
       (l.effects::json -> $3::text -> 'apply')::text AS "apply!"
  FROM page p
  JOIN public.txn_log l
    ON l.dataset_id = $1
   AND l.txn_id = p.txn_id
   AND l.committed_at = p.committed_at
 WHERE p.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
 ORDER BY p.seq ASC
