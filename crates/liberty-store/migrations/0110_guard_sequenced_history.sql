-- G9/B10: check the sequenced log and project its documents in one pass
-- under the dataset lock. Decision 2026-12-17-guard-sequenced-history-projection.
-- CREATE OR REPLACE keeps the original statement trigger and function ACL.
--
-- The two key lookups produce one row per stamp before unnesting. Each
-- pass over the shared result costs O(batch), including the one-time
-- insertion guard. A bad batch raises OL900 before any sibling document
-- can violate a constraint. Empty document arrays still need a payload.
CREATE OR REPLACE FUNCTION liberty_write.index_sequenced_docs() RETURNS trigger
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_missing bigint;
BEGIN
  WITH logged AS MATERIALIZED (
    SELECT s.dataset_id, s.seq, s.txn_id, i.doc_ids, i.prev_revs, i.committed_at,
           l.author, l.txn_id IS NULL AS missing
      FROM stamped s
      LEFT JOIN public.txn_index i
        ON i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id
      LEFT JOIN public.txn_log l
        ON l.dataset_id = i.dataset_id AND l.txn_id = i.txn_id AND l.committed_at = i.committed_at
  ), indexed AS (
    INSERT INTO public.txn_docs
      (dataset_id, base_id, seq, doc_id, txn_id, prev_rev, committed_at, author)
    SELECT t.dataset_id, liberty_sql.base_id(d.id), t.seq, d.id, t.txn_id, d.prev,
           t.committed_at, t.author
      FROM logged t
     CROSS JOIN LATERAL unnest(t.doc_ids, t.prev_revs) AS d(id, prev)
     WHERE NOT EXISTS (SELECT FROM logged WHERE missing)
  )
  SELECT count(*) INTO v_missing FROM logged WHERE missing;
  PERFORM liberty_write.assert_logged(v_missing, 'stamping');
  RETURN NULL;
END
$$;
