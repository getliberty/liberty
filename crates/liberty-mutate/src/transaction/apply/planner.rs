//! Applying one mutation to the view.
//!
//! Cost per document a mutation touches, besides the source's read (once
//! per document per transaction) and the patch itself: O(1) expected for
//! the view lookup, O(|rev|) for an `ifRevisionID` check, O(k) to stamp
//! the system fields of a k-key object (O(1) once it is indexed, above 32
//! keys), O(1) for the body clone of a create or replace. Nothing here
//! copies a document body: originals and results share it.

use std::borrow::Cow;

use liberty_core::{DocumentId, Rev};
use liberty_value::Value;

use crate::patch::{CompiledPatch, apply};
use crate::transaction::document::{Document, NewDocument, NewId, Times, check_type};
use crate::transaction::error::{MutationError, MutationErrorKind, RevisionMismatch, TxnError};
use crate::transaction::ids::{ArrayKeys, add_missing_keys, generated_id};
use crate::transaction::mutation::Mutation;
use crate::transaction::plan::{Executed, ExecutedOp, TxnContext};
use crate::transaction::source::TxnSource;
use crate::transaction::system_fields::{Origin, Stamp};
use crate::transaction::view::{Position, View};

/// The state of planning one transaction whose mutations live for `'m`.
pub(crate) struct Planner<'a, 'c, 'm, S: TxnSource> {
    pub(super) source: &'a mut S,
    pub(super) ctx: &'a mut TxnContext<'c>,
    stamp: Stamp,
    pub(super) view: View<'m>,
    results: Vec<Executed>,
}

type Outcome<E> = Result<(), TxnError<E>>;

/// How [`Planner::write`] came by the body it sets.
#[derive(Clone, Copy)]
enum Wrote {
    /// A new document.
    Create,
    /// `createOrReplace` of an existing one.
    Replace,
    /// A patch of an existing one.
    Patch,
}

impl<'a, 'c, 'm, S: TxnSource> Planner<'a, 'c, 'm, S> {
    /// A planner for `mutations` mutations: the view and the result list
    /// are sized for one document each (three allocations), the clock's
    /// text formatted once (one).
    pub(crate) fn new(source: &'a mut S, ctx: &'a mut TxnContext<'c>, mutations: usize) -> Self {
        let stamp = Stamp::new(ctx.transaction, ctx.now);
        Self {
            source,
            ctx,
            stamp,
            view: View::with_capacity(mutations),
            results: Vec::with_capacity(mutations),
        }
    }

    /// The view and the results.
    pub(crate) fn finish(self) -> (View<'m>, Vec<Executed>) {
        (self.view, self.results)
    }

    /// Applies mutation `index`. O(its patch work + documents it touches).
    pub(crate) fn apply(&mut self, index: usize, mutation: &'m Mutation) -> Outcome<S::Error> {
        match mutation {
            Mutation::Create(doc) => self.create(index, doc),
            Mutation::CreateOrReplace(doc) => self.create_or_replace(index, doc),
            Mutation::CreateIfNotExists(doc) => self.create_if_not_exists(index, doc),
            Mutation::Delete(delete) => {
                for position in self.select(index, &delete.target)? {
                    self.check_revision(index, position, delete.if_revision_id.as_ref())?;
                    let slot = self.view.slot_mut(position);
                    slot.current = None;
                    slot.written = true;
                    self.done(index, position, ExecutedOp::Deleted);
                }
                Ok(())
            }
            Mutation::Patch(patch) => {
                for position in self.select(index, patch.target())? {
                    self.patch(index, position, patch)?;
                }
                Ok(())
            }
        }
    }

    /// `create`: fails if the id exists. A generated id costs one
    /// allocation (its text).
    fn create(&mut self, index: usize, doc: &'m NewDocument) -> Outcome<S::Error> {
        let id = match doc.id() {
            NewId::Given(id) => Cow::Borrowed(id),
            NewId::Prefix(prefix) => Cow::Owned(self.generated_id(index, prefix)?),
            NewId::Generated => Cow::Owned(self.generated_id(index, "")?),
        };
        let position = self.touch(index, id)?;
        if self.current(position).is_some() {
            return Err(self.error(index, position, MutationErrorKind::AlreadyExists));
        }
        self.write_new(index, position, doc.body(), doc.times())
    }

    fn create_or_replace(&mut self, index: usize, doc: &'m Document) -> Outcome<S::Error> {
        let position = self.touch(index, Cow::Borrowed(doc.id()))?;
        let Some(current) = self.current(position) else {
            return self.write_new(index, position, doc.body(), doc.times());
        };
        // A changed `_type` is a delete plus a create: a new `_createdAt`.
        let new_type = doc.body().get("_type").and_then(Value::as_str);
        if current.get("_type").and_then(Value::as_str) != new_type {
            let body = doc.body().clone();
            let origin = Origin::Created(doc.times());
            return self.write(index, position, body, origin, Wrote::Replace);
        }
        let created_at = current.get("_createdAt").cloned();
        let origin = Origin::Updated {
            created_at: created_at.as_ref(),
        };
        let body = doc.body().clone();
        self.write(index, position, body, origin, Wrote::Replace)
    }

    fn create_if_not_exists(&mut self, index: usize, doc: &'m Document) -> Outcome<S::Error> {
        let position = self.touch(index, Cow::Borrowed(doc.id()))?;
        if self.current(position).is_some() {
            self.done(index, position, ExecutedOp::Kept);
            return Ok(());
        }
        self.write_new(index, position, doc.body(), doc.times())
    }

    /// `patch` of one selected document: the current value is moved into
    /// [`apply`] (owned alone after the first write, so edited in place;
    /// shared with the original before it, so path-copied). O(patch work).
    /// The result must still have a `_type`, like every document written.
    fn patch(
        &mut self,
        index: usize,
        position: Position,
        patch: &CompiledPatch,
    ) -> Outcome<S::Error> {
        if self.current(position).is_none() {
            return Err(self.error(index, position, MutationErrorKind::NotFound));
        }
        self.check_revision(index, position, patch.if_revision_id())?;
        let Some(doc) = self.view.slot_mut(position).current.take() else {
            unreachable!("checked present above");
        };
        let created_at = doc.get("_createdAt").cloned();
        let patched = apply(doc, patch, self.ctx.semantics)
            .map_err(|e| self.error(index, position, MutationErrorKind::Patch(e)))?;
        if let Err(invalid) = check_type(&patched) {
            return Err(self.error(index, position, invalid.into()));
        }
        let origin = Origin::Updated {
            created_at: created_at.as_ref(),
        };
        self.write(index, position, patched, origin, Wrote::Patch)
    }

    /// [`Self::write`] of a new document (`body` cloned: O(1)).
    fn write_new(
        &mut self,
        index: usize,
        position: Position,
        body: &Value,
        times: Times,
    ) -> Outcome<S::Error> {
        let body = body.clone();
        self.write(index, position, body, Origin::Created(times), Wrote::Create)
    }

    /// Sets `body` as the document at `position`: keys generated if asked,
    /// system fields stamped as `origin` says; a create or a replace keeps
    /// the body as written for the log (an O(1) clone).
    fn write(
        &mut self,
        index: usize,
        position: Position,
        mut body: Value,
        origin: Origin<'_>,
        wrote: Wrote,
    ) -> Outcome<S::Error> {
        if self.ctx.array_keys == ArrayKeys::Generate {
            add_missing_keys(&mut body, self.ctx.ids);
        }
        let (id, slot) = self.view.get(position);
        if let Err(invalid) = self
            .stamp
            .apply(&mut body, id, origin, slot.before.as_ref())
        {
            return Err(self.error(index, position, invalid.into()));
        }
        let did = match wrote {
            Wrote::Create => ExecutedOp::Created(body.clone()),
            Wrote::Replace => ExecutedOp::Replaced(body.clone()),
            Wrote::Patch => ExecutedOp::Patched,
        };
        let slot = self.view.slot_mut(position);
        slot.current = Some(body);
        slot.written = true;
        self.results.push(Executed {
            mutation: index,
            position,
            did,
        });
        Ok(())
    }

    /// Records that mutation `index` did `did` (a delete, or a document
    /// kept: no body written) to `position`.
    fn done(&mut self, mutation: usize, position: Position, did: ExecutedOp) {
        self.results.push(Executed {
            mutation,
            position,
            did,
        });
    }

    /// Fails mutation `index` unless the document is at `expected` (when
    /// given). A missing document is at no revision.
    fn check_revision(
        &self,
        index: usize,
        position: Position,
        expected: Option<&Rev>,
    ) -> Outcome<S::Error> {
        let Some(expected) = expected else {
            return Ok(());
        };
        let slot = self.view.get(position).1;
        if slot.is_at(expected, self.ctx.transaction) {
            return Ok(());
        }
        let mismatch = RevisionMismatch {
            current: slot.revision(self.ctx.transaction),
            expected: expected.clone(),
        };
        Err(self.error(index, position, mismatch.into()))
    }

    fn current(&self, position: Position) -> Option<&Value> {
        self.view.get(position).1.current.as_ref()
    }

    fn generated_id(
        &mut self,
        index: usize,
        prefix: &str,
    ) -> Result<DocumentId, TxnError<S::Error>> {
        generated_id(self.ctx.ids, prefix).map_err(|invalid| fail(index, None, invalid.into()))
    }

    fn error(
        &self,
        index: usize,
        position: Position,
        kind: MutationErrorKind,
    ) -> TxnError<S::Error> {
        let id = self.view.get(position).0.clone();
        fail(index, Some(id), kind)
    }
}

/// Mutation `index` fails with `kind` (on document `id`, where there is
/// one).
fn fail<E>(index: usize, id: Option<DocumentId>, kind: MutationErrorKind) -> TxnError<E> {
    TxnError::Mutation(Box::new(MutationError { index, id, kind }))
}
