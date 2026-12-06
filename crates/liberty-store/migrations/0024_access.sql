-- Management plane access foundation (plan 2026-12-04-mgmt-plane, task MF2;
-- block Management plane 0020-0039, decision 2026-12-04-mgmt-plane-scope).
-- Human review: migrations, auth.
--
-- Replaces M2's single-project `public.project_tokens` with `public.robots`
-- and `public.robot_memberships` (zero-loss data migration in this file), and
-- adds `public.organization_memberships`, `public.invitations`, and
-- `public.instance_admins`.
--
-- As in `0013_access.sql` (decision 2026-12-09-m5-dependencies), e-mail
-- addresses use PostgreSQL 18 native `text COLLATE "C"` with case-insensitive
-- `(lower(email) COLLATE "C")` indexing instead of the `citext` extension.

-- Validates a robot membership's `role_names` array: strictly 1-D, non-empty,
-- no NULL or empty-string elements, and no duplicate role names.
CREATE FUNCTION liberty_sql.valid_role_names(roles text[]) RETURNS boolean
LANGUAGE sql
IMMUTABLE
STRICT
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT array_ndims(roles) = 1
     AND cardinality(roles) > 0
     AND array_position(roles, NULL) IS NULL
     AND array_position(roles, '') IS NULL
     AND (SELECT count(DISTINCT r) FROM unnest(roles) AS r) = cardinality(roles);
$$;

CREATE TABLE public.robots (
  robot_id        text COLLATE "C" PRIMARY KEY CHECK (robot_id <> ''),
  label           text NOT NULL,
  token_sha256    bytea NOT NULL UNIQUE CHECK (octet_length(token_sha256) = 32),
  created_by      text NOT NULL,
  created_at      timestamptz NOT NULL DEFAULT now(),
  expires_at      timestamptz NULL,
  last_used_at    timestamptz NULL,
  managed_by_kind text NOT NULL CHECK (managed_by_kind IN ('project', 'organization')),
  managed_by_id   text COLLATE "C" NOT NULL CHECK (managed_by_id <> '')
);

CREATE INDEX robots_managed_by ON public.robots (managed_by_kind, managed_by_id);

CREATE TABLE public.robot_memberships (
  robot_id      text COLLATE "C" NOT NULL REFERENCES public.robots (robot_id) ON DELETE CASCADE,
  resource_type text NOT NULL CHECK (resource_type IN ('project', 'organization')),
  resource_id   text COLLATE "C" NOT NULL CHECK (resource_id <> ''),
  role_names    text[] NOT NULL CHECK (liberty_sql.valid_role_names(role_names)),
  PRIMARY KEY (robot_id, resource_type, resource_id)
);

CREATE INDEX robot_memberships_resource
  ON public.robot_memberships (resource_type, resource_id);

-- Zero-loss migration of existing M2 project tokens into robots + robot
-- memberships, preserving each UUID as `robot_id::text`, its digest, label,
-- role, and timestamps.
INSERT INTO public.robots (
  robot_id,
  label,
  token_sha256,
  created_by,
  created_at,
  expires_at,
  last_used_at,
  managed_by_kind,
  managed_by_id
)
SELECT
  token_id::text,
  label,
  token_sha256,
  '<system>',
  created_at,
  NULL,
  last_used_at,
  'project',
  project_id
FROM public.project_tokens;

INSERT INTO public.robot_memberships (
  robot_id,
  resource_type,
  resource_id,
  role_names
)
SELECT
  token_id::text,
  'project',
  project_id,
  ARRAY[role]
FROM public.project_tokens;

DROP TABLE public.project_tokens;

CREATE TABLE public.organization_memberships (
  organization_id text COLLATE "C" NOT NULL
    REFERENCES public.organizations (organization_id) ON DELETE CASCADE,
  user_id         text COLLATE "C" NOT NULL
    REFERENCES public.users (user_id) ON DELETE CASCADE,
  role_name       text COLLATE "C" NOT NULL CHECK (role_name <> ''),
  created_at      timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (organization_id, user_id)
);

CREATE INDEX organization_memberships_user
  ON public.organization_memberships (user_id);

CREATE TABLE public.invitations (
  invite_id   text COLLATE "C" PRIMARY KEY CHECK (invite_id <> ''),
  project_id  text COLLATE "C" NOT NULL
    REFERENCES public.projects (project_id) ON DELETE CASCADE,
  email       text COLLATE "C" NOT NULL
    CHECK (email <> '' AND email = btrim(email, E' \t\n\r')),
  role_name   text COLLATE "C" NOT NULL CHECK (role_name <> ''),
  invited_by  text NOT NULL,
  code_sha256 bytea NOT NULL UNIQUE CHECK (octet_length(code_sha256) = 32),
  created_at  timestamptz NOT NULL DEFAULT now(),
  expires_at  timestamptz NOT NULL,
  accepted_at timestamptz NULL,
  revoked_at  timestamptz NULL,
  CHECK (NOT (accepted_at IS NOT NULL AND revoked_at IS NOT NULL))
);

CREATE UNIQUE INDEX invitations_active_project_email
  ON public.invitations (project_id, (lower(email) COLLATE "C"))
  WHERE accepted_at IS NULL AND revoked_at IS NULL;

CREATE INDEX invitations_project
  ON public.invitations (project_id, created_at);

CREATE TABLE public.instance_admins (
  principal_kind text NOT NULL CHECK (principal_kind IN ('user', 'robot')),
  principal_id   text COLLATE "C" NOT NULL CHECK (principal_id <> ''),
  granted_at     timestamptz NOT NULL DEFAULT now(),
  granted_by     text NOT NULL,
  PRIMARY KEY (principal_kind, principal_id)
);

-- Polymorphic referential-integrity triggers (BEFORE INSERT OR UPDATE with
-- FOR KEY SHARE locks) preventing pre-grant / resurrection escalation on
-- non-existent projects, organizations, users, or robots.
CREATE FUNCTION liberty_sql.robots_check_manager() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF NEW.managed_by_kind = 'project' THEN
    PERFORM 1 FROM public.projects WHERE project_id = NEW.managed_by_id FOR KEY SHARE;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'managed_by_id project % does not exist', NEW.managed_by_id
        USING ERRCODE = 'foreign_key_violation',
              CONSTRAINT = 'robots_managed_by_project_fkey';
    END IF;
  ELSIF NEW.managed_by_kind = 'organization' THEN
    PERFORM 1 FROM public.organizations WHERE organization_id = NEW.managed_by_id FOR KEY SHARE;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'managed_by_id organization % does not exist', NEW.managed_by_id
        USING ERRCODE = 'foreign_key_violation',
              CONSTRAINT = 'robots_managed_by_organization_fkey';
    END IF;
  END IF;
  RETURN NEW;
END
$$;

CREATE TRIGGER robots_check_manager
  BEFORE INSERT OR UPDATE OF managed_by_kind, managed_by_id ON public.robots
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.robots_check_manager();

CREATE FUNCTION liberty_sql.robot_memberships_check_resource() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF NEW.resource_type = 'project' THEN
    PERFORM 1 FROM public.projects WHERE project_id = NEW.resource_id FOR KEY SHARE;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'resource_id project % does not exist', NEW.resource_id
        USING ERRCODE = 'foreign_key_violation',
              CONSTRAINT = 'robot_memberships_project_fkey';
    END IF;
  ELSIF NEW.resource_type = 'organization' THEN
    PERFORM 1 FROM public.organizations WHERE organization_id = NEW.resource_id FOR KEY SHARE;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'resource_id organization % does not exist', NEW.resource_id
        USING ERRCODE = 'foreign_key_violation',
              CONSTRAINT = 'robot_memberships_organization_fkey';
    END IF;
  END IF;
  RETURN NEW;
END
$$;

CREATE TRIGGER robot_memberships_check_resource
  BEFORE INSERT OR UPDATE OF resource_type, resource_id ON public.robot_memberships
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.robot_memberships_check_resource();

CREATE FUNCTION liberty_sql.instance_admins_check_principal() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  IF NEW.principal_kind = 'user' THEN
    PERFORM 1 FROM public.users WHERE user_id = NEW.principal_id FOR KEY SHARE;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'instance_admins user % does not exist', NEW.principal_id
        USING ERRCODE = 'foreign_key_violation',
              CONSTRAINT = 'instance_admins_user_fkey';
    END IF;
  ELSIF NEW.principal_kind = 'robot' THEN
    PERFORM 1 FROM public.robots WHERE robot_id = NEW.principal_id FOR KEY SHARE;
    IF NOT FOUND THEN
      RAISE EXCEPTION 'instance_admins robot % does not exist', NEW.principal_id
        USING ERRCODE = 'foreign_key_violation',
              CONSTRAINT = 'instance_admins_robot_fkey';
    END IF;
  END IF;
  RETURN NEW;
END
$$;

CREATE TRIGGER instance_admins_check_principal
  BEFORE INSERT OR UPDATE OF principal_kind, principal_id ON public.instance_admins
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.instance_admins_check_principal();

-- Polymorphic cascade cleanup so deleting a project or organization removes
-- robots managed by it and robot memberships targeting it, matching the
-- `ON DELETE CASCADE` guarantee `project_tokens` previously provided.
CREATE FUNCTION liberty_sql.projects_cleanup_robots() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  DELETE FROM public.robots
   WHERE managed_by_kind = 'project' AND managed_by_id = OLD.project_id;
  DELETE FROM public.robot_memberships
   WHERE resource_type = 'project' AND resource_id = OLD.project_id;
  RETURN OLD;
END
$$;

CREATE TRIGGER projects_cleanup_robots
  AFTER DELETE ON public.projects
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.projects_cleanup_robots();

CREATE FUNCTION liberty_sql.organizations_cleanup_robots() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  DELETE FROM public.robots
   WHERE managed_by_kind = 'organization' AND managed_by_id = OLD.organization_id;
  DELETE FROM public.robot_memberships
   WHERE resource_type = 'organization' AND resource_id = OLD.organization_id;
  RETURN OLD;
END
$$;

CREATE TRIGGER organizations_cleanup_robots
  AFTER DELETE ON public.organizations
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.organizations_cleanup_robots();

CREATE FUNCTION liberty_sql.robots_cleanup_instance_admins() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  DELETE FROM public.instance_admins
   WHERE principal_kind = 'robot' AND principal_id = OLD.robot_id;
  RETURN OLD;
END
$$;

CREATE TRIGGER robots_cleanup_instance_admins
  AFTER DELETE ON public.robots
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.robots_cleanup_instance_admins();

CREATE FUNCTION liberty_sql.users_cleanup_instance_admins() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  DELETE FROM public.instance_admins
   WHERE principal_kind = 'user' AND principal_id = OLD.user_id;
  RETURN OLD;
END
$$;

CREATE TRIGGER users_cleanup_instance_admins
  AFTER DELETE ON public.users
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.users_cleanup_instance_admins();
