-- Share reference checks for lookup, GC and tombstone purge.
-- Audit store/asset-type-copies-grown, decision 2026-12-17-unify-asset-document-liveness.
-- Bind SQL names at creation, including operators. No function-local SET:
-- PostgreSQL must be able to inline the blocker probe for each claim.
SET LOCAL search_path = pg_catalog, public, pg_temp;

-- The predicate and key match the existing documents_asset_sha1 index.
-- A simple invoker view keeps the primary key and partial-index probes,
-- and projects only the two fields lookup needs from the document body.
CREATE VIEW public.asset_documents WITH (security_invoker = true) AS
SELECT d.dataset_id, d.id, d.type,
       pg_catalog.split_part(d.id, '-', 2) COLLATE "C" AS sha1_hex,
       d.doc ->> 'originalFilename' AS original_filename,
       d.doc ->> 'mimeType' AS mime_type
FROM public.documents d
WHERE d.type IN ('sanity.imageAsset', 'sanity.fileAsset');

-- GC must count references even in tombstoned datasets until purge drains
-- them. Keep one partial-index lookup per claim, including generic plans.
CREATE OR REPLACE VIEW public.asset_claim_liveness WITH (security_invoker = true) AS
SELECT c.project_id, c.sha256, c.last_claimed, live.found IS NOT NULL AS referenced
FROM public.asset_claims c
JOIN public.asset_blobs b ON b.sha256 = c.sha256
LEFT JOIN LATERAL (
  SELECT true AS found
  FROM public.asset_documents d
  JOIN public.datasets ds ON ds.dataset_id = d.dataset_id
  WHERE d.sha1_hex = pg_catalog.encode(b.sha1, 'hex') COLLATE "C"
    AND ds.project_id = c.project_id
  LIMIT 1
) live ON true;

-- Purge protects live siblings. These presence probes stay separate so
-- the planner can test a live reference from a keyed blob probe without
-- first joining every claim in the project. NOT EXISTS stops at one row.
-- SQL-standard bodies are parsed now and execute with caller privileges.
CREATE FUNCTION liberty_sql.purge_claim_grace(
  p_project text, p_last_claimed timestamptz, p_grace interval
) RETURNS SETOF boolean
LANGUAGE sql STABLE PARALLEL SAFE SECURITY INVOKER
BEGIN ATOMIC
  SELECT true
  FROM public.live_datasets ld
  WHERE ld.project_id = p_project
    AND p_last_claimed >= pg_catalog.statement_timestamp() - p_grace;
END;

CREATE FUNCTION liberty_sql.live_asset_references(p_project text, p_sha1 bytea)
RETURNS SETOF boolean
LANGUAGE sql STABLE PARALLEL SAFE SECURITY INVOKER
BEGIN ATOMIC
  SELECT true
  FROM public.asset_documents d
  JOIN public.live_datasets ld ON ld.dataset_id = d.dataset_id
  WHERE ld.project_id = p_project
    AND d.sha1_hex = pg_catalog.encode(p_sha1, 'hex') COLLATE "C";
END;

REVOKE ALL ON FUNCTION liberty_sql.purge_claim_grace(text, timestamptz, interval) FROM PUBLIC;
REVOKE ALL ON FUNCTION liberty_sql.live_asset_references(text, bytea) FROM PUBLIC;
