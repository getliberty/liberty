-- The live hooks of project $2 among the scope's projects $1
-- (`ManageCatalog::webhook_health`): how many deliver and how many are
-- disabled (`webhooks_live_name`); per hook, its unfinished messages counted
-- up to $4 (`webhook_messages_pending`: the predicate below is that partial
-- index's own, so a generic plan still uses it), and its latest $4 attempts
-- started within the last $3 seconds (`webhook_attempts_by_hook`): how many delivered,
-- how many failed, whether the window held more, and the latest failure
-- among them. One row, zeros for a project without hooks.
-- O(hooks · (log n + $4)).
SELECT
  count(*) FILTER (WHERE NOT w.is_disabled) AS "live!",
  count(*) FILTER (WHERE w.is_disabled) AS "disabled!",
  coalesce(sum(q.pending), 0)::bigint AS "pending!",
  coalesce(sum(a.succeeded), 0)::bigint AS "succeeded!",
  coalesce(sum(a.failed), 0)::bigint AS "failed!",
  coalesce(bool_or(a.sampled = $4), false) AS "attempts_capped!",
  max(a.last_failure_at) AS "last_failure_at?"
FROM public.projects p
JOIN public.webhooks w ON w.project_id = p.project_id AND w.deleted_at IS NULL
LEFT JOIN LATERAL (
  SELECT count(*) AS pending FROM (
    SELECT 1 FROM public.webhook_messages m
    WHERE m.webhook_id = w.webhook_id
      AND m.status IN ('queued', 'sending', 'transientFailure')
    ORDER BY m.queue_seq LIMIT $4) c
) q ON TRUE
LEFT JOIN LATERAL (
  SELECT count(*) AS sampled,
         count(*) FILTER (WHERE x.failure_reason IS NULL) AS succeeded,
         count(*) FILTER (WHERE x.failure_reason IS NOT NULL) AS failed,
         max(x.started_at) FILTER (WHERE x.failure_reason IS NOT NULL) AS last_failure_at
  FROM (
    SELECT t.failure_reason, t.started_at FROM public.webhook_attempts t
    WHERE t.webhook_id = w.webhook_id AND t.started_at >= now() - make_interval(secs => $3)
    ORDER BY t.started_at DESC LIMIT $4) x
) a ON TRUE
WHERE p.project_id = ANY($1) AND p.project_id = $2
