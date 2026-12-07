-- `ids_forward.sql`, newest first.
SELECT DISTINCT d.seq AS "seq!"
  FROM public.txn_docs d
 WHERE d.dataset_id = $1 AND d.base_id = ANY ($2::text[]) AND d.doc_id = ANY ($3::text[])
   AND d.seq BETWEEN $4 AND $5
   AND ($6::timestamptz IS NULL OR d.committed_at >= $6)
   AND ($7::timestamptz IS NULL OR d.committed_at <= $7)
   AND ($8::text[] IS NULL OR d.author = ANY ($8))
 ORDER BY d.seq DESC
 LIMIT $9
