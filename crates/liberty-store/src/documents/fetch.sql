-- Documents by id, with the dataset's current ACL mode, in one statement
-- (`documents::fetch`; `tests/it/fetch.rs` asserts its plan).
-- $1 project, $2 dataset name, $3 requested ids, $4 published ids whose
-- other variants are wanted too.
--
-- No row: the project does not exist. A row without `acl_mode`: the
-- dataset does not exist.
--
-- `OFFSET 0` keeps the lateral subquery from being flattened into a plain
-- join, which the planner runs as a hash join over the matching ids of
-- *every* dataset; fenced, `dataset_id` is part of both index conditions
-- (docs/performance.md, "fetch: lateral fence").
SELECT d.acl_mode AS "acl_mode?", doc.id AS "id?", doc.body AS "body?"
FROM projects p
LEFT JOIN live_datasets d ON d.project_id = p.project_id AND d.name = $2
LEFT JOIN LATERAL (
  SELECT id, body::text AS body FROM documents
  WHERE dataset_id = d.dataset_id
    AND (id = ANY($3::text[]) OR base_id = ANY($4::text[]))
  OFFSET 0
) doc ON true
WHERE p.project_id = $1
