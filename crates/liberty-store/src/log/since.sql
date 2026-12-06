-- The sequenced transactions of dataset $1 after seq $2 (strictly above
-- any retention watermark in `history_retention`, and at or below the
-- durable-read ceiling in `liberty_write.durable_seq_ceiling`), at most
-- $3, in seq order (`log::read::log_since`): `page` bounds the
-- `txn_seq_pkey` index range scan to at most $3 rows first (single lower
-- bound keeps `Index Scan using txn_seq_pkey` and avoids Postgres's 0.005
-- double-range Bitmap Heap Scan estimate), then filters the ascending prefix
-- to `seq <= durable_seq_ceiling($1)` (identical result set because `page`
-- is ordered by `seq ASC`) before joining `txn_index` and `txn_log` by PK.
WITH page AS MATERIALIZED (
  SELECT s.seq, s.txn_id
    FROM public.txn_seq s
   WHERE s.dataset_id = $1
     AND s.seq > GREATEST(
           $2,
           coalesce((SELECT r.pruned_through_seq
                       FROM public.history_retention r
                      WHERE r.dataset_id = $1), 0)
         )
   ORDER BY s.seq ASC
   LIMIT $3
)
SELECT p.seq AS "seq!", p.txn_id AS "txn_id!", l.committed_at AS "committed_at!",
       l.author, i.doc_ids AS "doc_ids!", i.prev_revs AS "prev_revs!",
       l.mutations AS "mutations!", l.effects AS "effects!"
  FROM page p
  JOIN public.txn_index i ON i.dataset_id = $1 AND i.txn_id = p.txn_id
  JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = i.txn_id AND l.committed_at = i.committed_at
 WHERE p.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
 ORDER BY p.seq
