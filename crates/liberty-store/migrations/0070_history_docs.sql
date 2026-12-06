-- History reads (M2 task W13; bench HB1 in docs/performance.md, "liberty-store
-- (history reads, bench HB1, M2-W13)"): one row per document a sequenced
-- transaction wrote, keyed by the document family (`base_id`) and the log
-- position, so a document's events, its transactions page and "the last
-- write of an id at or before a revision" are ordered index-only range
-- scans, O(log n + rows read) (the events read then sorts only its own
-- family by document). HB1 (a psql EXPLAIN comparison) measured it against
-- a GIN index on `txn_index.doc_ids` (the one 0008 dropped as unread):
-- 45-650x faster for a family of 5,000 transactions, 3-5x for a small
-- family or one id; the trigger adds about 7 µs per stamped transaction
-- to a sequencer cycle. Numbers in docs/performance.md.
--
-- Filled when the sequencer stamps (`liberty_write.sequence`, 0008): a
-- statement trigger on `txn_seq` copies the stamped transactions' documents
-- in the same transaction, so the table holds exactly the sequenced log
-- (history lists sequenced transactions only, WPD D*). Insert-only, like
-- the log. Human review: write path (the trigger runs inside every
-- sequencer cycle) and the purge.
--
-- Number 0070: the M2 history reads block in the block table of decision
-- 2026-12-04-mgmt-plane-scope ("Migration blocks").

CREATE TABLE public.txn_docs (
  dataset_id   int NOT NULL,
  base_id      text COLLATE "C" NOT NULL,   -- liberty_sql.base_id(doc_id)
  seq          bigint NOT NULL,
  doc_id       text COLLATE "C" NOT NULL,
  txn_id       text COLLATE "C" NOT NULL,
  prev_rev     text NOT NULL,               -- '' = the document did not exist before
  committed_at timestamptz NOT NULL,
  author       text,
  PRIMARY KEY (dataset_id, base_id, seq, doc_id)
    INCLUDE (txn_id, prev_rev, committed_at, author)
);

-- Every stamped transaction must have its index and log rows: one missing
-- would drop the transaction from history without a word, so the cycle
-- fails instead (OL900, the sequencer's own integrity code: nothing is
-- stamped, and the sequencer halts the dataset for an operator).
CREATE FUNCTION liberty_write.assert_logged(p_missing bigint, p_where text) RETURNS void
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  IF p_missing > 0 THEN
    RAISE EXCEPTION '% sequenced transaction(s) without their txn_index or txn_log row (%)',
      p_missing, p_where USING ERRCODE = 'OL900';
  END IF;
END
$$;
REVOKE ALL ON FUNCTION liberty_write.assert_logged(bigint, text) FROM PUBLIC;

CREATE FUNCTION liberty_write.index_sequenced_docs() RETURNS trigger
LANGUAGE plpgsql VOLATILE
SET search_path = pg_catalog, pg_temp AS $$
BEGIN
  PERFORM liberty_write.assert_logged(
    (SELECT count(*) FROM stamped s
      WHERE NOT EXISTS (
        SELECT 1 FROM public.txn_index i
          JOIN public.txn_log l ON l.dataset_id = i.dataset_id AND l.txn_id = i.txn_id
                               AND l.committed_at = i.committed_at
         WHERE i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id)),
    'stamping');
  INSERT INTO public.txn_docs
    (dataset_id, base_id, seq, doc_id, txn_id, prev_rev, committed_at, author)
  SELECT s.dataset_id, liberty_sql.base_id(d.id), s.seq, d.id, s.txn_id, d.prev,
         i.committed_at, l.author
    FROM stamped s
    JOIN public.txn_index i ON i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id
    JOIN public.txn_log l
      ON l.dataset_id = s.dataset_id AND l.txn_id = s.txn_id AND l.committed_at = i.committed_at
   CROSS JOIN LATERAL unnest(i.doc_ids, i.prev_revs) AS d(id, prev);
  RETURN NULL;
END
$$;
REVOKE ALL ON FUNCTION liberty_write.index_sequenced_docs() FROM PUBLIC;

CREATE TRIGGER txn_seq_docs AFTER INSERT ON public.txn_seq
  REFERENCING NEW TABLE AS stamped
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_write.index_sequenced_docs();

-- The log sequenced before this migration, checked like a cycle.
SELECT liberty_write.assert_logged(
  (SELECT count(*) FROM public.txn_seq s
    WHERE NOT EXISTS (
      SELECT 1 FROM public.txn_index i
        JOIN public.txn_log l ON l.dataset_id = i.dataset_id AND l.txn_id = i.txn_id
                             AND l.committed_at = i.committed_at
       WHERE i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id)),
  'backfill');
INSERT INTO public.txn_docs
  (dataset_id, base_id, seq, doc_id, txn_id, prev_rev, committed_at, author)
SELECT s.dataset_id, liberty_sql.base_id(d.id), s.seq, d.id, s.txn_id, d.prev,
       i.committed_at, l.author
  FROM public.txn_seq s
  JOIN public.txn_index i ON i.dataset_id = s.dataset_id AND i.txn_id = s.txn_id
  JOIN public.txn_log l
    ON l.dataset_id = s.dataset_id AND l.txn_id = s.txn_id AND l.committed_at = i.committed_at
 CROSS JOIN LATERAL unnest(i.doc_ids, i.prev_revs) AS d(id, prev);

-- The purge (0042) deletes these rows too; replaced whole, with its
-- `search_path` setting (a CREATE OR REPLACE resets it), keeping its
-- privileges (revoked from PUBLIC in 0008).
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
  -- The sequencer's lock, after the dataset lock (a cycle takes only its
  -- own, a commit only the dataset's, so no cycle of waits).
  PERFORM pg_advisory_xact_lock(liberty_write.seq_lock_class(), p_ds);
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

-- The dataset delete guard (0008) also waits for these rows; its
-- `search_path` pin is stated again (a CREATE OR REPLACE resets it).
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
     OR EXISTS (SELECT 1 FROM public.txn_log WHERE dataset_id = OLD.dataset_id) THEN
    RAISE EXCEPTION 'dataset % still has rows; purge them first', OLD.dataset_id
      USING ERRCODE = '23503',
            HINT = 'tombstone it, then SELECT liberty_write.purge_dataset_rows(<dataset_id>, <limit>) until 0';
  END IF;
  RETURN OLD;
END
$$;
