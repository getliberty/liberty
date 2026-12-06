-- Project-bound API tokens (M2 plan Q3, task W7; human review: auth).
-- Block M2 0007-0009 (decision 2026-12-04-mgmt-plane-scope).
--
-- A token belongs to exactly one project and authenticates only there. Only
-- its SHA-256 digest is stored (a 256-bit random secret needs no slow hash);
-- the secret is shown once, at creation. Roles are the three built-in ones;
-- GROQ grants per role stay M5.
CREATE TABLE public.project_tokens (
  token_id     uuid PRIMARY KEY DEFAULT uuidv7(),
  project_id   text COLLATE "C" NOT NULL REFERENCES public.projects ON DELETE CASCADE,
  label        text NOT NULL,
  role         text NOT NULL CHECK (role IN ('administrator', 'editor', 'viewer')),
  token_sha256 bytea NOT NULL UNIQUE CHECK (octet_length(token_sha256) = 32),
  created_at   timestamptz NOT NULL DEFAULT now(),
  last_used_at timestamptz
);

CREATE INDEX project_tokens_project ON public.project_tokens (project_id);
