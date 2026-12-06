-- G9/B2: one node leads a busy dataset's sequencing, so the other nodes
-- stop queueing behind its cycles on the sequencer lock (decision
-- 2026-12-18-lead-busy-dataset-sequencing). Human review: transactions
-- and concurrency.
--
-- `sequence` is unchanged and stays the only thing that orders the log:
-- its transaction lock serializes every cycle. The lease decides only who
-- calls it. A node that finds another node's live lease returns without
-- touching the lock, because the holder promises one more cycle after
-- that read: it runs again after every cycle that stamped, and the cycle
-- that releases the lease is followed by one more. A lease never makes a
-- cycle correct or incorrect; a stale or false one costs a wait for the
-- sweeper, which forces its cycles through any lease.
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- Unlogged: a lease is advice about live processes. Its writes add no WAL,
-- so renewing it inside a stamping cycle and releasing it in an empty one
-- never wait for a flush, and a crash or failover starts without leases.
-- Rows exist only while a node leads (the release deletes); a leader that
-- dies leaves one expired row that the next claim on its dataset takes.
CREATE UNLOGGED TABLE public.sequencer_lease (
  dataset_id int PRIMARY KEY,
  node       uuid NOT NULL,
  expires_at timestamptz NOT NULL
);

-- One cycle of dataset `p_ds` for node `p_node`: `sequence`'s `hi` (NULL
-- when deferred) and `stamped`, and what it did to the lease (`lease`):
--   deferred  another node's lease is live: nothing done, no lock taken
--   leading   stamped and now holds the lease for `p_lease_secs`: run again
--   released  held the lease and stamped nothing: released it, run once more
--   none      ran without the lease: run again only after a full batch
-- A cycle claims the lease when it stamped after waiting for the lock
-- (another cycle was running: a convoy is forming), and renews it when it
-- stamped as the holder. It never takes another node's live lease. A
-- `p_force`d cycle (the sweeper, a synchronous flush) never defers.
--
-- Lock order: the sequencer lock (`try` first, only to see contention,
-- then `sequence` waits for it), then the lease row. Nothing that holds
-- the lease row waits for the sequencer lock.
CREATE FUNCTION liberty_write.sequence_led(p_ds int, p_limit int, p_node uuid,
                                             p_lease_secs float8, p_force boolean,
                                             OUT hi bigint, OUT stamped bigint,
                                             OUT lease text)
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
