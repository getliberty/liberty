//! The documents one transaction has touched: for each, the stored
//! original and the current value, keyed by id in the order first touched.
//!
//! One `IndexMap` (a dense entry vector plus a hash index; the layout of
//! `indexmap` and of Python's dict): O(1) expected lookup and iteration in
//! insertion order without sorting. A key borrows the id from the mutation
//! that named it (`Cow`), so touching a document copies no id; only ids
//! planning makes (query selections, generated ids) are owned. Values are
//! [`Value`]s, so keeping the original next to the current one is an O(1)
//! clone; a patch copies only the containers it changes.

use std::borrow::Cow;

use indexmap::{Equivalent, IndexMap};
use liberty_core::{DocumentId, DocumentIdRef, Rev, TransactionId};
use liberty_value::Value;

use crate::transaction::source::{StoredDocument, TxnSource};

/// Adapt the core's borrowed key to the index without allocating an owned id.
#[derive(Hash)]
struct Lookup<'a>(DocumentIdRef<'a>);

impl Equivalent<Cow<'_, DocumentId>> for Lookup<'_> {
    fn equivalent(&self, key: &Cow<'_, DocumentId>) -> bool {
        self.0 == DocumentIdRef::from(key.as_ref())
    }
}

/// What the transaction knows about one document.
#[derive(Debug)]
pub(crate) struct Slot {
    /// As stored before the transaction (`None`: it did not exist).
    pub(crate) before: Option<StoredDocument>,
    /// As it stands now (`None`: deleted, or still missing).
    pub(crate) current: Option<Value>,
    /// Whether a mutation has written it (and so it carries this
    /// transaction's revision).
    pub(crate) written: bool,
    /// The last mutation whose query selected it: a selection that names
    /// it twice applies the mutation once.
    pub(crate) selected_by: Option<usize>,
}

impl Slot {
    /// Whether the document is at revision `expected` now: the
    /// transaction's own id once written here, the stored one before. A
    /// missing document is at no revision. O(length of the revision).
    pub(crate) fn is_at(&self, expected: &Rev, txn: &TransactionId) -> bool {
        if self.current.is_none() {
            return false;
        }
        if self.written {
            return expected.as_str() == txn.as_str();
        }
        self.before.as_ref().is_some_and(|doc| doc.rev == *expected)
    }

    /// The revision the document is at now ([`Self::is_at`]'s rule), for
    /// an error: one allocation once written.
    pub(crate) fn revision(&self, txn: &TransactionId) -> Option<Rev> {
        self.current.as_ref()?;
        if self.written {
            return Some(Rev::from(txn.clone()));
        }
        self.before.as_ref().map(|doc| doc.rev.clone())
    }
}

/// A document's place in the view. Only [`View::touch`] makes one, and the
/// view never shrinks, so a position always names a slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position(usize);

/// The touched documents (see the module documentation); `'m` is the
/// lifetime of the mutations the ids are borrowed from.
#[derive(Debug, Default)]
pub(crate) struct View<'m> {
    slots: IndexMap<Cow<'m, DocumentId>, Slot>,
}

impl<'m> View<'m> {
    /// Room for `documents` touched documents without growing.
    pub(crate) fn with_capacity(documents: usize) -> Self {
        Self {
            slots: IndexMap::with_capacity(documents),
        }
    }

    /// The position of `id`, read from `source` the first time it is
    /// touched. O(1) expected plus the read; no allocation beyond the
    /// map's amortised growth.
    pub(crate) fn touch<S: TxnSource>(
        &mut self,
        id: Cow<'m, DocumentId>,
        source: &mut S,
    ) -> Result<Position, S::Error> {
        if let Some(position) = self.slots.get_index_of(id.as_ref()) {
            return Ok(Position(position));
        }
        let before = source.document(&id)?;
        let current = before.as_ref().map(|doc| doc.body.clone());
        let slot = Slot {
            before,
            current,
            written: false,
            selected_by: None,
        };
        Ok(Position(self.slots.insert_full(id, slot).0))
    }

    /// The id and slot at `position`. O(1).
    pub(crate) fn get(&self, position: Position) -> (&DocumentId, &Slot) {
        match self.slots.get_index(position.0) {
            Some((id, slot)) => (id, slot),
            None => unreachable!("positions come from this view, which only grows"),
        }
    }

    /// The slot at `position`, for editing. O(1).
    pub(crate) fn slot_mut(&mut self, position: Position) -> &mut Slot {
        &mut self.slots[position.0]
    }

    /// Every slot in the order first touched.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&DocumentId, &Slot)> {
        self.slots.iter().map(|(id, slot)| (&**id, slot))
    }

    /// Every touched document with its current value.
    pub(crate) fn current_values(&self) -> impl Iterator<Item = (&DocumentId, Option<&Value>)> {
        self.iter().map(|(id, slot)| (id, slot.current.as_ref()))
    }

    /// The slot of `id`, if the transaction touched it. O(1) expected.
    pub(crate) fn slot_of(&self, id: &DocumentId) -> Option<&Slot> {
        self.slots.get(id)
    }

    pub(crate) fn lookup(&self, id: DocumentIdRef<'_>) -> Option<(&DocumentId, &Slot)> {
        self.slots
            .get_key_value(&Lookup(id))
            .map(|(key, slot)| (key.as_ref(), slot))
    }

    /// The view with every id owned: O(touched), one id copy for each
    /// borrowed one.
    pub(crate) fn into_owned(self) -> View<'static> {
        let slots = self.slots.into_iter();
        View {
            slots: slots
                .map(|(id, slot)| (Cow::Owned(id.into_owned()), slot))
                .collect(),
        }
    }
}
