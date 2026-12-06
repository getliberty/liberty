//! The documents a commit plans against ([`TxnSource`]): the rows the read
//! step prefetched, and for a transaction with query selections, the
//! [`Selector`] and the rows of what it selected. For actions it is also
//! the [`ActionSource`]: the read step listed every member of their
//! families.

use std::collections::HashMap;

use liberty_core::DocumentId;
use liberty_mutate::{ActionSource, DocumentFamily, StoredDocument, Touched, TxnSource, TxnView};
use liberty_value::Object;

use crate::error::StoreError;
use crate::write::CommitBytes;
use crate::write::commit::parse_rows;
use crate::write::plan::select::{SelectFault, Selector};

/// How often one planning pass reads each prefetched document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DocumentReads {
    /// Once (mutations: `plan_transaction` keeps what it read): the
    /// document is taken, so its body has one owner and a patch edits it
    /// in place.
    Once,
    /// Twice (actions: once to expand, once to plan the expansion): the
    /// document is kept, and each read shares its body.
    Twice,
}

/// The documents of one planning pass.
pub(crate) struct CommitSource {
    /// Every document the mutations name, as stored (absent ones are not
    /// here), plus the selected ones read so far.
    docs: HashMap<DocumentId, StoredDocument>,
    /// Every member of the families an actions request read (empty for
    /// mutations): what [`ActionSource::family_members`] lists.
    members: Vec<DocumentId>,
    reads: DocumentReads,
    selections: Option<Selections>,
    /// The attempt's byte budget, after the read step's rows.
    pub(crate) budget: CommitBytes,
}

/// What a transaction with query selections needs besides its prefetch:
/// the selector (its snapshot) and the dataset's row id.
pub(crate) struct Selections {
    pub(crate) selector: Selector,
    pub(crate) dataset: i32,
}

impl CommitSource {
    pub(crate) fn new(
        docs: HashMap<DocumentId, StoredDocument>,
        members: Vec<DocumentId>,
        reads: DocumentReads,
        selections: Option<Selections>,
        budget: CommitBytes,
    ) -> Self {
        Self {
            docs,
            members,
            reads,
            selections,
            budget,
        }
    }
}

impl TxnSource for CommitSource {
    type Error = SelectFault;

    /// O(1): taken or shared as [`DocumentReads`] says. Every id a
    /// mutation or an action names was prefetched, so an id not here is
    /// absent: a generated id, or a selected document read with its
    /// selection (`select`) that no longer exists.
    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, Self::Error> {
        Ok(match self.reads {
            DocumentReads::Once => self.docs.remove(id),
            DocumentReads::Twice => self.docs.get(id).cloned(),
        })
    }

    /// Evaluates the selection, then reads the selected documents not yet
    /// read in one statement, in the selection's snapshot (so they are
    /// there, at the revision the selection judged).
    fn select(
        &mut self,
        query: &str,
        params: &Object,
        view: &TxnView<'_>,
        limit: usize,
    ) -> Result<Vec<DocumentId>, Self::Error> {
        let Some(selections) = &self.selections else {
            return Err(SelectFault::Store(StoreError::Invariant(
                "a query selection was planned without a selector",
            )));
        };
        let selected = selections.selector.select(query, params, *view, limit)?;
        let unread: Vec<String> = selected
            .iter()
            .filter(|id| view.get(id).is_none() && !self.docs.contains_key(*id))
            .map(ToString::to_string)
            .collect();
        if !unread.is_empty() {
            let read = selections
                .selector
                .source
                .stored(selections.dataset, &unread, &mut self.budget)
                .map_err(SelectFault::Store)?;
            if let Some(over) = read.too_large {
                return Err(SelectFault::TooLarge(over));
            }
            let parsed = parse_rows(read.rows).map_err(SelectFault::Store)?;
            for (id, doc) in parsed {
                if selections
                    .selector
                    .allows_doc(&id, &doc.body)
                    .map_err(SelectFault::Store)?
                {
                    self.docs.insert(id, doc);
                }
            }
        }
        let mut visible = Vec::with_capacity(selected.len());
        for id in selected {
            if is_selected_visible(&selections.selector, &self.docs, *view, &id)? {
                visible.push(id);
            }
        }
        Ok(visible)
    }
}

fn is_selected_visible(
    selector: &Selector,
    docs: &HashMap<DocumentId, StoredDocument>,
    view: TxnView<'_>,
    id: &DocumentId,
) -> Result<bool, SelectFault> {
    match view.get(id) {
        Some(Touched::Present(body)) => selector.allows_doc(id, body).map_err(SelectFault::Store),
        Some(Touched::Absent) => Ok(false),
        None => match docs.get(id) {
            Some(doc) => selector
                .allows_doc(id, &doc.body)
                .map_err(SelectFault::Store),
            None => Ok(false),
        },
    }
}

impl ActionSource for CommitSource {
    /// The read members of `families`: O(members × families), both a
    /// handful for one request.
    fn family_members(
        &mut self,
        families: &[DocumentFamily],
    ) -> Result<Vec<DocumentId>, Self::Error> {
        Ok(self
            .members
            .iter()
            .filter(|id| families.iter().any(|family| family.contains(id)))
            .cloned()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use liberty_core::Timestamp;
    use liberty_value::Value;

    use super::*;

    fn source(reads: DocumentReads) -> (CommitSource, DocumentId) {
        let id: DocumentId = "a".parse().unwrap();
        let doc = StoredDocument {
            rev: "r1".parse().unwrap(),
            updated_at: Timestamp::try_from(time::OffsetDateTime::UNIX_EPOCH).unwrap(),
            body: r#"{"_id":"a"}"#.parse::<Value>().unwrap(),
        };
        let docs = HashMap::from([(id.clone(), doc)]);
        let source = CommitSource::new(docs, Vec::new(), reads, None, CommitBytes::new(1 << 20));
        (source, id)
    }

    /// Mutations take each document, so a patch owns its body alone.
    #[test]
    fn a_document_read_once_is_taken() {
        let (mut source, id) = source(DocumentReads::Once);
        assert!(source.document(&id).unwrap().is_some());
        assert!(source.docs.is_empty(), "the source kept a second owner");
    }

    /// Actions read each document to expand and again to plan.
    #[test]
    fn a_document_read_twice_is_kept() {
        let (mut source, id) = source(DocumentReads::Twice);
        assert!(source.document(&id).unwrap().is_some());
        assert!(source.document(&id).unwrap().is_some());
    }
}
