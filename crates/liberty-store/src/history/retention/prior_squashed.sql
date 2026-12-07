-- Prior squashed transactions (`seq <= $2`) in dataset $1 that touched any of
-- the document ids ($4, published bases $3) modified by the newly expired
-- batch, so repeated retention passes preserve `createSquashed` attribution
-- (`authors`, `createdBy`, `createdAt`) in O(|touched docs| log W) without
-- scanning untouched historical documents.
WITH touched_seqs AS (
  SELECT DISTINCT d.seq
    FROM unnest($3::text[], $4::text[]) AS q(base, id)
    JOIN public.txn_docs d
      ON d.dataset_id = $1
     AND d.base_id = q.base
     AND d.doc_id = q.id
     AND d.seq <= $2
)
SELECT s.seq AS "seq!", s.txn_id AS "txn_id!", i.committed_at AS "committed_at!",
       l.author, i.doc_ids AS "doc_ids!", l.mutations AS "mutations!", l.effects AS "effects!"
  FROM touched_seqs t
  JOIN public.txn_seq s ON s.dataset_id = $1 AND s.seq = t.seq
  JOIN public.txn_index i ON i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id
  JOIN public.txn_log l
    ON l.dataset_id = s.dataset_id AND l.txn_id = i.txn_id AND l.committed_at = i.committed_at
 ORDER BY s.seq ASC
