-- Keyset-paginated batch of documents in dataset $1 referencing target
-- ($2 = target_id, $3 = target_dataset, $4 = target_project), with
-- $5 = is_internal (true when scanning the target dataset itself),
-- $6 = root_only (ReadAccess::PublicRootIds pushdown),
-- $7 = need_body (skip body transfer when paths excluded & access is ID-only),
-- $8 = after_id (keyset cursor; '' on first batch), $9 = batch limit.
SELECT d.id AS "id!",
       CASE WHEN $7::bool THEN d.body ELSE NULL END AS body
  FROM public.documents d
 WHERE d.dataset_id = $1
   AND d.id > $8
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
 ORDER BY d.id ASC
 LIMIT $9
