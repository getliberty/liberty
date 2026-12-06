-- One home for when a robot token is live: not expired at the caller's
-- instant (and still present in `public.robots`: deleted or rotated tokens
-- no longer match). Every robot-token lookup (`Tokens::find_for_project`,
-- `AccessCatalog::find_principal_by_token_digest`, and
-- `Robots::find_active_by_digest`) reads robots through it, so the data
-- plane and management plane can never disagree on which robot a token
-- proves. Human review: auth.
--
-- Bind SQL names at creation. No function-local SET: PostgreSQL inlines
-- the function into each caller, keeping the `robots_token_sha256_key`
-- probe (pinned by the store's robot plan test).
SET LOCAL search_path = pg_catalog, public, pg_temp;

CREATE FUNCTION liberty_sql.live_robot(p_token bytea, p_at timestamptz)
RETURNS TABLE (
  robot_id text,
  label text,
  created_by text,
  created_at timestamptz,
  expires_at timestamptz,
  last_used_at timestamptz,
  managed_by_kind text,
  managed_by_id text
)
LANGUAGE sql STABLE PARALLEL SAFE SECURITY INVOKER
BEGIN ATOMIC
  SELECT r.robot_id, r.label, r.created_by, r.created_at, r.expires_at,
         r.last_used_at, r.managed_by_kind, r.managed_by_id
  FROM public.robots r
  WHERE r.token_sha256 = p_token
    AND (r.expires_at IS NULL OR r.expires_at > p_at);
END;
