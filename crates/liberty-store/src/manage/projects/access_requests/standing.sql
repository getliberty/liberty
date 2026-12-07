-- Where user $2 stands on asking project $1 for access of type $3, counting
-- requests made within the last $4 seconds
-- (`ManageCatalog::access_request_standing`). No row: no such project.
SELECT
  EXISTS (SELECT 1 FROM public.memberships m
          WHERE m.project_id = p.project_id AND m.user_id = $2) AS "member!",
  EXISTS (SELECT 1 FROM public.access_requests r
          WHERE r.project_id = p.project_id AND r.requested_by = $2 AND r.type = $3
            AND r.status = 'pending'
            AND r.created_at > now() - make_interval(secs => $4)) AS "pending!",
  EXISTS (SELECT 1 FROM public.access_requests r
          WHERE r.project_id = p.project_id AND r.requested_by = $2 AND r.type = $3
            AND r.status = 'declined'
            AND r.created_at > now() - make_interval(secs => $4)) AS "declined!",
  (SELECT count(*) FROM public.access_requests r
   WHERE r.requested_by = $2 AND r.status = 'pending'
     AND r.created_at > now() - make_interval(secs => $4)) AS "pending_total!"
FROM public.projects p
WHERE p.project_id = $1
