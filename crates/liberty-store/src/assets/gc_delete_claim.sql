-- Deletes one expired, unreferenced claim under its blob's advisory lock
-- (`assets::gc_release`), re-checking grace and live asset references inside
-- the DELETE so an EPQ-concurrent claim renewal (e.g. `fork_dataset`) is never
-- dropped. $1 project, $2 SHA-256, $3 grace interval.
DELETE FROM public.asset_claims c
USING public.asset_blobs b
WHERE c.project_id = $1
  AND c.sha256 = $2
  AND b.sha256 = c.sha256
  AND c.last_claimed < statement_timestamp() - $3::interval
  AND NOT EXISTS (SELECT FROM liberty_sql.live_asset_references($1, b.sha1))
