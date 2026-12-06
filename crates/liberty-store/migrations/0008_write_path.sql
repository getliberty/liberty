-- The write path D*, "commit, then sequence" (write-path design v2, WPD
-- §5-§6; decision 2026-12-04-m2-write-path-provisional). Moved here from
-- the G1 bench's candidate SQL (`git mv`): this file is the only copy; the
-- bench calls these functions and keeps only the fallback A and its
-- layout variants. The tables are 0003's.
--
-- Error codes the functions raise (`write::error_map` maps them, C2):
--   OL001 a revision precondition failed (`rev = expected` matched no row),
--         or a locked family changed since the plan read it
--   OL002 a created document exists
--   OL003 the transaction id exists
--   OL004 the dataset does not exist or is tombstoned
--   OL900 the sequencer's chain or row-count assertion failed (nothing stamped)
--   OL901 called below READ COMMITTED
--   22023 a malformed call (NULL or unequal arrays, ids out of order, an
--         unknown write)
--   55000 a purge of a dataset that is not tombstoned
-- Every function is VOLATILE plpgsql and runs as one autocommit statement:
-- no lock is held across a client round trip.
--
-- Schema `liberty_write`, not `liberty`: a schema named like the dev role
-- captures unqualified CREATEs (0001). WPD spells these `liberty.*`.
CREATE SCHEMA liberty_write;

-- The log keeps mutations and effects as written (a `set` object's key
-- order is its application order): `text`, like `documents.body`, lz4 on
-- the parent and on every partition. A type change resets the compression
-- of every partition and `SET COMPRESSION` on a partitioned table changes
-- only the parent, so the rewrite runs with lz4 as the default and each
-- partition is set explicitly (review M1; test
-- `log_and_body_columns_compress_with_lz4`). A partition created later
-- (W4/M5 retention) must set lz4 the same way.
SET LOCAL default_toast_compression = 'lz4';
ALTER TABLE public.txn_log
  ALTER COLUMN mutations TYPE text USING mutations::text,
  ALTER COLUMN effects TYPE text USING effects::text;
ALTER TABLE public.txn_log
  ALTER COLUMN mutations SET COMPRESSION lz4,
  ALTER COLUMN effects SET COMPRESSION lz4;
ALTER TABLE public.txn_log_default
  ALTER COLUMN mutations SET COMPRESSION lz4,
  ALTER COLUMN effects SET COMPRESSION lz4;

-- Advisory locks, the one list of their key spaces (audit
-- `pg/advisory-key-space`; test `family_locks_use_the_single_key_form`):
--   two-key `(class, key)` form:
--     (seq_lock_class() = 0, dataset id)       the sequencer
--     (dataset_lock_class() = 1, dataset id)   a dataset's life: every
--                                              commit shares it, the purge
--                                              and the row delete hold it
--                                              alone
--     (0x41535354, blob key)                   asset blobs (`assets::blobs`)
--   one-`bigint` form (a different lock tag, never meets the above):
--     family_lock_key(dataset id, base id)     document families: every
--                                              commit shares the families
--                                              it writes; an action holds
--                                              the families it reads alone
-- Advisory locks live in the lock manager's memory: no WAL, no MultiXact.
CREATE FUNCTION liberty_write.seq_lock_class() RETURNS int
  LANGUAGE sql IMMUTABLE PARALLEL SAFE RETURN 0;

CREATE FUNCTION liberty_write.dataset_lock_class() RETURNS int
  LANGUAGE sql IMMUTABLE PARALLEL SAFE RETURN 1;

CREATE FUNCTION liberty_write.family_lock_key(p_ds int, p_base text) RETURNS bigint
  LANGUAGE sql IMMUTABLE PARALLEL SAFE
  RETURN (p_ds::bigint << 32) | (pg_catalog.hashtext(p_base)::bigint & 4294967295);

-- The tables a commit writes carry no foreign key to `datasets`: each
-- insert would take `FOR KEY SHARE` on the one dataset row, and two
-- overlapping commits turn its `xmax` into a MultiXact (SLRU waits, a dirty
-- `datasets` page and MultiXact-age freezes of every table; audit
-- `pg/fk-dataset-multixact`). The invariant they kept, "no row outlives its
-- dataset", is kept by the dataset lock instead (review H1; human review:
-- concurrency):
--   - `commit_txn` takes the dataset lock shared and then reads (without a
--     row lock) that the dataset exists and is not tombstoned (OL004);
--   - the purge (MD4): tombstone the dataset (`deleted_at`, 0020), call
--     `purge_dataset_rows` until it returns 0, then delete the row. Each
--     purge call and the row delete take the dataset lock exclusively, so
--     they wait for every commit in flight; a commit that starts later sees
--     the tombstone. The delete guard below refuses (23503) while rows
--     remain.
ALTER TABLE public.documents DROP CONSTRAINT documents_dataset_id_fkey;
ALTER TABLE public.txn_index DROP CONSTRAINT txn_index_dataset_id_fkey;
ALTER TABLE public.txn_pending DROP CONSTRAINT txn_pending_dataset_id_fkey;
ALTER TABLE public.txn_seq DROP CONSTRAINT txn_seq_dataset_id_fkey;
ALTER TABLE public.txn_log DROP CONSTRAINT txn_log_dataset_id_fkey;

-- Deletes up to `p_limit` rows of each write-path table of the tombstoned
-- dataset `p_ds` (documents in id order) and returns how many it deleted:
-- the purge loops until 0, one bounded transaction per call (review L3).
-- Refuses a live dataset (55000).
CREATE FUNCTION liberty_write.purge_dataset_rows(p_ds int, p_limit int) RETURNS bigint
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v_n     bigint;
  v_total bigint := 0;
BEGIN
  IF p_limit IS NULL OR p_limit < 1 THEN
    RAISE EXCEPTION 'p_limit must be positive' USING ERRCODE = '22023';
  END IF;
  PERFORM pg_advisory_xact_lock(liberty_write.dataset_lock_class(), p_ds);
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

-- The guard: a dataset row with rows left is not deleted (23503, as the
-- foreign keys answered). It holds the dataset lock alone first, so it
-- waits for every commit in flight and then sees their rows. Deletes of
-- datasets are rare; each probe is one primary-key prefix lookup.
CREATE FUNCTION liberty_write.dataset_has_no_rows() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  PERFORM pg_advisory_xact_lock(liberty_write.dataset_lock_class(), OLD.dataset_id);
  IF EXISTS (SELECT 1 FROM public.documents WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_index WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_pending WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_seq WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_log WHERE dataset_id = OLD.dataset_id) THEN
    RAISE EXCEPTION 'dataset % still has rows; purge them first', OLD.dataset_id
      USING ERRCODE = '23503',
            HINT = 'tombstone it, then SELECT liberty_write.purge_dataset_rows(<dataset_id>, <limit>) until 0';
  END IF;
  RETURN OLD;
END
$$;
CREATE TRIGGER dataset_has_no_rows BEFORE DELETE ON public.datasets
  FOR EACH ROW EXECUTE FUNCTION liberty_write.dataset_has_no_rows();

-- The documents of dataset `p_ds` that break what the writer guarantees
-- and no check enforces without a parse (0007): the body is a JSON object
-- whose `_id`, `_type` and `_rev` are the row's `id`, `type` and `rev`, and
-- whose shadow is `idx` (review M3). A full scan that parses every body:
-- for an operator or a consistency job, never a request path.
CREATE FUNCTION liberty_write.inconsistent_documents(p_ds int) RETURNS SETOF text
LANGUAGE sql STABLE
BEGIN ATOMIC
  SELECT d.id FROM public.documents d
   WHERE d.dataset_id = p_ds
     AND CASE WHEN d.body IS JSON OBJECT
              THEN (d.body::jsonb ->> '_id') IS DISTINCT FROM d.id
                OR (d.body::jsonb ->> '_type') IS DISTINCT FROM d.type
                OR (d.body::jsonb ->> '_rev') IS DISTINCT FROM d.rev
                OR liberty_sql.shadow(d.body::jsonb) IS DISTINCT FROM d.idx
              ELSE true END
   ORDER BY d.id;
END;

-- `txn_index.doc_ids` has no reader yet; its GIN index would put a pending
-- list flush on random commits (audit `pg/gin-doc-ids-unread`). History
-- (W13, bench HB1) adds the index its reads need.
DROP INDEX public.txn_index_doc;

-- Both functions below read a fresh snapshot per statement: the optimistic
-- `rev = expected` writes, the family re-check and the sequencer's selects
-- are wrong under REPEATABLE READ or SERIALIZABLE (W4 brief D3). A `SET`
-- clause cannot change the isolation level after the snapshot, so they
-- assert it (OL901).
CREATE FUNCTION liberty_write.assert_read_committed(p_caller text) RETURNS void
LANGUAGE plpgsql STABLE AS $$
BEGIN
  IF pg_catalog.current_setting('transaction_isolation') <> 'read committed' THEN
    RAISE EXCEPTION '% needs READ COMMITTED, got %',
      p_caller, pg_catalog.current_setting('transaction_isolation') USING ERRCODE = 'OL901';
  END IF;
END
$$;

-- One document write of a transaction. `p_op`: 'u' update, 'c' create,
-- 'd' delete. `p_body` is the stored text, `p_idx` its shadow
-- (`documents::shadow`); both unused for a delete. Raises OL001/OL002 on a
-- row-count mismatch. A function of its own, not inlined into commit_txn
-- (W4 brief D6): the write-path bench swaps it per storage layout; W10
-- measures the nested call.
CREATE FUNCTION liberty_write.write_doc(
  p_ds int, p_txn text, p_at timestamptz, p_created timestamptz, p_op text, p_id text,
  p_expected text, p_type text, p_body text, p_idx text
) RETURNS void
LANGUAGE plpgsql VOLATILE AS $$
BEGIN
  CASE p_op
  WHEN 'u' THEN
    UPDATE public.documents
       SET body = p_body, idx = p_idx::jsonb, type = p_type, rev = p_txn, updated_at = p_at
     WHERE dataset_id = p_ds AND id = p_id AND rev = p_expected;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'revision of % is not %', p_id, p_expected USING ERRCODE = 'OL001';
    END IF;
  WHEN 'c' THEN
    INSERT INTO public.documents (dataset_id, id, type, rev, created_at, updated_at, body, idx)
    VALUES (p_ds, p_id, p_type, p_txn, p_created, p_at, p_body, p_idx::jsonb)
    ON CONFLICT DO NOTHING;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'document % exists', p_id USING ERRCODE = 'OL002';
    END IF;
  WHEN 'd' THEN
    DELETE FROM public.documents WHERE dataset_id = p_ds AND id = p_id AND rev = p_expected;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'revision of % is not %', p_id, p_expected USING ERRCODE = 'OL001';
    END IF;
  ELSE
    RAISE EXCEPTION 'unknown write %', p_op USING ERRCODE = '22023';
  END CASE;
END
$$;

-- Commits one transaction (WPD §6 step 4). The write arrays describe one
-- document each, in strictly ascending id order (asserted: deadlock
-- freedom does not rest on the caller); `p_expected` is '' for a create.
-- Every array is non-NULL and the write arrays share one length, as do the
-- family arrays (22023 otherwise: a caller bug is not a race; review L1).
--
-- Locks, all transaction-level advisory locks taken in one pass in key
-- order: the dataset lock shared (then the dataset must be live, OL004);
-- every family the transaction writes, shared; and `p_lock_bases`, the
-- families an action read, exclusively. So an action's family is stable
-- from its re-check to its commit: a plain mutation that writes a member
-- waits for the action, and the action re-checks under its lock that
-- `p_family_ids`/`p_family_revs` (every member the plan read, with its
-- `_rev`) are still the whole family (OL001; W4 brief D2, review M2).
-- Returns the hint (`pg_current_wal_insert_lsn()` read after every lock
-- and row write) as text. Human review: transactions and concurrency.
CREATE FUNCTION liberty_write.commit_txn(
  p_ds int, p_txn text, p_at timestamptz, p_author text,
  p_lock_bases text[], p_family_ids text[], p_family_revs text[],
  p_ops text[], p_ids text[], p_expected text[], p_created timestamptz[], p_types text[],
  p_bodies text[], p_idx text[], p_mutations text, p_effects text
) RETURNS text
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
  v_lsn pg_lsn;
  v_n   int := cardinality(p_ids);
  v_key record;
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
  -- a. The dataset: alive for as long as this transaction runs.
  PERFORM pg_advisory_xact_lock_shared(liberty_write.dataset_lock_class(), p_ds);
  PERFORM 1 FROM public.datasets WHERE dataset_id = p_ds AND deleted_at IS NULL;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'dataset % does not exist', p_ds USING ERRCODE = 'OL004';
  END IF;
  -- b. C2: a committed transaction id answers "exists" before any conflict
  -- (a concurrent one is caught by the `txn_index` insert, e.).
  PERFORM 1 FROM public.txn_index WHERE dataset_id = p_ds AND txn_id = p_txn;
  IF FOUND THEN
    RAISE EXCEPTION 'transaction % exists', p_txn USING ERRCODE = 'OL003';
  END IF;
  -- c. Family locks in one global order, by key (so hash collisions cannot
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

-- One sequencer cycle (WPD §6, C3). Separate statements, so each reads a
-- fresh READ COMMITTED snapshot taken after the lock was granted. Never
-- fold the lock and the selects into one statement. Commits with the
-- session's `synchronous_commit` (on, WPD §7.1). Returns the dataset's
-- highest seq and how many rows this cycle stamped.
CREATE FUNCTION liberty_write.sequence(p_ds int, p_limit int,
                                        OUT hi bigint, OUT stamped bigint)
LANGUAGE plpgsql VOLATILE AS $$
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
  -- 2. the next seq, under the lock
  SELECT coalesce(max(seq), 0) INTO v_base FROM public.txn_seq WHERE dataset_id = p_ds;
  -- 3. the pending rows in hint order
  SELECT array_agg(s.txn_id ORDER BY s.hint_lsn, s.txn_id), array_agg(s.hint_lsn ORDER BY s.hint_lsn, s.txn_id)
    INTO v_txns, v_lsns
    FROM (SELECT p.txn_id, p.hint_lsn FROM public.txn_pending p
           WHERE p.dataset_id = p_ds ORDER BY p.hint_lsn, p.txn_id LIMIT p_limit) AS s;
  IF v_txns IS NULL THEN
    hi := v_base; stamped := 0;
    RETURN;
  END IF;
  -- 4. chain assertion: no previous revision is still waiting to be
  -- stamped behind this batch. A predecessor that never was in this log
  -- (imported, pruned by retention) is not waiting (W4 brief D4).
  SELECT count(*) INTO v_bad
    FROM unnest(v_txns) WITH ORDINALITY AS b(txn_id, ord)
    JOIN public.txn_index i ON i.dataset_id = p_ds AND i.txn_id = b.txn_id
    CROSS JOIN LATERAL unnest(i.prev_revs) AS pr(rev)
   WHERE pr.rev <> ''
     AND EXISTS (SELECT 1 FROM public.txn_pending p WHERE p.dataset_id = p_ds AND p.txn_id = pr.rev)
     AND NOT EXISTS (SELECT 1 FROM unnest(v_txns) WITH ORDINALITY AS e(txn_id, o)
                      WHERE e.txn_id = pr.rev AND e.o < b.ord);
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
  -- 6. dequeue
  DELETE FROM public.txn_pending p
   USING unnest(v_lsns, v_txns) AS d(hint_lsn, txn_id)
   WHERE p.dataset_id = p_ds AND p.hint_lsn = d.hint_lsn AND p.txn_id = d.txn_id;
  GET DIAGNOSTICS v_n = ROW_COUNT;
  IF v_n <> cardinality(v_txns) THEN
    RAISE EXCEPTION 'dequeued % of % rows', v_n, cardinality(v_txns) USING ERRCODE = 'OL900';
  END IF;
  hi := v_base + cardinality(v_txns); stamped := cardinality(v_txns);
END
$$;

-- Privileges and name resolution (W4 brief D7): only the owner (the
-- migrating role) calls the write path until the role split (§6), and the
-- PL/pgSQL functions resolve names in `pg_catalog` only, so an object in a
-- caller's schema cannot stand in for a built-in. Every relation and
-- function they use is schema-qualified.
REVOKE ALL ON SCHEMA liberty_write FROM PUBLIC;
REVOKE ALL ON ALL FUNCTIONS IN SCHEMA liberty_write FROM PUBLIC;
ALTER DEFAULT PRIVILEGES IN SCHEMA liberty_write REVOKE EXECUTE ON FUNCTIONS FROM PUBLIC;
ALTER FUNCTION liberty_write.assert_read_committed(text) SET search_path = pg_catalog, pg_temp;
ALTER FUNCTION liberty_write.write_doc(int, text, timestamptz, timestamptz, text, text, text, text,
                                        text, text) SET search_path = pg_catalog, pg_temp;
ALTER FUNCTION liberty_write.commit_txn(int, text, timestamptz, text, text[], text[], text[],
                                         text[], text[], text[], timestamptz[], text[], text[],
                                         text[], text, text) SET search_path = pg_catalog, pg_temp;
ALTER FUNCTION liberty_write.sequence(int, int) SET search_path = pg_catalog, pg_temp;
ALTER FUNCTION liberty_write.dataset_has_no_rows() SET search_path = pg_catalog, pg_temp;
ALTER FUNCTION liberty_write.purge_dataset_rows(int, int) SET search_path = pg_catalog, pg_temp;
