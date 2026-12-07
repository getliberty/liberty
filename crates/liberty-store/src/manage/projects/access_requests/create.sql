-- Stores a pending access request (`ManageCatalog::create_access_request`).
-- A pending request of the same user, project and type that is older than
-- $8 seconds is stale: it takes the new id, text and creation time. A live
-- one stays as it is and no row is returned. A missing project or role is
-- a foreign-key violation.
INSERT INTO public.access_requests AS r (
  request_id, project_id, requested_by, type, requested_role, note, request_url,
  updated_by)
VALUES ($1, $2, $3, $4, $5, $6, $7, $3)
ON CONFLICT (project_id, requested_by, type) WHERE status = 'pending'
DO UPDATE SET request_id = EXCLUDED.request_id,
              requested_role = EXCLUDED.requested_role,
              note = EXCLUDED.note,
              request_url = EXCLUDED.request_url,
              created_at = now(),
              updated_at = now(),
              updated_by = EXCLUDED.updated_by
  WHERE r.created_at <= now() - make_interval(secs => $8)
RETURNING r.request_id, r.project_id, r.requested_by, r.type AS kind,
          r.requested_role, r.note, r.request_url, r.status,
          r.created_at, r.updated_at, r.updated_by
