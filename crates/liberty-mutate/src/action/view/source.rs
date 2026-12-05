//! The read port of actions: the transaction engine's [`TxnSource`] plus
//! family listings.

use liberty_core::DocumentId;

use crate::action::error::ActionError;
use crate::action::family::DocumentFamily;
use crate::action::view::state::Entry;
use crate::{StoredDocument, TxnSource};

/// What a view operation returns: `T`, or why the actions fail, with the
/// source's own error type.
pub(crate) type Outcome<T, S> = Result<T, ActionError<<S as TxnSource>::Error>>;

/// The read port actions need beyond [`TxnSource`]: which documents of a
/// family exist, because a delete must name every draft and version.
///
/// The store answers both from one snapshot. The families of a request
/// are known before expansion ([`crate::action_families`]), so it can read
/// every member of them in one round trip and serve
/// [`TxnSource::document`] and this call from memory.
///
/// # Lock contract (human review)
///
/// The store must exclude concurrent changes to the families named by
/// [`crate::action_families`] from the membership re-check through commit.
/// A changed family requires a new plan. In particular, a delete relies on
/// the absence of an unlisted draft or version, which no individual write
/// precondition captures. See `liberty-store/src/locks.rs` for the lock
/// protocol and its import exception.
pub trait ActionSource: TxnSource {
    /// The ids of every existing document in `families`: the published
    /// document, the draft and every version whose
    /// [`DocumentId::base`] is a family's base, in any order. Match by the
    /// parsed base, not by text prefix: a base id may contain dots.
    fn family_members(
        &mut self,
        families: &[DocumentFamily],
    ) -> Result<Vec<DocumentId>, Self::Error>;
}

/// Reads `id` from the snapshot.
pub(super) fn read<S: TxnSource>(source: &mut S, id: &DocumentId) -> Outcome<Entry, S> {
    Ok(match source.document(id).map_err(ActionError::expanding)? {
        Some(StoredDocument { rev, body, .. }) => Entry::Stored { rev, body },
        None => Entry::Absent,
    })
}
