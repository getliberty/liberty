-- Audit pruning in bounded batches (decision 2026-12-18-org-roles-bootstrap-audit-prune).
-- `audit.prune` deletes at most `batch` of the oldest rows older than
-- `before` per call, each call its own transaction, so one prune never holds
-- the row locks of a whole year of audit rows. It replaces the unbounded
-- `prune_audit_events(before)` of `0020_tenancy.sql`: one sanctioned delete,
-- one function. The append-only trigger is unchanged: it lets a row go only
-- in the transaction that set the flag, and only when it is older than
-- `before`.
SET LOCAL search_path = pg_catalog, public, pg_temp;

DROP FUNCTION liberty_sql.prune_audit_events(timestamptz);

-- Deletes at most `batch` (> 0) of the oldest audit rows older than
-- `before` (index `audit_events_at`); answers how many.
CREATE FUNCTION liberty_sql.prune_audit_events(before timestamptz, batch integer) RETURNS bigint
LANGUAGE plpgsql
SET search_path = pg_catalog, pg_temp
AS $$
DECLARE
  pruned bigint;
BEGIN
  IF batch IS NULL OR batch < 1 THEN
    RAISE EXCEPTION 'prune_audit_events: batch must be positive, got %', batch
      USING ERRCODE = 'invalid_parameter_value';
  END IF;
  PERFORM set_config('liberty.audit_prune', pg_current_xact_id()::text || ':' || before::text, true);
  DELETE FROM public.audit_events
   WHERE event_id IN (
     SELECT event_id FROM public.audit_events
      WHERE at < before
      ORDER BY at, event_id
      LIMIT batch);
  GET DIAGNOSTICS pruned = ROW_COUNT;
  PERFORM set_config('liberty.audit_prune', '', true);
  RETURN pruned;
END
$$;
