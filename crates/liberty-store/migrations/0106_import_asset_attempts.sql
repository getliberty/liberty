-- Scope refused uploads to the attempt that reported them (M6-I1 resume
-- follow-up, decision 2026-12-16-import-asset-attempts). An older job's
-- first attempt owns its existing failures. Preserve all references and
-- checkpoints so the next attempt checks the full committed prefix.
ALTER TABLE public.import_asset_refs ADD COLUMN failed_attempt uuid;
UPDATE public.import_asset_refs SET failed_attempt = job_id WHERE failed;
ALTER TABLE public.import_asset_refs DROP COLUMN failed;
