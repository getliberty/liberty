-- Management plane, tenancy (plan 2026-12-04-mgmt-plane, task MF0): organizations
-- own projects; per-project CORS origins and GraphQL API deploys; dataset
-- tombstones; the append-only audit log; the key-encryption-key registry.
-- Human review: tenancy, audit, keys.

CREATE TABLE public.organizations (
  organization_id text COLLATE "C" PRIMARY KEY,
  name            text NOT NULL,
  slug            text COLLATE "C" UNIQUE CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
  created_at      timestamptz NOT NULL DEFAULT now(),
  updated_at      timestamptz NOT NULL DEFAULT now()
);

-- Every project belongs to one organization. Projects that exist before this
-- migration, and projects created without naming one (the catalog's
-- `upsert_project`, until task MT1 makes the organization explicit), join
-- the default organization (code audit row store/default-organization-fallback).
INSERT INTO public.organizations (organization_id, name) VALUES ('default', 'Default organization');

ALTER TABLE public.projects
  ADD COLUMN organization_id text COLLATE "C" NOT NULL DEFAULT 'default'
    REFERENCES public.organizations,
  -- Bumped in the transaction that changes the project's CORS origins; API
  -- nodes compare it to revalidate their origin cache (task MX3).
  ADD COLUMN cors_generation bigint NOT NULL DEFAULT 0;

CREATE INDEX projects_organization ON public.projects (organization_id);

-- A deleted dataset is a tombstone until its purge (task MD4). A name is
-- unique among live datasets only, and every lookup by name reads live rows
-- only (`AND d.deleted_at IS NULL`), which this partial index serves.
ALTER TABLE public.datasets
  ADD COLUMN deleted_at timestamptz,
  DROP CONSTRAINT datasets_project_id_name_key;

CREATE UNIQUE INDEX datasets_live_name ON public.datasets (project_id, name)
  WHERE deleted_at IS NULL;

-- `cors_id` is the numeric id Sanity's CORS API answers and deletes by.
CREATE TABLE public.cors_origins (
  cors_id           bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
  project_id        text COLLATE "C" NOT NULL REFERENCES public.projects ON DELETE CASCADE,
  origin            text COLLATE "C" NOT NULL,
  allow_credentials boolean NOT NULL,
  created_at        timestamptz NOT NULL DEFAULT now(),
  updated_at        timestamptz NOT NULL DEFAULT now(),
  UNIQUE (project_id, origin)
);

-- `spec` is the deploy specification exactly as `sanity graphql deploy` sent
-- it (`json`: key order kept). `dataset_name` is a name, not a reference:
-- deleting a dataset only tombstones it, and its purge (task MD4) deletes the
-- dataset's GraphQL APIs and webhooks by name. Deleting the project cascades.
CREATE TABLE public.graphql_apis (
  project_id         text COLLATE "C" NOT NULL REFERENCES public.projects ON DELETE CASCADE,
  dataset_name       text COLLATE "C" NOT NULL,
  tag                text COLLATE "C" NOT NULL,
  generation         text NOT NULL,
  playground_enabled boolean NOT NULL,
  spec               json NOT NULL,
  created_at         timestamptz NOT NULL DEFAULT now(),
  updated_at         timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY (project_id, dataset_name, tag)
);

-- One row per management change (written in the change's transaction) and
-- per denied attempt. No foreign keys: the log outlives what it names.
-- `change` holds a redacted before/after; secrets never enter it. `at` is
-- the start of the writing transaction (`now()`), so every row of one change
-- carries one time; `event_id` (UUIDv7) orders rows by insertion and is the
-- paging key.
CREATE TABLE public.audit_events (
  event_id        uuid PRIMARY KEY DEFAULT uuidv7(),
  at              timestamptz NOT NULL DEFAULT now(),
  actor_kind      text NOT NULL CHECK (actor_kind IN ('user', 'robot', 'local_operator')),
  actor_id        text NOT NULL,
  front_end       text NOT NULL CHECK (front_end IN ('http', 'cli', 'mcp')),
  request_id      text,
  organization_id text COLLATE "C",
  project_id      text COLLATE "C",
  command         text NOT NULL,
  target          text NOT NULL,
  outcome         text NOT NULL CHECK (outcome IN ('applied', 'denied', 'failed')),
  change          json
);

-- Paging: instance-wide by the primary key, per tenant by these. Prune: `at`.
CREATE INDEX audit_events_organization_page ON public.audit_events (organization_id, event_id);
CREATE INDEX audit_events_project_page ON public.audit_events (project_id, event_id);
CREATE INDEX audit_events_at ON public.audit_events (at);

-- The audit log is append-only. The one sanctioned delete is
-- `liberty_sql.prune_audit_events(before)` (`liberty audit prune`, which
-- audits itself): it sets `liberty.audit_prune` to `<its transaction id>:
-- <before>` for its own DELETE only, and the trigger lets a row go only when
-- that transaction id is the current one and the row is older than `before`.
-- A session-wide setting, an older transaction's flag or a plain DELETE is
-- refused. This guards against accidents, not against the table owner: the
-- owner can disable triggers, so the security boundary is role separation
-- (code audit row store/audit-role-separation).
CREATE FUNCTION liberty_sql.audit_events_append_only() RETURNS trigger
LANGUAGE plpgsql AS $$
DECLARE
  flag text := current_setting('liberty.audit_prune', true);
  sep  int  := position(':' IN coalesce(flag, ''));
BEGIN
  IF TG_OP = 'DELETE' AND sep > 0
     AND left(flag, sep - 1) = pg_current_xact_id()::text THEN
    IF OLD.at < substr(flag, sep + 1)::timestamptz THEN
      RETURN OLD;
    END IF;
  END IF;
  RAISE EXCEPTION 'audit_events is append-only: % refused (prune with `liberty audit prune`)', TG_OP
    USING ERRCODE = 'insufficient_privilege';
END
$$;

-- Deletes the audit rows older than `before`; answers how many.
CREATE FUNCTION liberty_sql.prune_audit_events(before timestamptz) RETURNS bigint
LANGUAGE plpgsql AS $$
DECLARE
  pruned bigint;
BEGIN
  PERFORM set_config('liberty.audit_prune', pg_current_xact_id()::text || ':' || before::text, true);
  DELETE FROM public.audit_events WHERE at < before;
  GET DIAGNOSTICS pruned = ROW_COUNT;
  PERFORM set_config('liberty.audit_prune', '', true);
  RETURN pruned;
END
$$;

CREATE TRIGGER audit_events_append_only
  BEFORE UPDATE OR DELETE ON public.audit_events
  FOR EACH ROW EXECUTE FUNCTION liberty_sql.audit_events_append_only();

CREATE TRIGGER audit_events_no_truncate
  BEFORE TRUNCATE ON public.audit_events
  FOR EACH STATEMENT EXECUTE FUNCTION liberty_sql.audit_events_append_only();

-- Key-encryption keys known to this instance (the keys themselves live in the
-- key provider, never in the database). At most one primary.
CREATE TABLE public.key_registry (
  key_id     text COLLATE "C" PRIMARY KEY,
  state      text NOT NULL CHECK (state IN ('primary', 'active', 'retired')),
  created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX key_registry_one_primary ON public.key_registry ((true)) WHERE state = 'primary';
