-- G9/B10: bound the extra work of sequencing when an older snapshot
-- keeps deleted txn_pending entries alive. Keep the 0073 retention floor.
-- Decision 2026-12-17-bound-sequencer-pending-scans.
CREATE OR REPLACE FUNCTION liberty_write.sequence(p_ds int, p_limit int,
                                                   OUT hi bigint, OUT stamped bigint)
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_base bigint;
  v_txns text[];
  v_lsns pg_lsn[];
  v_bad  bigint;
  v_n    bigint;
BEGIN
  PERFORM liberty_write.assert_read_committed('liberty_write.sequence');
  -- 1. the lock
  PERFORM pg_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
  -- 2. the next seq, under the lock (floored by retention watermark)
  SELECT GREATEST(
    coalesce((SELECT max(seq) FROM public.txn_seq WHERE dataset_id = p_ds), 0),
    coalesce((SELECT pruned_through_seq FROM public.history_retention WHERE dataset_id = p_ds), 0)
  ) INTO v_base;
  -- 3-4. Choose and validate the same visible prefix. The lock and
  -- retention-aware head read above must remain separate statements.
  -- Reuse at most p_limit rows, independent of the dead prefix size.
  WITH batch AS MATERIALIZED (
    SELECT p.txn_id, p.hint_lsn,
           row_number() OVER (ORDER BY p.hint_lsn, p.txn_id) AS ord
      FROM public.txn_pending p
     WHERE p.dataset_id = p_ds
     ORDER BY p.hint_lsn, p.txn_id
     LIMIT p_limit
  ), violations AS (
    SELECT 1
      FROM batch b
      JOIN public.txn_index i ON i.dataset_id = p_ds AND i.txn_id = b.txn_id
     CROSS JOIN LATERAL unnest(i.prev_revs) AS pr(rev)
     WHERE pr.rev <> ''
       AND NOT EXISTS (SELECT FROM batch e WHERE e.txn_id = pr.rev AND e.ord < b.ord)
       -- An imported or pruned predecessor is allowed. A pending one is
       -- either in the batch or strictly beyond its last key. A short
       -- batch has no row at p_limit, so the range matches nothing.
       AND (EXISTS (SELECT FROM batch e WHERE e.txn_id = pr.rev)
            OR EXISTS (
              SELECT FROM public.txn_pending p
               WHERE p.dataset_id = p_ds AND p.txn_id = pr.rev
                 AND (p.hint_lsn, p.txn_id) > (
                   SELECT hint_lsn, txn_id FROM batch WHERE ord = p_limit
                 )
            ))
  )
  SELECT array_agg(txn_id ORDER BY ord), array_agg(hint_lsn ORDER BY ord),
         (SELECT count(*) FROM violations)
    INTO v_txns, v_lsns, v_bad
    FROM batch;
  IF v_txns IS NULL THEN
    hi := v_base; stamped := 0;
    RETURN;
  END IF;
  IF v_bad > 0 THEN
    RAISE EXCEPTION 'chain violation in dataset % (% edges)', p_ds, v_bad USING ERRCODE = 'OL900';
  END IF;
  -- 5. stamp
  INSERT INTO public.txn_seq (dataset_id, seq, txn_id)
  SELECT p_ds, v_base + u.ord, u.txn_id FROM unnest(v_txns) WITH ORDINALITY AS u(txn_id, ord);
  GET DIAGNOSTICS v_n = ROW_COUNT;
  IF v_n <> cardinality(v_txns) THEN
    RAISE EXCEPTION 'stamped % of % rows', v_n, cardinality(v_txns) USING ERRCODE = 'OL900';
  END IF;
  -- 6. Dequeue by exact key. The first hint lets the planner skip
  -- older dead entries even for a hash join. Never carry it forward
  -- to the next cycle, where an earlier hint may newly be visible.
  DELETE FROM public.txn_pending p
   USING unnest(v_lsns, v_txns) AS d(hint_lsn, txn_id)
   WHERE p.dataset_id = p_ds AND p.hint_lsn >= v_lsns[1]
     AND p.hint_lsn = d.hint_lsn AND p.txn_id = d.txn_id;
  GET DIAGNOSTICS v_n = ROW_COUNT;
  IF v_n <> cardinality(v_txns) THEN
    RAISE EXCEPTION 'dequeued % of % rows', v_n, cardinality(v_txns) USING ERRCODE = 'OL900';
  END IF;
  hi := v_base + cardinality(v_txns); stamped := cardinality(v_txns);
END
$$;
