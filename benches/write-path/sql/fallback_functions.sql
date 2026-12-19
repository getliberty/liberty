-- Bench-only write-path SQL (M2 task G1): what the decision did not adopt
-- or what only a measurement needs. The adopted D* functions (`commit_txn`,
-- `sequence`, `write_doc`, `seq_lock_class`) live only in the store
-- migration `0008_write_path.sql`; this file never copies them.
--
--   install_write_doc  replaces `write_doc` for the L-json and L-text layouts
--                      (the migration's writes the adopted L-text-shadow)
--   bench_sequence     B11: a cycle committed with `synchronous_commit = off`
--                      that records the durable floor of this server start
--   set_enqueue        B7's ablation: commits skip the stamping queue
--   fallback A         one writer per dataset with a lease and a fencing
--                      epoch (`acquire_lease`, `renew_lease`, `commit_batch`)
-- Error code OL010: the batch's lease epoch is stale (A: fenced).

-- `write_doc` for a layout the migrations do not hold. L-text-shadow is the
-- migration's own and is left alone.
CREATE FUNCTION liberty_write.install_write_doc(p_layout text) RETURNS void
LANGUAGE plpgsql AS $outer$
DECLARE
  v_body text;
BEGIN
  CASE p_layout
    WHEN 'l_text_shadow' THEN RETURN;
    WHEN 'l_json' THEN v_body := 'p_body::json';
    WHEN 'l_text' THEN v_body := 'p_body';
    ELSE RAISE EXCEPTION 'unknown layout %', p_layout USING ERRCODE = '22023';
  END CASE;
  EXECUTE format($ddl$
    CREATE OR REPLACE FUNCTION liberty_write.write_doc(
      p_ds int, p_txn text, p_at timestamptz, p_created timestamptz, p_op text, p_id text,
      p_expected text, p_type text, p_body text, p_idx text
    ) RETURNS void
    LANGUAGE plpgsql VOLATILE AS $fn$
    BEGIN
      CASE p_op
      WHEN 'u' THEN
        UPDATE public.documents SET body = %1$s, type = p_type, rev = p_txn, updated_at = p_at
         WHERE dataset_id = p_ds AND id = p_id AND rev = p_expected;
        IF NOT FOUND THEN
          RAISE EXCEPTION 'revision of %% is not %%', p_id, p_expected USING ERRCODE = 'OL001';
        END IF;
      WHEN 'c' THEN
        INSERT INTO public.documents (dataset_id, id, type, rev, created_at, updated_at, body)
        VALUES (p_ds, p_id, p_type, p_txn, p_created, p_at, %1$s) ON CONFLICT DO NOTHING;
        IF NOT FOUND THEN
          RAISE EXCEPTION 'document %% exists', p_id USING ERRCODE = 'OL002';
        END IF;
      WHEN 'd' THEN
        DELETE FROM public.documents WHERE dataset_id = p_ds AND id = p_id AND rev = p_expected;
        IF NOT FOUND THEN
          RAISE EXCEPTION 'revision of %% is not %%', p_id, p_expected USING ERRCODE = 'OL001';
        END IF;
      ELSE
        RAISE EXCEPTION 'unknown write %%', p_op USING ERRCODE = '22023';
      END CASE;
    END
    $fn$$ddl$, v_body);
END
$outer$;

-- B11 (WPD §7.1): one cycle committed with `synchronous_commit = off`;
-- the first such cycle after a server start records `max(seq)` as that
-- start's durable floor. The lock is taken first (it is re-entrant, so
-- `sequence` takes it again), so the floor is read under it.
CREATE FUNCTION liberty_write.bench_sequence(p_ds int, p_limit int, p_async boolean,
                                              OUT hi bigint, OUT stamped bigint)
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
  IF p_async THEN
    PERFORM pg_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
    INSERT INTO public.durable_floor (dataset_id, postmaster_start, floor_seq)
    SELECT p_ds, pg_postmaster_start_time(), coalesce(max(seq), 0)
      FROM public.txn_seq WHERE dataset_id = p_ds
    ON CONFLICT DO NOTHING;
    PERFORM set_config('synchronous_commit', 'off', true);
  END IF;
  SELECT s.hi, s.stamped INTO hi, stamped FROM liberty_write.sequence(p_ds, p_limit) AS s;
END
$$;

-- Comparison arm for 0126 (B11): migration 0124's synchronous leased cycle
-- (`synchronous_commit = on`, no `sequencer_pending_flush` guard row).
CREATE FUNCTION liberty_write.bench_sequence_led_sync(
  p_ds int, p_limit int, p_node uuid, p_lease_secs float8, p_force boolean,
  OUT hi bigint, OUT stamped bigint, OUT lease text
)
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_holder     uuid;
  v_until      timestamptz;
  v_contended  boolean;
  v_n          bigint;
BEGIN
  PERFORM liberty_write.assert_read_committed('liberty_write.bench_sequence_led_sync');
  SELECT l.node, l.expires_at INTO v_holder, v_until
    FROM public.sequencer_lease l WHERE l.dataset_id = p_ds;
  IF NOT p_force AND v_holder <> p_node AND v_until > clock_timestamp() THEN
    hi := NULL; stamped := 0; lease := 'deferred';
    RETURN;
  END IF;
  v_contended := NOT pg_try_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
  SELECT s.hi, s.stamped INTO hi, stamped FROM liberty_write.sequence(p_ds, p_limit) AS s;
  IF stamped > 0 AND (v_contended OR v_holder = p_node) THEN
    INSERT INTO public.sequencer_lease AS l (dataset_id, node, expires_at)
    VALUES (p_ds, p_node, clock_timestamp() + make_interval(secs => p_lease_secs))
    ON CONFLICT (dataset_id) DO UPDATE
       SET node = EXCLUDED.node, expires_at = EXCLUDED.expires_at
     WHERE l.node = p_node OR l.expires_at <= clock_timestamp();
    GET DIAGNOSTICS v_n = ROW_COUNT;
    lease := CASE WHEN v_n = 1 THEN 'leading' ELSE 'none' END;
  ELSIF stamped = 0 AND v_holder = p_node THEN
    DELETE FROM public.sequencer_lease WHERE dataset_id = p_ds AND node = p_node;
    GET DIAGNOSTICS v_n = ROW_COUNT;
    lease := CASE WHEN v_n = 1 THEN 'released' ELSE 'none' END;
  ELSE
    lease := 'none';
  END IF;
END
$$;

-- B7's queue-overhead ablation: with `p_enqueue = false` every insert into
-- the stamping queue is dropped (a rule, so the adopted `commit_txn` runs
-- unchanged and the queue writes no WAL).
CREATE FUNCTION liberty_write.set_enqueue(p_enqueue boolean) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  IF p_enqueue THEN
    DROP RULE IF EXISTS skip_pending ON public.txn_pending;
  ELSE
    CREATE OR REPLACE RULE skip_pending AS ON INSERT TO public.txn_pending DO INSTEAD NOTHING;
  END IF;
END
$$;

-- A: takes or keeps the dataset's lease; the new epoch, or NULL while
-- another node holds an unexpired lease. The TTL is this default (WPD §3.A).
-- The lease row serialises competing takers; the epoch bump then waits for
-- the batches still holding `FOR SHARE` on the fencing row (fencing).
CREATE FUNCTION liberty_write.acquire_lease(p_ds int, p_node text, p_addr text,
                                             p_ttl interval DEFAULT '5 s')
RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v_epoch bigint;
BEGIN
  INSERT INTO public.dataset_lease AS l (dataset_id, node_id, expires_at)
  VALUES (p_ds, p_node, now() + p_ttl)
  ON CONFLICT (dataset_id) DO UPDATE
     SET node_id = EXCLUDED.node_id, expires_at = EXCLUDED.expires_at
   WHERE l.expires_at < now() OR l.node_id = EXCLUDED.node_id;
  IF NOT FOUND THEN
    RETURN NULL;
  END IF;
  INSERT INTO public.dataset_writer AS w (dataset_id, node_id, node_addr, epoch)
  VALUES (p_ds, p_node, p_addr, 1)
  ON CONFLICT (dataset_id) DO UPDATE
     SET node_id = EXCLUDED.node_id, node_addr = EXCLUDED.node_addr, epoch = w.epoch + 1
  RETURNING epoch INTO v_epoch;
  RETURN v_epoch;
END
$$;

-- A: extends a held lease; false when the epoch is no longer current. Reads
-- the fencing row without a lock, so it never queues behind a batch.
CREATE FUNCTION liberty_write.renew_lease(p_ds int, p_node text, p_epoch bigint,
                                           p_ttl interval DEFAULT '5 s')
RETURNS boolean
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
  UPDATE public.dataset_lease l SET expires_at = now() + p_ttl
   WHERE l.dataset_id = p_ds AND l.node_id = p_node
     AND EXISTS (SELECT 1 FROM public.dataset_writer w
                  WHERE w.dataset_id = p_ds AND w.node_id = p_node AND w.epoch = p_epoch);
  RETURN FOUND;
END
$$;

-- A: commits one writer batch (WPD §3.A). Transactions are `p_txns[o]`;
-- their documents are `p_ids[p_first[o] .. p_first[o] + p_count[o] - 1]`,
-- already applied in order by the writer. A transaction id that exists is
-- a per-item result (seq NULL), not an error; any other failure aborts the
-- batch (the writer bisects). The seq lock is taken last, so a second batch
-- in flight waits on it only for its seq assignment.
CREATE FUNCTION liberty_write.commit_batch(
  p_ds int, p_node text, p_epoch bigint, p_author text,
  p_txns text[], p_at timestamptz[], p_mutations text[], p_effects text[],
  p_first int[], p_count int[], p_ops text[], p_ids text[], p_expected text[],
  p_types text[], p_bodies text[], p_idx text[]
) RETURNS TABLE (ord int, seq bigint)
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v_lsn     pg_lsn := pg_current_wal_insert_lsn();
  v_applied boolean[] := array_fill(false, ARRAY[cardinality(p_txns)]);
  v_base    bigint;
  v_next    bigint;
  v_last    int;
BEGIN
  -- Fencing: a takeover's UPDATE of this row conflicts with FOR SHARE.
  PERFORM 1 FROM public.dataset_writer
    WHERE dataset_id = p_ds AND node_id = p_node AND epoch = p_epoch FOR SHARE;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'lease epoch % of node % is stale', p_epoch, p_node USING ERRCODE = 'OL010';
  END IF;
  FOR o IN 1 .. cardinality(p_txns) LOOP
    v_last := p_first[o] + p_count[o] - 1;
    INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
    VALUES (p_ds, p_txns[o], p_at[o], v_lsn, p_ids[p_first[o]:v_last], p_expected[p_first[o]:v_last])
    ON CONFLICT DO NOTHING;
    CONTINUE WHEN NOT FOUND;
    v_applied[o] := true;
    FOR i IN p_first[o] .. v_last LOOP
      PERFORM liberty_write.write_doc(p_ds, p_txns[o], p_at[o], p_at[o], p_ops[i], p_ids[i], p_expected[i],
                                       p_types[i], p_bodies[i], p_idx[i]);
    END LOOP;
    INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
    VALUES (p_ds, p_txns[o], p_at[o], p_author, p_mutations[o], p_effects[o]);
  END LOOP;
  -- The seq, last.
  PERFORM pg_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
  SELECT coalesce(max(s.seq), 0) INTO v_base FROM public.txn_seq s WHERE s.dataset_id = p_ds;
  v_next := v_base;
  FOR o IN 1 .. cardinality(p_txns) LOOP
    IF v_applied[o] THEN
      v_next := v_next + 1;
      INSERT INTO public.txn_seq (dataset_id, seq, txn_id) VALUES (p_ds, v_next, p_txns[o]);
      UPDATE public.documents d SET seq = v_next
       WHERE d.dataset_id = p_ds AND d.id = ANY (p_ids[p_first[o]:p_first[o] + p_count[o] - 1]);
      ord := o; seq := v_next;
    ELSE
      ord := o; seq := NULL;
    END IF;
    RETURN NEXT;
  END LOOP;
END
$$;
