-- A Studio session handed to an origin a project stores (owner decisions
-- F5), not one the operator lists, authenticates on that project only
-- (decision 2026-12-18-session-admission-fix). Human review: auth.
--
-- `bound_project_id` NULL: a user-wide session (the operator's origins, the
-- CLI, linked sign-in, the Console). Set: the session authenticates only
-- where that project was resolved, for the data plane
-- (`Sessions::find_active_by_digest`) and for management
-- (`AccessCatalog::find_principal_by_token_digest`) alike. Deleting the
-- project ends its bound sessions.
--
-- Locks: inserting a bound session takes FOR KEY SHARE on its project row,
-- which never conflicts with the FOR NO KEY UPDATE every membership writer
-- takes there (migration 0116); only a project's deletion waits for it.
-- (0119 and 0120 are held by other changes in flight.)
ALTER TABLE public.sessions
  ADD COLUMN bound_project_id text COLLATE "C" NULL
    REFERENCES public.projects (project_id) ON DELETE CASCADE;

-- The cascade of a project's deletion finds its bound sessions by index;
-- user-wide sessions stay out of it.
CREATE INDEX sessions_bound_project ON public.sessions (bound_project_id)
  WHERE bound_project_id IS NOT NULL;
