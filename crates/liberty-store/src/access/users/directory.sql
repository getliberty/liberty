-- Membership primary keys allow one row per tenant and user. Count only
-- this page via the two membership user indexes, in the same snapshot.
SELECT u.user_id, u.email, u.name, u.created_at, u.disabled_at,
       a.granted_at AS "granted_at?", a.granted_by AS "granted_by?",
       (SELECT count(*) FROM public.organization_memberships o
        WHERE o.user_id = u.user_id) AS "organization_count!",
       (SELECT count(*) FROM public.memberships p
        WHERE p.user_id = u.user_id) AS "project_count!"
FROM public.users u
LEFT JOIN public.instance_admins a
       ON a.principal_kind = $1 AND a.principal_id = u.user_id
WHERE u.user_id > $2
  AND (NOT $3 OR a.principal_id IS NOT NULL)
  AND ($4::text IS NULL
       OR strpos(lower(u.user_id), lower($4)) > 0
       OR strpos(lower(u.email COLLATE "default"), lower($4)) > 0
       OR strpos(lower(u.name), lower($4)) > 0)
ORDER BY u.user_id
LIMIT $5
