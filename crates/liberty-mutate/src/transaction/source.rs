//! The port planning reads documents through, and the read-only view of
//! the transaction so far that query selections are resolved against.

use liberty_core::{DocumentId, DocumentIdRef, Rev, Timestamp};
use liberty_value::{Object, Value};

use crate::transaction::view::{Slot, View};

/// A document as stored before the transaction.
#[derive(Debug, Clone)]
pub struct StoredDocument {
    /// `_rev`: the transaction that last wrote it.
    pub rev: Rev,
    /// When it was last written (the store's `updated_at`): the
    /// transaction writes it at least one microsecond later (write-path
    /// design H3).
    pub updated_at: Timestamp,
    /// The body.
    pub body: Value,
}

/// Where planning reads documents: implemented by the store over one
/// snapshot (and by tests in memory). Planning asks for each document at
/// most once per transaction and keeps what it got.
///
/// Both calls are synchronous. Documents named by id can be prefetched in
/// one round trip before planning. Query selections cannot: what they
/// select depends on the view, and the bodies they select are read after
/// [`Self::select`], so a store answers them from the same snapshot (more
/// statements in it). A generated id is new by construction: answer it
/// absent without a read, and let the store's insert conflict be the real
/// check.
pub trait TxnSource {
    /// Why a read or a selection failed; planning returns it unchanged in
    /// [`crate::TxnError::Source`] with the mutation's index. An
    /// implementation keeps a client error (a query that does not parse, a
    /// missing parameter) apart from an I/O failure in this type, so the
    /// API can answer 400 for the one and 500 for the other.
    type Error;

    /// The document `id` as stored before the transaction, or `None` if
    /// there is none.
    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error>;

    /// The ids of at most `limit` documents the GROQ filter `query` (with
    /// `params`) selects, in the query's order (planning keeps the first
    /// `limit`, and applies the mutation once per document even if an id
    /// comes twice). Selection sees the transaction so far
    /// (each mutation sees the result of the ones
    /// before it): a document the view has touched ([`TxnView::get`],
    /// O(1)) is judged by its current value there (a deleted one is never
    /// selected), every other document by its stored value. Re-judging the
    /// touched documents costs O(touched) per call on top of the query.
    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error>;
}

/// The documents the transaction has touched so far, read-only.
#[derive(Clone, Copy)]
pub struct TxnView<'a> {
    view: &'a View<'a>,
}

/// A document the transaction has touched, as it stands now.
#[derive(Debug, Clone, Copy)]
pub enum Touched<'a> {
    /// It exists, with this value.
    Present(&'a Value),
    /// It was deleted, or never existed: a selection skips it.
    Absent,
}

impl<'a> TxnView<'a> {
    pub(crate) fn new(view: &'a View<'a>) -> Self {
        Self { view }
    }

    /// Every document touched so far with its current value (`None`:
    /// deleted or never existed), in the order first touched. O(1) per
    /// item.
    pub fn touched(&self) -> impl Iterator<Item = (&'a DocumentId, Option<&'a Value>)> + 'a {
        self.view.current_values()
    }

    /// What the transaction so far says about `id`; `None` if it has not
    /// touched it (judge the stored document). O(1) expected.
    pub fn get(&self, id: &DocumentId) -> Option<Touched<'a>> {
        self.view.slot_of(id).map(Touched::from_slot)
    }

    /// The touched id and value for a borrowed key, in expected O(1).
    /// The returned id belongs to the view and outlives the lookup text.
    pub fn lookup(&self, id: DocumentIdRef<'_>) -> Option<(&'a DocumentId, Touched<'a>)> {
        let (key, slot) = self.view.lookup(id)?;
        Some((key, Touched::from_slot(slot)))
    }
}

impl<'a> Touched<'a> {
    fn from_slot(slot: &'a Slot) -> Self {
        slot.current.as_ref().map_or(Self::Absent, Self::Present)
    }
}
