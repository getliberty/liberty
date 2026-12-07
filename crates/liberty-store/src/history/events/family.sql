-- One bounded batch of writes of one document family (dataset $1, base_id $2)
-- strictly older than log position $3, newest first (`history::events`, EB1):
-- pure backward index-only range scan on `txn_docs_pkey` (`seq DESC, doc_id DESC`,
-- zero sort node), O(log W + $4). Multi-row same-`seq` chunks are reversed back
-- to canonical `doc_id ASC` in `read.rs::feed_batch`.
SELECT d.seq AS "seq!", d.txn_id AS "txn_id!", d.committed_at AS "committed_at!",
       d.author, d.doc_id AS "doc_id!", d.prev_rev AS "prev_rev!"
  FROM public.txn_docs d
 WHERE d.dataset_id = $1 AND d.base_id = $2 AND d.seq < $3
 ORDER BY d.seq DESC, d.doc_id DESC
 LIMIT $4
