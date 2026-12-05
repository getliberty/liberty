//! Writing through the view: each write records the mutation the
//! transaction engine will execute and updates what later actions of the
//! request see. Bodies move in as O(1) clones; a patch is compiled once,
//! shared between the output and the document's queue, and never cloned.

use std::rc::Rc;

use liberty_core::DocumentId;
use liberty_value::Value;

use crate::action::error::{ActionErrorKind, at};
use crate::action::view::source::{ActionSource, Outcome};
use crate::action::view::state::{Entry, PendingPatch, View};
use crate::{
    CompiledPatch, Delete, DeleteHistory, Document, Mutation, NewDocument, Patch, PatchOp, Target,
};

/// One output mutation. A patch stays shared with the queue of its
/// document until the expansion ends.
pub(super) enum Emitted {
    Mutation(Mutation),
    Patch(Rc<CompiledPatch>),
}

impl<S: ActionSource> View<'_, S> {
    /// Creates `id` with `body` (whose `_id` is `id`) for action `index`;
    /// the engine fails if it exists. `body` is derived from stored
    /// documents and checked as one
    /// ([`NewDocument::new`]: `_type` and one read-only depth walk).
    pub(crate) fn create(&mut self, index: usize, id: &DocumentId, body: Value) -> Outcome<(), S> {
        let document = NewDocument::new(body.clone()).map_err(|e| at(index)(e.into()))?;
        self.written(id, body);
        self.out.push(Emitted::Mutation(Mutation::Create(document)));
        Ok(())
    }

    /// Creates `document`, checked already (a client's, at the wire edge);
    /// the engine fails if it exists.
    pub(crate) fn create_document(&mut self, document: Document) {
        self.written(document.id(), document.body().clone());
        self.out
            .push(Emitted::Mutation(Mutation::Create(document.into())));
    }

    /// Creates or wholly replaces the document `body` (by its `_id`)
    /// for action `index`. Checks `body` as [`Self::create`] does.
    pub(crate) fn replace(&mut self, index: usize, body: Value) -> Outcome<(), S> {
        let document = Document::new(body).map_err(|e| at(index)(e.into()))?;
        self.replace_with(document);
        Ok(())
    }

    /// Creates or wholly replaces `document`, checked already.
    pub(crate) fn replace_with(&mut self, document: Document) {
        self.written(document.id(), document.body().clone());
        self.out
            .push(Emitted::Mutation(Mutation::CreateOrReplace(document)));
    }

    /// Deletes `id`.
    pub(crate) fn delete(&mut self, id: &DocumentId, history: DeleteHistory) {
        self.set(id, Entry::Absent);
        self.out.push(Emitted::Mutation(Mutation::Delete(Delete {
            target: Target::Id(id.clone()),
            if_revision_id: None,
            history,
        })));
    }

    /// Patches `id`, which must exist, with `ops` for action `index`.
    /// Compiles the patch; the engine applies it.
    pub(crate) fn patch(
        &mut self,
        index: usize,
        id: &DocumentId,
        ops: &[PatchOp],
    ) -> Outcome<(), S> {
        let item = at::<<S as crate::TxnSource>::Error>(index);
        let patch = Patch {
            target: Target::Id(id.clone()),
            if_revision_id: None,
            ops: ops.to_vec(),
        };
        let patch = Rc::new(patch.into_compiled().map_err(|e| item(e.into()))?);
        let queued = PendingPatch {
            action: index,
            patch: Rc::clone(&patch),
        };
        self.ensure_read(id)?;
        let not_found = || item(ActionErrorKind::NotFound { id: id.clone() });
        let entry = self.entries.get_mut(id).ok_or_else(not_found)?;
        match std::mem::replace(entry, Entry::Absent) {
            Entry::Stored { body, .. } => {
                *entry = Entry::Written {
                    body,
                    pending: vec![queued],
                };
            }
            Entry::Written { body, mut pending } => {
                pending.push(queued);
                *entry = Entry::Written { body, pending };
            }
            Entry::Listed | Entry::Absent => return Err(not_found()),
        }
        self.out.push(Emitted::Patch(patch));
        Ok(())
    }

    /// How many mutations the actions so far produced.
    pub(crate) fn emitted(&self) -> usize {
        self.out.len()
    }

    /// The mutations, in order.
    pub(crate) fn finish(self) -> Vec<Mutation> {
        let View { out, entries, .. } = self;
        // The queues hold the other reference to each patch: dropping them
        // first lets every patch move out without a copy.
        drop(entries);
        out.into_iter()
            .map(|emitted| match emitted {
                Emitted::Mutation(mutation) => mutation,
                Emitted::Patch(patch) => Mutation::Patch(Rc::unwrap_or_clone(patch)),
            })
            .collect()
    }

    /// Records `id` as written with `body`, and as a member of its family
    /// if that family was listed.
    fn written(&mut self, id: &DocumentId, body: Value) {
        self.set(
            id,
            Entry::Written {
                body,
                pending: Vec::new(),
            },
        );
        if let Some(members) = self.listed.get_mut(id.base())
            && !members.contains(id)
        {
            members.push(id.clone());
        }
    }
}
