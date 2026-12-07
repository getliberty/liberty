-- The live datasets of project $2 among the scope's projects $1, most
-- recently committed first, at most $3 (`ManageCatalog::dataset_activity`).
-- Each: its head (the highest sequence number, `txn_seq_pkey` backwards, and
-- that transaction's commit time, `txn_index_pkey`), and, for the $3 kept
-- only, its documents and its committed transactions not yet sequenced,
-- each counted up to $4 rows in key order (`documents_pkey`,
-- `txn_pending_pkey`: the order keeps the planner on an index scan that
-- stops at the limit), and the commit time of the oldest of those. Every
-- lookup is a correlated probe, never a join over a whole table.
-- O(datasets · log n + $3 · $4).
SELECT
  d.name AS "name!",
  d.head_seq AS "head_seq?",
  d.last_commit_at AS "last_commit_at?",
  (SELECT count(*) FROM (SELECT 1 FROM public.documents x
                         WHERE x.dataset_id = d.dataset_id
                         ORDER BY x.id LIMIT $4) c) AS "documents!",
  (SELECT count(*) FROM (SELECT 1 FROM public.txn_pending t
                         WHERE t.dataset_id = d.dataset_id
                         ORDER BY t.hint_lsn, t.txn_id LIMIT $4) c) AS "unsequenced!",
  o.committed_at AS "oldest_unsequenced_at?"
FROM (
  SELECT ld.dataset_id, ld.name, h.seq AS head_seq, h.committed_at AS last_commit_at
  FROM public.projects p
  JOIN public.live_datasets ld ON ld.project_id = p.project_id
  LEFT JOIN LATERAL (
    SELECT s.seq, i.committed_at
    FROM (SELECT seq, txn_id FROM public.txn_seq
          WHERE dataset_id = ld.dataset_id
            AND seq <= (SELECT liberty_write.durable_seq_ceiling(ld.dataset_id))
          ORDER BY seq DESC LIMIT 1) s
    LEFT JOIN public.txn_index i ON i.dataset_id = ld.dataset_id AND i.txn_id = s.txn_id
  ) h ON TRUE
  WHERE p.project_id = ANY($1) AND p.project_id = $2
  ORDER BY h.committed_at DESC NULLS LAST, ld.name
  LIMIT $3
) d
LEFT JOIN LATERAL (
  SELECT i.committed_at
  FROM (SELECT txn_id FROM public.txn_pending
        WHERE dataset_id = d.dataset_id ORDER BY hint_lsn, txn_id LIMIT 1) t
  JOIN public.txn_index i ON i.dataset_id = d.dataset_id AND i.txn_id = t.txn_id
) o ON TRUE
ORDER BY d.last_commit_at DESC NULLS LAST, d.name
