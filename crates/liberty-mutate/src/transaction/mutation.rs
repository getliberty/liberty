//! The mutations of one transaction, as typed values: each is checked when
//! it is built (at the wire edge), so planning never re-validates shape.

use liberty_core::Rev;

use crate::patch::{CompiledPatch, Target};
use crate::transaction::document::{Document, NewDocument};

/// One mutation of `/data/mutate`. A transaction
/// is a list of them, applied in order, each seeing the result of the ones
/// before it.
#[derive(Debug, Clone)]
pub enum Mutation {
    /// `create`: fails if the id exists.
    Create(NewDocument),
    /// `createOrReplace`: replaces the whole document. A changed `_type`
    /// is a delete plus a create (the document gets a new `_createdAt`).
    CreateOrReplace(Document),
    /// `createIfNotExists`: nothing happens if the id exists.
    CreateIfNotExists(Document),
    /// `delete`, by id or by query. Deleting a missing id succeeds.
    Delete(Delete),
    /// `patch`, by id or by query; its selection is the patch's
    /// [`CompiledPatch::target`]. Patching a missing id fails.
    Patch(CompiledPatch),
}

/// The `delete` mutation.
#[derive(Debug, Clone)]
pub struct Delete {
    /// The documents to delete: one id, or every document a query selects.
    pub target: Target,
    /// `ifRevisionID`: the transaction fails unless each selected document
    /// is at this revision.
    pub if_revision_id: Option<Rev>,
    /// What happens to the document's history.
    pub history: DeleteHistory,
}

/// `purge` of a delete: whether the document's history goes too. Carried
/// for the store (permission `editHistory` is the API's check); planning
/// treats both alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DeleteHistory {
    /// Keep the history (the default).
    #[default]
    Keep,
    /// Remove the history as well (`"purge": true`).
    Purge,
}
