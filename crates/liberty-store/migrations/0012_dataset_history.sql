-- Per-dataset history retention settings (M5 block 0010-0019, plan Q5 and Q16).
--
-- M5 owns this side table rather than altering `public.datasets` (decision
-- 2026-12-04-mgmt-plane-scope "Migration blocks").
--
-- No row or a NULL `retention` means keep transaction history forever (Q5).
-- Negative intervals are rejected so retention cannot wipe live history.
CREATE TABLE public.dataset_history (
  dataset_id int PRIMARY KEY REFERENCES public.datasets ON DELETE CASCADE,
  retention  interval NULL CHECK (retention IS NULL OR retention >= interval '0')
);
