-- Candidate schema for the write-path and storage-layout decision (M2 task
-- G1). Applied by `benches/write-path` to its own throw-away database, after
-- the store migrations (`crates/liberty-store/migrations`), which hold
-- `datasets`, the transaction tables, the adopted layout (L-text-shadow,
-- 0007) and the adopted D* functions (0008, schema `liberty_write`). This
-- file holds only what a measurement varies: the `documents` layouts under
-- comparison, the single-writer lease (fallback A), the durable floor (B11),
-- the `doc_ids` index variants (B7) and the session settings. Bench-only
-- functions: `fallback_functions.sql`.

-- Session settings of every connection the bench opens after this file ran
-- (WPD §6, verbatim): dead peers are detected in seconds, and no transaction
-- of an application role outlives 60 s. Per database, never `ALTER SYSTEM`.
DO $$
BEGIN
  EXECUTE format('ALTER DATABASE %I SET tcp_user_timeout = 5000', current_database());
  EXECUTE format('ALTER DATABASE %I SET tcp_keepalives_idle = 5', current_database());
  EXECUTE format('ALTER DATABASE %I SET tcp_keepalives_interval = 2', current_database());
  EXECUTE format('ALTER DATABASE %I SET transaction_timeout = %L', current_database(), '60s');
  EXECUTE format('ALTER DATABASE %I SET synchronous_commit = on', current_database());
END
$$;

-- Replaces the migrations' `documents` with one candidate layout (its own
-- shadow paths, `layout.rs`) and records it in `liberty_write.layout`;
-- `install_write_doc` (`fallback_functions.sql`) gives `commit_txn` the
-- matching writes:
--   l_json        body json  COMPRESSION lz4 (the server validates, keeps text)
--   l_text        body text  COMPRESSION lz4 (no server-side validation)
--   l_text_shadow body text  COMPRESSION lz4, returned as is, plus `idx jsonb`:
--                 only the fields filters and orders use, extracted in Rust,
--                 never returned; indexes and residual filters read `idx`.
-- `type`, `rev`, `created_at`, `updated_at` are plain columns the commit
-- writes. Indexes (WPD §12.5): PK, type/updated, the family (base id), two
-- expression indexes and a title tsvector GIN (`fastupdate = off`); no
-- whole-document GIN.
-- `p_doc` is the expression fields are read through (`(body::jsonb)` or
-- `idx`); the bench's `layout.rs` is its one home, so reads and indexes
-- spell it identically.
CREATE FUNCTION liberty_write.install_layout(p_layout text, p_doc text) RETURNS void
LANGUAGE plpgsql AS $$
DECLARE
  v_body text;
  v_doc  text := p_doc;
BEGIN
  CASE p_layout
    WHEN 'l_json' THEN v_body := 'json';
    WHEN 'l_text', 'l_text_shadow' THEN v_body := 'text';
    ELSE RAISE EXCEPTION 'unknown layout %', p_layout USING ERRCODE = '22023';
  END CASE;
  IF v_doc NOT IN ('(body::jsonb)', 'idx') THEN
    RAISE EXCEPTION 'unknown document expression %', v_doc USING ERRCODE = '22023';
  END IF;
  -- CASCADE: the asset GC view (0006) reads `documents`; no bench run uses it.
  DROP TABLE public.documents CASCADE;
  EXECUTE format($ddl$
    CREATE TABLE public.documents (
      dataset_id int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
      id         text COLLATE "C" NOT NULL,
      -- The family guard in commit_txn (0071) reads this generated column.
      base_id    text COLLATE "C" GENERATED ALWAYS AS (liberty_sql.base_id(id)) STORED,
      type       text COLLATE "C" NOT NULL,
      rev        text COLLATE "C" NOT NULL,
      created_at timestamptz NOT NULL,
      updated_at timestamptz NOT NULL,
      body       %s COMPRESSION lz4 NOT NULL,
      %s
      title_tsv  tsvector GENERATED ALWAYS AS
                 (to_tsvector('simple', coalesce(%s ->> 'title', ''))) STORED,
      PRIMARY KEY (dataset_id, id))$ddl$,
    v_body,
    CASE WHEN p_layout = 'l_text_shadow' THEN 'idx jsonb NOT NULL,' ELSE '' END,
    v_doc);
  CREATE INDEX documents_type_upd ON public.documents (dataset_id, type, updated_at DESC, id);
  CREATE INDEX documents_family ON public.documents (dataset_id, base_id);
  -- RW3: `*[_type == "article" && category._ref == $c] | order(publishedAt desc)`.
  EXECUTE format(
    'CREATE INDEX documents_ref_pub ON public.documents '
    '(dataset_id, type, (%1$s #>> ''{category,_ref}'') COLLATE "C", (%1$s ->> ''publishedAt'') COLLATE "C" DESC)',
    v_doc);
  -- Studio's slug uniqueness check: `*[_type == $t && slug.current == $s]`.
  EXECUTE format(
    'CREATE INDEX documents_slug ON public.documents (dataset_id, (%s #>> ''{slug,current}'') COLLATE "C")',
    v_doc);
  CREATE INDEX documents_title_tsv ON public.documents USING gin (title_tsv) WITH (fastupdate = off);
  EXECUTE format('ALTER DATABASE %I SET liberty_write.layout = %L', current_database(), p_layout);
END
$$;

-- The index over `txn_index.doc_ids` (B7: GIN, a side table, or none).
-- `side` fills `txn_doc` from a trigger on `txn_index` (the adopted
-- `commit_txn` does not know the variant).
CREATE TABLE public.txn_doc (
  dataset_id int NOT NULL,
  doc_id     text COLLATE "C" NOT NULL,
  txn_id     text COLLATE "C" NOT NULL,
  PRIMARY KEY (dataset_id, doc_id, txn_id)
);

CREATE FUNCTION liberty_write.fill_txn_doc() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO public.txn_doc SELECT NEW.dataset_id, x, NEW.txn_id FROM unnest(NEW.doc_ids) AS x;
  RETURN NULL;
END
$$;

CREATE FUNCTION liberty_write.set_doc_ids_index(p_kind text) RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  IF p_kind NOT IN ('gin', 'side', 'none') THEN
    RAISE EXCEPTION 'unknown doc_ids index %', p_kind USING ERRCODE = '22023';
  END IF;
  DROP INDEX IF EXISTS public.txn_index_doc;
  DROP TRIGGER IF EXISTS txn_doc_side ON public.txn_index;
  IF p_kind = 'gin' THEN
    CREATE INDEX txn_index_doc ON public.txn_index USING gin (doc_ids);
  ELSIF p_kind = 'side' THEN
    CREATE TRIGGER txn_doc_side AFTER INSERT ON public.txn_index
      FOR EACH ROW EXECUTE FUNCTION liberty_write.fill_txn_doc();
  END IF;
  EXECUTE format('ALTER DATABASE %I SET liberty_write.doc_ids_index = %L', current_database(), p_kind);
END
$$;

-- Fallback A (WPD §3.A): one writer per dataset, owned by a lease with a
-- fencing epoch. Every batch takes `FOR SHARE` on its `dataset_writer` row
-- and checks the epoch; a takeover's epoch `UPDATE` conflicts with that
-- lock, so a stale writer never commits after a takeover.
CREATE TABLE public.dataset_writer (
  dataset_id int PRIMARY KEY REFERENCES public.datasets ON DELETE CASCADE,
  node_id    text NOT NULL,
  node_addr  text NOT NULL,
  epoch      bigint NOT NULL
);

-- The lease's expiry lives in its own row: renewing it every second must
-- not wait behind the batches' `FOR SHARE` on `dataset_writer` (a waiting
-- `UPDATE` there is overtaken by every new compatible `FOR SHARE`, so it
-- starves under load and the lease lapses). Only a takeover touches the
-- fencing row. (A deviation from WPD §3.A's one-table sketch; B8 must
-- measure A as it would be built, not this avoidable starvation.)
CREATE TABLE public.dataset_lease (
  dataset_id int PRIMARY KEY REFERENCES public.datasets ON DELETE CASCADE,
  node_id    text NOT NULL,
  expires_at timestamptz NOT NULL
);

-- A knows the seq at commit, so `documents` carries it (WPD §5).
CREATE FUNCTION liberty_write.install_single_writer() RETURNS void
LANGUAGE plpgsql AS $$
BEGIN
  ALTER TABLE public.documents ADD COLUMN seq bigint;
END
$$;

-- B11 (WPD §7.1): the first sequencer cycle after a server start records
-- `max(seq)` as that start's durable floor; a resume token above the floor
-- and issued before the start gets `reset`.
CREATE TABLE public.durable_floor (
  dataset_id       int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  postmaster_start timestamptz NOT NULL,
  floor_seq        bigint NOT NULL,
  PRIMARY KEY (dataset_id, postmaster_start)
);
