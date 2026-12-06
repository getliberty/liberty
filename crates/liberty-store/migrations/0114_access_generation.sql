-- A project's access generation (decision 2026-12-17-membership-revocation):
-- bumped by the statement that changes who holds which role in the project,
-- so API nodes can tell that credentials they cached for it may carry a
-- stale role (`Catalog::access_generations`, polled per node). Triggers,
-- not the writers, bump it: every writer (member commands, invitations,
-- access requests, robot tokens, seeding, cascades from a deleted user or
-- robot) is covered, including ones added later.
-- A robot membership of an organization bumps every project of it.
-- The projects are locked in id order before the update, so two
-- statements touching several projects cannot deadlock on them.
SET LOCAL search_path = pg_catalog, public, pg_temp;

ALTER TABLE public.projects
  ADD COLUMN access_generation bigint NOT NULL DEFAULT 0;

CREATE FUNCTION liberty_sql.bump_access_generation(projects text[], organizations text[])
RETURNS void
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM 1 FROM public.projects p
   WHERE p.project_id = ANY(projects) OR p.organization_id = ANY(organizations)
   ORDER BY p.project_id
   FOR NO KEY UPDATE;
  UPDATE public.projects p SET access_generation = p.access_generation + 1
   WHERE p.project_id = ANY(projects) OR p.organization_id = ANY(organizations);
END
$$;

-- `changed` holds the rows after an insert or update, before a delete;
-- `changed_before` the rows before an update.
CREATE FUNCTION liberty_sql.memberships_bump_access_generation() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF TG_OP = 'UPDATE' THEN
    PERFORM liberty_sql.bump_access_generation(
      ARRAY(SELECT project_id FROM changed UNION SELECT project_id FROM changed_before),
      '{}');
  ELSE
    PERFORM liberty_sql.bump_access_generation(
      ARRAY(SELECT DISTINCT project_id FROM changed), '{}');
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER memberships_insert_bump_access_generation
  AFTER INSERT ON public.memberships REFERENCING NEW TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.memberships_bump_access_generation();
CREATE TRIGGER memberships_update_bump_access_generation
  AFTER UPDATE ON public.memberships
  REFERENCING OLD TABLE AS changed_before NEW TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.memberships_bump_access_generation();
CREATE TRIGGER memberships_delete_bump_access_generation
  AFTER DELETE ON public.memberships REFERENCING OLD TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.memberships_bump_access_generation();

CREATE FUNCTION liberty_sql.robot_memberships_bump_access_generation() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF TG_OP = 'UPDATE' THEN
    PERFORM liberty_sql.bump_access_generation(
      ARRAY(SELECT resource_id FROM changed WHERE resource_type = 'project'
            UNION SELECT resource_id FROM changed_before WHERE resource_type = 'project'),
      ARRAY(SELECT resource_id FROM changed WHERE resource_type = 'organization'
            UNION SELECT resource_id FROM changed_before WHERE resource_type = 'organization'));
  ELSE
    PERFORM liberty_sql.bump_access_generation(
      ARRAY(SELECT DISTINCT resource_id FROM changed WHERE resource_type = 'project'),
      ARRAY(SELECT DISTINCT resource_id FROM changed WHERE resource_type = 'organization'));
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER robot_memberships_insert_bump_access_generation
  AFTER INSERT ON public.robot_memberships REFERENCING NEW TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.robot_memberships_bump_access_generation();
CREATE TRIGGER robot_memberships_update_bump_access_generation
  AFTER UPDATE ON public.robot_memberships
  REFERENCING OLD TABLE AS changed_before NEW TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.robot_memberships_bump_access_generation();
CREATE TRIGGER robot_memberships_delete_bump_access_generation
  AFTER DELETE ON public.robot_memberships REFERENCING OLD TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.robot_memberships_bump_access_generation();
