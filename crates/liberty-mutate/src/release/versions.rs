//! Release version expansion for publish, archive and unarchive.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use liberty_core::{DocumentId, DocumentVariant, ReleaseId, Timestamp};
use liberty_value::{Array, ArrayBuilder, Object, Str, Value};

use super::error::ReleaseError;
use crate::{
    Action, ActionError, ActionErrorKind, ActionSource, ArrayKeys, Delete, DeleteHistory,
    DocumentFamily, IdGenerator, Mutation, Semantics, StoredDocument, Target, TxnContext,
    TxnSource, TxnView, expand_actions,
};

/// Plans version mutations for `release.publish` (and immediate `release.schedule`):
///
/// - Normal version: delegates to [`expand_actions`] (`Action::Publish`) so
///   reference strengthening (`_strengthenOnPublish`) and field stripping
///   (`_system`, `_rev`, `_updatedAt`, `_id` rewrite) share one implementation
///   with document publish.
/// - Version with `_system.delete == true`: deletes the published document and
///   deletes the version document.
///
/// Also returns `finalDocumentStates` (`[{"id": "versions.<r>.<pub>"}, ...]`)
/// in `versions` order. O(total nodes across `versions`).
pub(crate) fn plan_publish_versions(
    release: &ReleaseId,
    versions: &[StoredDocument],
    now: Timestamp,
) -> Result<(Vec<Mutation>, Value), ReleaseError> {
    let mut final_states = FinalStates::with_capacity(versions.len());
    let mut unpublish_mutations = Vec::new();
    let mut publish_actions = Vec::new();
    let mut version_map = HashMap::with_capacity(versions.len());

    for version in versions {
        let version_id = final_states.record(version, release)?;
        let published_id = version_id.published();

        if is_marked_for_unpublish(&version.body, &version_id)? {
            unpublish_mutations.push(delete_by_id(published_id));
            unpublish_mutations.push(delete_by_id(version_id));
        } else {
            version_map.insert(version_id.clone(), version);
            publish_actions.push(Action::Publish {
                source: version_id,
                published: published_id,
                if_source_revision: None,
                if_published_revision: None,
            });
        }
    }

    let mut mutations = Vec::with_capacity(versions.len().saturating_mul(2));
    if !publish_actions.is_empty()
        && let Some(first) = versions.first()
    {
        let mut source = ReleaseVersionSource(version_map);
        let mut ids = UnusedIds;
        let ctx = TxnContext {
            // Safe: Action::Publish with None rev preconditions never writes ctx.transaction into mutations.
            transaction: first.rev.transaction(),
            now,
            semantics: Semantics::ContentLake,
            array_keys: ArrayKeys::AsSent,
            max_selected: 0,
            ids: &mut ids,
        };
        let expansion =
            expand_actions(&publish_actions, &mut source, &ctx).map_err(map_action_error)?;
        mutations.extend_from_slice(expansion.mutations());
    }
    mutations.extend(unpublish_mutations);

    Ok((mutations, final_states.into_value()))
}

/// Plans version deletions and `finalDocumentStates` for `release.archive`.
/// O(versions.len()).
pub(crate) fn plan_archive_versions(
    release: &ReleaseId,
    versions: &[StoredDocument],
) -> Result<(Vec<Mutation>, Value), ReleaseError> {
    let mut mutations = Vec::with_capacity(versions.len());
    let mut final_states = FinalStates::with_capacity(versions.len());
    for version in versions {
        mutations.push(delete_by_id(final_states.record(version, release)?));
    }
    Ok((mutations, final_states.into_value()))
}

/// Extracts version document ids to restore via `HistoryPoint::LastRevision`
/// from an archived release document's `finalDocumentStates` array.
/// O(finalDocumentStates.len()).
pub(crate) fn extract_final_document_states(
    release: &ReleaseId,
    release_doc: &StoredDocument,
) -> Result<Vec<DocumentId>, ReleaseError> {
    let Some(object) = release_doc.body.as_object() else {
        return Err(ReleaseError::InvalidData {
            message: format!(
                "release document {} is not an object",
                release.document_id_text()
            ),
        });
    };
    let entries = match object.get("finalDocumentStates") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(ReleaseError::InvalidData {
                message: format!(
                    "release document _.releases.{release} has non-array `finalDocumentStates`"
                ),
            });
        }
    };

    let mut needed = Vec::with_capacity(entries.len());
    let mut seen = HashSet::with_capacity(entries.len());
    for entry in entries {
        let Some(id_str) = entry
            .as_object()
            .and_then(|obj| obj.get("id"))
            .and_then(Value::as_str)
        else {
            return Err(ReleaseError::InvalidData {
                message: format!(
                    "release _.releases.{release} has malformed `finalDocumentStates` entry"
                ),
            });
        };
        let doc_id = parse_version_id(id_str, release)?;
        ensure_unique_version(&mut seen, &doc_id, release)?;
        needed.push(doc_id);
    }
    Ok(needed)
}

fn ensure_unique_version(
    seen: &mut HashSet<DocumentId>,
    version_id: &DocumentId,
    release: &ReleaseId,
) -> Result<(), ReleaseError> {
    if !seen.insert(version_id.clone()) {
        return Err(ReleaseError::InvalidData {
            message: format!("duplicate version document {version_id} in release {release}"),
        });
    }
    Ok(())
}

/// Parses and validates that `body._id` is a version belonging to `release`.
fn version_doc_id(body: &Value, release: &ReleaseId) -> Result<DocumentId, ReleaseError> {
    let Some(id_str) = body.get("_id").and_then(Value::as_str) else {
        return Err(ReleaseError::InvalidData {
            message: format!("version document in release {release} is missing string `_id`"),
        });
    };
    parse_version_id(id_str, release)
}

fn parse_version_id(id_str: &str, release: &ReleaseId) -> Result<DocumentId, ReleaseError> {
    let doc_id: DocumentId = id_str.parse().map_err(|err| ReleaseError::InvalidData {
        message: format!("invalid version document id {id_str:?}: {err}"),
    })?;
    match doc_id.variant() {
        DocumentVariant::Version(rel) if rel == release => Ok(doc_id),
        _ => Err(ReleaseError::InvalidData {
            message: format!("document {doc_id} is not a version of release {release}"),
        }),
    }
}

/// Whether `body` carries `_system.delete == true`.
fn is_marked_for_unpublish(body: &Value, version_id: &DocumentId) -> Result<bool, ReleaseError> {
    match body.get("_system") {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Object(sys)) => Ok(sys.get("delete").and_then(Value::as_bool) == Some(true)),
        Some(_) => Err(ReleaseError::InvalidData {
            message: format!("version document {version_id} has non-object `_system`"),
        }),
    }
}

fn map_action_error(err: ActionError<Infallible>) -> ReleaseError {
    match err {
        ActionError::Item {
            kind: ActionErrorKind::InvalidDocument(invalid),
            ..
        } => ReleaseError::InvalidDocument(invalid),
        ActionError::Item { kind, .. } => ReleaseError::InvalidData {
            message: kind.to_string(),
        },
        ActionError::Source { error, .. } => match error {},
    }
}

/// The versions a publish or archive walks, and their `finalDocumentStates`
/// (`[{"id": "versions.<r>.<pub>"}, ...]`) in that order.
struct FinalStates {
    seen: HashSet<DocumentId>,
    states: ArrayBuilder,
}

impl FinalStates {
    fn with_capacity(versions: usize) -> Self {
        Self {
            seen: HashSet::with_capacity(versions),
            states: Array::builder(),
        }
    }

    /// The id of `version`, which must be a version of `release` not seen
    /// before; listed in `finalDocumentStates`. O(1) expected.
    fn record(
        &mut self,
        version: &StoredDocument,
        release: &ReleaseId,
    ) -> Result<DocumentId, ReleaseError> {
        let version_id = version_doc_id(&version.body, release)?;
        ensure_unique_version(&mut self.seen, &version_id, release)?;
        let mut entry = Object::builder();
        entry.insert("id", Value::from(version_id.to_string()));
        self.states.push(Value::Object(entry.build()));
        Ok(version_id)
    }

    fn into_value(self) -> Value {
        Value::Array(self.states.build())
    }
}

fn delete_by_id(id: DocumentId) -> Mutation {
    Mutation::Delete(Delete {
        target: Target::Id(id),
        if_revision_id: None,
        history: DeleteHistory::Keep,
    })
}

/// In-memory [`ActionSource`] backed by a release's loaded version documents
/// for delegating version promotion to [`expand_actions`].
struct ReleaseVersionSource<'a>(HashMap<DocumentId, &'a StoredDocument>);

impl TxnSource for ReleaseVersionSource<'_> {
    type Error = Infallible;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        Ok(self.0.get(id).map(|doc| (*doc).clone()))
    }

    fn select(
        &mut self,
        _query: &str,
        _params: &Object,
        _view: &TxnView<'_>,
        _limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        Ok(Vec::new())
    }
}

impl ActionSource for ReleaseVersionSource<'_> {
    fn family_members(
        &mut self,
        _families: &[DocumentFamily],
    ) -> Result<Vec<DocumentId>, Self::Error> {
        Ok(Vec::new())
    }
}

/// [`IdGenerator`] required by [`TxnContext`]; never invoked by `Action::Publish`.
struct UnusedIds;

impl IdGenerator for UnusedIds {
    fn document_id(&mut self) -> Str {
        Str::new("")
    }

    fn array_key(&mut self) -> Str {
        Str::new("")
    }
}
