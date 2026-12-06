-- Single-snapshot release view read (M5 Task R2):
-- Part 0: txn_index C2 check
-- Part 1: release documents `_.releases.<r>`
-- Part 2: version documents `versions.<r>.*` via `documents_pkey` range scan
-- Part 3: published counterparts for the version documents
-- Part 4: family members `(id, rev)` via `documents_base` for `_.releases.<r>` and version bases
-- Part 5: count of active/scheduled releases (`_.releases.%` range scan) when `$7` is true
WITH
  txn AS (
    SELECT 0 AS part, NULL::text AS id, NULL::text AS rev,
           NULL::timestamptz AS updated_at, NULL::text AS body, NULL::bigint AS active_count
      FROM public.txn_index
     WHERE dataset_id = $1 AND txn_id = $2
  ),
  rel AS (
    SELECT 1 AS part, d.id, d.rev, d.updated_at, d.body, NULL::bigint AS active_count
      FROM public.documents d
     WHERE d.dataset_id = $1 AND d.id = ANY($3::text[])
  ),
  vers AS (
    SELECT d.id, d.rev, d.updated_at, d.body, d.base_id
      FROM unnest($4::text[], $5::text[]) AS r(lo, hi)
      JOIN public.documents d
        ON d.dataset_id = $1 AND d.id >= r.lo AND d.id < r.hi
     ORDER BY d.id
     LIMIT $6
  ),
  pub AS (
    SELECT 3 AS part, d.id, d.rev, d.updated_at, d.body, NULL::bigint AS active_count
      FROM public.documents d
     WHERE d.dataset_id = $1
       AND d.id IN (SELECT DISTINCT v.base_id FROM vers v)
  ),
  fam AS (
    SELECT 4 AS part, d.id, d.rev, NULL::timestamptz AS updated_at, NULL::text AS body,
           NULL::bigint AS active_count
      FROM public.documents d
     WHERE d.dataset_id = $1
       AND d.base_id IN (
         SELECT unnest($3::text[])
         UNION
         SELECT v.base_id FROM vers v
       )
  ),
  cnt AS (
    SELECT 5 AS part, NULL::text AS id, NULL::text AS rev,
           NULL::timestamptz AS updated_at, NULL::text AS body,
           count(*) FILTER (WHERE (d.doc ->> 'state') IN ('active', 'scheduled')) AS active_count
      FROM public.documents d
     WHERE $7::boolean
       AND d.dataset_id = $1
       AND d.id >= '_.releases.'
       AND d.id < '_.releases/'
  )
SELECT part AS "part!", id, rev, updated_at, body, active_count FROM txn
UNION ALL
SELECT part, id, rev, updated_at, body, active_count FROM rel
UNION ALL
SELECT 2 AS part, v.id, v.rev, v.updated_at, v.body, NULL::bigint AS active_count FROM vers v
UNION ALL
SELECT part, id, rev, updated_at, body, active_count FROM pub
UNION ALL
SELECT part, id, rev, updated_at, body, active_count FROM fam
UNION ALL
SELECT part, id, rev, updated_at, body, active_count FROM cnt
