-- The next page of log positions, oldest first, of every transaction of
-- dataset $1 within the inclusive seq range $2..$3, committed within
-- $4..$5 (each NULL: no bound) and by one of the authors $6 (NULL: any);
-- at most $7 (`history::transactions`). The `txn_seq` primary-key range,
-- each row's `txn_index` and `txn_log` rows by primary key. A row missing
-- either is kept whatever the filters, so the payload read reports it
-- instead of the page leaving it out.
SELECT s.seq AS "seq!"
  FROM public.txn_seq s
  LEFT JOIN public.txn_index i ON i.dataset_id = $1 AND i.txn_id = s.txn_id
  LEFT JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = s.txn_id AND l.committed_at = i.committed_at
 WHERE s.dataset_id = $1 AND s.seq BETWEEN $2 AND $3
   AND ($4::timestamptz IS NULL OR i.committed_at >= $4 OR l.txn_id IS NULL)
   AND ($5::timestamptz IS NULL OR i.committed_at <= $5 OR l.txn_id IS NULL)
   AND ($6::text[] IS NULL OR l.author = ANY ($6) OR l.txn_id IS NULL)
 ORDER BY s.seq
 LIMIT $7
