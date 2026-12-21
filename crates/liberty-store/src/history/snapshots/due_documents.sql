-- Of the documents $2, those with at least $3 sequenced writes since their
-- latest snapshot, in the order given: the only ones a snapshot can be due
-- for. One index probe for the snapshot and at most $3 index rows
-- (`txn_docs_doc_seq`) per document, no bodies or effects.
--
-- $1 dataset id, $2 document ids, $3 writes per snapshot (at least 1).
SELECT requested.id AS "id!"
  FROM unnest($2::text[]) WITH ORDINALITY AS requested(id, ord)
 WHERE EXISTS (
         SELECT FROM public.txn_docs w
          WHERE w.dataset_id = $1 AND w.base_id = liberty_sql.base_id(requested.id)
            AND w.doc_id = requested.id
            AND w.seq > coalesce((SELECT max(s.seq) FROM public.history_snapshots s
                                   WHERE s.dataset_id = $1 AND s.doc_id = requested.id), 0)
          ORDER BY w.seq
         OFFSET $3::bigint - 1)
 ORDER BY requested.ord
