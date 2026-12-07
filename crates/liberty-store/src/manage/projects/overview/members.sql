-- The people of project $2 among the scope's projects $1
-- (`ManageCatalog::member_counts`): its direct members (`memberships_pkey`),
-- its invitations neither accepted nor revoked (`invite.list`'s pending ones,
-- `invitations_active_project_email`), and its access requests awaiting an
-- approver (`access_requests_pending`). The two status predicates are those
-- partial indexes' own, so a generic plan still uses them. No row: the
-- project is outside the scope or gone.
SELECT
  (SELECT count(*) FROM public.memberships m
   WHERE m.project_id = p.project_id) AS "direct!",
  (SELECT count(*) FROM public.invitations i
   WHERE i.project_id = p.project_id
     AND i.accepted_at IS NULL AND i.revoked_at IS NULL) AS "pending_invitations!",
  (SELECT count(*) FROM public.access_requests r
   WHERE r.project_id = p.project_id AND r.status = 'pending') AS "pending_access_requests!"
FROM public.projects p
WHERE p.project_id = ANY($1) AND p.project_id = $2
