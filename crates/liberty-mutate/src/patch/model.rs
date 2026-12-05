//! Patches as typed values.

use liberty_core::{DocumentId, Rev};
use liberty_value::{Object, Str, Value};

use crate::patch::PatchOp;

/// One document patch, as in the `patch` mutation of Sanity's HTTP API:
/// `{"id": "...", "ifRevisionID": "...", "set": {...}, "inc": {...}, ...}`
/// or `{"query": "...", "params": {...}, "set": {...}}`.
///
/// On the wire a patch is one object with at most one key per operation
/// kind; here the operations are a list. They are applied in a fixed order
/// by kind (see [`crate::PatchOpKind::rank`]) whatever their order in the list,
/// because the wire format cannot express any other order.
#[derive(Debug, Clone)]
pub struct Patch {
    /// Which documents the patch applies to. This crate patches one
    /// document at a time; resolving a query is the store's job.
    pub target: Target,
    /// Optimistic-locking revision (`ifRevisionID`). Carried, not checked:
    /// revisions are the store's business.
    pub if_revision_id: Option<Rev>,
    /// The operations.
    pub ops: Vec<PatchOp>,
}

/// The documents a patch selects.
#[derive(Debug, Clone)]
pub enum Target {
    /// One document by `_id` (`"id"` on the wire).
    Id(DocumentId),
    /// Every document a GROQ filter matches (`"query"` and `"params"`).
    Query {
        /// The GROQ query.
        query: String,
        /// Its parameters, without the `$`.
        params: Object,
    },
}

/// Entries keyed by mutator path, in the order they were written. Read
/// from the wire as `JSON.parse` reads an object: a repeated path keeps its
/// first position and takes the last value.
#[derive(Debug, Clone, Default)]
pub struct PathMap<V>(pub Vec<(Str, V)>);

/// The `insert` operation.
#[derive(Debug, Clone)]
pub struct InsertOp {
    /// Where the items go relative to `path`.
    pub position: InsertPosition,
    /// The anchor: a path ending in an index, range or filter.
    pub path: String,
    /// The items to insert.
    pub items: Vec<Value>,
}

/// The anchor relation of an insert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertPosition {
    /// Before the first anchored element.
    Before,
    /// After the last anchored element.
    After,
    /// Instead of the anchored elements.
    Replace,
}

impl InsertPosition {
    /// The wire key (`before`, `after`, `replace`).
    pub fn key(self) -> &'static str {
        match self {
            Self::Before => "before",
            Self::After => "after",
            Self::Replace => "replace",
        }
    }
}
