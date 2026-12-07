-- Locks access request $3 of project $2, held by the scope's projects $1,
-- until the transaction ends (`ManageCatalog::lock_access_request`), and
-- says whether it was made within the last $4 seconds.
SELECT r.request_id, r.project_id, r.requested_by, r.type AS kind,
       r.requested_role, r.note, r.request_url, r.status,
       r.created_at, r.updated_at, r.updated_by,
       r.created_at > now() - make_interval(secs => $4) AS "live!"
FROM public.projects p
JOIN public.access_requests r ON r.project_id = p.project_id
WHERE p.project_id = ANY($1) AND p.project_id = $2 AND r.request_id = $3
FOR UPDATE OF r
