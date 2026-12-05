//! Planning a transaction: its mutations applied in order to a view of the
//! documents they touch, giving one write per document and one result per
//! affected document per mutation.

use liberty_core::{DocumentId, Timestamp, TransactionId};
use liberty_value::Value;

use crate::semantics::Semantics;
use crate::transaction::apply::Planner;
use crate::transaction::error::TxnError;
use crate::transaction::ids::{ArrayKeys, IdGenerator};
use crate::transaction::mutation::Mutation;
use crate::transaction::source::{StoredDocument, TxnSource};
use crate::transaction::system_fields::write_time;
use crate::transaction::view::{Position, View};

/// Everything about one transaction that is not a mutation.
pub struct TxnContext<'a> {
    /// The transaction id: every written document's new `_rev`.
    pub transaction: &'a TransactionId,
    /// The transaction's clock. A document is written at this time, or one
    /// microsecond after its stored `updated_at` if that is later
    /// ([`DocumentWrite::updated_at`]).
    pub now: Timestamp,
    /// How patches are applied.
    pub semantics: Semantics,
    /// `autoGenerateArrayKeys`.
    pub array_keys: ArrayKeys,
    /// At most this many documents per query selection (Sanity: 10,000
    /// per delete by query); more are left for a later transaction
    /// (unverified: reference-oracle case `delete-by-query-over-limit`).
    pub max_selected: usize,
    /// Where generated ids and keys come from.
    pub ids: &'a mut dyn IdGenerator,
}

/// What a mutation did to one document (`results[].operation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// The document was created.
    Create,
    /// The document was changed (or replaced).
    Update,
    /// The document was deleted, or already missing.
    Delete,
    /// Nothing: `createIfNotExists` of an existing document.
    None,
}

/// The planned transaction: the writes for the store and the results for
/// the response. It borrows document ids from the mutations (`'m`);
/// [`TxnPlan::into_owned`] makes one that outlives them (W4 plans in a
/// blocking task and commits after it returns).
#[derive(Debug)]
pub struct TxnPlan<'m> {
    view: View<'m>,
    results: Vec<Executed>,
    now: Timestamp,
}

/// One result: mutation `mutation` did `did` to the document at
/// `position`.
#[derive(Debug, Clone)]
pub(crate) struct Executed {
    pub(crate) mutation: usize,
    pub(crate) position: Position,
    pub(crate) did: ExecutedOp,
}

/// What a mutation did to one document. A create or a replace holds the
/// whole body it wrote (an O(1) clone, sharing structure with what later
/// mutations make of it), so one without its body cannot be represented.
#[derive(Debug, Clone)]
pub(crate) enum ExecutedOp {
    /// A new document (`create`, or `createOrReplace`/`createIfNotExists`
    /// of a missing one).
    Created(Value),
    /// `createOrReplace` of an existing document.
    Replaced(Value),
    /// A patch.
    Patched,
    /// A delete (also of a missing document).
    Deleted,
    /// `createIfNotExists` of an existing document.
    Kept,
}

impl ExecutedOp {
    /// Its `results[].operation`.
    fn operation(&self) -> Operation {
        match self {
            Self::Created(_) => Operation::Create,
            Self::Replaced(_) | Self::Patched => Operation::Update,
            Self::Deleted => Operation::Delete,
            Self::Kept => Operation::None,
        }
    }

    /// The whole body it wrote, if it wrote one.
    fn written(&self) -> Option<&Value> {
        match self {
            Self::Created(body) | Self::Replaced(body) => Some(body),
            Self::Patched | Self::Deleted | Self::Kept => None,
        }
    }
}

/// One document the transaction changes.
#[derive(Debug, Clone, Copy)]
pub struct DocumentWrite<'p> {
    /// Its id.
    pub id: &'p DocumentId,
    /// As stored before (`None`: the transaction creates it). The store
    /// writes only if it is still at this revision.
    pub before: Option<&'p StoredDocument>,
    /// As written (`None`: the transaction deletes it).
    pub after: Option<&'p Value>,
    /// When it is written (the store's `updated_at`, and `_updatedAt`
    /// unless a create gave one): the clock, or one microsecond after
    /// `before.updated_at` if that is later.
    pub updated_at: Timestamp,
}

/// What one mutation did to one document (`results[]`).
#[derive(Debug, Clone, Copy)]
pub struct MutationResult<'p> {
    /// The mutation (0-based, in request order). A mutation has one
    /// result per document it affected: a query mutation 0..n, every
    /// other one exactly one.
    pub mutation: usize,
    /// The document.
    pub id: &'p DocumentId,
    /// What happened to it.
    pub operation: Operation,
    /// The document as the transaction leaves it; for a delete, as it was
    /// stored before the transaction (`results[].document`). Unverified:
    /// a document touched twice (reference-oracle case
    /// `results-document-touched-twice`) and a delete after a patch in
    /// the same transaction (`results-delete-after-patch`).
    pub document: Option<&'p Value>,
    /// For a create or a `createOrReplace`: the whole document as this
    /// mutation wrote it (keys generated, system fields stamped), before
    /// later mutations of the transaction changed it; `None` for a patch,
    /// a delete or a kept `createIfNotExists`. The log records it as
    /// executed, so replaying the logged mutations gives the stored
    /// document.
    pub written: Option<&'p Value>,
}

/// Plans `mutations` as one atomic transaction: each is applied, in order,
/// to the documents as the ones before it left them. Every document is read from `source` at most once and kept with
/// its original; the store then writes each changed document once.
///
/// Cost: O(total patch work + documents touched + created and replaced
/// bodies), plus O(n · d) per written document when `array_keys` is
/// [`ArrayKeys::Generate`]. Allocations beyond the patch work and the
/// source's: per transaction, the view (two), the result list (one), the
/// clock's text (one), and `_rev` when the transaction id is longer than
/// 23 bytes (one); per document, none for one touched by id (the key
/// borrows the mutation's id); the one rebuild of an object that lacks a
/// system field (creates), and the text of a time clamped past the clock.
/// Gated by `benches/mutate/transaction_budget.rs`.
pub fn plan_transaction<'m, S: TxnSource>(
    mutations: &'m [Mutation],
    source: &mut S,
    ctx: &mut TxnContext<'_>,
) -> Result<TxnPlan<'m>, TxnError<S::Error>> {
    let now = ctx.now;
    let mut planner = Planner::new(source, ctx, mutations.len());
    for (index, mutation) in mutations.iter().enumerate() {
        planner.apply(index, mutation)?;
    }
    let (view, results) = planner.finish();
    Ok(TxnPlan { view, results, now })
}

impl TxnPlan<'_> {
    /// The documents to write, in the order first touched. A document
    /// touched several times appears once, with its final state; one
    /// created and deleted again by the transaction does not appear.
    ///
    /// Only written documents carry a precondition (`before.rev`, or
    /// absence for a create). Reads that write nothing are snapshot reads:
    /// a `createIfNotExists` that found its document (`none`), a delete of
    /// a missing id, and the documents a query did not select (phantoms).
    pub fn writes(&self) -> impl Iterator<Item = DocumentWrite<'_>> {
        self.view.iter().filter_map(|(id, slot)| {
            let changed = slot.written && (slot.before.is_some() || slot.current.is_some());
            changed.then(|| DocumentWrite {
                id,
                before: slot.before.as_ref(),
                after: slot.current.as_ref(),
                updated_at: write_time(self.now, slot.before.as_ref()),
            })
        })
    }

    /// One result per affected document per mutation, in mutation order.
    /// The documents of mutation `n` are the results whose `mutation` is
    /// `n`: with them the store logs each mutation as executed (a
    /// generated `_id` filled in, a query's selected ids) and slices the
    /// mutations per document for listeners.
    pub fn results(&self) -> impl ExactSizeIterator<Item = MutationResult<'_>> {
        self.results.iter().map(|executed| {
            let (id, slot) = self.view.get(executed.position);
            let operation = executed.did.operation();
            let document = match operation {
                Operation::Delete => slot.before.as_ref().map(|doc| &doc.body),
                Operation::Create | Operation::Update | Operation::None => slot.current.as_ref(),
            };
            MutationResult {
                mutation: executed.mutation,
                id,
                operation,
                document,
                written: executed.did.written(),
            }
        })
    }

    /// The plan with its document ids owned, so it outlives the
    /// mutations. O(touched): one id copy per id borrowed from them.
    pub fn into_owned(self) -> TxnPlan<'static> {
        TxnPlan {
            view: self.view.into_owned(),
            results: self.results,
            now: self.now,
        }
    }
}
