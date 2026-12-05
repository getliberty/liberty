//! Reading through the view: existence, revisions and current bodies.
//!
//! Each query first makes sure the view holds what it asks about
//! (`ensure_*`, which copies an id only when it inserts it), then looks it
//! up; an id or family the view does not hold is one nothing is known to
//! exist for.

use liberty_core::{DocumentId, Rev};
use liberty_value::Value;

use crate::action::error::{ActionError, ActionErrorKind, at};
use crate::action::view::source::{ActionSource, Outcome, read};
use crate::action::view::state::{Entry, View};
use crate::apply;
use crate::transaction::RevisionMismatch;
use crate::transaction::check_type;

impl<S: ActionSource> View<'_, S> {
    /// Reads `id` from the snapshot unless the view knows it with its
    /// body. A document of a listed family that the listing did not name
    /// is known to be missing.
    pub(super) fn ensure_read(&mut self, id: &DocumentId) -> Outcome<(), S> {
        let entry = match self.entries.get(id) {
            Some(Entry::Listed) => read(&mut *self.source, id)?,
            Some(_) => return Ok(()),
            None if self.listed.contains_key(id.base()) => Entry::Absent,
            None => read(&mut *self.source, id)?,
        };
        self.set(id, entry);
        Ok(())
    }

    /// Records `entry` for `id`, copying the id only if it is new.
    pub(super) fn set(&mut self, id: &DocumentId, entry: Entry) {
        match self.entries.get_mut(id) {
            Some(slot) => *slot = entry,
            None => {
                self.entries.insert(id.clone(), entry);
            }
        }
    }

    /// Whether `id` exists now. A listed document's body is not read.
    pub(crate) fn exists(&mut self, id: &DocumentId) -> Outcome<bool, S> {
        if !self.entries.contains_key(id) {
            self.ensure_read(id)?;
        }
        Ok(self
            .entries
            .get(id)
            .is_some_and(|entry| !matches!(entry, Entry::Absent)))
    }

    /// Fails action `index` unless `id` is at revision `expected` now;
    /// `None` expects nothing. A missing document matches no revision.
    /// Allocates only for the error.
    pub(crate) fn check_revision(
        &mut self,
        index: usize,
        id: &DocumentId,
        expected: Option<&Rev>,
    ) -> Outcome<(), S> {
        let Some(expected) = expected else {
            return Ok(());
        };
        self.ensure_read(id)?;
        let entry = self.entries.get(id);
        let matches = match entry {
            Some(Entry::Stored { rev, .. }) => rev == expected,
            Some(Entry::Written { .. }) => expected.as_str() == self.txn.as_str(),
            Some(Entry::Listed | Entry::Absent) | None => false,
        };
        if matches {
            return Ok(());
        }
        let current = self.revision(id)?;
        Err(at(index)(ActionErrorKind::RevisionMismatch {
            id: id.clone(),
            mismatch: RevisionMismatch {
                current,
                expected: expected.clone(),
            },
        }))
    }

    /// The revision `id` is at now: the stored one, or the transaction's
    /// once the request wrote it; `None` when it does not exist.
    pub(crate) fn revision(&mut self, id: &DocumentId) -> Outcome<Option<Rev>, S> {
        self.ensure_read(id)?;
        Ok(match self.entries.get(id) {
            Some(Entry::Stored { rev, .. }) => Some(rev.clone()),
            Some(Entry::Written { .. }) => Some(Rev::from(self.txn.clone())),
            Some(Entry::Listed | Entry::Absent) | None => None,
        })
    }

    /// The current body of `id` (an O(1) clone) with every queued patch
    /// applied; `None` if it does not exist.
    pub(crate) fn body(&mut self, id: &DocumentId) -> Outcome<Option<Value>, S> {
        self.ensure_read(id)?;
        let semantics = self.semantics;
        match self.entries.get_mut(id) {
            Some(Entry::Stored { body, .. }) => Ok(Some(body.clone())),
            Some(Entry::Written { body, pending }) => {
                // The engine's rules for a patched body, charged to the edit
                // that queued the patch, as the engine would charge them.
                for queued in pending.drain(..) {
                    let at = at::<<S as crate::TxnSource>::Error>(queued.action);
                    let patched = apply(std::mem::take(body), &queued.patch, semantics);
                    *body = patched.map_err(|error| at(ActionErrorKind::Patch(error)))?;
                    check_type(body).map_err(|invalid| at(invalid.into()))?;
                }
                Ok(Some(body.clone()))
            }
            Some(Entry::Listed | Entry::Absent) | None => Ok(None),
        }
    }

    /// [`Self::body`], or [`ActionErrorKind::NotFound`] for action `index`.
    pub(crate) fn require(&mut self, index: usize, id: &DocumentId) -> Outcome<Value, S> {
        self.body(id)?.ok_or_else(|| ActionError::Item {
            index,
            kind: ActionErrorKind::NotFound { id: id.clone() },
        })
    }

    /// A document of `published`'s family that exists now and is neither
    /// `published` nor one of `included`. O(family size × included). The
    /// family was listed by [`View::load`], which lists the family of every
    /// delete before the first action runs.
    pub(crate) fn unlisted_member(
        &self,
        published: &DocumentId,
        included: &[DocumentId],
    ) -> Option<DocumentId> {
        let Some(members) = self.listed.get(published.base()) else {
            unreachable!("load lists the family of every delete");
        };
        let exists = |id: &DocumentId| {
            self.entries
                .get(id)
                .is_some_and(|entry| !matches!(entry, Entry::Absent))
        };
        members
            .iter()
            .find(|id| *id != published && !included.contains(id) && exists(id))
            .cloned()
    }
}
