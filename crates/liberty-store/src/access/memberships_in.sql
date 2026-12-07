-- Every membership in any of the projects $1, in one statement
-- (`Memberships::list_for_projects`; `tests/it/access/memberships.rs`
-- asserts its plan reads an index that leads with `project_id`:
-- `memberships_pkey` or `memberships_role`).
SELECT project_id, user_id, role_name, created_at
FROM public.memberships
WHERE project_id = ANY($1)
ORDER BY project_id, user_id
