-- Recheck after the blob lock, against the claim being deleted.
-- $1 blob, $2 project, $3 GC grace.
DELETE FROM public.asset_claims c
USING public.asset_blobs b
WHERE c.sha256 = $1 AND c.project_id = $2
  AND b.sha256 = c.sha256
  AND NOT EXISTS (SELECT FROM liberty_sql.purge_claim_grace($2, c.last_claimed, $3::interval))
  AND NOT EXISTS (SELECT FROM liberty_sql.live_asset_references($2, b.sha1))
