-- Give built-in contributors create-only access to file and image assets
-- (auth/contributor-asset-create-grants, decision 2026-12-16-contributor-asset-grants).
-- Human review: permissions and project creation during migration.
--
-- Keep the upgrade and the seed trigger on the same canonical grants. The
-- auth crate checks their serialization against the generated schema.
CREATE FUNCTION liberty_sql.contributor_grants() RETURNS text
LANGUAGE sql IMMUTABLE PARALLEL SAFE
SET search_path = pg_catalog, pg_temp
AS $$
  SELECT '[{"filter":"_id in path(\"**\")","permissions":["read","history"]},{"filter":"_id in path(\"drafts.**\") || _id in path(\"versions.**\")","permissions":["create","update"]},{"filter":"_type == \"sanity.imageAsset\"","permissions":["create"]},{"filter":"_type == \"sanity.fileAsset\"","permissions":["create"]}]'::text;
$$;

-- Wait for projects using the old trigger to commit before backfilling.
-- New inserts wait until the replacement and backfill commit together.
LOCK TABLE public.projects IN SHARE MODE;

CREATE OR REPLACE FUNCTION liberty_sql.seed_project_builtin_roles(target_project text) RETURNS void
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
      liberty_sql.contributor_grants(),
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

UPDATE public.roles
SET grants = liberty_sql.contributor_grants()
WHERE builtin AND role_name = 'contributor';
