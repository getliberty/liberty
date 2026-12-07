-- One claim's GC state, read under its blob's advisory lock (`assets::gc_release`;
-- `tests/it/assets/plans.rs` asserts its plan). $1 project, $2 SHA-256, $3
-- grace interval. No row: the claim is gone (another sweeper released it).
SELECT last_claimed >= statement_timestamp() - $3::interval AS "recent!",
       referenced AS "referenced!"
FROM asset_claim_liveness
WHERE project_id = $1 AND sha256 = $2
