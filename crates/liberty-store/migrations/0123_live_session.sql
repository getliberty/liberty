-- One home for when a session token is live: not revoked, not expired at
-- the caller's instant, and its user not disabled. The data-plane lookup
-- (`Sessions::find_active_by_digest`) and the management lookup
-- (`AccessCatalog::find_principal_by_token_digest`) both read sessions
-- through it, so the two can never disagree on which session a token
-- proves. Each live row carries the project the session is bound to
-- (migration 0121; NULL: user-wide), which each lookup applies where its
-- project is known. Human review: auth.
--
-- Bind SQL names at creation. No function-local SET: PostgreSQL inlines
-- the function into each caller, keeping the `sessions_token_sha256_key`
-- and `users_pkey` probes (pinned by the store's session plan test).
-- (0122 is held by another change in flight.)
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE FUNCTION liberty_sql.live_session(p_token bytea, p_at timestamptz)
RETURNS TABLE (
  session_id uuid,
  user_id text,
  created_at timestamptz,
  expires_at timestamptz,
  bound_project_id text,
  email text,
  name text
)
LANGUAGE sql STABLE PARALLEL SAFE SECURITY INVOKER
BEGIN ATOMIC
  SELECT s.session_id, s.user_id, s.created_at, s.expires_at, s.bound_project_id,
         u.email, u.name
  FROM public.sessions s
  JOIN public.users u ON u.user_id = s.user_id
  WHERE s.token_sha256 = p_token
    AND s.revoked_at IS NULL
    AND s.expires_at > p_at
    AND u.disabled_at IS NULL;
END;
