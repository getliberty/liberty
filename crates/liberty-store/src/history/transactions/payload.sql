-- The transactions at the log positions $2 of dataset $1, in that order
-- (`history::transactions`): ids, time, author, documents, effects and,
-- when $3, the executed mutations (not read from the log otherwise). One
-- primary-key probe per table per position.
SELECT q.seq AS "seq!", s.txn_id AS "txn_id!", i.committed_at AS "committed_at!",
       l.author, i.doc_ids AS "doc_ids!", l.effects::text AS "effects!",
       CASE WHEN $3 THEN l.mutations::text END AS mutations
  FROM unnest($2::bigint[]) WITH ORDINALITY AS q(seq, ord)
  JOIN public.txn_seq s ON s.dataset_id = $1 AND s.seq = q.seq
  JOIN public.txn_index i ON i.dataset_id = $1 AND i.txn_id = s.txn_id
  JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = s.txn_id AND l.committed_at = i.committed_at
 ORDER BY q.ord
