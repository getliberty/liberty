-- Access control tables (M5 block 0010-0019, task F0b; human review:
-- migrations, auth, grants).
--
-- Creates `users`, `roles`, `memberships` and `sessions`, and seeds the 5
-- built-in roles for every existing and newly created project. References only
-- `public.projects` (`0001_catalog.sql`) and tables created here; never alters
-- `projects`, `datasets` or `project_tokens` (decision 2026-12-04-mgmt-plane-scope
-- "Migration blocks").
--
-- Deviation from the M5 plan's `citext` sketch (decision 2026-12-09-m5-dependencies):
-- `public.users.email` uses Postgres 18 native `text COLLATE "C"` with
-- `users_email_lower` on `(lower(email) COLLATE "C")` instead of enabling the
-- `citext` extension, avoiding an extension dependency while keeping uniform
-- byte-order collation across identifier columns (`0001_catalog.sql`).

CREATE TABLE public.users (
  user_id       text COLLATE "C" PRIMARY KEY CHECK (user_id <> ''),
  email         text COLLATE "C" NOT NULL CHECK (email <> '' AND email = btrim(email, E' \t\n\r')),
  name          text NOT NULL,
  password_hash text NULL,
  created_at    timestamptz NOT NULL DEFAULT now(),
  disabled_at   timestamptz NULL
);

CREATE UNIQUE INDEX users_email_lower ON public.users (lower(email) COLLATE "C");

CREATE TABLE public.roles (
  project_id  text COLLATE "C" NOT NULL REFERENCES public.projects (project_id) ON DELETE CASCADE,
  role_name   text COLLATE "C" NOT NULL CHECK (role_name <> ''),
  title       text NOT NULL,
  description text NOT NULL DEFAULT '',
  grants      text NOT NULL CHECK (grants IS JSON ARRAY),
  builtin     boolean NOT NULL DEFAULT false,
  PRIMARY KEY (project_id, role_name)
);

-- Single cascade path `projects -> roles -> memberships` (no diamond cascade
-- through a second `project_id` FK).
CREATE TABLE public.memberships (
  project_id text COLLATE "C" NOT NULL,
  user_id    text COLLATE "C" NOT NULL REFERENCES public.users (user_id) ON DELETE CASCADE,
  role_name  text COLLATE "C" NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, user_id),
  FOREIGN KEY (project_id, role_name)
    REFERENCES public.roles (project_id, role_name) ON DELETE CASCADE
);

CREATE INDEX memberships_user ON public.memberships (user_id);
CREATE INDEX memberships_role ON public.memberships (project_id, role_name);

-- Only the SHA-256 digest of each 256-bit random session token is stored.
CREATE TABLE public.sessions (
  session_id   uuid PRIMARY KEY DEFAULT uuidv7(),
  user_id      text COLLATE "C" NOT NULL REFERENCES public.users (user_id) ON DELETE CASCADE,
  token_sha256 bytea NOT NULL UNIQUE CHECK (octet_length(token_sha256) = 32),
  created_at   timestamptz NOT NULL DEFAULT now(),
  expires_at   timestamptz NOT NULL CHECK (expires_at > created_at),
  revoked_at   timestamptz NULL
);

CREATE INDEX sessions_user_active ON public.sessions (user_id, expires_at)
  WHERE revoked_at IS NULL;
CREATE INDEX sessions_expires_at ON public.sessions (expires_at);

-- Seeds the 5 built-in roles of M5 plan G1's translation table (human review:
-- grants) for `target_project`. Idempotent via ON CONFLICT DO NOTHING.
CREATE FUNCTION liberty_sql.seed_project_builtin_roles(target_project text) RETURNS void
LANGUAGE sql
SET search_path = pg_catalog, pg_temp
AS $$
  INSERT INTO public.roles (project_id, role_name, title, description, grants, builtin)
  VALUES
    (
      target_project,
      'administrator',
      'Administrator',
      'Read and write access to all datasets, with full access to all project settings.',
      '[{"filter":"_id in path(\"**\")","permissions":["read","create","update","history","editHistory"]}]',
      true
    ),
    (
      target_project,
      'developer',
      'Developer',
      'Read and write access to all datasets, with access to project settings for developers.',
      '[{"filter":"_id in path(\"**\")","permissions":["read","create","update","history"]}]',
      true
    ),
    (
      target_project,
      'editor',
      'Editor',
      'Read and write access to all datasets, with limited access to project settings.',
      '[{"filter":"_id in path(\"**\")","permissions":["read","create","update","history"]}]',
      true
    ),
    (
      target_project,
      'contributor',
      'Contributor',
      'Read and write access to draft content within all datasets, with no access to project settings.',
      '[{"filter":"_id in path(\"**\")","permissions":["read","history"]},{"filter":"_id in path(\"drafts.**\") || _id in path(\"versions.**\")","permissions":["create","update"]}]',
      true
    ),
    (
      target_project,
      'viewer',
      'Viewer',
      'Read-only access to all datasets, with no access to project settings.',
      '[{"filter":"_id in path(\"**\")","permissions":["read","history"]}]',
      true
    )
  ON CONFLICT (project_id, role_name) DO NOTHING;
$$;

-- Backfill every project that already exists before this migration runs.
SELECT liberty_sql.seed_project_builtin_roles(project_id) FROM public.projects;

-- Seed the 5 built-in roles whenever a new project is inserted.
CREATE FUNCTION liberty_sql.projects_seed_builtin_roles() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
BEGIN
  PERFORM liberty_sql.seed_project_builtin_roles(NEW.project_id);
  RETURN NEW;
END
$$;

CREATE TRIGGER projects_seed_builtin_roles
  AFTER INSERT ON public.projects
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.projects_seed_builtin_roles();
