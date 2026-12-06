-- Per-dataset embeddings settings (Plan-Task: CS3; fixtures
-- `dataset-create-delete` and `embeddings-settings`; decision
-- `docs/decisions/2026-12-12-sql-structure-rules.md` rule 8, >= 0100).
--
-- Side table rather than altering `public.datasets`, so `public.live_datasets`
-- stays unchanged and MD4 tombstone purge deletes the row via ON DELETE CASCADE.
--
-- No row means embeddings are disabled (`{"enabled": false, "status": "disabled"}`).
-- Projection cap (16384 bytes) mirrors `Limits::DEFAULT.settings.max_value_bytes`.
CREATE TABLE public.dataset_embeddings (
  dataset_id int PRIMARY KEY REFERENCES public.datasets (dataset_id) ON DELETE CASCADE,
  enabled    boolean NOT NULL DEFAULT false,
  projection text,
  status     text NOT NULL DEFAULT 'disabled'
    CHECK (status IN ('disabled', 'ready', 'updating')),
  updated_at timestamptz NOT NULL DEFAULT now(),
  CHECK (projection IS NULL OR octet_length(projection) <= 16384),
  CHECK (
    (NOT enabled AND projection IS NULL AND status = 'disabled')
    OR (enabled AND status IN ('ready', 'updating'))
  )
);
