-- Management plane, webhooks (plan 2026-12-04-mgmt-plane, task MF0; delivery
-- tables arrive with task MW4). Human review: secrets, outbound requests.

-- `dataset_name` is a `DatasetSelector`: a dataset name, or `*` for every
-- dataset of the project. `rule` is `{on, filter, projection}` as sent
-- (`json`: key order kept). Signing secrets and custom header values are
-- sealed (envelope encryption, task MS1), never stored in clear.
CREATE TABLE public.webhooks (
  webhook_id           text COLLATE "C" PRIMARY KEY,
  project_id           text COLLATE "C" NOT NULL REFERENCES public.projects ON DELETE CASCADE,
  dataset_name         text COLLATE "C" NOT NULL,
  name                 text NOT NULL,
  description          text,
  url                  text NOT NULL,
  http_method          text NOT NULL CHECK (http_method IN ('POST', 'PUT', 'PATCH', 'DELETE', 'GET')),
  api_version          text NOT NULL CHECK (api_version ~ '^v([0-9]{4}-[0-9]{2}-[0-9]{2}|1|X)$'),
  rule                 json NOT NULL,
  include_drafts       boolean NOT NULL DEFAULT false,
  include_all_versions boolean NOT NULL DEFAULT false,
  headers_sealed       bytea,
  secret_sealed        bytea,
  is_disabled          boolean NOT NULL DEFAULT false,
  created_by           text NOT NULL,
  created_at           timestamptz NOT NULL DEFAULT now(),
  updated_at           timestamptz NOT NULL DEFAULT now(),
  deleted_at           timestamptz
);

-- A live hook's name is unique in its project, ignoring case (Sanity answers
-- 409 on a duplicate); the index also serves listing a project's live hooks.
CREATE UNIQUE INDEX webhooks_live_name ON public.webhooks (project_id, lower(name))
  WHERE deleted_at IS NULL;

-- Private networks a webhook may reach (`liberty webhooks allow-network`):
-- delivery refuses loopback, private, link-local and metadata addresses
-- unless a row here names them.
CREATE TABLE public.webhook_network_allowlist (
  cidr     cidr PRIMARY KEY,
  added_by text NOT NULL,
  added_at timestamptz NOT NULL DEFAULT now()
);
