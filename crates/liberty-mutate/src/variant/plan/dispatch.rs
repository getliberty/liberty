//! Entry point [`plan_variant`] and shared [`TxnSource`] read/revision guards.

use liberty_core::{DocumentId, Rev};

use super::definition::{plan_definition_create, plan_definition_delete, plan_definition_edit};
use super::document::plan_document;
use crate::variant::error::{VariantError, VariantPlanError};
use crate::variant::model::VariantAction;
use crate::variant::targets::ResolvedDocument;
use crate::{Mutation, RevisionMismatch, StoredDocument, TxnSource};

/// Plans `action` into plain [`Mutation`]s over `source`, without I/O.
///
/// Cost: O(document size + patch work).
pub fn plan_variant<S: TxnSource>(
    action: &VariantAction,
    source: &mut S,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    match action {
        VariantAction::DefinitionCreate {
            id,
            conditions,
            priority,
            metadata,
        } => plan_definition_create(
            source,
            id.document_id(),
            id,
            conditions,
            *priority,
            metadata.as_ref(),
        ),
        VariantAction::DefinitionEdit {
            id,
            patch,
            if_revision,
        } => plan_definition_edit(source, id.document_id(), patch, if_revision.as_ref()),
        VariantAction::DefinitionDelete { id, if_revision } => {
            plan_definition_delete(source, id.document_id(), if_revision.as_ref())
        }
        VariantAction::Document(doc) => plan_document(source, ResolvedDocument::resolve(doc)?),
    }
}

pub(super) fn read_doc<S: TxnSource>(
    source: &mut S,
    id: &DocumentId,
) -> Result<Option<StoredDocument>, VariantPlanError<S::Error>> {
    source.document(id).map_err(VariantPlanError::Source)
}

pub(super) fn require_doc<S: TxnSource>(
    source: &mut S,
    id: &DocumentId,
) -> Result<StoredDocument, VariantPlanError<S::Error>> {
    read_doc(source, id)?
        .ok_or_else(|| VariantPlanError::Variant(VariantError::NotFound { id: id.clone() }))
}

/// The stored document `id`, which must exist and, when `expected` is
/// given, be at that revision.
pub(super) fn require_at_revision<S: TxnSource>(
    source: &mut S,
    id: &DocumentId,
    expected: Option<&Rev>,
) -> Result<StoredDocument, VariantPlanError<S::Error>> {
    let stored = require_doc(source, id)?;
    check_revision(id, &stored.rev, expected)?;
    Ok(stored)
}

pub(super) fn check_revision(
    id: &DocumentId,
    actual: &Rev,
    expected: Option<&Rev>,
) -> Result<(), VariantError> {
    RevisionMismatch::check(Some(actual), expected).map_err(|mismatch| {
        VariantError::RevisionMismatch {
            id: id.clone(),
            mismatch,
        }
    })
}
