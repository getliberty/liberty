-- The asset ids the written documents of an import job point at (Plan-Task:
-- M6-I1, review I1; plan `2026-12-12-m6-migration`; decisions
-- `2026-12-12-sql-structure-rules` rule 8 and
-- `2026-12-14-m6-i1-import-pipeline`).
--
-- `public.import_asset_refs`: one row per distinct asset id a job's written
-- documents name (the `_sanityAsset` pointers it restored). Each chunk adds
-- the rows of the documents it writes in its own transaction (binary `COPY`
-- into a transaction-scoped staging table, then one `INSERT … ON CONFLICT DO
-- NOTHING`), so they commit exactly once with the documents and survive a
-- resume; a document `createIfNotExists` skips adds none (`referenced`).
-- `failed` marks an asset whose upload was refused (a report entry of its
-- own; with `--rehash-mismatched-assets` the uploads run before the
-- documents, so a row may be `failed` before it is `referenced`). After the
-- uploads one anti-join against `public.documents` lists the referenced
-- assets the dataset still lacks; the importer holds no id set, whatever the
-- archive's size.
--
-- Lock order (as 0101): chunk writes and `failed` updates take
-- `public.live_datasets FOR SHARE` → `dataset_lock_class` shared →
-- `public.import_jobs FOR UPDATE` first. Rows go with their job
-- (`ON DELETE CASCADE`, deleted when the job finishes) and so with their
-- dataset.
CREATE TABLE public.import_asset_refs (
  job_id     uuid NOT NULL REFERENCES public.import_jobs (job_id) ON DELETE CASCADE,
  asset_id   text COLLATE "C" NOT NULL,
  referenced boolean NOT NULL DEFAULT false,
  failed     boolean NOT NULL DEFAULT false,
  PRIMARY KEY (job_id, asset_id)
);
