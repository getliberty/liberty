//! An actions request planned: the actions expanded over the families the
//! read step fetched (`liberty_mutate::expand_actions`), the mutations
//! they expand to planned as one transaction, and those mutations logged,
//! written by `liberty_mutate`'s one mutation writer. An action that
//! cannot be carried out fails the request with its index.

use liberty_mutate::{ActionError, TxnContext, TxnPlan, expand_actions, plan_transaction};

use crate::write::plan::executed::serialize_logged_mutations;
use crate::write::plan::select::SelectFault;
use crate::write::plan::source::CommitSource;
use crate::write::{ActionBatch, CommitError};

/// Expands and plans `batch` over `source`: O(actions + documents of the
/// families + patch work), plus O(logged bytes) to write the log.
pub(crate) fn plan_actions(
    batch: &ActionBatch,
    source: &mut CommitSource,
    context: &mut TxnContext<'_>,
) -> Result<(TxnPlan<'static>, String), CommitError> {
    let expansion = expand_actions(batch.actions(), source, context).map_err(action_failed)?;
    let plan = plan_transaction(expansion.mutations(), source, context)
        .map_err(|error| action_failed(expansion.plan_error(error)))?;
    let logged = serialize_logged_mutations(expansion.mutations())?;
    Ok((plan.into_owned(), logged))
}

fn action_failed(error: ActionError<SelectFault>) -> CommitError {
    match error {
        ActionError::Item { index, kind } => CommitError::Action {
            index,
            kind: Box::new(kind),
        },
        ActionError::Source { error, .. } => error.into_commit_error(),
    }
}
