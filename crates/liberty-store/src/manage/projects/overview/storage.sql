-- One probe per live dataset plus at most $3 documents across the whole
-- project. Claim rows are unique per project and digest, including when
-- several datasets or forks share the same original. Exclude unfinished
-- uploads. Never disclose another project's claims or sharing status.
SELECT
  (SELECT count(*) FROM public.live_datasets d
   WHERE d.project_id = p.project_id) AS "dataset_count!",
  (SELECT count(*) FROM (
     SELECT 1 FROM public.live_datasets d
     CROSS JOIN LATERAL (
       SELECT 1 FROM public.documents x WHERE x.dataset_id = d.dataset_id
       ORDER BY x.id LIMIT $3
     ) docs
     WHERE d.project_id = p.project_id LIMIT $3
  ) sampled) AS "documents!",
  a.assets AS "assets!", a.bytes AS "bytes!"
FROM public.projects p
CROSS JOIN LATERAL (
  SELECT count(*) AS assets, coalesce(sum(size), 0)::bigint AS bytes
  FROM (
    SELECT b.size
    FROM public.asset_claims c
    CROSS JOIN LATERAL (
      SELECT size FROM public.asset_blobs
      WHERE sha256 = c.sha256 AND stored_at IS NOT NULL LIMIT 1
    ) b
    WHERE c.project_id = p.project_id
    ORDER BY c.last_claimed, c.sha256 LIMIT $3
  ) originals
) a
WHERE p.project_id = ANY($1) AND p.project_id = $2
