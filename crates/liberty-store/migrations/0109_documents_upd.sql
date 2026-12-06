-- Recent edits across types (PERF-READ, decision 2026-12-16-recent-edits-order).
-- The overlay presents base_id as _id, including when a whole transaction
-- shares one _updatedAt. Keep the tie-break in the index.
CREATE INDEX documents_upd ON public.documents
    (dataset_id, ((idx ->> '_updatedAt') COLLATE "C") DESC, base_id);
