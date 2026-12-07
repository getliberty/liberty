-- Every sequenced write of the release documents $2 (`_.releases.<r>`) in
-- dataset $1, oldest first (`history::events::release`), with each write's
-- mendoza `apply` effect so `release.rs` can replay state transitions
-- (`scheduled`, `unscheduled`, `published` from schedule vs manual) via
-- `log::apply_effect` (D2). Uses `l.author` so the `txn_docs` side is a pure
-- Index Only Scan on `txn_docs_doc_seq` (zero heap fetches on `txn_docs`).
-- O(release writes), typically < 20 rows per release.
SELECT d.doc_id AS "doc_id!", d.seq AS "seq!", d.txn_id AS "txn_id!",
       d.committed_at AS "committed_at!", l.author,
       (l.effects::json -> d.doc_id -> 'apply')::text AS apply
  FROM unnest($2::text[]) AS r(id)
  JOIN public.txn_docs d
    ON d.dataset_id = $1 AND d.base_id = r.id AND d.doc_id = r.id
   AND d.seq <= (SELECT liberty_write.durable_seq_ceiling($1))
  JOIN public.txn_log l
    ON l.dataset_id = $1 AND l.txn_id = d.txn_id AND l.committed_at = d.committed_at
 ORDER BY d.doc_id ASC, d.seq ASC
