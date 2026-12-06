-- One home for the family lock order (Plan-Task: Q4a; audit rows
-- `store/lock-order-sql-copies` and `store/lock-class-registry`; decision
-- `2026-12-12-sql-structure-rules` rules 6-8). Human review: transactions
-- and concurrency (the lock order of every commit).
--
-- `liberty_write.take_family_locks` takes Tier 3 of the global lock order
-- (its one documented home: the `//!` header of `liberty-store`'s
-- `src/locks.rs`): every family key once, in ascending `bigint` order,
-- alone for `p_lock_bases` and shared for the families of `p_ids` and for
-- `p_extra_shared` (bases, such as `_.releases.<r>`). A key named in both
-- is held alone. The keys are walked in a plpgsql loop, so the order does
-- not depend on where the planner puts a volatile call (review N2); the
-- Rust callers used a `MATERIALIZED` CTE scan instead, which relied on
-- the scan keeping its `ORDER BY`.
--
-- `take_commit_locks` (0080's definition, replaced whole: merged migrations
-- are never edited) keeps its checks and Tier 1, and takes Tier 3 through
-- this function instead of its own copy of the loop.
CREATE FUNCTION liberty_write.take_family_locks(
  p_ds int, p_lock_bases text[], p_ids text[], p_extra_shared text[]
) RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_key record;
BEGIN
  IF p_ds IS NULL OR p_lock_bases IS NULL OR p_ids IS NULL OR p_extra_shared IS NULL THEN
    RAISE EXCEPTION 'take_family_locks: NULL arguments' USING ERRCODE = '22023';
  END IF;
  FOR v_key IN
    SELECT f.k, bool_or(f.alone) AS alone
      FROM (SELECT liberty_write.family_lock_key(p_ds, b) AS k, true AS alone
              FROM unnest(p_lock_bases) AS b
            UNION ALL
            SELECT liberty_write.family_lock_key(p_ds, liberty_sql.base_id(x)), false
              FROM unnest(p_ids) AS x
            UNION ALL
            SELECT liberty_write.family_lock_key(p_ds, r), false
              FROM unnest(p_extra_shared) AS r) AS f
     GROUP BY f.k
     ORDER BY f.k
  LOOP
    IF v_key.alone THEN
      PERFORM pg_advisory_xact_lock(v_key.k);
    ELSE
      PERFORM pg_advisory_xact_lock_shared(v_key.k);
    END IF;
  END LOOP;
END
$$;
REVOKE ALL ON FUNCTION liberty_write.take_family_locks(int, text[], text[], text[]) FROM PUBLIC;

CREATE OR REPLACE FUNCTION liberty_write.take_commit_locks(p_ds int, p_lock_bases text[], p_ids text[])
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
DECLARE
  v_outside text;
BEGIN
  IF p_lock_bases IS NULL OR p_ids IS NULL THEN
    RAISE EXCEPTION 'take_commit_locks: NULL arguments' USING ERRCODE = '22023';
  END IF;
  IF cardinality(p_lock_bases) > 0 THEN
    SELECT x INTO v_outside FROM unnest(p_ids) AS x
     WHERE NOT (liberty_sql.base_id(x) = ANY (p_lock_bases)) LIMIT 1;
    IF FOUND THEN
      RAISE EXCEPTION 'commit_txn: % is outside the locked families %', v_outside, p_lock_bases
        USING ERRCODE = '22023';
    END IF;
  END IF;
  -- The dataset (or collaboration store): alive for as long as this transaction runs.
  PERFORM pg_advisory_xact_lock_shared(liberty_write.dataset_lock_class(), p_ds);
  IF p_ds > 0 THEN
    PERFORM 1 FROM public.datasets WHERE dataset_id = p_ds AND deleted_at IS NULL;
  ELSE
    PERFORM 1 FROM public.collaboration_stores WHERE dataset_id = p_ds AND deleted_at IS NULL;
  END IF;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'dataset % does not exist', p_ds USING ERRCODE = 'OL004';
  END IF;
  PERFORM liberty_write.take_family_locks(p_ds, p_lock_bases, p_ids, '{}');
END
$$;
