-- Chunked, resumable bulk import: the job checkpoint and the job's staged
-- `assets.json` rows (Plan-Task: M6-S1, plan `2026-12-12-m6-migration`;
-- decisions `2026-12-12-sql-structure-rules` rule 8 and
-- `2026-12-12-m6-s1-chunked-import`).
--
-- `public.import_jobs`: one row per import job. Each chunk of the import
-- updates its row (one primary-key update) in the chunk's own transaction,
-- so documents, log rows and checkpoint commit together (exactly once).
-- `prefix_sha256` is the SHA-256 of the first `source_offset` input bytes,
-- which a resume must reproduce. `transactions` lists the chunks that wrote
-- documents (an id written by an earlier chunk of the same job is a
-- duplicate, as Sanity's `ensureUniqueIds`).
--
-- `public.import_asset_fields`: the job's `assets.json` entries, keyed as
-- the export keys them (`<family>-<sha1>`: `family` is `AssetFamily::prefix`,
-- `sha1` the 20 digest bytes), staged by binary `COPY`, one primary-key
-- probe per asset, deleted when the job finishes.
--
-- Both go with their dataset: `ON DELETE CASCADE` from `public.datasets`
-- (MD4 purge's final tombstone delete) through `public.import_jobs`.
CREATE TABLE public.import_jobs (
  job_id        uuid PRIMARY KEY,
  dataset_id    int NOT NULL REFERENCES public.datasets (dataset_id) ON DELETE CASCADE,
  mode          text NOT NULL
    CHECK (mode IN ('create', 'createOrReplace', 'createIfNotExists')),
  chunks        bigint NOT NULL DEFAULT 0 CHECK (chunks >= 0),
  documents     bigint NOT NULL DEFAULT 0 CHECK (documents >= 0),
  source_offset bigint NOT NULL DEFAULT 0 CHECK (source_offset >= 0),
  prefix_sha256 bytea NOT NULL CHECK (octet_length(prefix_sha256) = 32),
  transactions  text[] NOT NULL DEFAULT '{}',
  created_at    timestamptz NOT NULL DEFAULT now(),
  updated_at    timestamptz NOT NULL DEFAULT now(),
  finished_at   timestamptz
);

CREATE INDEX import_jobs_dataset ON public.import_jobs (dataset_id);

CREATE TABLE public.import_asset_fields (
  job_id    uuid NOT NULL REFERENCES public.import_jobs (job_id) ON DELETE CASCADE,
  family    text NOT NULL CHECK (family IN ('image', 'file')),
  sha1      bytea NOT NULL CHECK (octet_length(sha1) = 20),
  fields    json NOT NULL,
  PRIMARY KEY (job_id, family, sha1)
);
