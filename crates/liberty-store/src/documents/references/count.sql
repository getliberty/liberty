-- Bounded count of remaining documents in dataset $1 with d.id > $7 referencing
-- target ($2 = target_id, $3 = target_dataset, $4 = target_project), used once
-- `references` is full and `ReadAccess` does not need body evaluation.
SELECT COUNT(*)::bigint AS "count!"
  FROM (
    SELECT 1
      FROM public.documents d
     WHERE d.dataset_id = $1
       AND d.id > $7
       AND (NOT $6::bool OR strpos(d.id, '.') = 0)
       AND POSITION('"_ref"' IN d.body) > 0
       AND POSITION($2::text IN d.body) > 0
       AND ($5::bool OR (POSITION('"_dataset"' IN d.body) > 0 AND POSITION($3::text IN d.body) > 0))
       AND (
         CASE WHEN $5::bool THEN
           jsonb_path_exists(
             d.doc - '_system',
             '$.** ? (@.type() == "object" && @."_ref" == $ref && (!exists(@."_dataset") || (@."_dataset" == $ds && (!exists(@."_projectId") || @."_projectId" == $proj))))',
             jsonb_build_object('ref', $2::text, 'ds', $3::text, 'proj', $4::text)
           )
         ELSE
           jsonb_path_exists(
             d.doc - '_system',
             '$.** ? (@.type() == "object" && @."_ref" == $ref && @."_dataset" == $ds && (!exists(@."_projectId") || @."_projectId" == $proj))',
             jsonb_build_object('ref', $2::text, 'ds', $3::text, 'proj', $4::text)
           )
         END
       )
     LIMIT $8
  ) capped
