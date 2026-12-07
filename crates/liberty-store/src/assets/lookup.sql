-- An asset in one dataset, with the dataset's current ACL and asset access,
-- in one statement (`assets::lookup`; `tests/it/assets/plans.rs` asserts
-- its plan). $1 project, $2 dataset name, $3 asset document id, $4 its SHA-1.
--
-- No row: the project does not exist. A row without `dataset_id`: the
-- dataset does not exist. The blob columns are read only when the dataset
-- has the asset document (dataset isolation), the project claims the blob
-- (project isolation: knowing another project's SHA-1 is not enough), and
-- its bytes are marked stored. The document's `originalFilename` and
-- `mimeType` are what a response needs of it (download name, a file's type).
SELECT d.dataset_id AS "dataset_id?", d.acl_mode AS "acl_mode?",
       d.asset_access AS "asset_access?", doc.id IS NOT NULL AS "document!",
       doc.original_filename AS "original_filename?",
       doc.mime_type AS "mime_type?",
       b.sha256 AS "sha256?", b.sha1 AS "sha1?", b.size AS "size?",
       b.probe AS "probe?: Json<Box<RawValue>>", c.last_claimed AS "last_claimed?"
FROM public.projects p
LEFT JOIN public.live_datasets d ON d.project_id = p.project_id AND d.name = $2
LEFT JOIN public.asset_documents doc
  ON doc.dataset_id = d.dataset_id AND doc.id = $3
LEFT JOIN (public.asset_blobs b JOIN public.asset_claims c ON c.sha256 = b.sha256)
  ON doc.id IS NOT NULL AND b.sha1 = $4 AND b.stored_at IS NOT NULL
  AND c.project_id = p.project_id
WHERE p.project_id = $1
