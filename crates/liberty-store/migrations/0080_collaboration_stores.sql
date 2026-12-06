-- Organization-scoped collaboration stores for Comments v2
-- (decision 2026-12-11-comments-v2-collaboration-store; migration block
-- 0080-0089).
--
-- Each organization gets a negative identity `dataset_id` (`<= -1`),
-- mathematically disjoint from `public.datasets` (`>= 1`). Content datasets,
-- `live_datasets`, and Comments v1 `<ds>-comments` addon datasets are never
-- altered, while collaboration stores reuse 100% of `documents`, `txn_index`,
-- `txn_log`, `txn_pending`, `txn_seq`, pushdown, the write path, and listen.
--
-- Human review: transactions and concurrency (lock order of `take_commit_locks`
-- and `purge_dataset_rows` preserved verbatim from 0071 and 0073; per-thread
-- collaboration lock class 4 sits strictly between Tier 1 dataset lock class 1
-- and Tier 3 family locks).

CREATE TABLE public.collaboration_stores (
  organization_id text COLLATE "C" PRIMARY KEY REFERENCES public.organizations ON DELETE CASCADE,
  dataset_id int GENERATED ALWAYS AS IDENTITY
    (START WITH -1 INCREMENT BY -1 MINVALUE -2147483647 MAXVALUE -1) NOT NULL UNIQUE,
  deleted_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now()
);

-- Partial indexes over collaboration comments only (zero write overhead on
-- content datasets where `dataset_id > 0`). Explicit `COLLATE "C"` matches
-- `documents.id` and allows PG18's predicate prover to use the index on both
-- custom and generic plans.
CREATE INDEX documents_collab_parent
  ON public.documents (dataset_id, (((body)::jsonb ->> 'parentCommentId') COLLATE "C"), id)
  WHERE dataset_id < 0 AND type = 'sanity.comment' AND ((body)::jsonb ->> 'parentCommentId') IS NOT NULL;

CREATE INDEX documents_collab_target_ref
  ON public.documents (dataset_id, (((body)::jsonb #>> '{target,document,_ref}') COLLATE "C"))
  WHERE dataset_id < 0 AND type = 'sanity.comment';

-- Guard: a collaboration store row with rows left in any write-path table
-- cannot be deleted (23503), reusing the exact same trigger as `datasets`.
CREATE TRIGGER collaboration_store_has_no_rows
  BEFORE DELETE ON public.collaboration_stores
  FOR EACH ROW EXECUTE FUNCTION liberty_write.dataset_has_no_rows();

-- Identical to 0071_commit_locks.sql except the liveness probe branches on the
-- sign of `p_ds`: positive ids live in `public.datasets`, negative ids live in
-- `public.collaboration_stores`.
CREATE OR REPLACE FUNCTION liberty_write.take_commit_locks(p_ds int, p_lock_bases text[], p_ids text[])
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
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

-- Identical to 0073_history_snapshots.sql except the live-check branches on
-- `p_ds > 0` (`datasets`) vs `p_ds <= 0` (`collaboration_stores`).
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
  PERFORM pg_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
  IF p_ds > 0 THEN
    IF EXISTS (SELECT 1 FROM public.datasets WHERE dataset_id = p_ds AND deleted_at IS NULL) THEN
      RAISE EXCEPTION 'dataset % is live; tombstone it before purging', p_ds
        USING ERRCODE = '55000';
    END IF;
  ELSE
    IF EXISTS (SELECT 1 FROM public.collaboration_stores WHERE dataset_id = p_ds AND deleted_at IS NULL) THEN
      RAISE EXCEPTION 'collaboration store % is live; tombstone it before purging', p_ds
        USING ERRCODE = '55000';
    END IF;
  END IF;
  DELETE FROM public.history_snapshots t USING (
    SELECT doc_id, seq FROM public.history_snapshots WHERE dataset_id = p_ds
     ORDER BY doc_id, seq LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.doc_id = k.doc_id AND t.seq = k.seq;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.history_retention WHERE dataset_id = p_ds;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.txn_pending t USING (
    SELECT hint_lsn, txn_id FROM public.txn_pending WHERE dataset_id = p_ds
     ORDER BY hint_lsn, txn_id LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.hint_lsn = k.hint_lsn AND t.txn_id = k.txn_id;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.txn_seq t USING (
    SELECT seq FROM public.txn_seq WHERE dataset_id = p_ds ORDER BY seq LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.seq = k.seq;
  GET DIAGNOSTICS v_n = ROW_COUNT; v_total := v_total + v_n;
  DELETE FROM public.txn_docs t USING (
    SELECT base_id, seq, doc_id FROM public.txn_docs WHERE dataset_id = p_ds
     ORDER BY base_id, seq, doc_id LIMIT p_limit) AS k
   WHERE t.dataset_id = p_ds AND t.base_id = k.base_id AND t.seq = k.seq AND t.doc_id = k.doc_id;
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

-- Advisory lock class for per-thread collaboration mutations (`(4, hash)`).
-- Global lock classes: 0 = sequencer, 1 = dataset/store life, 2 = release
-- limit, 3 = release schedule, 4 = collaboration thread, 0x41535354 = blob.
CREATE FUNCTION liberty_write.collab_thread_lock_class() RETURNS int
  LANGUAGE sql IMMUTABLE PARALLEL SAFE AS 'SELECT 4';

-- Acquires the collaboration store liveness lock (Tier 1 shared) and the
-- exclusive per-thread lock (Tier 2) in strict global lock order before
-- reading/planning/committing replies or parent cascades in one transaction.
CREATE FUNCTION liberty_write.take_collab_thread_lock(p_ds int, p_root_id text)
RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF p_ds IS NULL OR p_ds >= 0 OR p_root_id IS NULL THEN
    RAISE EXCEPTION 'take_collab_thread_lock: invalid arguments' USING ERRCODE = '22023';
  END IF;
  PERFORM pg_advisory_xact_lock_shared(liberty_write.dataset_lock_class(), p_ds);
  PERFORM 1 FROM public.collaboration_stores WHERE dataset_id = p_ds AND deleted_at IS NULL;
  IF NOT FOUND THEN
    RAISE EXCEPTION 'dataset % does not exist', p_ds USING ERRCODE = 'OL004';
  END IF;
  PERFORM pg_advisory_xact_lock(
    liberty_write.collab_thread_lock_class(),
    hashtext(p_ds::text || ':' || p_root_id)
  );
END
$$;

REVOKE ALL ON FUNCTION liberty_write.take_commit_locks(int, text[], text[]) FROM PUBLIC;
REVOKE ALL ON FUNCTION liberty_write.purge_dataset_rows(int, int) FROM PUBLIC;
REVOKE ALL ON FUNCTION liberty_write.take_collab_thread_lock(int, text) FROM PUBLIC;
