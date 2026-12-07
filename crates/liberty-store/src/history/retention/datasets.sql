-- Live datasets with a finite history retention policy (`public.dataset_history`,
-- migration 0012). Reads `public.live_datasets` (migration 0023), never
-- `public.datasets`.
SELECT d.dataset_id AS "dataset_id!",
       clock_timestamp() - h.retention AS "cutoff!"
  FROM public.live_datasets d
  JOIN public.dataset_history h ON h.dataset_id = d.dataset_id
 WHERE h.retention IS NOT NULL
 ORDER BY d.dataset_id
