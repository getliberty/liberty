-- Garbage-collection candidates (`assets::gc`; `tests/it/assets/plans.rs`
-- asserts its plan). $1 grace interval; $2, $3, $4 the cursor (last claim
-- time, project, SHA-256; all NULL for a scan from the oldest claim); $5 how
-- many claims to scan.
--
-- Scans the `$5` claims after the cursor that were made longest ago (a range
-- scan of `asset_claims_gc`), each checked against its project's asset
-- documents (index `documents_asset_sha1`, through the view). Unreferenced
-- ones are returned; referenced ones get `last_claimed` renewed, so later
-- scans move past them and a live claim is re-checked once per grace period
-- instead of by every sweep. Renewing only ever delays a release.
WITH scanned AS (
  SELECT project_id, sha256, last_claimed, referenced FROM asset_claim_liveness
  WHERE last_claimed < statement_timestamp() - $1::interval
    AND (last_claimed, project_id, sha256)
      > (coalesce($2::timestamptz, '-infinity'), coalesce($3::text, ''), coalesce($4::bytea, ''))
  ORDER BY last_claimed, project_id, sha256
  LIMIT $5
), renewed AS (
  -- `= ANY (ARRAY(…))`: index probes per blob (a join here plans as a hash
  -- join over the whole table); the row test keeps other projects' claims.
  UPDATE asset_claims c SET last_claimed = statement_timestamp()
  WHERE c.sha256 = ANY (ARRAY(SELECT sha256 FROM scanned WHERE referenced))
    AND (c.project_id, c.sha256) IN (SELECT project_id, sha256 FROM scanned WHERE referenced)
)
SELECT project_id AS "project_id!", sha256 AS "sha256!", last_claimed AS "last_claimed!",
       referenced AS "referenced!"
FROM scanned
ORDER BY last_claimed, project_id, sha256
