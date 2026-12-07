-- The next page of log positions, oldest first, of the transactions that
-- wrote one of the ids $3 (their published ids $2) of dataset $1, within
-- the inclusive seq range $4..$5, committed within $6..$7 (each NULL: no
-- bound) and by one of the authors $8 (NULL: any); at most $9
-- (`history::transactions`). The families' `txn_docs` ranges, index only.
SELECT DISTINCT d.seq AS "seq!"
  FROM public.txn_docs d
 WHERE d.dataset_id = $1 AND d.base_id = ANY ($2::text[]) AND d.doc_id = ANY ($3::text[])
   AND d.seq BETWEEN $4 AND $5
   AND ($6::timestamptz IS NULL OR d.committed_at >= $6)
   AND ($7::timestamptz IS NULL OR d.committed_at <= $7)
   AND ($8::text[] IS NULL OR d.author = ANY ($8))
 ORDER BY d.seq
 LIMIT $9
