-- G9/B10: the stamping queue as a ring of partitions that are emptied with
-- TRUNCATE instead of waiting for VACUUM (decision
-- 2026-12-18-rotate-pending-queue-partitions; PgQ's rotating tables).
-- A long snapshot pins every row the sequencer deletes until it ends, so
-- a single queue table made each cycle walk all of them (0111). TRUNCATE
-- reclaims a partition whatever snapshot is open. Human review:
-- transactions and concurrency.
--
-- Writers choose nothing: the `slot` default is the database clock's
-- current period. Correctness never depends on that clock. A partition is
-- truncated only under its ACCESS EXCLUSIVE lock, taken NOWAIT, after a
-- statement that started after the lock finds it empty: no inserter can
-- be in flight then (each holds ROW EXCLUSIVE on the partition it routed
-- to until it ends), and every committed row is visible. The sequencer's
-- order is still `(hint_lsn, txn_id)` over the whole queue.
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- The ring's shape, one home: `pending_ring()` partitions of
-- `pending_period()` seconds each.
CREATE FUNCTION liberty_write.pending_ring() RETURNS int
  LANGUAGE sql IMMUTABLE PARALLEL SAFE RETURN 4;

CREATE FUNCTION liberty_write.pending_period() RETURNS int
  LANGUAGE sql IMMUTABLE PARALLEL SAFE RETURN 2;

-- The slot a row enqueued at `p_at` goes to.
CREATE FUNCTION liberty_write.pending_slot_at(p_at timestamptz) RETURNS smallint
  LANGUAGE sql STABLE PARALLEL SAFE
  RETURN (pg_catalog.floor(pg_catalog.date_part('epoch', p_at)
                           / liberty_write.pending_period())::bigint
          % liberty_write.pending_ring())::smallint;

-- The partition holding slot `p_slot`.
CREATE FUNCTION liberty_write.pending_partition(p_slot int) RETURNS text
  LANGUAGE sql IMMUTABLE PARALLEL SAFE
  RETURN 'public.txn_pending_' || p_slot;

ALTER TABLE public.txn_pending RENAME TO txn_pending_unrotated;
ALTER TABLE public.txn_pending_unrotated RENAME CONSTRAINT txn_pending_pkey TO txn_pending_unrotated_pkey;

-- The primary key must include the partition key. A transaction is
-- enqueued once: `txn_index`'s key admits each id once per dataset.
CREATE TABLE public.txn_pending (
  dataset_id int NOT NULL,
  hint_lsn   pg_lsn NOT NULL,
  txn_id     text COLLATE "C" NOT NULL,
  slot       smallint NOT NULL
             DEFAULT liberty_write.pending_slot_at(pg_catalog.clock_timestamp()),
  PRIMARY KEY (dataset_id, hint_lsn, txn_id, slot)
) PARTITION BY LIST (slot);

DO $$
BEGIN
  FOR v_slot IN 0 .. liberty_write.pending_ring() - 1 LOOP
    EXECUTE format(
      'CREATE TABLE %s PARTITION OF public.txn_pending FOR VALUES IN (%s)
         WITH (autovacuum_vacuum_scale_factor = 0, autovacuum_vacuum_threshold = 1000,
               autovacuum_vacuum_cost_delay = 0)',
      liberty_write.pending_partition(v_slot), v_slot);
  END LOOP;
END
$$;

INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
SELECT dataset_id, hint_lsn, txn_id FROM public.txn_pending_unrotated;
DROP TABLE public.txn_pending_unrotated;

-- Empties every partition that is neither the current period's nor the
-- previous one's, still has storage and holds no row. Never waits for a
-- lock: a partition someone uses is counted `busy`, one still holding a
-- row (a dataset that is not being stamped) `occupied`; both are left for
-- the next call (the sweeper calls it every period on every node). Lock order: one
-- partition at a time, NOWAIT, so it never waits and never deadlocks.
-- Truncating hides deleted rows from snapshots older than the TRUNCATE
-- that read the partition afterwards (TRUNCATE is not MVCC-safe); no
-- reader of the queue keeps such a snapshot (decision, "Readers").
CREATE FUNCTION liberty_write.reclaim_pending(OUT truncated int, OUT busy int,
                                                OUT occupied int)
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_ring    int := liberty_write.pending_ring();
  v_current int := liberty_write.pending_slot_at(clock_timestamp());
  v_part    text;
  v_live    boolean;
BEGIN
  -- The emptiness check must read a snapshot taken after the lock.
  PERFORM liberty_write.assert_read_committed('liberty_write.reclaim_pending');
  -- Commit without waiting for the WAL flush: the lock it holds stops
  -- every sequencer, so it must end fast. Losing the commit in a crash
  -- loses only the truncate (the rows were deleted durably before), and
  -- any later durable commit flushes it first (WAL is written in order).
  -- Call it in a transaction of its own, as the sweeper does.
  PERFORM set_config('synchronous_commit', 'off', true);
  truncated := 0;
  busy := 0;
  occupied := 0;
  FOR v_ahead IN 1 .. v_ring - 2 LOOP
    v_part := liberty_write.pending_partition((v_current + v_ahead) % v_ring);
    CONTINUE WHEN pg_relation_size(v_part::regclass) = 0;
    BEGIN
      EXECUTE format('LOCK TABLE %s IN ACCESS EXCLUSIVE MODE NOWAIT', v_part);
      EXECUTE format('SELECT EXISTS (SELECT FROM %s)', v_part) INTO v_live;
      IF v_live THEN
        occupied := occupied + 1;
      ELSE
        EXECUTE format('TRUNCATE %s', v_part);
        truncated := truncated + 1;
      END IF;
    EXCEPTION WHEN lock_not_available THEN
      busy := busy + 1;
    END;
  END LOOP;
END
$$;
