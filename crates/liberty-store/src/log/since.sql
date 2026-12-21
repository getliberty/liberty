-- The sequenced transactions of dataset $1 after seq $2 (strictly above
-- any retention watermark in `history_retention`, and at or below the
-- durable-read ceiling in `liberty_write.durable_seq_ceiling`), at most
-- $3 and at most $4 stored bytes of mutations and effects, but always the
-- first, in seq order (`log::read::log_page`): `page` bounds the
-- `txn_seq_pkey` index range scan to at most $3 rows first (single lower
-- bound keeps `Index Scan using txn_seq_pkey` and avoids Postgres's 0.005
-- double-range Bitmap Heap Scan estimate), then filters the ascending prefix
-- to `seq <= durable_seq_ceiling($1)` (identical result set because `page`
-- is ordered by `seq ASC`) before joining `txn_index` and `txn_log` by PK.
--
-- `readable` is how many transactions the page had before the byte bound,
-- so a page it cut is told from the end of the log. The bytes are those
-- stored (`pg_column_size`: compressed, read from the row itself): the
-- texts of a transaction past the bound are never fetched or decompressed.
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
), sized AS (
  SELECT p.seq, p.txn_id, l.committed_at, l.author, i.doc_ids, i.prev_revs,
         l.mutations, l.effects,
         row_number() OVER ahead AS place,
         sum(pg_column_size(l.mutations)::bigint + pg_column_size(l.effects)) OVER ahead AS bytes,
         count(*) OVER () AS readable
    FROM page p
    JOIN public.txn_index i ON i.dataset_id = $1 AND i.txn_id = p.txn_id
    JOIN public.txn_log l
      ON l.dataset_id = $1 AND l.txn_id = i.txn_id AND l.committed_at = i.committed_at
   WHERE p.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
  WINDOW ahead AS (ORDER BY p.seq ROWS UNBOUNDED PRECEDING)
)
SELECT seq AS "seq!", txn_id AS "txn_id!", committed_at AS "committed_at!",
       author, doc_ids AS "doc_ids!", prev_revs AS "prev_revs!",
       mutations AS "mutations!", effects AS "effects!", readable AS "readable!"
  FROM sized
 WHERE place = 1 OR bytes <= $4::bigint
 ORDER BY seq
