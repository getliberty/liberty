//! The document writes of a mirror, as column arrays: one statement for a
//! batch's rows, however many there are.

use std::collections::HashSet;

use sqlx::PgConnection;
use time::OffsetDateTime;

use super::encode::OpWrite;
use crate::error::StoreError;

/// `documents` rows by column, all of one length.
#[derive(Default)]
pub(super) struct DocumentRows {
    pub(super) ids: Vec<String>,
    pub(super) types: Vec<String>,
    pub(super) revs: Vec<String>,
    pub(super) bodies: Vec<String>,
    pub(super) idx: Vec<String>,
    pub(super) created_at: Vec<OffsetDateTime>,
    pub(super) updated_at: Vec<OffsetDateTime>,
}

impl DocumentRows {
    /// Writes every row; the ids of those that replaced a document.
    pub(super) async fn write(
        &self,
        tx: &mut PgConnection,
        ds_id: i32,
    ) -> Result<Vec<String>, StoreError> {
        let replaced = sqlx::query_scalar!(
            r#"WITH written AS (
                 INSERT INTO public.documents
                   (dataset_id, id, type, rev, created_at, updated_at, body, idx)
                 SELECT $1, d.id, d.doc_type, d.rev, d.created_at, d.updated_at, d.body,
                        d.idx::jsonb
                 FROM UNNEST($2::text[], $3::text[], $4::text[], $5::timestamptz[],
                             $6::timestamptz[], $7::text[], $8::text[])
                      AS d(id, doc_type, rev, created_at, updated_at, body, idx)
                 ON CONFLICT (dataset_id, id) DO UPDATE SET
                   type = excluded.type, rev = excluded.rev,
                   updated_at = excluded.updated_at, body = excluded.body, idx = excluded.idx
                 RETURNING old.id AS replaced)
               SELECT replaced AS "replaced!" FROM written WHERE replaced IS NOT NULL"#,
            ds_id,
            &self.ids,
            &self.types,
            &self.revs,
            &self.created_at,
            &self.updated_at,
            &self.bodies,
            &self.idx,
        )
        .fetch_all(tx)
        .await?;
        Ok(replaced)
    }
}

/// The writes of one source transaction, each document once.
#[derive(Default)]
pub(super) struct DocumentWrites {
    upserts: DocumentRows,
    deleted_ids: Vec<String>,
    deleted_revs: Vec<String>,
}

impl DocumentWrites {
    pub(super) fn push(&mut self, id: &str, write: OpWrite) {
        match write {
            OpWrite::Upsert {
                doc_type,
                rev,
                created_at,
                updated_at,
                body,
                idx,
            } => {
                let rows = &mut self.upserts;
                rows.ids.push(id.to_owned());
                rows.types.push(doc_type);
                rows.revs.push(rev);
                rows.bodies.push(body);
                rows.idx.push(idx);
                rows.created_at.push(created_at);
                rows.updated_at.push(updated_at);
            }
            OpWrite::Delete { expected_rev } => {
                self.deleted_ids.push(id.to_owned());
                self.deleted_revs.push(expected_rev);
            }
        }
    }

    /// Two statements at most.
    pub(super) async fn apply(self, tx: &mut PgConnection, ds_id: i32) -> Result<(), StoreError> {
        if !self.upserts.ids.is_empty() {
            self.upserts.write(tx, ds_id).await?;
        }
        if !self.deleted_ids.is_empty() {
            delete(tx, ds_id, self.deleted_ids, &self.deleted_revs).await?;
        }
        Ok(())
    }
}

/// Deletes `ids`, each at its revision of `revs`; a document that is not
/// there at that revision is a gap.
async fn delete(
    tx: &mut PgConnection,
    ds_id: i32,
    ids: Vec<String>,
    revs: &[String],
) -> Result<(), StoreError> {
    let deleted = sqlx::query_scalar!(
        "DELETE FROM public.documents d
         USING UNNEST($2::text[], $3::text[]) AS gone(id, rev)
         WHERE d.dataset_id = $1 AND d.id = gone.id AND d.rev = gone.rev
         RETURNING d.id",
        ds_id,
        &ids,
        revs,
    )
    .fetch_all(tx)
    .await?;
    let deleted: HashSet<String> = deleted.into_iter().collect();
    match ids.into_iter().find(|id| !deleted.contains(id)) {
        Some(id) => Err(StoreError::MirrorRevisionGap { id }),
        None => Ok(()),
    }
}
