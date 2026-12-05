//! Applies patches to documents.

use liberty_value::Value;

use crate::context::Context;
use crate::error::{Error, Fault};
use crate::patch::compile::{CompiledPatch, Route};
use crate::patch::model::{Patch, Target};
use crate::patch::walk::{Action, attributes, process};
use crate::semantics::Semantics;

/// Applies a compiled patch to `doc` and returns the patched document.
///
/// To keep the original, pass a clone: cloning a [`Value`] is O(1), and
/// the patch copies only the containers on the paths it changes (path
/// copying), so the result shares every untouched subtree with the
/// original. A document the caller owns alone is edited in place. On error
/// the document is dropped (the caller's clone, if any, is untouched).
///
/// The document must be an object with an `_id`; for a patch that targets
/// an id, that `_id` (a guard: choosing documents is the store's job).
/// Operations run in the order [`crate::PatchOpKind::rank`] gives for
/// `semantics`; within an operation, paths run in the order written. One
/// application may spend [`liberty_core::PatchLimits::max_work`] units
/// of work.
///
/// Precondition: `doc` nests at most [`liberty_value::MAX_DEPTH`] levels,
/// as parsing it ensures (and [`check_document_depth`](crate::check_document_depth)
/// for documents built in code). It is not re-checked here (that would walk
/// the whole document on every patch). A deeper input cannot overflow the
/// stack: the walk refuses with [`Error::Limit`] where it would step into a
/// container past the limit.
pub fn apply(doc: Value, patch: &CompiledPatch, semantics: Semantics) -> Result<Value, Error> {
    apply_with_report(doc, patch, semantics).map(|(result, _)| result)
}

/// What one application cost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Report {
    /// Units of work spent, as [`liberty_core::PatchLimits::max_work`]
    /// counts them: values visited, descenders stepped, filters tested, indices
    /// expanded and targets de-duplicated. Deterministic, so scaling can be
    /// asserted without a clock.
    pub work: u64,
}

/// [`apply`], also reporting what the application cost.
pub fn apply_with_report(
    doc: Value,
    patch: &CompiledPatch,
    semantics: Semantics,
) -> Result<(Value, Report), Error> {
    check_target(&doc, patch)?;
    if semantics.refuses_trailing_path_text() {
        // Ignored trailing input is an error, found before anything runs.
        if let Some(error) = patch
            .steps(semantics)
            .find_map(|step| step.path.trailing_error())
        {
            return Err(error);
        }
    }
    let mut ctx = Context::new(semantics);
    let mut result = doc;
    for step in patch.steps(semantics) {
        let fault = |fault: Fault| fault.into_error(step.kind, step.path.source());
        // Each step starts a fresh walk, as in the original.
        ctx.shared_recursives.clear();
        let action = Action {
            op: &step.operation,
            adds: step.adds,
        };
        result = match &step.route {
            Route::Attributes => attributes(step.path.steps(), result, action, &mut ctx),
            Route::Matcher(start) => {
                let matcher = start.begin(&mut ctx).map_err(fault)?;
                process(&matcher, result, action, &mut ctx, 1)
            }
        }
        .map_err(fault)?;
    }
    Ok((result, Report { work: ctx.spent() }))
}

/// Compiles `patch` and applies it to a clone of `doc` (O(1)), leaving
/// `doc` as it is.
pub fn apply_patch(doc: &Value, patch: &Patch, semantics: Semantics) -> Result<Value, Error> {
    let compiled = patch.compile()?;
    apply(doc.clone(), &compiled, semantics)
}

/// Applies patches one after another to a clone of `doc`, leaving `doc` as
/// it is.
pub fn apply_patches(doc: &Value, patches: &[Patch], semantics: Semantics) -> Result<Value, Error> {
    let compiled = patches
        .iter()
        .map(Patch::compile)
        .collect::<Result<Vec<_>, _>>()?;
    let mut result = doc.clone();
    for patch in &compiled {
        result = apply(result, patch, semantics)?;
    }
    Ok(result)
}

fn check_target(doc: &Value, patch: &CompiledPatch) -> Result<(), Error> {
    let Some(document_id) = doc.get("_id") else {
        return Err(Error::MissingDocumentId);
    };
    match (patch.target(), patch.target_id()) {
        (Target::Id(id), Some(text)) if document_id.as_str() != Some(text) => {
            Err(Error::DocumentIdMismatch {
                patch_id: id.clone(),
                document_id: document_id.to_json_string(),
            })
        }
        (Target::Id(_) | Target::Query { .. }, _) => Ok(()),
    }
}
