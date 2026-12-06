-- G9/B11: asynchronous sequencer commits with a durable-read watermark
-- (decision 2026-12-19-async-sequencer-durable-watermark). Human review:
-- transactions and concurrency.
--
-- `sequence_led` with `p_force = false` sets `synchronous_commit = off` for
-- the stamping transaction so busy cycles pay execution (`e`) without a WAL
-- fsync (`e + f`). Writers (`commit_txn`) stay synchronous (`on`).
--
-- Core invariant: no reader of `txn_seq` or `txn_docs` may observe a stamp
-- before its stamping transaction's `XLOG_XACT_COMMIT` WAL record is flushed
-- to disk (`pg_current_wal_flush_lsn()`). Therefore a Postgres crash never
-- loses or reorders a stamp any client observed and needs no listener reset.
--
-- Mechanism:
--   1. Inside the async stamping transaction, `sequence_led` inserts one
--      guard row `(dataset_id, lo_seq, hi_seq, postmaster_start, created_at,
--      NULL)` into the UNLOGGED table `public.sequencer_pending_flush`.
--      Because it is in the same transaction as `INSERT INTO txn_seq`, no
--      MVCC snapshot can see the new `txn_seq` rows without also seeing the
--      guard row.
--   2. After `sequence_led` commits, `publish_sequenced(ds, flush)` locks
--      all currently visible guard rows of `ds` in one ascending `hi_seq`
--      pass (Step 1, snapshot S1; deadlock-free), reads
--      `pg_current_wal_insert_lsn()` strictly AFTER S1 (guaranteed >= the
--      end of every observed cycle's `XLOG_XACT_COMMIT` record), records it
--      on those rows, optionally flushes WAL via `pg_logical_emit_message`
--      (PG 18, `flush => true`, zero xid/table writes) when `p_flush` is
--      true and rows remain ahead of `pg_current_wal_flush_lsn()`, and
--      deletes rows within the already-locked prefix confirmed on disk.
--   3. Every log reader compares against `(SELECT liberty_write.durable_seq_ceiling(ds))`
--      — an InitPlan evaluated ONCE per statement under the reader's own
--      snapshot — returning `coalesce(min(lo_seq) - 1, i64::MAX)` over
--      unflushed guard rows of the current postmaster start. Evaluating it
--      as a single InitPlan scalar guarantees a contiguous prefix (a row
--      cannot see a newer `pg_current_wal_flush_lsn()` than an earlier row
--      in the same statement).
--   4. Crash recovery truncates UNLOGGED tables and replays only flushed WAL,
--      so every surviving `txn_seq` row is durable and the empty table gives
--      ceiling = `i64::MAX`. Clean shutdown flushes all WAL; rows from an
--      earlier `postmaster_start` are ignored and pruned.
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- Guard rows for asynchronously stamped `txn_seq` ranges not yet confirmed
-- flushed to disk. UNLOGGED: zero WAL overhead, automatically truncated on
-- crash recovery (when every surviving `txn_seq` row is already durable).
CREATE UNLOGGED TABLE public.sequencer_pending_flush (
  dataset_id       int NOT NULL,
  lo_seq           bigint NOT NULL,
  hi_seq           bigint NOT NULL,
  postmaster_start timestamptz NOT NULL DEFAULT pg_catalog.pg_postmaster_start_time(),
  created_at       timestamptz NOT NULL DEFAULT pg_catalog.clock_timestamp(),
  commit_lsn       pg_lsn,
  PRIMARY KEY (dataset_id, hi_seq),
  CHECK (lo_seq > 0 AND lo_seq <= hi_seq)
);

-- Highest `seq` of dataset `p_ds` guaranteed flushed to disk (`i64::MAX`
-- when no async range is awaiting WAL flush). `STABLE` with `SET search_path`
-- (not inlined): executes under the outer query's MVCC snapshot so a reader
-- can never see an async `txn_seq` row without its guard row. Callers wrap
-- it in a scalar subquery `(SELECT liberty_write.durable_seq_ceiling($1))`
-- so PostgreSQL evaluates it ONCE per statement as an InitPlan.
CREATE FUNCTION liberty_write.durable_seq_ceiling(p_ds int) RETURNS bigint
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp AS $$
  SELECT coalesce(min(f.lo_seq) - 1, 9223372036854775807)
    FROM public.sequencer_pending_flush f
   WHERE f.dataset_id = p_ds
     AND f.postmaster_start = pg_catalog.pg_postmaster_start_time()
     AND (f.commit_lsn IS NULL OR f.commit_lsn > pg_catalog.pg_current_wal_flush_lsn());
$$;

-- One cycle of dataset `p_ds` for node `p_node` (extends migration 0124).
-- Unforced cycles commit asynchronously (`synchronous_commit = off`) and
-- insert a guard row into `sequencer_pending_flush` when `stamped > 0`.
-- Forced cycles (`Sequencer::flush`, sweeper) commit synchronously (`on`).
--
-- Lock order: `LockClass::Sequencer` (`try` to observe contention, then
-- `sequence` waits for it), then inserting a fresh `sequencer_pending_flush`
-- PK row (never contends with `publish_sequenced`, which touches only
-- already-committed rows), then `sequencer_lease`.
CREATE OR REPLACE FUNCTION liberty_write.sequence_led(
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
  PERFORM liberty_write.assert_read_committed('liberty_write.sequence_led');
  IF p_lease_secs IS NULL OR NOT p_lease_secs > 0 THEN
    RAISE EXCEPTION 'p_lease_secs must be positive' USING ERRCODE = '22023';
  END IF;
  SELECT l.node, l.expires_at INTO v_holder, v_until
    FROM public.sequencer_lease l WHERE l.dataset_id = p_ds;
  IF NOT p_force AND v_holder <> p_node AND v_until > clock_timestamp() THEN
    hi := NULL; stamped := 0; lease := 'deferred';
    RETURN;
  END IF;
  IF p_force THEN
    PERFORM set_config('synchronous_commit', 'on', true);
  ELSE
    PERFORM set_config('synchronous_commit', 'off', true);
  END IF;
  v_contended := NOT pg_try_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
  SELECT s.hi, s.stamped INTO hi, stamped FROM liberty_write.sequence(p_ds, p_limit) AS s;
  IF NOT p_force AND stamped > 0 THEN
    INSERT INTO public.sequencer_pending_flush (dataset_id, lo_seq, hi_seq)
    VALUES (p_ds, hi - stamped + 1, hi);
  END IF;
  IF stamped > 0 AND (v_contended OR v_holder = p_node OR stamped >= 2) THEN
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

-- Records the post-commit WAL insert LSN for committed async cycles of
-- `p_ds`, flushes WAL when `p_flush` is true and rows remain ahead of
-- `pg_current_wal_flush_lsn()`, and deletes guard rows confirmed on disk.
--
-- Deadlock freedom: Step 1 locks ALL currently visible rows of `p_ds` in
-- ONE single ascending `hi_seq` pass (`FOR UPDATE`). Steps 3 and 5 only
-- modify rows within `hi_seq <= v_max_locked` (already locked by Step 1),
-- so no second lock acquisition ever happens. Never takes `LockClass::Sequencer`.
CREATE FUNCTION liberty_write.publish_sequenced(
  p_ds int, p_flush boolean,
  OUT newly_durable boolean, OUT unflushed boolean
)
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_start      timestamptz := pg_catalog.pg_postmaster_start_time();
  v_max_locked bigint;
  v_seen       bigint;
  v_lsn        pg_lsn;
  v_flushed    pg_lsn;
  v_deleted    bigint;
BEGIN
  PERFORM liberty_write.assert_read_committed('liberty_write.publish_sequenced');
  PERFORM set_config('synchronous_commit', 'off', true);

  -- Step 1: Lock all currently visible rows for `p_ds` in ascending
  -- `hi_seq` order (snapshot S1). No later statement locks outside `<= v_max_locked`.
  SELECT max(f.hi_seq),
         max(f.hi_seq) FILTER (WHERE f.postmaster_start = v_start AND f.commit_lsn IS NULL)
    INTO v_max_locked, v_seen
    FROM (SELECT hi_seq, postmaster_start, commit_lsn
            FROM public.sequencer_pending_flush
           WHERE dataset_id = p_ds
           ORDER BY hi_seq
             FOR UPDATE) AS f;

  IF v_max_locked IS NULL THEN
    newly_durable := false;
    unflushed := false;
    RETURN;
  END IF;

  -- Step 2-3: Read insert LSN strictly AFTER S1 (guaranteed >= L_commit_end
  -- of every cycle with hi_seq <= v_seen) and record it on already-locked rows.
  IF v_seen IS NOT NULL THEN
    v_lsn := pg_catalog.pg_current_wal_insert_lsn();
    UPDATE public.sequencer_pending_flush
       SET commit_lsn = v_lsn
     WHERE dataset_id = p_ds
       AND postmaster_start = v_start
       AND hi_seq <= v_seen
       AND commit_lsn IS NULL;
  END IF;

  -- Step 4: Flush WAL synchronously only when the caller needs durability
  -- now (idle coalesce elapsed, forced flush, or sweeper recovery) and rows
  -- in our locked prefix remain ahead of the flush pointer.
  v_flushed := pg_catalog.pg_current_wal_flush_lsn();
  IF p_flush AND EXISTS (
    SELECT 1
      FROM public.sequencer_pending_flush f
     WHERE f.dataset_id = p_ds
       AND f.hi_seq <= v_max_locked
       AND f.postmaster_start = v_start
       AND (f.commit_lsn IS NULL OR f.commit_lsn > v_flushed)
  ) THEN
    PERFORM pg_catalog.pg_logical_emit_message(false, 'liberty.flush', '', true);
    v_flushed := pg_catalog.pg_current_wal_flush_lsn();
  END IF;

  -- Step 5: Prune already-locked rows confirmed durable (or from an earlier start).
  DELETE FROM public.sequencer_pending_flush
   WHERE dataset_id = p_ds
     AND hi_seq <= v_max_locked
     AND (postmaster_start <> v_start
          OR (commit_lsn IS NOT NULL AND commit_lsn <= v_flushed));
  GET DIAGNOSTICS v_deleted = ROW_COUNT;

  newly_durable := v_deleted > 0;
  SELECT EXISTS (
    SELECT 1
      FROM public.sequencer_pending_flush f
     WHERE f.dataset_id = p_ds
       AND f.postmaster_start = v_start
       AND (f.commit_lsn IS NULL OR f.commit_lsn > v_flushed)
  ) INTO unflushed;
END
$$;

-- Sweeper recovery: publishes, flushes and prunes guard rows left in
-- `sequencer_pending_flush` for at least `p_min_age_secs` (or from an
-- earlier postmaster start), so active datasets' millisecond-old rows are
-- untouched while a dead sequencer's orphaned stamps recover promptly.
-- Returns each dataset id whose durable ceiling advanced so the caller
-- wakes its listeners.
CREATE FUNCTION liberty_write.sweep_pending_flush(p_min_age_secs float8) RETURNS SETOF int
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_start         timestamptz := pg_catalog.pg_postmaster_start_time();
  v_cutoff        timestamptz := pg_catalog.clock_timestamp() - make_interval(secs => p_min_age_secs);
  v_ds            int;
  v_newly_durable boolean;
  v_unflushed     boolean;
BEGIN
  PERFORM liberty_write.assert_read_committed('liberty_write.sweep_pending_flush');
  IF p_min_age_secs IS NULL OR p_min_age_secs < 0 THEN
    RAISE EXCEPTION 'p_min_age_secs must be non-negative' USING ERRCODE = '22023';
  END IF;
  FOR v_ds IN
    SELECT DISTINCT f.dataset_id
      FROM public.sequencer_pending_flush f
     WHERE f.postmaster_start <> v_start OR f.created_at <= v_cutoff
     ORDER BY f.dataset_id
  LOOP
    SELECT p.newly_durable, p.unflushed
      INTO v_newly_durable, v_unflushed
      FROM liberty_write.publish_sequenced(v_ds, true) AS p;
    IF v_newly_durable THEN
      RETURN NEXT v_ds;
    END IF;
  END LOOP;
END
$$;
