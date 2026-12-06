-- The oldest pending transaction of every dataset that has one (the
-- sweeper, `log::sweeper`): a loose index scan over `txn_pending_pkey`,
-- one index descent per such dataset, never a scan of every pending row
-- (audit `pg/sweeper-distinct`; test `sweeper_query_is_a_loose_index_scan`).
WITH RECURSIVE d AS (
  (SELECT p.dataset_id, p.hint_lsn, p.txn_id FROM public.txn_pending p
    ORDER BY p.dataset_id, p.hint_lsn, p.txn_id LIMIT 1)
  UNION ALL
  SELECT n.dataset_id, n.hint_lsn, n.txn_id FROM d CROSS JOIN LATERAL (
    SELECT p.dataset_id, p.hint_lsn, p.txn_id FROM public.txn_pending p
     WHERE p.dataset_id > d.dataset_id
     ORDER BY p.dataset_id, p.hint_lsn, p.txn_id LIMIT 1) AS n
)
SELECT d.dataset_id AS "dataset_id!", d.txn_id AS "txn_id!" FROM d
