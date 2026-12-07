-- Closes pending access request $3 of project $2, held by the scope's
-- projects $1, as status $4 by actor $5
-- (`ManageCatalog::close_access_request`). No row: no such pending request.
UPDATE public.access_requests r
SET status = $4, updated_at = now(), updated_by = $5
FROM public.projects p
WHERE p.project_id = ANY($1) AND p.project_id = $2
  AND r.project_id = p.project_id AND r.request_id = $3
  AND r.status = 'pending'
RETURNING r.request_id, r.project_id, r.requested_by, r.type AS kind,
          r.requested_role, r.note, r.request_url, r.status,
          r.created_at, r.updated_at, r.updated_by
