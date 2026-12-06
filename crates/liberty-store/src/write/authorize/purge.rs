//! Identifies which deleted documents in a commit requested `purge: true`
//! (`DeleteHistory::Purge`) and therefore additionally require `editHistory`
//! (M5 Task G2b; human review: auth).

use std::collections::HashSet;

use liberty_core::{DocumentId, Permission};
use liberty_mutate::{
    Action, DeleteHistory, Mutation, Target, TxnPlan, VariantAction, VariantDocumentAction,
    VersionAction,
};

use crate::write::{CommitBody, CommitError, MutationBatch};

/// Which deleted documents in a commit requested `purge: true` (`editHistory`).
#[derive(Debug, Default)]
pub(crate) enum PurgeScope {
    #[default]
    None,
    Targeted {
        ids: HashSet<DocumentId>,
        bases: HashSet<String>,
    },
}

impl PurgeScope {
    /// Derives which documents in `body` / `plan` require `editHistory`.
    pub(crate) fn of(body: &CommitBody, plan: &TxnPlan<'_>) -> Self {
        let mut ids = HashSet::new();
        let mut bases = HashSet::new();
        match body {
            CommitBody::Mutations(batch) => collect_mutation_purges(batch, plan, &mut ids),
            CommitBody::Actions(batch) => {
                collect_action_purges(batch.actions(), &mut ids, &mut bases);
            }
            CommitBody::Variant(batch) => {
                for action in batch.actions() {
                    if let VariantAction::Document(VariantDocumentAction::Delete {
                        published_id,
                        variant_id,
                        bundle,
                        history: DeleteHistory::Purge,
                    }) = action
                    {
                        bases.insert(published_id.base().to_owned());
                        if let Ok(doc_id) = bundle.document_id(published_id, variant_id) {
                            ids.insert(doc_id);
                        }
                    }
                }
            }
            CommitBody::Release(_) => {}
        }
        if ids.is_empty() && bases.is_empty() {
            Self::None
        } else {
            Self::Targeted { ids, bases }
        }
    }

    pub(super) fn covers(&self, id: &DocumentId) -> bool {
        match self {
            Self::None => false,
            Self::Targeted { ids, bases } => ids.contains(id) || bases.contains(id.base()),
        }
    }

    /// Returns `true` when any purged document target in this scope was not
    /// evaluated against an existing pre-image in `checked` (for example,
    /// `delete(purge: true)` on a missing document or `[create, delete(purge)]`).
    pub(super) fn has_unchecked(&self, checked: &HashSet<DocumentId>) -> bool {
        match self {
            Self::None => false,
            Self::Targeted { ids, bases } => {
                ids.iter().any(|id| !checked.contains(id))
                    || bases
                        .iter()
                        .any(|base| !checked.iter().any(|id| id.base() == base))
            }
        }
    }
}

fn collect_mutation_purges(
    batch: &MutationBatch,
    plan: &TxnPlan<'_>,
    ids: &mut HashSet<DocumentId>,
) {
    let purging: HashSet<usize> = batch
        .mutations()
        .iter()
        .enumerate()
        .filter_map(|(index, mutation)| match mutation {
            Mutation::Delete(del) if del.history == DeleteHistory::Purge => {
                if let Target::Id(id) = &del.target {
                    ids.insert(id.clone());
                }
                Some(index)
            }
            Mutation::Create(_)
            | Mutation::CreateOrReplace(_)
            | Mutation::CreateIfNotExists(_)
            | Mutation::Delete(_)
            | Mutation::Patch(_) => None,
        })
        .collect();
    if !purging.is_empty() {
        for result in plan.results() {
            if purging.contains(&result.mutation) {
                ids.insert(result.id.clone());
            }
        }
    }
}

fn collect_action_purges(
    actions: &[Action],
    ids: &mut HashSet<DocumentId>,
    bases: &mut HashSet<String>,
) {
    for action in actions {
        collect_action_purge(action, ids, bases);
    }
}

/// Names, in the dataset-wide refusal of `editHistory` (no document named;
/// the one denial the hosted API records for actions), the first action of
/// `body` whose `purge` needed it. Any other error, a denial that names a
/// document (unrecorded), and any commit that is not an actions request,
/// are returned as they are.
pub(crate) fn locate_denied_purge(body: &CommitBody, error: CommitError) -> CommitError {
    let (
        CommitBody::Actions(batch),
        CommitError::PermissionDenied {
            id: None,
            permission: Some(Permission::EditHistory),
            reason,
            ..
        },
    ) = (body, &error)
    else {
        return error;
    };
    let index = batch.actions().iter().position(|action| {
        let (mut ids, mut bases) = (HashSet::new(), HashSet::new());
        collect_action_purge(action, &mut ids, &mut bases);
        !ids.is_empty()
    });
    CommitError::PermissionDenied {
        id: None,
        permission: Some(Permission::EditHistory),
        index,
        reason: reason.clone(),
    }
}

fn collect_action_purge(
    action: &Action,
    ids: &mut HashSet<DocumentId>,
    bases: &mut HashSet<String>,
) {
    match action {
        Action::Delete {
            published,
            include_drafts,
            history: DeleteHistory::Purge,
        } => {
            ids.insert(published.clone());
            for draft in include_drafts {
                ids.insert(draft.clone());
            }
            bases.insert(published.base().to_owned());
        }
        Action::Discard {
            target,
            history: DeleteHistory::Purge,
            ..
        } => {
            ids.insert(target.clone());
        }
        Action::Version(VersionAction::Discard {
            version,
            history: DeleteHistory::Purge,
            ..
        }) => {
            ids.insert(version.clone());
        }
        Action::Create { .. }
        | Action::Edit { .. }
        | Action::Publish { .. }
        | Action::Unpublish { .. }
        | Action::Discard {
            history: DeleteHistory::Keep,
            ..
        }
        | Action::Delete {
            history: DeleteHistory::Keep,
            ..
        }
        | Action::ReplaceDraft { .. }
        | Action::Version(
            VersionAction::Create(_)
            | VersionAction::Replace { .. }
            | VersionAction::Unpublish { .. }
            | VersionAction::Discard {
                history: DeleteHistory::Keep,
                ..
            },
        ) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::write::ActionBatch;

    fn discard(id: &str, history: DeleteHistory) -> Action {
        Action::Version(VersionAction::Discard {
            version: id.parse().unwrap(),
            history,
            if_revision: None,
        })
    }

    fn denied(id: Option<&str>) -> CommitError {
        CommitError::PermissionDenied {
            id: id.map(|id| id.parse().unwrap()),
            permission: Some(Permission::EditHistory),
            index: None,
            reason: "no".to_owned(),
        }
    }

    fn index_of(error: CommitError) -> Option<usize> {
        match error {
            CommitError::PermissionDenied { index, .. } => index,
            other => panic!("{other:?}"),
        }
    }

    /// The dataset-wide refusal of `editHistory` names the first purging
    /// action; one that names a document stays as it is (unrecorded).
    #[test]
    fn a_denied_purge_names_its_action() {
        let body = CommitBody::Actions(ActionBatch::new(vec![
            discard("versions.r.a", DeleteHistory::Keep),
            discard("versions.r.b", DeleteHistory::Purge),
            discard("versions.r.c", DeleteHistory::Purge),
        ]));
        assert_eq!(index_of(locate_denied_purge(&body, denied(None))), Some(1));
        let named = denied(Some("versions.r.c"));
        assert_eq!(index_of(locate_denied_purge(&body, named)), None);
    }
}
