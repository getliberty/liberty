-- Next contiguous prefix of sequenced transactions in dataset $1 strictly
-- after `pruned_through_seq` ($2) with `committed_at <= cutoff` ($3), bounded
-- to $4 rows FIRST (`O(batch)` per pass, `O(E)` total under `seq_lock_class`)
-- and stopping before the first transaction committed after $3 so `txn_seq`
-- remains gap-free above the retention watermark.
WITH window_rows AS MATERIALIZED (
  SELECT s.seq, s.txn_id, i.committed_at, i.doc_ids
    FROM public.txn_seq s
    JOIN public.txn_index i ON i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id
   WHERE s.dataset_id = $1 AND s.seq > $2
   ORDER BY s.seq ASC
   LIMIT $4
),
durable_rows AS MATERIALIZED (
  SELECT * FROM window_rows
   WHERE seq <= (SELECT liberty_write.durable_seq_ceiling($1))
),
first_kept AS (
  SELECT min(seq) AS seq FROM durable_rows WHERE committed_at > $3
)
SELECT w.seq AS "seq!", w.txn_id AS "txn_id!", w.committed_at AS "committed_at!",
       l.author, w.doc_ids AS "doc_ids!", l.mutations AS "mutations!", l.effects AS "effects!"
  FROM durable_rows w
  JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = w.txn_id AND l.committed_at = w.committed_at
 WHERE (SELECT seq FROM first_kept) IS NULL OR w.seq < (SELECT seq FROM first_kept)
 ORDER BY w.seq ASC
