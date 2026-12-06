//! A sequenced transaction decoded once ([`ChangedTxn`]): each document's
//! stored effects parsed into its patches and its [`ChangeKind`], with
//! room for its bodies (filled by the `materialize` step, only for the
//! documents a consumer needs) and a consumer's own per-document state
//! (`X`: the listener's encoded event parts; `()` for the webhook worker).

use std::sync::{Arc, OnceLock};

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};
use liberty_mendoza::{Op, Patch};
use liberty_value::Value;

use super::body::Bodies;
use super::error::{Corruption, LogError};
use crate::log::{LogDocument, LogEntry, Seq};

/// One sequenced transaction, decoded.
#[derive(Debug)]
pub struct ChangedTxn<X = ()> {
    /// Its position in the dataset's log.
    pub seq: Seq,
    /// Its id.
    pub txn: TransactionId,
    /// The revision every document it wrote is at (`resultRev`), built once.
    pub result_rev: Rev,
    /// When it committed.
    pub committed_at: Timestamp,
    /// The commit time as GROQ's `now()` in listener filters and webhook
    /// rules (decision `2026-12-18-one-change-model`): deterministic, so a
    /// replay decides as the first run did.
    pub now: liberty_groq::DateTime,
    /// Who committed it.
    pub author: Option<String>,
    /// The documents it wrote, in log order (by id).
    pub docs: Vec<ChangedDoc<X>>,
}

/// What a transaction did to a document. An update or a delete names the
/// revision the document had before (`previousRev`), so a change without
/// one cannot be represented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    /// It had no revision before.
    Created,
    /// It had this revision before and has one after.
    Updated(Rev),
    /// It had this revision before; its `apply` effect writes `null`.
    Deleted(Rev),
}

impl ChangeKind {
    /// The kind of a change from `previous` with `apply` effects: the one
    /// rule. A delete's `apply` is `create_patch(before, null)`, the one
    /// value op `null` (`effects_of`; test `deletes_apply_writes_null`). O(1).
    pub fn of(previous: Option<Rev>, apply: &Patch) -> Self {
        match (previous, apply.ops()) {
            (None, _) => Self::Created,
            (Some(rev), [Op::Value(Value::Null)]) => Self::Deleted(rev),
            (Some(rev), _) => Self::Updated(rev),
        }
    }

    /// The revision before the change; `None` for a create.
    pub fn previous_rev(&self) -> Option<&Rev> {
        match self {
            Self::Created => None,
            Self::Updated(rev) | Self::Deleted(rev) => Some(rev),
        }
    }
}

/// One document a transaction wrote.
#[derive(Debug)]
pub struct ChangedDoc<X = ()> {
    /// The document.
    pub id: DocumentId,
    /// The id as stored (what filters and read access test).
    pub id_text: Arc<str>,
    /// What the transaction did to it.
    pub kind: ChangeKind,
    /// The executed mutations naming it: a JSON array, stored text.
    pub mutations: Arc<str>,
    /// `{"apply":…,"revert":…}`: stored text.
    pub effects: Arc<str>,
    /// The `apply` patch, parsed.
    pub apply: Patch,
    /// The `revert` patch, parsed.
    pub revert: Patch,
    /// Set once by the materializer, before any consumer reads them.
    bodies: OnceLock<Bodies>,
    /// The consumer's own state for this document.
    pub extra: X,
}

impl<X> ChangedDoc<X> {
    /// Its bodies, once materialized.
    pub fn bodies(&self) -> Option<&Bodies> {
        self.bodies.get()
    }

    /// Sets its bodies once; `Err` hands `bodies` back when it has some
    /// already. The [`Materializer`](super::Materializer) sets them; a
    /// consumer that builds bodies itself (a test) may too.
    pub fn set_bodies(&self, bodies: Bodies) -> Result<(), Bodies> {
        self.bodies.set(bodies)
    }
}

impl<X: Default> ChangedTxn<X> {
    /// Decodes `entry`: O(stored effects). Effects that do not parse, or a
    /// write naming its own transaction as the previous revision, are a
    /// corrupt log ([`Corruption::Undecodable`]: reading again gives the
    /// same answer).
    pub fn decode(entry: LogEntry) -> Result<Self, LogError> {
        let seq = entry.seq;
        let docs = entry
            .documents
            .into_iter()
            .map(|doc| decode_doc(doc, &entry.txn))
            .collect::<Result<_, DocFault>>()
            .map_err(|fault| LogError::Corrupt(Corruption::undecodable(seq, fault)))?;
        Ok(Self {
            seq,
            result_rev: Rev::from(entry.txn.clone()),
            txn: entry.txn,
            committed_at: entry.committed_at,
            now: liberty_groq::DateTime::from(entry.committed_at),
            author: entry.author,
            docs,
        })
    }
}

/// Why one stored document change does not decode: the reason of a
/// [`Corruption::Undecodable`].
#[derive(Debug, thiserror::Error)]
enum DocFault {
    #[error("the effects of {id}: {source}")]
    Effects {
        id: Arc<str>,
        source: liberty_value::Error,
    },
    #[error("the effects of {id} have no {part}")]
    MissingPart { id: Arc<str>, part: &'static str },
    #[error("the {part} effects of {id}: {source}")]
    Patch {
        id: Arc<str>,
        part: &'static str,
        source: liberty_mendoza::Error,
    },
    #[error("{id} has previousRev equal to resultRev")]
    OwnRevision { id: Arc<str> },
}

/// One stored document change, decoded.
fn decode_doc<X: Default>(
    doc: LogDocument,
    txn: &TransactionId,
) -> Result<ChangedDoc<X>, DocFault> {
    let id_text: Arc<str> = doc.id.to_string().into();
    let id = || Arc::clone(&id_text);
    let effects = Value::from_slice(doc.effects.as_bytes())
        .map_err(|source| DocFault::Effects { id: id(), source })?;
    let patch = |part: &'static str| {
        let wire = effects
            .get(part)
            .ok_or_else(|| DocFault::MissingPart { id: id(), part })?;
        Patch::from_value(wire).map_err(|source| DocFault::Patch {
            id: id(),
            part,
            source,
        })
    };
    let (apply, revert) = (patch("apply")?, patch("revert")?);
    if doc
        .previous_rev
        .as_ref()
        .is_some_and(|rev| rev.transaction() == txn)
    {
        return Err(DocFault::OwnRevision { id: id() });
    }
    Ok(ChangedDoc {
        id: doc.id,
        kind: ChangeKind::of(doc.previous_rev, &apply),
        id_text,
        mutations: doc.mutations,
        effects: doc.effects,
        apply,
        revert,
        bodies: OnceLock::new(),
        extra: X::default(),
    })
}

#[cfg(test)]
mod tests {
    use liberty_mendoza::{Op, create_patch};
    use liberty_value::Value;

    use super::{ChangeKind, ChangedTxn};
    use crate::log::change::{Corruption, LogError};
    use crate::log::{LogDocument, LogEntry, Seq};

    #[test]
    fn deletes_apply_writes_null() {
        let before: Value = r#"{"_id":"a","_type":"t","n":[1,2]}"#.parse().unwrap();
        let apply = create_patch(&before, &Value::Null).unwrap();
        assert!(matches!(apply.ops(), [Op::Value(Value::Null)]));
        let rev = "r0".parse().unwrap();
        assert!(matches!(
            ChangeKind::of(Some(rev), &apply),
            ChangeKind::Deleted(_)
        ));
    }

    fn entry(previous: Option<&str>, effects: &str) -> LogEntry {
        LogEntry {
            seq: Seq::from(7),
            txn: "t1".parse().unwrap(),
            committed_at: liberty_core::Timestamp::from_micros(1_500).unwrap(),
            author: None,
            documents: vec![LogDocument {
                id: "a".parse().unwrap(),
                previous_rev: previous.map(|rev| rev.parse().unwrap()),
                mutations: "[]".into(),
                effects: effects.into(),
            }],
        }
    }

    #[test]
    fn a_corrupt_log_is_typed_with_its_position() {
        for (previous, effects) in [
            (None, "not json"),
            (None, r#"{"apply":[0,null]}"#),
            (Some("t1"), r#"{"apply":[0,null],"revert":[0,null]}"#),
        ] {
            let Err(LogError::Corrupt(Corruption::Undecodable { seq, .. })) =
                ChangedTxn::<()>::decode(entry(previous, effects))
            else {
                panic!("{effects} decoded");
            };
            assert_eq!(seq, 7);
        }
    }

    #[test]
    fn now_is_the_commit_time() {
        let txn =
            ChangedTxn::<()>::decode(entry(None, r#"{"apply":[0,{}],"revert":[0,null]}"#)).unwrap();
        assert_eq!(txn.now.to_string(), "1970-01-01T00:00:00.001Z");
        assert_eq!(txn.docs[0].kind, ChangeKind::Created);
    }
}
