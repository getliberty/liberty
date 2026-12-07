//! Pure transaction squashing beyond retention (`createSquashed`).
//!
//! Replays a prefix of sequenced [`HistoryTransaction`]s oldest-first, applying
//! each document's mendoza `apply` effect strictly through
//! [`crate::log::apply_effect`] (decision `2026-12-06-effects-diffed-over-bodies-without-rev`),
//! and produces one [`SquashedDocument`] per surviving document (exact key order
//! and number text preserved). Documents deleted by the end of the window are
//! omitted; a delete followed by a re-create begins a fresh incarnation.
//!
//! Complexity: `O(sum of effect work + D log D)` time and `O(sum of surviving
//! document bytes)` space for `D` distinct touched documents.

use std::collections::{BTreeMap, HashMap};

use liberty_core::{DocumentId, Rev, SYSTEM_IDENTITY, Timestamp, TransactionId};
use liberty_mendoza::Patch;
use liberty_value::{Object, Str, Value};

use super::HistoryTransaction;
use crate::error::StoreError;
use crate::log::{Seq, apply_effect, effects_of, invalid};

/// One surviving document squashed from older transactions beyond a dataset's
/// retention cutoff (`createSquashed`).
#[derive(Debug, Clone)]
pub struct SquashedDocument {
    /// The document id.
    pub id: DocumentId,
    /// Every user id that contributed to this incarnation before squashing, in
    /// order of first contribution.
    pub authors: Vec<String>,
    /// The user id that created this incarnation of the document.
    pub created_by: String,
    /// When this incarnation of the document was created.
    pub created_at: Timestamp,
    /// The document body as it stood after the last squashed transaction,
    /// with exact key order and number text preserved.
    pub document: Value,
    /// The log position of the last squashed transaction touching this document.
    pub last_seq: Seq,
    /// The id of the last squashed transaction touching this document.
    pub last_txn: TransactionId,
    /// When the last squashed transaction committed.
    pub last_committed_at: Timestamp,
}

impl SquashedDocument {
    /// Renders this squashed document as the history-only `createSquashed`
    /// mutation JSON value.
    pub fn to_mutation(&self) -> Value {
        let authors: Vec<Value> = self
            .authors
            .iter()
            .map(|a| Value::String(Str::new(a.as_str())))
            .collect();
        let mut inner = Object::new();
        inner.insert("authors", Value::Array(authors.into()));
        inner.insert("createdBy", Value::String(Str::new(&self.created_by)));
        inner.insert(
            "createdAt",
            Value::String(Str::new(&self.created_at.event_text())),
        );
        inner.insert("document", self.document.clone());
        let mut wrapper = Object::new();
        wrapper.insert("createSquashed", Value::Object(inner));
        Value::Object(wrapper)
    }

    /// Computes the `(apply, revert)` mendoza effects for creating this
    /// squashed document from `null` (bodies without `_rev`, D2).
    pub fn effects(&self) -> Result<(Patch, Patch), StoreError> {
        effects_of(&Value::Null, &self.document).map_err(|error| StoreError::Effects {
            id: self.id.to_string(),
            error,
        })
    }
}

/// Prior `createSquashed` metadata carried forward when re-squashing an
/// already-squashed transaction.
struct PriorSquash {
    authors: Vec<String>,
    created_by: String,
    created_at: Timestamp,
}

/// Running state of one document while folding transactions oldest-first.
struct Accumulator {
    id: DocumentId,
    authors: Vec<String>,
    created_by: String,
    created_at: Timestamp,
    body: Value,
    last_seq: Seq,
    last_txn: TransactionId,
    last_committed_at: Timestamp,
}

impl Accumulator {
    fn push_author(&mut self, author: &str) {
        if !self.authors.iter().any(|existing| existing == author) {
            self.authors.push(author.to_owned());
        }
    }
}

/// Squashes older transactions (oldest first) into one [`SquashedDocument`]
/// per surviving document (in canonical `DocumentId` byte order), applying
/// effects strictly through [`apply_effect`] (D2).
pub fn squash_transactions(
    transactions: &[HistoryTransaction],
) -> Result<Vec<SquashedDocument>, StoreError> {
    let mut docs: BTreeMap<String, Accumulator> = BTreeMap::new();
    for txn in transactions {
        let prior = txn
            .mutations
            .as_deref()
            .map(extract_prior_squashes)
            .transpose()?
            .unwrap_or_default();
        let author = txn.author.as_deref().unwrap_or(SYSTEM_IDENTITY);
        let rev = Rev::from(txn.txn.clone());
        for doc in &txn.documents {
            let key = doc.id.to_string();
            let patch = parse_apply_patch(&key, &doc.effects)?;
            let current_body = docs.get(&key).map_or(&Value::Null, |acc| &acc.body);
            let next_body =
                apply_effect(current_body, &patch, &rev).map_err(|error| StoreError::Effects {
                    id: key.clone(),
                    error,
                })?;
            if matches!(next_body, Value::Null) {
                docs.remove(&key);
                continue;
            }
            if !matches!(next_body, Value::Object(_)) {
                return Err(invalid(
                    "txn_log.effects",
                    &key,
                    "effect did not produce a document object",
                ));
            }
            let doc_prior = prior.get(&key);
            update_accumulator(&mut docs, key, &doc.id, txn, author, next_body, doc_prior);
        }
    }
    Ok(docs
        .into_values()
        .map(|acc| SquashedDocument {
            id: acc.id,
            authors: acc.authors,
            created_by: acc.created_by,
            created_at: acc.created_at,
            document: acc.body,
            last_seq: acc.last_seq,
            last_txn: acc.last_txn,
            last_committed_at: acc.last_committed_at,
        })
        .collect())
}

fn update_accumulator(
    docs: &mut BTreeMap<String, Accumulator>,
    key: String,
    id: &DocumentId,
    txn: &HistoryTransaction,
    author: &str,
    next_body: Value,
    prior: Option<&PriorSquash>,
) {
    if let Some(acc) = docs.get_mut(&key) {
        acc.body = next_body;
        acc.push_author(author);
        acc.last_seq = txn.seq;
        acc.last_txn = txn.txn.clone();
        acc.last_committed_at = txn.committed_at;
        return;
    }
    let (authors, created_by, created_at) = match prior {
        Some(p) => (p.authors.clone(), p.created_by.clone(), p.created_at),
        None => (vec![author.to_owned()], author.to_owned(), txn.committed_at),
    };
    let acc = Accumulator {
        id: id.clone(),
        authors,
        created_by,
        created_at,
        body: next_body,
        last_seq: txn.seq,
        last_txn: txn.txn.clone(),
        last_committed_at: txn.committed_at,
    };
    docs.insert(key, acc);
}

fn parse_apply_patch(doc_id: &str, effects_json: &str) -> Result<Patch, StoreError> {
    let parsed = Value::from_slice(effects_json.as_bytes())
        .map_err(|e| invalid("txn_log.effects", doc_id, e))?;
    let apply = parsed
        .get("apply")
        .ok_or_else(|| invalid("txn_log.effects", doc_id, "missing apply patch"))?;
    Patch::from_value(apply).map_err(|error| StoreError::Effects {
        id: doc_id.to_owned(),
        error,
    })
}

/// Extracts any prior `createSquashed` mutation metadata from a transaction's
/// `mutations` JSON array so repeated squashing preserves history attribution.
fn extract_prior_squashes(
    mutations_json: &str,
) -> Result<HashMap<String, PriorSquash>, StoreError> {
    let mut out = HashMap::new();
    let parsed = Value::from_slice(mutations_json.as_bytes())
        .map_err(|e| invalid("txn_log.mutations", "mutations", e))?;
    let items = parsed.as_array().ok_or_else(|| {
        invalid(
            "txn_log.mutations",
            "mutations",
            "mutations JSON is not an array",
        )
    })?;
    for item in items {
        if let Some((doc_id, prior)) = parse_prior_squash(item)? {
            out.insert(doc_id, prior);
        }
    }
    Ok(out)
}

fn parse_prior_squash(item: &Value) -> Result<Option<(String, PriorSquash)>, StoreError> {
    let Some(cs) = item.get("createSquashed") else {
        return Ok(None);
    };
    let doc_id = cs
        .get("document")
        .and_then(|d| d.get("_id"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            invalid(
                "txn_log.mutations",
                "createSquashed",
                "createSquashed missing string document._id",
            )
        })?;
    let missing = |field| invalid("txn_log.mutations", doc_id, field);
    let created_by = cs
        .get("createdBy")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("createSquashed missing createdBy"))?
        .to_owned();
    let created_at_str = cs
        .get("createdAt")
        .and_then(Value::as_str)
        .ok_or_else(|| missing("createSquashed missing createdAt"))?;
    let created_at: Timestamp = created_at_str
        .parse()
        .map_err(|e| invalid("txn_log.mutations", created_at_str, e))?;
    let authors: Vec<String> = cs
        .get("authors")
        .and_then(Value::as_array)
        .ok_or_else(|| missing("createSquashed missing authors"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(ToOwned::to_owned)
                .ok_or_else(|| missing("createSquashed authors entry is not a string"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some((
        doc_id.to_owned(),
        PriorSquash {
            authors,
            created_by,
            created_at,
        },
    )))
}
