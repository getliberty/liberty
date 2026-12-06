-- History time probe (HB3) and per-member event checkpoint (EB1) indexes on
-- `public.txn_docs` (M5 Task H1; plan Q17, block 0070-0079).
--
-- `txn_docs`'s primary key `(dataset_id, base_id, seq, doc_id)` orders a family
-- by log position, so:
-- 1. `documents/<id>?time=<t>` (HB3) with `t` before 5,000 writes of a family
--    scanned every write of the family (5,000 rows filtered, Bitmap Heap Scan /
--    Seq Scan + Sort, 113-223 shared buffers). `txn_docs_doc_time` turns every
--    `time=` probe into an O(log n) index-only scan (0 rows filtered).
-- 2. Bounded events paging (EB1) needs a per-member checkpoint at cursor `before`
--    (distinct `doc_id`s of a family via loose index scan, plus each member's
--    earliest write `>= before` or latest write `< before`) without scanning all
--    writes of the family. `txn_docs_doc_seq` makes both O(k log W) index-only
--    probes, and also turns `documents?revision=` and `log::document_after` into
--    per-document index-only scans instead of scanning sibling variants.
--
-- Write upkeep is weighed and recorded in `docs/performance.md` (HB3 / EB1).
-- Adds indexes only (no column changes; migration block rule respected).

CREATE INDEX txn_docs_doc_time
  ON public.txn_docs (dataset_id, doc_id, committed_at DESC, seq DESC)
  INCLUDE (txn_id);

CREATE INDEX txn_docs_doc_seq
  ON public.txn_docs (dataset_id, base_id, doc_id, seq DESC)
  INCLUDE (txn_id, prev_rev, committed_at);
