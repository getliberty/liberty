-- The options a chunked import job reshapes its documents with (Plan-Task:
-- M6-I1, review I4; decision `2026-12-14-m6-i1-import-pipeline`).
--
-- `public.import_jobs.shaping`: the sorted names of the runner's options
-- that change the bytes of the documents it writes (for `liberty import`:
-- `--rehash-mismatched-assets`, `--skip-cross-dataset-references`,
-- `--allow-system-documents`), set when the job is created. A resume must
-- name the same set: it is refused up front (`ImportError::ShapingMismatch`)
-- instead of after re-reading the committed prefix and failing its hash.
-- `liberty seed` names none.
ALTER TABLE public.import_jobs
  ADD COLUMN shaping text[] NOT NULL DEFAULT '{}';
