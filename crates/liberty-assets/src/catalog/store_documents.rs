//! `AssetDocuments::create_if_missing` over the store's commit path: one
//! `createIfNotExists` transaction, so `_rev`, `_createdAt`/`_updatedAt`,
//! the transaction log, history and listener events come from the commit
//! path, and concurrent uploads of the same bytes race to one document
//! (the commit retries a stale plan and then sees the document). The
//! commit enforces the uploader's write grants as for any other write.
//! Human review: transactions and auth.

use liberty_core::EvaluationMemory;
use liberty_mutate::Operation;
use liberty_store::{
    ArrayKeys, CommitBody, CommitError, CommitMode, CommitRequest, DatasetHandle, MutationBatch,
    ReadAccess, Store, new_transaction_id,
};
use liberty_value::{Array, Object};

use super::{Created, DocumentsError, Uploader};
use crate::document::AssetDocument;

/// Creates `doc` in `ds` as `uploader` unless its id exists: the document
/// as the commit leaves it ([`Created::New`]) or as it was stored
/// ([`Created::Existing`]).
pub(super) async fn create_if_missing(
    store: &Store,
    ds: &DatasetHandle,
    doc: AssetDocument,
    uploader: &Uploader,
) -> Result<Created, DocumentsError> {
    let mut mutation = Object::builder();
    mutation.insert("createIfNotExists", doc.into_value());
    let mutations = Array::from(vec![mutation.build().into()]);
    let batch = MutationBatch::decode(mutations).map_err(DocumentsError::Invalid)?;
    let request = CommitRequest {
        txn: new_transaction_id(),
        author: uploader.author.clone(),
        body: CommitBody::Mutations(batch),
        mode: CommitMode::Commit,
        array_keys: ArrayKeys::AsSent,
        api_version: uploader.api_version,
        selection_memory: EvaluationMemory::DEFAULT,
        write_grants: uploader.write_grants.clone(),
        // No mutation selects by query.
        selection_access: ReadAccess::Nothing,
    };
    let outcome = store.commit(ds, request).await.map_err(refused)?;
    let mut results = outcome.receipt().results();
    let (Some(result), None) = (results.next(), results.next()) else {
        return Err(DocumentsError::UnexpectedReceipt);
    };
    let Some(document) = result.document.cloned() else {
        return Err(DocumentsError::UnexpectedReceipt);
    };
    let document = AssetDocument::from_value(document);
    match result.operation {
        Operation::Create => Ok(Created::New(document)),
        Operation::None => Ok(Created::Existing(document)),
        Operation::Update | Operation::Delete => Err(DocumentsError::UnexpectedReceipt),
    }
}

/// A commit the grants refuse is [`DocumentsError::Forbidden`]; any other
/// failure is kept whole.
fn refused(error: CommitError) -> DocumentsError {
    match error {
        CommitError::PermissionDenied { .. } => DocumentsError::Forbidden,
        other => DocumentsError::Commit(Box::new(other)),
    }
}
