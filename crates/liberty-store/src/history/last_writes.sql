-- For each id $3 (its published id in $2) of dataset $1, the last
-- sequenced transaction at or before log position $4 that wrote it
-- (`history::documents_at` for `HistoryPoint::Revision`); ids not written
-- by then are absent. One O(log n) backward index-only probe per id on
-- `txn_docs_doc_seq` (migration 0072).
SELECT q.id AS "id!", w.seq AS "seq!", w.txn_id AS "txn_id!"
  FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS q(base, id, ord)
 CROSS JOIN LATERAL (
       SELECT d.seq, d.txn_id
         FROM public.txn_docs d
        WHERE d.dataset_id = $1 AND d.base_id = q.base AND d.doc_id = q.id AND d.seq <= $4
        ORDER BY d.seq DESC
        LIMIT 1) w
 ORDER BY q.ord
