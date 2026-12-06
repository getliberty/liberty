-- Robot token rotation and TRUNCATE move the access generation (decision
-- 2026-12-18-revocation-gaps), as membership changes do since migration
-- 0114, so a listener opened with a rotated token, and every credential
-- cached before a TRUNCATE, is checked again within the revalidation bound
-- on every node.
--
-- `robot_access_resources` is the one place that names the projects and
-- organizations robots hold a role in. `lock_robot_access_projects` locks
-- their projects in id order (`lock_access_projects`, migration 0116):
-- rotation and robot deletion take it before they touch the robot (scoped
-- management statements through `lock_managed_robot_access`), so they
-- lock the project, then the robot and its memberships, the order of every
-- other membership writer.
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE FUNCTION liberty_sql.robot_access_resources(
  robots text[], OUT projects text[], OUT organizations text[])
LANGUAGE sql STABLE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT
    ARRAY(SELECT DISTINCT m.resource_id FROM public.robot_memberships m
          WHERE m.robot_id = ANY(robots) AND m.resource_type = 'project'),
    ARRAY(SELECT DISTINCT m.resource_id FROM public.robot_memberships m
          WHERE m.robot_id = ANY(robots) AND m.resource_type = 'organization')
$$;

CREATE FUNCTION liberty_sql.lock_robot_access_projects(robots text[])
RETURNS void
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM liberty_sql.lock_access_projects(r.projects, r.organizations)
     FROM liberty_sql.robot_access_resources(robots) r;
END
$$;

-- `lock_robot_access_projects` for robot `robot` if a project among
-- `managers` manages it (a scoped management statement): another tenant's
-- robot locks nothing.
CREATE FUNCTION liberty_sql.lock_managed_robot_access(managers text[], robot text)
RETURNS void
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM liberty_sql.lock_robot_access_projects(ARRAY(
    SELECT r.robot_id FROM public.robots r
     WHERE r.robot_id = robot AND r.managed_by_kind = 'project'
       AND r.managed_by_id = ANY(managers)));
END
$$;

-- A statement trigger cannot name columns and read transition tables at
-- once, so it fires on every update of `robots` (`last_used_at` once a
-- minute) and bumps only for the rows whose digest changed.
CREATE FUNCTION liberty_sql.robots_bump_access_generation() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  rotated text[] := ARRAY(
    SELECT n.robot_id FROM changed n JOIN changed_before o ON o.robot_id = n.robot_id
     WHERE n.token_sha256 IS DISTINCT FROM o.token_sha256);
BEGIN
  IF cardinality(rotated) > 0 THEN
    PERFORM liberty_sql.bump_access_generation(r.projects, r.organizations)
       FROM liberty_sql.robot_access_resources(rotated) r;
  END IF;
  RETURN NULL;
END
$$;

CREATE TRIGGER robots_rotate_bump_access_generation
  AFTER UPDATE ON public.robots
  REFERENCING OLD TABLE AS changed_before NEW TABLE AS changed
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.robots_bump_access_generation();

-- A TRUNCATE has no transition table: every project moves.
CREATE FUNCTION liberty_sql.truncate_bump_access_generation() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM liberty_sql.bump_access_generation(
    ARRAY(SELECT p.project_id FROM public.projects p), '{}');
  RETURN NULL;
END
$$;

CREATE TRIGGER memberships_truncate_bump_access_generation
  AFTER TRUNCATE ON public.memberships
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.truncate_bump_access_generation();
CREATE TRIGGER robot_memberships_truncate_bump_access_generation
  AFTER TRUNCATE ON public.robot_memberships
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.truncate_bump_access_generation();
CREATE TRIGGER sessions_truncate_bump_access_generation
  AFTER TRUNCATE ON public.sessions
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.truncate_bump_access_generation();
