//! The live state of a document family immediately after a log position
//! (`FamilyState`), stepped backward by [`super::derive::EventDeriver`].

use std::collections::{BTreeMap, HashSet};

use liberty_core::{DocumentId, DocumentIdError, ReleaseId, Rev};

use super::family::{FamilyCheckpoint, FamilyWrite};
use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::history::{HistoryPoint, documents_at};
use crate::log::invalid;
use crate::pool::TrackedPool;

/// The live state of a document family immediately after a log position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FamilyState {
    /// Whether the published document exists.
    pub(crate) published_alive: bool,
    /// Live drafts and release versions with their current `_rev`, in canonical
    /// `DocumentId` byte order (matching SQL `COLLATE "C"`).
    pub(crate) alive: BTreeMap<String, (DocumentId, Rev)>,
}

impl FamilyState {
    /// Marks `id` alive at `rev` in this state.
    pub(crate) fn set_alive(&mut self, published: &DocumentId, id: &DocumentId, rev: Rev) {
        if id == published {
            self.published_alive = true;
        } else {
            self.alive.insert(id.to_string(), (id.clone(), rev));
        }
    }

    /// Steps this state backward across one transaction `txn` (from the state
    /// after `txn` to the state immediately before `txn`). O(|txn| · log k).
    pub(crate) fn step_back(&mut self, published: &DocumentId, txn: &[FamilyWrite]) {
        for write in txn {
            if write.id == *published {
                self.published_alive = write.change.previous().is_some();
            } else {
                let key = write.id.to_string();
                match write.change.previous() {
                    Some(prev) => {
                        self.alive.insert(key, (write.id.clone(), prev.clone()));
                    }
                    None => {
                        self.alive.remove(&key);
                    }
                }
            }
        }
    }

    /// Computes the final state after applying `writes` (oldest first).
    #[cfg(test)]
    pub(crate) fn after_all(published: &DocumentId, writes: &[FamilyWrite]) -> Self {
        let mut state = Self::default();
        for write in writes {
            let exists = !matches!(write.change, super::family::Change::Deleted { .. });
            if write.id == *published {
                state.published_alive = exists;
            } else if exists {
                state.alive.insert(
                    write.id.to_string(),
                    (write.id.clone(), Rev::from(write.txn.clone())),
                );
            } else {
                state.alive.remove(&write.id.to_string());
            }
        }
        state
    }
}

/// Resolved read visibility for one document-events page.
#[derive(Clone, Copy)]
pub(crate) struct EventVisibility<'a> {
    pub(crate) access: &'a ReadAccess,
    pub(crate) allowed: Option<&'a HashSet<String>>,
}

impl EventVisibility<'_> {
    pub(crate) fn allows_id(self, id: &str) -> bool {
        match self.allowed {
            Some(allowed) => allowed.contains(id),
            None => self.access.allows(id),
        }
    }
}

/// Checks family member visibility once for a body-dependent read grant
/// (`None` when `access` is ID-only).
pub(crate) async fn resolve_allowed_members(
    pool: &TrackedPool,
    ds: i32,
    access: &ReadAccess,
    requested: &DocumentId,
    checkpoint: &FamilyCheckpoint,
) -> Result<Option<HashSet<String>>, StoreError> {
    if !access.needs_body() {
        return Ok(None);
    }
    let ids = candidate_member_ids(requested, &checkpoint.releases)?;
    let docs =
        documents_at::documents_at(pool, ds, access.clone(), &ids, &HistoryPoint::LastRevision)
            .await?;
    let mut allowed = HashSet::with_capacity(docs.len());
    for doc in docs {
        if let Some(id) = doc
            .as_object()
            .and_then(|o| o.get("_id"))
            .and_then(liberty_value::Value::as_str)
        {
            allowed.insert(id.to_owned());
        }
    }
    Ok(Some(allowed))
}

/// Builds the candidate family member IDs for `requested` (`requested`,
/// `drafts.{base}`, and `versions.{release}.{base}`), skipping any derived ID
/// whose length exceeds the 128-char [`DocumentId`] limit (which cannot exist
/// in storage).
fn candidate_member_ids(
    requested: &DocumentId,
    releases: &[ReleaseId],
) -> Result<Vec<DocumentId>, StoreError> {
    let mut ids = vec![requested.clone()];
    push_derived_id(&mut ids, requested, requested.try_draft())?;
    for release in releases {
        push_derived_id(&mut ids, requested, requested.try_version(release.clone()))?;
    }
    Ok(ids)
}

fn push_derived_id(
    ids: &mut Vec<DocumentId>,
    requested: &DocumentId,
    candidate: Result<DocumentId, DocumentIdError>,
) -> Result<(), StoreError> {
    match candidate {
        Ok(id) if id != *requested => ids.push(id),
        Ok(_) | Err(DocumentIdError::TooLong) => {}
        Err(error) => return Err(invalid("documents.id", requested.to_string(), error)),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::candidate_member_ids;
    use liberty_core::{DocumentId, ReleaseId};

    #[test]
    fn long_published_id_skips_overlong_draft_and_version_candidates() {
        let long_id: DocumentId = "a".repeat(125).parse().unwrap();
        let release: ReleaseId = "r1".parse().unwrap();
        let ids = candidate_member_ids(&long_id, &[release]).unwrap();
        assert_eq!(ids, vec![long_id]);
    }
}
