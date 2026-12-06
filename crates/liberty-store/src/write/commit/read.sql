-- The read step of a commit (W4 brief §1.2, `write::commit::read`): in one
-- autocommit statement, so one snapshot and one round trip, whether the
-- transaction id is taken (C2, part 0), every named document with its body
-- (part 1) and the id and `_rev` of every member of every named family
-- (part 2: no body; the family guard and a delete's listing need no more).
-- $1 dataset id, $2 transaction id (NULL: documents only), $3 document ids,
-- $4 family base ids (an actions request's families: published, draft and
-- every version).
--
-- UNION ALL arms, never one `OR`: each keeps its index probe under a
-- generic plan (brief E10); an empty array costs its arm nothing.
SELECT 0 AS "part!", NULL::text AS id, NULL::text AS rev,
       NULL::timestamptz AS updated_at, NULL::text AS body
  FROM public.txn_index
 WHERE dataset_id = $1 AND txn_id = $2
UNION ALL
SELECT 1, d.id, d.rev, d.updated_at, d.body
  FROM public.documents d
 WHERE d.dataset_id = $1 AND d.id = ANY ($3::text[])
UNION ALL
SELECT 2, d.id, d.rev, NULL, NULL
  FROM public.documents d
 WHERE d.dataset_id = $1 AND d.base_id = ANY ($4::text[])
