-- Periodic document snapshots and history retention watermarks (M5 Task H2;
-- plan Q5/Q17, bench HB2 in docs/performance.md, migration block 0070-0079).
--
-- HB2 measured a 5,000-revision roll-back of a 10 KB Portable Text document at
-- 74.16 ms p99 against a 5 ms budget (~14 µs/revision). Storing a snapshot
-- every `snapshot_every` (default 200) revisions per document bounds every
-- roll-back walk to at most 199 revisions (~2-3 ms p99) at 0.5% density.
--
-- `public.history_snapshots` holds the exact document JSON body (or `'null'`
-- if that revision deleted the document) immediately after sequenced
-- transaction `(seq, txn_id)`. Its PK `(dataset_id, doc_id, seq)` serves
-- both nearest-snapshot lookup (`seq >= target ORDER BY seq ASC LIMIT 1`,
-- forward PK probe) and newest-snapshot lookup (`ORDER BY seq DESC LIMIT 1`,
-- backward PK probe) in O(log S).
--
-- `public.history_retention` tracks each dataset's retention watermark
-- (`pruned_through_seq`, `pruned_before`) and snapshot builder cursor
-- (`snapshot_scanned_seq`) without altering `public.datasets` (block rule).
-- `liberty_write.sequence` floors `v_base` at `pruned_through_seq` so `seq`
-- remains strictly monotonic even if retention prunes every row in `txn_seq`.
--
-- Human review: migrations, sequencer function, and dataset purge.

CREATE TABLE public.history_snapshots (
  dataset_id int NOT NULL REFERENCES public.datasets (dataset_id) ON DELETE CASCADE,
  doc_id     text COLLATE "C" NOT NULL CHECK (doc_id <> ''),
  seq        bigint NOT NULL CHECK (seq > 0),
  txn_id     text COLLATE "C" NOT NULL CHECK (txn_id <> ''),
  body       text NOT NULL,
  PRIMARY KEY (dataset_id, doc_id, seq)
);

CREATE INDEX history_snapshots_dataset_seq
  ON public.history_snapshots (dataset_id, seq);

CREATE TABLE public.history_retention (
  dataset_id           int PRIMARY KEY REFERENCES public.datasets (dataset_id) ON DELETE CASCADE,
  pruned_through_seq   bigint NOT NULL DEFAULT 0 CHECK (pruned_through_seq >= 0),
  pruned_before        timestamptz NULL,
  snapshot_scanned_seq bigint NOT NULL DEFAULT 0 CHECK (snapshot_scanned_seq >= 0)
);

-- Keep `seq` strictly monotonic across full-log retention pruning (0008);
-- replaced whole with its `search_path` pin (CREATE OR REPLACE resets it).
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

-- Purge also deletes bounded batches from `history_snapshots` and clears
-- `history_retention`; `search_path` pin preserved (CREATE OR REPLACE resets it).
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
  IF EXISTS (SELECT 1 FROM public.datasets WHERE dataset_id = p_ds AND deleted_at IS NULL) THEN
    RAISE EXCEPTION 'dataset % is live; tombstone it before purging', p_ds
      USING ERRCODE = '55000';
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

-- The dataset delete guard (0008, 0070) also waits for `history_snapshots`.
CREATE OR REPLACE FUNCTION liberty_write.dataset_has_no_rows() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  PERFORM pg_advisory_xact_lock(liberty_write.dataset_lock_class(), OLD.dataset_id);
  IF EXISTS (SELECT 1 FROM public.documents WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_index WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_pending WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_seq WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_docs WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.txn_log WHERE dataset_id = OLD.dataset_id)
     OR EXISTS (SELECT 1 FROM public.history_snapshots WHERE dataset_id = OLD.dataset_id) THEN
    RAISE EXCEPTION 'dataset % still has rows; purge them first', OLD.dataset_id
      USING ERRCODE = '23503',
            HINT = 'tombstone it, then SELECT liberty_write.purge_dataset_rows(<dataset_id>, <limit>) until 0';
  END IF;
  RETURN OLD;
END
$$;
