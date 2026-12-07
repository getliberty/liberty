-- `all_forward.sql`, newest first.
SELECT s.seq AS "seq!"
  FROM public.txn_seq s
  LEFT JOIN public.txn_index i ON i.dataset_id = $1 AND i.txn_id = s.txn_id
  LEFT JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = s.txn_id AND l.committed_at = i.committed_at
 WHERE s.dataset_id = $1 AND s.seq BETWEEN $2 AND $3
   AND ($4::timestamptz IS NULL OR i.committed_at >= $4 OR l.txn_id IS NULL)
   AND ($5::timestamptz IS NULL OR i.committed_at <= $5 OR l.txn_id IS NULL)
   AND ($6::text[] IS NULL OR l.author = ANY ($6) OR l.txn_id IS NULL)
 ORDER BY s.seq DESC
 LIMIT $7
