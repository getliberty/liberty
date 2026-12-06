-- Per-user, per-project preferences (`/projects/<id>/users/me/preferences`,
-- the `@sanity/sdk` preferences API that replaces `/users/me/keyvalue` in
-- Studio). A row is the user's own value (`activeLevel` `user@project`); no
-- row means the key's default. `json`, not `jsonb`: values come back exactly
-- as written.
CREATE TABLE public.user_preferences (
  user_id    text COLLATE "C" NOT NULL,
  project_id text COLLATE "C" NOT NULL REFERENCES public.projects ON DELETE CASCADE,
  key        text COLLATE "C" NOT NULL,
  value      json NOT NULL,
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (user_id, project_id, key)
);
