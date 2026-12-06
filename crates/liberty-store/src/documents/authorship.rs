//! Document authorship and confirmation-identity reads for Content MCP.
//!
//! - [`Store::is_draft_exclusively_authored_by`]: verifies whether a live
//!   draft (`drafts.*`) or release version (`versions.<rel>.*`) has every
//!   revision of its current incarnation (walking back from the live
//!   `documents.rev` across `txn_docs` and `txn_pending` + `txn_index` +
//!   `txn_log` to its creation revision `prev_rev = ''`) written by `author`,
//!   returning the live [`Rev`] captured in that same SQL snapshot. Fail-closed
//!   on missing documents, published documents, `NULL`/imported/squashed/pruned
//!   revisions, or any revision authored by another principal.
//! - [`Store::document_created_at_micros`]: reads a live document's creation
//!   instant in Unix microseconds for destructive confirmation binding.
//!
//! Human review: auth, history/log consistency.

use liberty_core::{DatasetScope, DocumentId, DocumentVariant, Rev};

use crate::error::StoreError;
use crate::log::invalid;
use crate::store::Store;

impl Store {
    /// Whether `id` is a live draft or release version in `scope` whose every
    /// revision in its current incarnation (`authorship.sql`) was written by
    /// `author`. Returns `Some(rev)` with the live `documents.rev` captured
    /// in that exact SQL snapshot so callers can pin an own-draft discard
    /// against concurrent edits; returns `None` (fail-closed) otherwise.
    pub async fn is_draft_exclusively_authored_by(
        &self,
        scope: &DatasetScope,
        id: &DocumentId,
        author: &str,
    ) -> Result<Option<Rev>, StoreError> {
        if !matches!(
            id.variant(),
            DocumentVariant::Draft | DocumentVariant::Version(_)
        ) {
            return Ok(None);
        }
        let ds = self.dataset(scope).await?;
        let doc_id = id.to_string();
        let row = sqlx::query_file!("src/documents/authorship.sql", ds.id, &doc_id, author)
            .fetch_one(self.pool.raw())
            .await?;
        if row.total > 0 && row.all_match && row.has_creation {
            let Some(rev) = row.rev else {
                return Ok(None);
            };
            let rev = rev
                .parse::<Rev>()
                .map_err(|e| invalid("documents.rev", &rev, e))?;
            Ok(Some(rev))
        } else {
            Ok(None)
        }
    }

    /// The creation instant of `id` in `scope` in Unix microseconds, or `None`
    /// when `id` is absent. Used to bind destructive Content MCP confirmations.
    pub async fn document_created_at_micros(
        &self,
        scope: &DatasetScope,
        id: &DocumentId,
    ) -> Result<Option<i64>, StoreError> {
        let ds = self.dataset(scope).await?;
        let doc_id = id.to_string();
        Ok(sqlx::query_scalar!(
            r#"SELECT (EXTRACT(EPOCH FROM created_at) * 1000000)::bigint AS "micros!"
               FROM public.documents
               WHERE dataset_id = $1 AND id = $2"#,
            ds.id,
            &doc_id,
        )
        .fetch_optional(self.pool.raw())
        .await?)
    }
}
