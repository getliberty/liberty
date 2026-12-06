-- One home for the commit's lock order (M2-W9 review, audit
-- `store/action-retry-starvation`): `take_commit_locks` takes what a commit
-- locks, in the one order every commit takes it: the dataset lock shared
-- (then the dataset must be live, OL004), then every family in key order,
-- exclusively for `p_lock_bases` (the families an action read) and shared
-- for the families of `p_ids` (the documents it writes). `commit_txn`
-- calls it, and so does the last attempt of an actions request
-- (`write::commit::locked`), which locks before it reads and then calls
-- `commit_txn` in the same transaction: the locks it already holds are
-- granted again at once.
--
-- When `p_lock_bases` is not empty (an actions commit), every written id
-- must belong to one of those families: a write outside them would take a
-- family lock after the ones held, out of the global order, and could
-- deadlock with another commit. Expansion writes only family members
-- (`liberty-mutate` test `actions::families`), so this is an invariant: it
-- raises `22023` (a malformed call, mapped to `StoreError::Invariant`),
-- never a lock wait.
--
-- `commit_txn` is replaced whole (0008 is merged and never edited); only
-- steps a. and c. changed: they are `take_commit_locks`. Number 0071: the
-- M2 write block (0007-0009) is full; 0070-0079 is M2's history block
-- (decision 2026-12-04-mgmt-plane-scope, "Migration blocks"), whose
-- function this does not touch. Human review: transactions and
-- concurrency (the lock order of every commit).
CREATE FUNCTION liberty_write.take_commit_locks(p_ds int, p_lock_bases text[], p_ids text[])
RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v_key record;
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
  -- The dataset: alive for as long as this transaction runs.
  PERFORM pg_advisory_xact_lock_shared(liberty_write.dataset_lock_class(), p_ds);
  PERFORM 1 FROM public.datasets WHERE dataset_id = p_ds AND deleted_at IS NULL;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'dataset % does not exist', p_ds USING ERRCODE = 'OL004';
  END IF;
  -- Family locks in one global order, by key (so hash collisions cannot
  -- invert the order between two transactions); a loop, so the order does
  -- not depend on where the planner puts a volatile call (review N2).
  FOR v_key IN
    SELECT f.k, bool_or(f.alone) AS alone
      FROM (SELECT liberty_write.family_lock_key(p_ds, b) AS k, true AS alone
              FROM unnest(p_lock_bases) AS b
            UNION ALL
            SELECT liberty_write.family_lock_key(p_ds, liberty_sql.base_id(x)), false
              FROM unnest(p_ids) AS x) AS f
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

CREATE OR REPLACE FUNCTION liberty_write.commit_txn(
  p_ds int, p_txn text, p_at timestamptz, p_author text,
  p_lock_bases text[], p_family_ids text[], p_family_revs text[],
  p_ops text[], p_ids text[], p_expected text[], p_created timestamptz[], p_types text[],
  p_bodies text[], p_idx text[], p_mutations text, p_effects text
) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v_lsn pg_lsn;
  v_n   int := cardinality(p_ids);
BEGIN
  PERFORM liberty_write.assert_read_committed('liberty_write.commit_txn');
  IF p_lock_bases IS NULL OR p_family_ids IS NULL OR p_family_revs IS NULL OR p_ops IS NULL
     OR p_ids IS NULL OR p_expected IS NULL OR p_created IS NULL OR p_types IS NULL
     OR p_bodies IS NULL OR p_idx IS NULL
     OR cardinality(p_family_ids) <> cardinality(p_family_revs)
     OR cardinality(p_ops) <> v_n OR cardinality(p_expected) <> v_n
     OR cardinality(p_created) <> v_n OR cardinality(p_types) <> v_n
     OR cardinality(p_bodies) <> v_n OR cardinality(p_idx) <> v_n THEN
    RAISE EXCEPTION 'commit_txn: NULL or mismatched array arguments' USING ERRCODE = '22023';
  END IF;
  IF EXISTS (SELECT 1 FROM (SELECT u.x, lag(u.x) OVER (ORDER BY u.o) AS prev
                              FROM unnest(p_ids) WITH ORDINALITY AS u(x, o)) AS s
              WHERE s.prev IS NOT NULL AND NOT (s.prev COLLATE "C" < s.x COLLATE "C")) THEN
    RAISE EXCEPTION 'p_ids must be strictly ascending' USING ERRCODE = '22023';
  END IF;
  -- a. + c. The dataset (alive) and the families, in the one order.
  PERFORM liberty_write.take_commit_locks(p_ds, p_lock_bases, p_ids);
  -- b. C2: a committed transaction id answers "exists" before any conflict
  -- (a concurrent one is caught by the `txn_index` insert, e.).
  PERFORM 1 FROM public.txn_index WHERE dataset_id = p_ds AND txn_id = p_txn;
  IF FOUND THEN
    RAISE EXCEPTION 'transaction % exists', p_txn USING ERRCODE = 'OL003';
  END IF;
  IF cardinality(p_lock_bases) > 0 AND (
       EXISTS (SELECT 1 FROM public.documents d
                WHERE d.dataset_id = p_ds AND d.base_id = ANY (p_lock_bases)
                  AND NOT EXISTS (SELECT 1 FROM unnest(p_family_ids, p_family_revs) AS e(id, rev)
                                   WHERE e.id = d.id AND e.rev = d.rev))
    OR EXISTS (SELECT 1 FROM unnest(p_family_ids, p_family_revs) AS e(id, rev)
                WHERE NOT EXISTS (SELECT 1 FROM public.documents d
                                   WHERE d.dataset_id = p_ds AND d.id = e.id AND d.rev = e.rev))) THEN
    RAISE EXCEPTION 'family of % changed since read', p_lock_bases USING ERRCODE = 'OL001';
  END IF;
  -- d. The documents, in id order.
  FOR i IN 1 .. v_n LOOP
    PERFORM liberty_write.write_doc(p_ds, p_txn, p_at, p_created[i], p_ops[i], p_ids[i],
                                     p_expected[i], p_types[i], p_bodies[i], p_idx[i]);
  END LOOP;
  -- e. The hint, read once after every lock and row write above; then the
  -- id claim: a concurrent commit of the same id holds the key, so wait for
  -- it and answer OL003 like b. (audit `pg/txn-id-unique-race`), before the
  -- payload is written.
  v_lsn := pg_current_wal_insert_lsn();
  INSERT INTO public.txn_index (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
  VALUES (p_ds, p_txn, p_at, v_lsn, p_ids, p_expected)
  ON CONFLICT (dataset_id, txn_id) DO NOTHING;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'transaction % exists', p_txn USING ERRCODE = 'OL003';
  END IF;
  -- f. The payload, then (last) the stamping queue. No NOTIFY (WPD §7.2).
  INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
  VALUES (p_ds, p_txn, p_at, p_author, p_mutations, p_effects);
  INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id) VALUES (p_ds, v_lsn, p_txn);
  RETURN v_lsn::text;
END
$$;

-- As 0008 (W4 brief D7): names resolve in `pg_catalog` only, and only the
-- owner calls the write path.
REVOKE ALL ON FUNCTION liberty_write.take_commit_locks(int, text[], text[]) FROM PUBLIC;
ALTER FUNCTION liberty_write.take_commit_locks(int, text[], text[])
  SET search_path = pg_catalog, pg_temp;
ALTER FUNCTION liberty_write.commit_txn(int, text, timestamptz, text, text[], text[], text[],
                                         text[], text[], text[], timestamptz[], text[], text[],
                                         text[], text, text) SET search_path = pg_catalog, pg_temp;
