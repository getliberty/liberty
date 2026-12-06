-- Committed documents: the state every read sees (visibility=sync holds at
-- commit). No `seq` column: the writer does not know it (write-path design D*).

-- The published id of a document id; mirrors `liberty_core::DocumentId::base`
-- for valid ids.
CREATE FUNCTION liberty_sql.base_id(id text) RETURNS text
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE
    WHEN starts_with(id, 'drafts.') THEN substr(id, 8)
    WHEN id ~ '^versions\.[^.]+\..' THEN regexp_replace(id, '^versions\.[^.]+\.', '')
    ELSE id
  END;

-- '' for a published id, 'drafts' for a draft, the release id for a version;
-- mirrors `liberty_core::DocumentId::variant` for valid ids.
CREATE FUNCTION liberty_sql.variant(id text) RETURNS text
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE
    WHEN starts_with(id, 'drafts.') THEN 'drafts'
    WHEN id ~ '^versions\.[^.]+\..' THEN split_part(id, '.', 2)
    ELSE ''
  END;

CREATE TABLE public.documents (
  dataset_id int NOT NULL REFERENCES public.datasets ON DELETE CASCADE,
  id         text COLLATE "C" NOT NULL,
  -- The stored document (incl. _id, _type, _rev, _createdAt, _updatedAt) as
  -- `json`: the exact text written, so key order survives (`jsonb` reorders
  -- keys and drops duplicates). Reads return this column.
  body       json COMPRESSION lz4 NOT NULL,
  -- The same document as `jsonb`, computed when read and never stored: what
  -- pushed-down predicates and expression indexes use. Index expressions
  -- spell it `(body::jsonb)`, which a predicate on `doc` matches.
  doc        jsonb GENERATED ALWAYS AS (body::jsonb) VIRTUAL,
  type       text COLLATE "C" GENERATED ALWAYS AS (body ->> '_type') STORED,
  rev        text COLLATE "C" GENERATED ALWAYS AS (body ->> '_rev') STORED,
  base_id    text COLLATE "C" GENERATED ALWAYS AS (liberty_sql.base_id(id)) STORED,
  variant    text COLLATE "C" GENERATED ALWAYS AS (liberty_sql.variant(id)) STORED,
  -- Written by the writer (write-path design H3: `_updatedAt` is monotone per
  -- document).
  created_at timestamptz NOT NULL,
  updated_at timestamptz NOT NULL,
  PRIMARY KEY (dataset_id, id),
  CONSTRAINT body_is_object CHECK (json_typeof(body) = 'object'),
  -- Every stored body converts to `jsonb` (this rejects `\u0000`), so a read
  -- through `doc` cannot fail on a stored row.
  CONSTRAINT body_converts_to_jsonb CHECK (body::jsonb IS NOT NULL),
  -- `coalesce(…, false)`: a missing field makes the test NULL, and a CHECK
  -- passes on NULL.
  CONSTRAINT doc_id_matches CHECK (coalesce(body ->> '_id' = id, false)),
  CONSTRAINT system_fields_are_strings CHECK (coalesce(
    json_typeof(body -> '_id') = 'string'
    AND json_typeof(body -> '_type') = 'string'
    AND json_typeof(body -> '_rev') = 'string'
    AND json_typeof(body -> '_createdAt') = 'string'
    AND json_typeof(body -> '_updatedAt') = 'string', false))
);

CREATE INDEX documents_base ON public.documents (dataset_id, base_id, variant);
CREATE INDEX documents_type_id ON public.documents (dataset_id, type, id);
-- The Studio list order (`order(_updatedAt desc)` within a type).
CREATE INDEX documents_type_upd
  ON public.documents (dataset_id, type, (((body::jsonb) ->> '_updatedAt') COLLATE "C") DESC, id);
-- No whole-document GIN index (storage spike finding 3). Further expression
-- indexes come from `store::pushdown::index_ddl`.
