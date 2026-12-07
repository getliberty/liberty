-- For each id $3 (its published id in $2) of dataset $1, its newest up to two
-- sequenced writes (`txn_docs_doc_seq`, O(log W) index-only probe per id)
-- alongside its current live row in `public.documents` (`history::documents_at`
-- for `HistoryPoint::LastRevision`). Live documents without pending writes
-- short-circuit on `cur.rev = w.txn_id`; deleted documents roll back to the
-- preceding write via `document_after`.
SELECT q.ord AS "ord!", q.id AS "id!", w.seq AS "seq!", w.txn_id AS "txn_id!",
       cur.rev AS "cur_rev?", cur.body AS "cur_body?"
  FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS q(base, id, ord)
  LEFT JOIN public.documents cur ON cur.dataset_id = $1 AND cur.id = q.id
 CROSS JOIN LATERAL (
       SELECT d.seq, d.txn_id
         FROM public.txn_docs d
        WHERE d.dataset_id = $1 AND d.base_id = q.base AND d.doc_id = q.id
          AND d.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
        ORDER BY d.seq DESC
        LIMIT 2) w
 ORDER BY q.ord, w.seq DESC
