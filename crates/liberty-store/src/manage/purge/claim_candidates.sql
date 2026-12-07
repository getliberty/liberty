-- $1 tombstone, $2 project, $3 GC grace, $4 batch size. A malformed
-- asset ID cannot name a blob. Keep the ordered, bounded index scan.
SELECT b.sha256
FROM public.asset_documents d
JOIN public.asset_blobs b
  ON b.sha1 = CASE WHEN d.sha1_hex ~ '^[0-9a-f]{40}$'
                   THEN pg_catalog.decode(d.sha1_hex, 'hex') END
JOIN public.asset_claims c
  ON c.sha256 = b.sha256 AND c.project_id = $2
WHERE d.dataset_id = $1
  AND NOT EXISTS (SELECT FROM liberty_sql.purge_claim_grace($2, c.last_claimed, $3::interval))
  AND NOT EXISTS (SELECT FROM liberty_sql.live_asset_references($2, b.sha1))
ORDER BY d.type, d.id
LIMIT $4
