-- Active one-way mirror state per dataset (`public.mirror_state`) and atomic
-- read-only replica enforcement inside `liberty_write.commit_txn` (SQLSTATE
-- `OL005`). While a dataset has a `mirror_state` row it is a read-only replica;
-- deleting the row (`promote`) unlocks normal writes, webhooks, and schedules.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE TABLE public.mirror_state (
  dataset_id integer PRIMARY KEY REFERENCES public.datasets(dataset_id) ON DELETE CASCADE,
  source_url text NOT NULL,
  source_dataset text NOT NULL,
  api_version text NOT NULL,
  state text NOT NULL CHECK (state IN ('bootstrapping', 'streaming', 'paused', 'failed')),
  last_event_id text,
  last_transaction_id text,
  documents_synced bigint NOT NULL DEFAULT 0 CHECK (documents_synced >= 0),
  transactions_synced bigint NOT NULL DEFAULT 0 CHECK (transactions_synced >= 0),
  assets_synced bigint NOT NULL DEFAULT 0 CHECK (assets_synced >= 0),
  last_synced_at timestamp with time zone,
  last_error text,
  created_at timestamp with time zone NOT NULL DEFAULT now(),
  updated_at timestamp with time zone NOT NULL DEFAULT now()
);

CREATE OR REPLACE FUNCTION liberty_write.commit_txn(
  p_ds integer,
  p_txn text,
  p_at timestamp with time zone,
  p_author text,
  p_lock_bases text[],
  p_family_ids text[],
  p_family_revs text[],
  p_ops text[],
  p_ids text[],
  p_expected text[],
  p_created timestamp with time zone[],
  p_types text[],
  p_bodies text[],
  p_idx text[],
  p_mutations text,
  p_effects text
)
 RETURNS text
 LANGUAGE plpgsql
 SET search_path TO 'pg_catalog', 'pg_temp'
AS $function$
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
  -- Read-only replica guard: reject normal writes while mirrored.
  IF p_ds > 0 THEN
    PERFORM 1 FROM public.mirror_state WHERE dataset_id = p_ds;
    IF FOUND THEN
      RAISE EXCEPTION 'dataset % is an active read-only mirror replica', p_ds
        USING ERRCODE = 'OL005';
    END IF;
  END IF;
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
$function$;
REVOKE ALL ON FUNCTION liberty_write.commit_txn(p_ds integer, p_txn text, p_at timestamp with time zone, p_author text, p_lock_bases text[], p_family_ids text[], p_family_revs text[], p_ops text[], p_ids text[], p_expected text[], p_created timestamp with time zone[], p_types text[], p_bodies text[], p_idx text[], p_mutations text, p_effects text) FROM PUBLIC;
