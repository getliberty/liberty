//! A sequenced transaction decoded once per node ([`DecodedTxn`]) and
//! shared (`Arc`) by every subscriber it is delivered to: the store's one
//! change model (`liberty_store::ChangedTxn`, decision
//! `2026-12-18-one-change-model`) with each document's encoded event
//! parts ([`Fragments`]) as its per-document state. The stored mutations
//! and effects pass through as text.

use liberty_store::{ChangedDoc, ChangedTxn, Corruption, LogEntry};

use crate::error::HaltReason;
use crate::event::encode::Fragments;

/// One sequenced transaction, with its listener event parts.
pub(crate) type DecodedTxn = ChangedTxn<Fragments>;

/// One document a transaction wrote, with its listener event parts.
pub(crate) type DecodedDoc = ChangedDoc<Fragments>;

/// Decodes `entry` (O(stored effects)) for listeners: a part that cannot
/// be sent as one SSE `data:` line, or a log that does not decode, halts
/// the dataset (a bug or a corrupt log; never repaired here).
pub(crate) fn decode(entry: LogEntry) -> Result<DecodedTxn, HaltReason> {
    let seq = entry.seq;
    for doc in &entry.documents {
        for (part, text) in [("mutations", &doc.mutations), ("effects", &doc.effects)] {
            if text.contains(['\n', '\r']) {
                let reason = format!("the {part} of {} contain a line break", doc.id);
                return Err(Corruption::undecodable(seq, reason));
            }
        }
    }
    DecodedTxn::decode(entry).map_err(|error| match error.into_halt() {
        Ok(corruption) => corruption,
        // Decoding reads nothing: a transient error cannot happen here.
        Err(error) => Corruption::undecodable(seq, error),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use liberty_mendoza::create_patch;
    use liberty_store::{LogDocument, LogEntry, Seq};
    use liberty_value::Value;

    use super::{DecodedTxn, decode};
    use crate::error::HaltReason;

    /// A transaction with no author creating document `a`.
    pub(crate) fn authorless_create() -> DecodedTxn {
        authorless_creates(&["a"])
    }

    pub(crate) fn authorless_creates(ids: &[&str]) -> DecodedTxn {
        decode(LogEntry {
            seq: Seq::from(1),
            txn: "t1".parse().unwrap(),
            committed_at: liberty_core::Timestamp::from_micros(0).unwrap(),
            author: None,
            documents: ids.iter().map(|id| create(id)).collect(),
        })
        .unwrap()
    }

    fn create(id: &str) -> LogDocument {
        let doc = serde_json::json!({"_id":id,"_type":"t"});
        let after = Value::try_from(&doc).unwrap();
        let apply = create_patch(&Value::Null, &after).unwrap().to_json();
        let revert = create_patch(&after, &Value::Null).unwrap().to_json();
        LogDocument {
            id: id.parse().unwrap(),
            previous_rev: None,
            mutations: serde_json::json!([{"create":doc}]).to_string().into(),
            effects: serde_json::json!({"apply":apply, "revert":revert})
                .to_string()
                .into(),
        }
    }

    #[test]
    fn a_line_break_in_a_stored_part_halts() {
        let mut doc = create("a");
        doc.mutations = "[\n]".into();
        let entry = LogEntry {
            seq: Seq::from(3),
            txn: "t1".parse().unwrap(),
            committed_at: liberty_core::Timestamp::from_micros(0).unwrap(),
            author: None,
            documents: vec![doc],
        };
        assert!(matches!(
            decode(entry),
            Err(HaltReason::Undecodable { seq: 3, .. })
        ));
    }
}
