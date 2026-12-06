//! [`ImportMode`]: what an import does with a document whose `_id` already
//! exists. The modes correspond to the default `create`, `--replace` and
//! `--missing` operations. [`resolve`] applies the mode to one batch before writing.
//!
//! Every mode refuses an id the same import wrote before (Sanity's
//! `ensureUniqueIds`): an existing row whose `_rev` is one of the import's
//! transactions (`O(chunks)` memory; note that under `CreateIfNotExists`, an
//! id that already existed before the import and appears twice in separate
//! batches is skipped on both encounters rather than refused, avoiding
//! `O(dataset)` seen-id tracking). Complexity: one indexed statement per batch
//! (`id = ANY($2)` on the primary key), `O(batch)` in this process.

use std::collections::{HashMap, HashSet};
use std::fmt;

use sqlx::PgConnection;

use super::chunk::ChunkPlan;
use super::encode::batch::{Batch, Previous, duplicate, parse_id};
use super::job::{DocumentNumber, ImportError, SkippedDocument};
use crate::error::StoreError;

/// What an import does with a document whose `_id` exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ImportMode {
    /// Refuse the import, naming the id (the CLI's default, `create`).
    Create,
    /// Replace the document (`--replace`, `createOrReplace`).
    CreateOrReplace,
    /// Leave the document and report it (`--missing`, `createIfNotExists`).
    CreateIfNotExists,
}

impl ImportMode {
    /// The mutation's name (`import_jobs.mode`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::CreateOrReplace => "createOrReplace",
            Self::CreateIfNotExists => "createIfNotExists",
        }
    }

    /// The mode named `text` ([`ImportMode::as_str`]).
    pub(crate) fn from_name(text: &str) -> Option<Self> {
        [Self::Create, Self::CreateOrReplace, Self::CreateIfNotExists]
            .into_iter()
            .find(|mode| mode.as_str() == text)
    }
}

impl fmt::Display for ImportMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A batch's existing documents, resolved by mode: the rows it replaces
/// (for the effects) and the documents it skips (removed from the batch).
#[derive(Debug, Default)]
pub(crate) struct Resolved {
    pub(crate) previous: HashMap<String, Previous>,
    pub(crate) skipped: Vec<SkippedDocument>,
}

/// Resolves `batch` against
/// the dataset: `CreateOrReplace` deletes (row-locked) and returns the rows
/// it replaces, `Create` refuses the first existing id, `CreateIfNotExists`
/// drops existing ids from the batch and reports them.
pub(crate) async fn resolve(
    tx: &mut PgConnection,
    plan: &ChunkPlan<'_>,
    batch: &mut Batch,
) -> Result<Resolved, StoreError> {
    let ids: Vec<&str> = batch.docs.iter().map(|d| d.id_text.as_str()).collect();
    if plan.mode == ImportMode::CreateOrReplace {
        let previous = replace(tx, plan, &ids).await?;
        return Ok(Resolved {
            previous,
            skipped: Vec::new(),
        });
    }
    let existing = existing(tx, plan, &ids).await?;
    drop(ids);
    if existing.is_empty() {
        return Ok(Resolved::default());
    }
    let mut skipped = Vec::new();
    let docs = std::mem::take(&mut batch.docs);
    for doc in docs {
        if !existing.contains(doc.id_text.as_str()) {
            batch.docs.push(doc);
            continue;
        }
        let id = parse_id(&doc.id_text)?;
        let document = DocumentNumber::of_index(doc.index);
        if plan.mode == ImportMode::Create {
            return Err(ImportError::IdExists { id, document }.into());
        }
        skipped.push(SkippedDocument { id, document });
    }
    Ok(Resolved {
        previous: HashMap::new(),
        skipped,
    })
}

/// Deletes the batch's existing documents (row-locked) and returns them;
/// a row this import wrote is a duplicate id.
async fn replace(
    tx: &mut PgConnection,
    plan: &ChunkPlan<'_>,
    ids: &[&str],
) -> Result<HashMap<String, Previous>, StoreError> {
    let rows = sqlx::query!(
        r#"DELETE FROM public.documents WHERE dataset_id = $1 AND id = ANY($2::text[])
           RETURNING id, rev, body"#,
        plan.ds.id,
        ids as &[&str],
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut previous = HashMap::with_capacity(rows.len());
    for row in rows {
        if plan.wrote(&row.rev) {
            return Err(duplicate(&row.id));
        }
        let (rev, body) = (row.rev, row.body);
        previous.insert(row.id, Previous { rev, body });
    }
    Ok(previous)
}

/// The batch's ids that exist (shared row lock until commit, so they stay);
/// a row this import wrote is a duplicate id.
async fn existing(
    tx: &mut PgConnection,
    plan: &ChunkPlan<'_>,
    ids: &[&str],
) -> Result<HashSet<String>, StoreError> {
    let rows = sqlx::query!(
        r#"SELECT id, rev FROM public.documents
           WHERE dataset_id = $1 AND id = ANY($2::text[]) FOR SHARE"#,
        plan.ds.id,
        ids as &[&str],
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut existing = HashSet::with_capacity(rows.len());
    for row in rows {
        if plan.wrote(&row.rev) {
            return Err(duplicate(&row.id));
        }
        existing.insert(row.id);
    }
    Ok(existing)
}
