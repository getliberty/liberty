//! Encoded batch builder and scoped bulk `UNNEST` writer for dataset forks
//! (both HEAD and time-travel). Stamps every copied document's `_rev` to the
//! batch's minted transaction id and records the matching creation-from-null
//! `txn_log`, `txn_index`, and `txn_pending` rows so history retention,
//! `lastRevision`, and chained time-travel forks stay consistent.

use liberty_core::{ProjectId, Timestamp, TransactionId};
use liberty_value::{Str, Value};
use sqlx::PgConnection;
use time::OffsetDateTime;

use super::ForkDataset;
use super::assets::{is_asset_type, rewrite_asset_location};
use crate::documents::shadow::shadow;
use crate::error::StoreError;
use crate::log::{effects_value, invalid};
use crate::manage::scope::TenantScope;
use crate::write::new_transaction_id;

/// Context for writing one fork batch's baseline log rows.
pub(super) struct BatchWrite<'a> {
    pub(super) scope: &'a TenantScope,
    pub(super) project: &'a ProjectId,
    pub(super) target_id: i32,
    pub(super) author: &'a str,
    pub(super) committed_at: OffsetDateTime,
}

/// One bounded batch of forked documents and its baseline creation transaction.
pub(super) struct InsertBatch {
    txn_id: TransactionId,
    pub(super) ids: Vec<String>,
    types: Vec<String>,
    revs: Vec<String>,
    created_at: Vec<OffsetDateTime>,
    updated_at: Vec<OffsetDateTime>,
    bodies: Vec<String>,
    idx: Vec<String>,
    prev_revs: Vec<String>,
    mutations: String,
    effects: String,
}

impl InsertBatch {
    pub(super) fn new() -> Self {
        Self {
            txn_id: new_transaction_id(),
            ids: Vec::new(),
            types: Vec::new(),
            revs: Vec::new(),
            created_at: Vec::new(),
            updated_at: Vec::new(),
            bodies: Vec::new(),
            idx: Vec::new(),
            prev_revs: Vec::new(),
            mutations: String::from("["),
            effects: String::from("{"),
        }
    }

    /// Rewrites asset CDN locations when `doc` is an asset document, stamps
    /// `_rev` to this batch's transaction id, computes `shadow` and
    /// creation-from-null mendoza effects, and appends the document to the
    /// batch. Returns `true` if `doc` is an asset document.
    pub(super) fn push_for_fork(
        &mut self,
        id: &str,
        doc: &mut Value,
        request: &ForkDataset<'_>,
    ) -> Result<bool, StoreError> {
        let is_asset = doc
            .get("_type")
            .and_then(Value::as_str)
            .is_some_and(is_asset_type);
        if is_asset {
            rewrite_asset_location(doc, request.project, request.source, request.target);
        }
        self.push(id, doc)?;
        Ok(is_asset)
    }

    fn push(&mut self, id: &str, doc: &mut Value) -> Result<(), StoreError> {
        let rev = self.txn_id.as_str();
        stamp_rev(doc, rev);
        let doc_type = required_str(doc, id, "_type")?.to_owned();
        let created = required_ts(doc, id, "_createdAt")?;
        let updated = required_ts(doc, id, "_updatedAt")?;
        let body = doc.to_json_string();
        let idx = shadow(doc).to_json_string();
        let effect = effects_value(&Value::Null, doc)
            .map(|value| value.to_json_string())
            .map_err(|error| StoreError::Effects {
                id: id.to_owned(),
                error,
            })?;
        let key = serde_json::to_string(id).map_err(|error| {
            invalid("txn_log.effects", id, format!("cannot encode key: {error}"))
        })?;
        if !self.ids.is_empty() {
            self.mutations.push(',');
            self.effects.push(',');
        }
        self.mutations.push_str(r#"{"createOrReplace":"#);
        self.mutations.push_str(&body);
        self.mutations.push('}');
        self.effects.push_str(&key);
        self.effects.push(':');
        self.effects.push_str(&effect);
        self.ids.push(id.to_owned());
        self.types.push(doc_type);
        self.revs.push(rev.to_owned());
        self.created_at.push(created);
        self.updated_at.push(updated);
        self.bodies.push(body);
        self.idx.push(idx);
        self.prev_revs.push(String::new());
        Ok(())
    }
}

fn stamp_rev(doc: &mut Value, rev: &str) {
    if let Some(slot) = doc.get_mut("_rev") {
        *slot = Value::String(Str::new(rev));
    } else if let Value::Object(object) = doc {
        object.insert("_rev", Value::String(Str::new(rev)));
    }
}

fn required_str<'a>(doc: &'a Value, id: &str, field: &'static str) -> Result<&'a str, StoreError> {
    doc.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("documents.body", id, format!("missing string `{field}`")))
}

fn required_ts(doc: &Value, id: &str, field: &'static str) -> Result<OffsetDateTime, StoreError> {
    let ts: Timestamp = required_str(doc, id, field)?
        .parse()
        .map_err(|e| invalid("documents.body", id, format!("invalid `{field}`: {e}")))?;
    Ok(ts.to_offset_date_time())
}

/// Inserts `batch`'s documents and its matching `txn_log`, `txn_index`, and
/// `txn_pending` rows into `write.target_id`, every statement tenant-scoped.
pub(super) async fn insert_batch(
    conn: &mut PgConnection,
    write: &BatchWrite<'_>,
    mut batch: InsertBatch,
) -> Result<(), StoreError> {
    batch.mutations.push(']');
    batch.effects.push('}');
    let projects = write.scope.project_ids();
    sqlx::query!(
        "INSERT INTO public.documents (dataset_id, id, type, rev, created_at, updated_at, body, idx)
         SELECT t.dataset_id, u.id, u.doc_type, u.rev, u.created_at, u.updated_at, u.body, u.idx::jsonb
         FROM public.projects p
         JOIN public.live_datasets t ON t.project_id = p.project_id AND t.dataset_id = $3
         CROSS JOIN UNNEST($4::text[], $5::text[], $6::text[], $7::timestamptz[],
                           $8::timestamptz[], $9::text[], $10::text[])
                    AS u(id, doc_type, rev, created_at, updated_at, body, idx)
         WHERE p.project_id = ANY($1) AND p.project_id = $2",
        &projects as &[&str],
        write.project.as_ref(),
        write.target_id,
        &batch.ids,
        &batch.types,
        &batch.revs,
        &batch.created_at,
        &batch.updated_at,
        &batch.bodies,
        &batch.idx,
    )
    .execute(&mut *conn)
    .await?;
    insert_batch_log(conn, &projects, write, &batch).await
}

async fn insert_batch_log(
    conn: &mut PgConnection,
    projects: &[&str],
    write: &BatchWrite<'_>,
    batch: &InsertBatch,
) -> Result<(), StoreError> {
    sqlx::query!(
        "INSERT INTO public.txn_log (dataset_id, txn_id, committed_at, author, mutations, effects)
         SELECT t.dataset_id, $4, $5, $6, $7, $8
         FROM public.projects p
         JOIN public.live_datasets t ON t.project_id = p.project_id AND t.dataset_id = $3
         WHERE p.project_id = ANY($1) AND p.project_id = $2",
        projects as &[&str],
        write.project.as_ref(),
        write.target_id,
        batch.txn_id.as_str(),
        write.committed_at,
        write.author,
        &batch.mutations,
        &batch.effects,
    )
    .execute(&mut *conn)
    .await?;
    sqlx::query!(
        "WITH target AS (
           SELECT t.dataset_id, pg_current_wal_insert_lsn() AS hint
           FROM public.projects p
           JOIN public.live_datasets t ON t.project_id = p.project_id AND t.dataset_id = $3
           WHERE p.project_id = ANY($1) AND p.project_id = $2
         ),
         indexed AS (
           INSERT INTO public.txn_index
             (dataset_id, txn_id, committed_at, hint_lsn, doc_ids, prev_revs)
           SELECT target.dataset_id, $4, $5, target.hint, $6, $7 FROM target
         )
         INSERT INTO public.txn_pending (dataset_id, hint_lsn, txn_id)
         SELECT target.dataset_id, target.hint, $4 FROM target",
        projects as &[&str],
        write.project.as_ref(),
        write.target_id,
        batch.txn_id.as_str(),
        write.committed_at,
        &batch.ids,
        &batch.prev_revs,
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}
