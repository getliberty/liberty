-- Keep the COMMENT_TYPE literal and negative dataset predicate visible
-- to generic plans so they can prove the documents_collab_parent predicate.
SELECT id, rev, body FROM public.documents
 WHERE dataset_id = $1 AND dataset_id < 0
   AND type = 'sanity.comment'
   AND (body::jsonb ->> 'parentCommentId') IS NOT NULL
   AND ((body::jsonb ->> 'parentCommentId') COLLATE "C") = $2
 ORDER BY id
 LIMIT $3
