//! Which field an action named its target by (`draftId` or `versionId`,
//! OQ-8), so that a refusal of that id names the field the client sent.

use liberty_mutate::IdField;
use liberty_store::CommitError;
use liberty_value::Value;
use liberty_wire::actions::Action as Wire;

/// The target field of each action of a request, by index.
#[derive(Debug, Default)]
pub(super) struct Spellings(pub(super) Vec<IdField>);

/// The field `wire` names its target by: `versionId` when that is the one
/// sent, else `draftId` (also for actions without a target, where it is
/// never read).
pub(super) fn target_field(wire: &Wire<Value, Value>) -> IdField {
    let version_only = match wire {
        Wire::Edit(a) => a.draft_id.is_none() && a.version_id.is_some(),
        Wire::Publish(a) => a.draft_id.is_none() && a.version_id.is_some(),
        Wire::Unpublish(a) => a.draft_id.is_none() && a.version_id.is_some(),
        Wire::Discard(a) => a.draft_id.is_none() && a.version_id.is_some(),
        _ => false,
    };
    if version_only {
        IdField::VersionId
    } else {
        IdField::DraftId
    }
}

impl Spellings {
    /// `error`, with a wrong target id of action `index` named by the
    /// field the client sent.
    pub(super) fn named(&self, mut error: CommitError) -> CommitError {
        if let CommitError::Action { index, kind } = &mut error
            && let liberty_mutate::ActionErrorKind::WrongId { field, .. } = &mut **kind
            && *field == IdField::DraftId
            && let Some(sent) = self.0.get(*index)
        {
            *field = *sent;
        }
        error
    }
}

#[cfg(test)]
mod tests {
    use liberty_mutate::{ActionErrorKind, ExpectedId};
    use serde_json::json;

    use super::*;

    fn wire(body: serde_json::Value) -> Wire<Value, Value> {
        serde_json::from_value(body).unwrap()
    }

    /// An edit sent with `versionId` is refused naming `versionId`.
    #[test]
    fn a_refused_target_names_the_field_sent() {
        let edit = |key: &str| {
            wire(
                json!({"actionType": "sanity.action.document.edit", key: "x",
                "publishedId": "a", "patch": {}}),
            )
        };
        let spellings = Spellings(vec![
            target_field(&edit("draftId")),
            target_field(&edit("versionId")),
        ]);
        let refused = |index| CommitError::Action {
            index,
            kind: Box::new(ActionErrorKind::WrongId {
                field: IdField::DraftId,
                id: "x".parse().unwrap(),
                expected: ExpectedId::DraftOf("a".parse().unwrap()),
            }),
        };
        let field = |error: CommitError| match error {
            CommitError::Action { kind, .. } => match *kind {
                ActionErrorKind::WrongId { field, .. } => field,
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        };
        assert_eq!(field(spellings.named(refused(0))), IdField::DraftId);
        assert_eq!(field(spellings.named(refused(1))), IdField::VersionId);
    }
}
