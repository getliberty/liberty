-- Indexed strong-reference lookup for scheduled-release delete guards
-- (M5 block 0010-0019, Task R2).
--
-- Extracts every dataset-scoped strong `_ref` target (`<dataset_id>:<ref>`,
-- excluding reference objects with boolean `_weak: true`) from a stored
-- document body. Bodies without `"_ref"` short-circuit without parsing JSONB.
--
-- The partial GIN index covers only live release version documents (`variant`
-- not empty and not `'drafts'`, `_system.delete` not `true`, and `body`
-- mentioning `"_ref"`), so published documents, drafts, and reference-free
-- versions pay zero index upkeep, and deleting published documents checks
-- scheduled-release references in O(touched) via a GIN Bitmap Index Scan
-- instead of scanning every scheduled version.
--
-- References only `public.documents` (`0002`, `0007`), never higher-numbered
-- tables; adds only a function and an index, never altering `documents`
-- columns.
CREATE FUNCTION liberty_sql.version_strong_refs(p_dataset_id int, p_body text)
  RETURNS text[]
  LANGUAGE sql IMMUTABLE STRICT PARALLEL SAFE
  RETURN CASE
    WHEN position('"_ref"' in p_body) = 0 THEN '{}'::text[]
    ELSE coalesce(
      (SELECT array_agg(DISTINCT (p_dataset_id::text || ':' || (j.val #>> '{}')))
         FROM jsonb_path_query(
                p_body::jsonb,
                'strict $.** ? (@.type() == "object" && exists(@._ref) && @._ref.type() == "string" && !(exists(@._weak) && @._weak.type() == "boolean" && @._weak == true))._ref'
              ) AS j(val)),
      '{}'::text[]
    )
  END;

CREATE INDEX documents_version_strong_refs
  ON public.documents
  USING gin (liberty_sql.version_strong_refs(dataset_id, body))
  WHERE variant <> ''
    AND variant <> 'drafts'
    AND position('"_ref"' in body) > 0
    AND (idx -> '_system' -> 'delete') IS DISTINCT FROM 'true'::jsonb;
