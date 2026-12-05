//! Planners for `sanity.action.variant.definition.{create,edit,delete}`
//! (`ACTIONS.md` §Variant Definition Actions).

use liberty_core::{DocumentId, Rev, VariantId};
use liberty_value::{Object, Value};

use super::dispatch::{check_revision, read_doc, require_at_revision};
use crate::variant::conditions::Conditions;
use crate::variant::error::{VariantError, VariantPlanError};
use crate::variant::system::{
    check_patch_paths, is_mutable_definition_expr, priority_to_value, validate_definition_body,
};
use crate::{
    CompiledPatch, Delete, DeleteHistory, Document, Mutation, NewDocument, Semantics, Target,
    TxnSource, apply,
};

pub(super) fn plan_definition_create<S: TxnSource>(
    source: &mut S,
    def_id: DocumentId,
    id: &VariantId,
    conditions: &Conditions,
    priority: i64,
    metadata: Option<&Value>,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    if read_doc(source, &def_id)?.is_some() {
        return Err(VariantError::AlreadyExists { id: def_id }.into());
    }
    if let Some(meta) = metadata
        && !matches!(meta, Value::Object(_))
    {
        return Err(VariantError::InvalidDefinitionField {
            field: "metadata",
            reason: "must be an object",
        }
        .into());
    }
    let priority_val = priority_to_value(priority)?;

    let mut obj = Object::builder();
    obj.insert("_id", Value::from(def_id.to_string()));
    obj.insert("_type", Value::from("system.variant"));
    obj.insert("name", Value::from(id.as_str()));
    obj.insert("conditions", conditions.to_value());
    obj.insert("priority", priority_val);
    if let Some(meta) = metadata {
        obj.insert("metadata", meta.clone());
    }
    let doc = Document::new(Value::Object(obj.build())).map_err(VariantError::from)?;
    Ok(vec![Mutation::Create(NewDocument::from(doc))])
}

pub(super) fn plan_definition_edit<S: TxnSource>(
    source: &mut S,
    def_id: DocumentId,
    patch: &CompiledPatch,
    if_revision: Option<&Rev>,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    let stored = require_at_revision(source, &def_id, if_revision)?;
    check_revision(&def_id, &stored.rev, patch.if_revision_id())?;
    check_patch_paths(patch, is_mutable_definition_expr)?;

    let effective_rev = if_revision.or_else(|| patch.if_revision_id()).cloned();
    let retargeted = patch.retarget(def_id, effective_rev);
    let patched = apply(stored.body.clone(), &retargeted, Semantics::ContentLake)
        .map_err(VariantError::from)?;
    validate_definition_body(&patched)?;
    Ok(vec![Mutation::Patch(retargeted)])
}

pub(super) fn plan_definition_delete<S: TxnSource>(
    source: &mut S,
    def_id: DocumentId,
    if_revision: Option<&Rev>,
) -> Result<Vec<Mutation>, VariantPlanError<S::Error>> {
    require_at_revision(source, &def_id, if_revision)?;
    Ok(vec![Mutation::Delete(Delete {
        target: Target::Id(def_id),
        if_revision_id: if_revision.cloned(),
        history: DeleteHistory::Keep,
    })])
}
