-- The overlay perspectives' (drafts, releases) page of one type in scan
-- order or by `_id`: their presented id is `base_id`, so a scan of one
-- type ordered by it reads this index in order instead of sorting every
-- visible row of the type (pushdown decision 2026-12-04, I4;
-- `pushdown::index_use`). The published and raw perspectives read
-- `documents_type_id` for the same page.
CREATE INDEX documents_type_base ON public.documents (dataset_id, type, base_id);
