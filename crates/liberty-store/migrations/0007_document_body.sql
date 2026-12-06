-- The M2 storage layout "L-text-shadow" (decision
-- 2026-12-04-m2-write-path-provisional; provisional until G1b certifies it):
--   body  text COMPRESSION lz4: the document exactly as `Value::write_json`
--         wrote it, returned as is. Never `jsonb` (key order, duplicate keys).
--         No check parses it: the writer is the only source of bodies and
--         validates them in Rust, where `id`, `type`, `rev` and `idx` come
--         from the same value (W4's typed body; review M3). Two checks scan
--         it without a parse: it is an object (`{...}`) and holds no
--         `\u0000` escape (below). A body that slips past them anyway is
--         found by `liberty_write.inconsistent_documents` (0008). An
--         expression index over `(body::jsonb)` (`pushdown::index_ddl`)
--         parses the body on every write of its dataset.
--   idx   jsonb: the shadow, the few fields filters, orders and indexes read,
--         extracted in Rust at write time and never returned
--         (`documents::shadow` is the one home of its fields;
--         `liberty_sql.shadow` below mirrors it for the backfill).
--   doc   jsonb VIRTUAL over `body`, as before: every other path a pushed
--         predicate reads.
--   type, rev: plain columns the writer sets, no longer computed from `body`.
--   created_at, updated_at: the writer's microsecond instants. `updated_at`
--         is the source of the H3 clamp (`Timestamp::after`); the body's
--         `_createdAt`/`_updatedAt` (and their shadow copies) are their text
--         at the precision Sanity shows, so the columns are not a second
--         copy of that text and no check ties them (imported documents keep
--         Sanity's own text).
-- Block M2 0007-0009 (decision 2026-12-04-mgmt-plane-scope, "Migration
-- blocks"); M2 owns the columns of `documents`.
--
-- Existing rows keep their exact text (`json::text` is the stored text).
-- The table is rewritten once: the type change, the new columns and the
-- checks share one `ALTER TABLE` (audit `pg/0007-rewrites`). The column
-- order is left as is (`pg/column-order`): reordering means recreating the
-- table, which would drop the expression indexes `pushdown::index_ddl`
-- built at runtime, for at most 7 bytes of padding per row.

-- The Studio list index is rebuilt on the shadow below; dropping it first
-- spares its rebuild by the type change.
DROP INDEX public.documents_type_upd;

-- Runtime indexes (`pushdown::index_ddl`) that read `_createdAt`,
-- `_updatedAt` or `_rev` from the body: the planner reads those from `idx`
-- and `rev` now, so such an index would cost a body parse per write and
-- never be used. Each is dropped here (sparing its rebuild by the type
-- change) and recreated on `idx`/`rev` after it, under its own name
-- (review L7; test `migrations_apply_on_m1_database`).
CREATE TEMP TABLE m2_stale_indexes ON COMMIT DROP AS
SELECT i.indexrelid::regclass::text AS name, pg_get_indexdef(i.indexrelid) AS def
  FROM pg_index i
 WHERE i.indrelid = 'public.documents'::regclass
   AND pg_get_indexdef(i.indexrelid) ~ '\(body\)::jsonb ->> ''(_createdAt|_updatedAt|_rev)''::text';
DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT name FROM m2_stale_indexes LOOP
    EXECUTE format('DROP INDEX %s', r.name);
  END LOOP;
END
$$;

-- The shadow of a document in SQL: mirrors `documents::shadow` (its
-- `SHADOW_KEYS`); the seed import test checks the two agree
-- (`tests/it/seed.rs`). The writer computes the shadow in Rust; this mirror
-- serves backfills and fixtures. A change of the shadow's fields replaces
-- both and backfills `idx`. `_system` is here so the overlay perspectives
-- read `_system.delete` without parsing bodies (audit
-- `pg/overlay-system-delete-parse`; the pushdown switches to it in its own
-- change).
CREATE FUNCTION liberty_sql.shadow(doc jsonb) RETURNS jsonb
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN coalesce(
    (SELECT jsonb_object_agg(k, doc -> k)
       FROM unnest(ARRAY['_createdAt', '_updatedAt', '_system']) AS k
      WHERE doc ? k),
    '{}'::jsonb);

ALTER TABLE public.documents
  DROP CONSTRAINT body_is_object,
  DROP CONSTRAINT body_converts_to_jsonb,
  DROP CONSTRAINT doc_id_matches,
  DROP CONSTRAINT system_fields_are_strings,
  DROP COLUMN doc;

-- Stored generated columns: dropping the expression keeps the values.
ALTER TABLE public.documents ALTER COLUMN type DROP EXPRESSION;
ALTER TABLE public.documents ALTER COLUMN rev DROP EXPRESSION;

-- The one rewrite. Indexes over `(body::jsonb)` (those
-- `pushdown::index_ddl` built) are rebuilt from their own definitions, so
-- they keep calling the frozen `liberty_sql.groq_sort_key` of 0040. `idx`
-- is filled by the rewrite as a stored generated column, then becomes a
-- plain column the writer sets.
ALTER TABLE public.documents
  ALTER COLUMN body TYPE text USING body::text,
  ALTER COLUMN body SET COMPRESSION lz4,
  ALTER COLUMN type SET NOT NULL,
  ALTER COLUMN rev SET NOT NULL,
  ADD COLUMN doc jsonb GENERATED ALWAYS AS (body::jsonb) VIRTUAL,
  ADD COLUMN idx jsonb NOT NULL GENERATED ALWAYS AS (liberty_sql.shadow(body::jsonb)) STORED,
  -- The pushdown reads both timestamps as never-NULL ASCII text
  -- (`pushdown::ident`); the shadow is tiny, so this costs no body parse.
  ADD CONSTRAINT shadow_timestamps_are_strings CHECK (coalesce(
    jsonb_typeof(idx -> '_createdAt') = 'string'
    AND jsonb_typeof(idx -> '_updatedAt') = 'string', false)),
  -- `\u0000` is valid `json` text but cannot become `jsonb`: such a row
  -- would fail every statement that reads `doc`. An escape is a `\u0000`
  -- after an even run of backslashes (an odd run escapes the last one); a
  -- linear regex scan, no parse (audit `pg/body-nul-guard`).
  ADD CONSTRAINT body_has_no_nul_escape CHECK (body !~ '(^|[^\\])(\\\\)*\\u0000'),
  -- A document is an object; its first and last bytes say so without a
  -- parse (`Value::write_json` writes no surrounding whitespace).
  ADD CONSTRAINT body_is_an_object CHECK (left(body, 1) = '{' AND right(body, 1) = '}');
ALTER TABLE public.documents ALTER COLUMN idx DROP EXPRESSION;

DO $$
DECLARE r record;
BEGIN
  FOR r IN SELECT def FROM m2_stale_indexes LOOP
    EXECUTE regexp_replace(regexp_replace(r.def,
      '\(\(body\)::jsonb ->> ''(_createdAt|_updatedAt)''::text\)', '(idx ->> ''\1''::text)', 'g'),
      '\(\(body\)::jsonb ->> ''_rev''::text\)', 'rev', 'g');
  END LOOP;
END
$$;

-- The Studio list order (`order(_updatedAt desc)` within a type), on the
-- shadow: a write evaluates the index expression over `idx`, not over a
-- parse of the whole body.
CREATE INDEX documents_type_upd
  ON public.documents (dataset_id, type, ((idx ->> '_updatedAt') COLLATE "C") DESC, id);
