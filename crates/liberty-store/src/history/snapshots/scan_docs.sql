-- Next bounded batch of durable sequenced transactions for dataset $1 after
-- `snapshot_scanned_seq` ($2), returning their `seq` and `doc_ids` so
-- snapshot maintenance visits only recently touched documents in O(batch).
WITH page AS MATERIALIZED (
  SELECT s.seq, s.txn_id
    FROM public.txn_seq s
   WHERE s.dataset_id = $1 AND s.seq > $2
   ORDER BY s.seq ASC
   LIMIT $3
)
SELECT p.seq AS "seq!", i.doc_ids AS "doc_ids!"
  FROM page p
  JOIN public.txn_index i ON i.dataset_id = $1 AND i.txn_id = p.txn_id
 WHERE p.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
 ORDER BY p.seq ASC
