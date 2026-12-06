-- One lock order for every writer of who holds a role in a project
-- (decision 2026-12-17-session-revocation): the project rows first, in id
-- order, then the membership. Member commands lock the project before the
-- membership; the access generation trigger of migration 0114 locked the
-- project only after a plain `INSERT … ON CONFLICT` had locked the
-- membership, so such a writer and a member command could deadlock.
-- `lock_access_projects` is that lock, in one place: the trigger takes it
-- through `bump_access_generation`, and every other membership writer
-- (`Memberships`, `RobotMemberships`, invitation acceptance) takes it in
-- the same statement before it touches a membership.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE FUNCTION liberty_sql.lock_access_projects(projects text[], organizations text[])
RETURNS void
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM 1 FROM public.projects p
   WHERE p.project_id = ANY(projects) OR p.organization_id = ANY(organizations)
   ORDER BY p.project_id
   FOR NO KEY UPDATE;
END
$$;

CREATE OR REPLACE FUNCTION liberty_sql.bump_access_generation(projects text[], organizations text[])
RETURNS void
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM liberty_sql.lock_access_projects(projects, organizations);
  UPDATE public.projects p SET access_generation = p.access_generation + 1
   WHERE p.project_id = ANY(projects) OR p.organization_id = ANY(organizations);
END
$$;
