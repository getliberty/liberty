//! A selection sees every change earlier in the transaction, over the same
//! snapshot and under the same read grants as the base scan.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use liberty_core::{DocumentId, DocumentIdError, DocumentIdRef};
use liberty_groq::{DocumentSource, Guarantee, Scan, ScanRequest, SourceError, Value as GroqValue};
use liberty_mutate::{Touched, TxnView};
use liberty_value::Value;

use crate::documents::ReadAccess;
use crate::error::StoreError;
use crate::source::PgSource;

/// The snapshot with the transaction's documents laid over it.
pub(super) struct Overlay<'a, 'v> {
    pub(super) base: &'a PgSource,
    pub(super) view: TxnView<'v>,
    pub(super) access: &'a ReadAccess,
}

impl DocumentSource for Overlay<'_, '_> {
    /// Untouched transactions pass through unchanged (pushdown and all).
    /// Otherwise the base is scanned with its filter only (a stored
    /// document that no longer matches is re-judged, one that now matches
    /// is added), and the engine applies filter, order and slice again:
    /// O(scan + touched).
    fn scan(&self, request: &ScanRequest) -> Result<Scan<'_>, SourceError> {
        if self.view.touched().next().is_none() {
            return self.base.scan(request);
        }
        let filtered = ScanRequest {
            order: Vec::new(),
            slice: None,
            ..request.clone()
        };
        let base = self.base.scan(&filtered)?;
        let view = self.view;
        let access = self.access;
        // The stored documents the scan replaced; read again only once
        // the scan is done (`chain`), so the two closures never overlap.
        let seen = Rc::new(RefCell::new(HashSet::new()));
        let replaced = Rc::clone(&seen);
        let stored = base.docs.filter_map(move |doc| {
            let doc = match doc {
                Ok(doc) => doc,
                Err(error) => return Some(Err(error)),
            };
            let key = match stored_id(&doc) {
                Ok(key) => key,
                Err(error) => return Some(Err(error)),
            };
            match view.lookup(key) {
                None => Some(Ok(doc)),
                Some((id, touched)) => {
                    replaced.borrow_mut().insert(id);
                    visible_touched(access, id, touched).transpose()
                }
            }
        });
        let added = self.view.touched().filter_map(move |(id, value)| {
            let value = value?;
            (!seen.borrow().contains(id))
                .then(|| visible_value(access, id, value))
                .and_then(Result::transpose)
        });
        Ok(Scan {
            docs: Box::new(stored.chain(added)),
            guarantee: Guarantee::None,
        })
    }

    fn get(&self, ids: &[&str]) -> Result<Vec<Option<GroqValue>>, SourceError> {
        let stored = self.base.get(ids)?;
        if self.view.touched().next().is_none() {
            return Ok(stored);
        }
        ids.iter()
            .zip(stored)
            .map(|(&id, doc)| {
                let key = match DocumentIdRef::try_from(id) {
                    Ok(key) => key,
                    // A client-supplied reference need not name a possible document.
                    // It cannot have a touched value, or a stored one either.
                    Err(error) => {
                        return match doc {
                            None => Ok(None),
                            Some(_) => Err(invalid_id(id, &error)),
                        };
                    }
                };
                match self.view.lookup(key) {
                    Some((id, touched)) => visible_touched(self.access, id, touched),
                    None => Ok(doc),
                }
            })
            .collect()
    }
}

/// A malformed snapshot row is a store failure, never an untouched document.
fn stored_id(doc: &GroqValue) -> Result<DocumentIdRef<'_>, SourceError> {
    let Some(id) = doc
        .as_object()
        .and_then(|o| o.get("_id"))
        .and_then(GroqValue::as_str)
    else {
        return Err(SourceError::new(StoreError::InvalidStoredValue {
            column: "documents.body",
            value: "unknown document".to_owned(),
            reason: "missing or non-string _id".to_owned(),
        }));
    };
    DocumentIdRef::try_from(id).map_err(|error| invalid_id(id, &error))
}

fn invalid_id(id: &str, error: &DocumentIdError) -> SourceError {
    SourceError::new(StoreError::InvalidStoredValue {
        column: "documents.body",
        value: id.to_owned(),
        reason: error.to_string(),
    })
}

/// What a touched document is now if `access` permits reading it.
fn visible_touched(
    access: &ReadAccess,
    id: &DocumentId,
    touched: Touched<'_>,
) -> Result<Option<GroqValue>, SourceError> {
    match touched {
        Touched::Present(value) => visible_value(access, id, value),
        Touched::Absent => Ok(None),
    }
}

fn visible_value(
    access: &ReadAccess,
    id: &DocumentId,
    value: &Value,
) -> Result<Option<GroqValue>, SourceError> {
    let doc = GroqValue::from(value);
    let id_text = id.to_string();
    if access
        .allows_doc(&id_text, &doc)
        .map_err(SourceError::new)?
    {
        Ok(Some(doc))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::StoreError;

    #[test]
    fn malformed_stored_ids_stop_the_selection() {
        for row in [
            serde_json::json!({}),
            serde_json::json!({"_id": 3}),
            serde_json::json!({"_id":"a..b"}),
            serde_json::json!({"_id":"versions.drafts.post"}),
        ] {
            let doc = GroqValue::from(row);
            let error = stored_id(&doc).unwrap_err();
            assert!(matches!(
                error.downcast::<StoreError>(),
                Ok(StoreError::InvalidStoredValue { .. })
            ));
        }
    }
}
