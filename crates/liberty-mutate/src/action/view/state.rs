//! The expansion state: what the request knows about each document, and
//! the first reads.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use liberty_core::{DocumentId, Rev, TransactionId};
use liberty_value::Value;

use crate::action::error::ActionError;
use crate::action::family::DocumentFamily;
use crate::action::model::Action;
use crate::action::view::source::{ActionSource, Outcome};
use crate::action::view::write::Emitted;
use crate::{CompiledPatch, Semantics};

/// What the request knows about one document.
pub(super) enum Entry {
    /// Exists in the snapshot (from a family listing); not read yet.
    Listed,
    /// Read from the snapshot, unchanged by the request.
    Stored { rev: Rev, body: Value },
    /// Missing, in the snapshot or since the request deleted it.
    Absent,
    /// Written by the request (its revision is the transaction id), with
    /// the patches still to be applied to `body`, in order.
    Written {
        body: Value,
        pending: Vec<PendingPatch>,
    },
}

/// A patch an edit queued on a written document.
pub(super) struct PendingPatch {
    /// The action it came from, for errors.
    pub(super) action: usize,
    pub(super) patch: Rc<CompiledPatch>,
}

/// The expansion state: the overlaid documents and the mutations so far.
pub(crate) struct View<'s, S> {
    pub(super) source: &'s mut S,
    pub(super) txn: &'s TransactionId,
    pub(super) semantics: Semantics,
    pub(super) entries: HashMap<DocumentId, Entry>,
    /// The listed families, each with the ids that existed in it at any
    /// point of the request.
    pub(super) listed: HashMap<DocumentFamily, Vec<DocumentId>>,
    pub(super) out: Vec<Emitted>,
}

impl<'s, S: ActionSource> View<'s, S> {
    /// Reads everything `actions` look at: one listing of the families
    /// a delete names, then each other id once.
    pub(crate) fn load(
        source: &'s mut S,
        txn: &'s TransactionId,
        semantics: Semantics,
        actions: &[Action],
    ) -> Outcome<Self, S> {
        let mut families = Vec::new();
        let mut reads = HashSet::new();
        for action in actions {
            match action {
                Action::Delete { published, .. } => families.push(DocumentFamily::of(published)),
                _ => action.for_each_id(|id| {
                    reads.insert(id);
                }),
            }
        }
        families.sort_unstable();
        families.dedup();
        let mut view = Self {
            source,
            txn,
            semantics,
            entries: HashMap::with_capacity(reads.len()),
            listed: HashMap::with_capacity(families.len()),
            out: Vec::with_capacity(actions.len()),
        };
        if !families.is_empty() {
            let members = view.source.family_members(&families);
            for id in members.map_err(ActionError::expanding)? {
                view.entries.insert(id.clone(), Entry::Listed);
                view.listed
                    .entry(DocumentFamily::of(&id))
                    .or_default()
                    .push(id);
            }
            for family in families {
                view.listed.entry(family).or_default();
            }
        }
        // A listed member keeps its body unread until an action needs it;
        // an id of a listed family the listing did not name is absent
        // without a read (`ensure_read`).
        for id in reads {
            if !view.entries.contains_key(id) {
                view.ensure_read(id)?;
            }
        }
        Ok(view)
    }
}
