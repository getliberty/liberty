-- Multi-node safe due release claim (`FOR UPDATE OF rs SKIP LOCKED`;
-- migration `0010_release_schedules.sql`, M5 Task R2).
-- Reads `public.live_datasets` (never `public.datasets`) so deleted datasets
-- are never claimed, and locks only `release_schedules` (`OF rs`).
-- Uses the unconditional `release_schedules_due (publish_at, claimed_until)`
-- B-tree index (`Index Cond: publish_at <= $1`, filtering unclaimed or
-- lease-expired rows). A parked row holds an infinite lease; a row whose
-- attempts are spent without being parked lost its worker, and is claimed
-- once more so its error is recorded.
WITH due AS (
  SELECT rs.dataset_id, rs.release_id
    FROM public.release_schedules rs
    JOIN public.live_datasets d ON d.dataset_id = rs.dataset_id
   WHERE rs.publish_at <= $1
     AND (rs.claimed_until IS NULL OR rs.claimed_until <= $1)
     AND NOT EXISTS (SELECT 1 FROM public.mirror_state m WHERE m.dataset_id = rs.dataset_id)
   ORDER BY rs.publish_at, rs.dataset_id, rs.release_id
   LIMIT $3
   FOR UPDATE OF rs SKIP LOCKED
)
UPDATE public.release_schedules rs
   SET claimed_until = $2,
       attempts = rs.attempts + 1
  FROM due, public.live_datasets d
 WHERE rs.dataset_id = due.dataset_id
   AND rs.release_id = due.release_id
   AND d.dataset_id = rs.dataset_id
RETURNING rs.dataset_id AS "dataset_id!",
          d.project_id AS "project_id!",
          d.name AS "dataset_name!",
          d.acl_mode AS "acl_mode!",
          rs.release_id AS "release_id!",
          rs.publish_at AS "publish_at!",
          rs.scheduled_by AS "scheduled_by!",
          rs.release_rev AS "release_rev!",
          rs.attempts AS "attempts!"
