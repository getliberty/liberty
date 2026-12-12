//! The one home of the hosted texts for an id an action names wrongly
//! (oracle `document-actions`, `version-discard`, `version-create-existing`),
//! worded by the wire field that named it ([`IdField`]).

use liberty_core::{DocumentId, DocumentVariant};
use liberty_mutate::{ExpectedId, IdField};

/// What action `field` refused about `id`, after "action index N: ". A
/// draft or version id (`expected`: [`ExpectedId::DraftOrVersionOf`]) is
/// either missing its prefix or another document's, as the hosted API
/// words them; a published id where a draft is due (`replaceDraft`) is the
/// missing prefix. The other expectations have no recorded hosted text:
/// `None`, and the caller keeps Liberty's own.
pub(super) fn wrong_id_text(
    field: IdField,
    id: &DocumentId,
    expected: &ExpectedId,
) -> Option<String> {
    let name = field.wire_name();
    match (expected, id.variant()) {
        (ExpectedId::DraftOrVersionOf(_) | ExpectedId::DraftOf(_), DocumentVariant::Published) => {
            Some(format!(
                "\"{name}\" must be prefixed with either \"drafts.\" or \"versions.{{bundleId}}\""
            ))
        }
        (ExpectedId::DraftOrVersionOf(_), DocumentVariant::Draft | DocumentVariant::Version(_)) => {
            Some(format!(
                "\"{name}\" must be of the form \"drafts.{{publishedId}}\" or \"versions.{{bundleId}}.{{publishedId}}\""
            ))
        }
        (
            ExpectedId::Published | ExpectedId::DraftOf(_) | ExpectedId::VersionOf(_),
            DocumentVariant::Published | DocumentVariant::Draft | DocumentVariant::Version(_),
        ) => None,
    }
}
