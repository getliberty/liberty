-- The purge takes the sequencer's lock (review S5): `purge_dataset_rows`
-- (0008) deleted `txn_pending` and `txn_seq` rows under the dataset lock
-- only, which a sequencer cycle does not take. A cycle that had read the
-- pending rows a purge then deleted failed its own row-count assertion
-- (`OL900`) and halted the dataset's stamping on that node, for no fault
-- of the log. Lock order: dataset lock, then sequencer lock; a cycle takes
-- only the sequencer lock and a commit only the dataset lock (shared), so
-- no two of them wait on each other in a cycle.
--
-- Number 0042: 0007-0039 are reserved for other plans and 0040-0041 are
-- taken (decision 2026-12-04-mgmt-plane-scope, migration numbering rule).
-- 0008 is merged and never edited; this replaces the function whole, with
-- its `search_path` setting (a CREATE OR REPLACE resets it) and keeping
-- its privileges (revoked from PUBLIC in 0008).

CREATE OR REPLACE FUNCTION liberty_write.purge_dataset_rows(p_ds int, p_limit int) RETURNS bigint
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_n     bigint;
  v_total bigint := 0;
BEGIN
  IF p_limit IS NULL OR p_limit < 1 THEN
    RAISE EXCEPTION 'p_limit must be positive' USING ERRCODE = '22023';
  END IF;
  PERFORM pg_advisory_xact_lock(liberty_write.dataset_lock_class(), p_ds);
  -- The sequencer's lock, after the dataset lock (a cycle takes only its
  -- own, a commit only the dataset's, so no cycle of waits).
  PERFORM pg_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
  IF EXISTS (SELECT 1 FROM public.datasets WHERE dataset_id = p_ds AND deleted_at IS NULL) THEN
    RAISE EXCEPTION 'dataset % is live; tombstone it before purging', p_ds
      USING ERRCODE = '55000';
  END IF;
  DELETE FROM public.txn_pending t USING (
    SELECT hint_lsn, txn_id FROM public.txn_pending WHERE dataset_id = p_ds
     ORDER BY hint_lsn, txn_id LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.hint_lsn = k.hint_lsn AND t.txn_id = k.txn_id;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.txn_seq t USING (
    SELECT seq FROM public.txn_seq WHERE dataset_id = p_ds ORDER BY seq LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.seq = k.seq;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.txn_index t USING (
    SELECT txn_id FROM public.txn_index WHERE dataset_id = p_ds ORDER BY txn_id LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.txn_id = k.txn_id;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.txn_log t USING (
    SELECT txn_id, committed_at FROM public.txn_log WHERE dataset_id = p_ds
     ORDER BY txn_id, committed_at LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.txn_id = k.txn_id AND t.committed_at = k.committed_at;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.documents t USING (
    SELECT id FROM public.documents WHERE dataset_id = p_ds ORDER BY id LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.id = k.id;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  RETURN v_total;
END
$$;
