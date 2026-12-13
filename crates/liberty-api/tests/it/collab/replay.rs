//! The second reconstruction: a listener event's `mutations` (the ones
//! naming its document, as executed) replayed on the client's copy, at the
//! event's `timestamp` as transaction `resultRev`, through the transaction
//! planner under `@sanity/mutator`'s semantics (Studio's fallback when
//! effects do not apply is `@sanity/mutator`); here it must give the same
//! document as the effects, after every event.

use liberty_core::{DocumentId, Rev, Timestamp, TransactionId};
use liberty_mutate::{
    ArrayKeys, IdGenerator, Semantics, StoredDocument, TxnContext, TxnSource, TxnView,
    decode_mutations, plan_transaction,
};
use liberty_value::{Object, Str, Value};

/// The copy `doc` holds of document `id`, after replaying `mutations`
/// (JSON text) of transaction `txn` committed at `timestamp`.
pub(super) fn replay(
    id: &str,
    doc: Option<&Value>,
    mutations: &str,
    txn: &str,
    timestamp: &str,
) -> Result<Option<Value>, String> {
    let fail = |what: &str, error: &dyn std::fmt::Display| {
        format!("replaying the mutations of {txn} on {id}: {what}: {error}")
    };
    let parsed: Value = mutations.parse().map_err(|e| fail("not JSON", &e))?;
    let items = parsed
        .as_array()
        .ok_or_else(|| fail("not an array", &mutations))?;
    let decoded = decode_mutations(items).map_err(|e| fail("undecodable", &e))?;
    let document: DocumentId = id.parse().map_err(|e| fail("id", &e))?;
    let mut source = OneDocument {
        id: document.clone(),
        stored: doc.map(stored).transpose()?,
    };
    let transaction = TransactionId::try_from(txn.to_owned()).map_err(|e| fail("txn", &e))?;
    let mut ids = NoIds::default();
    let mut ctx = TxnContext {
        transaction: &transaction,
        now: timestamp.parse().map_err(|e| fail("timestamp", &e))?,
        semantics: Semantics::MutatorJs,
        // As the session writes: Studio never asks for generated keys.
        array_keys: ArrayKeys::AsSent,
        max_selected: 10_000,
        ids: &mut ids,
    };
    let plan = plan_transaction(&decoded, &mut source, &mut ctx)
        .map_err(|e| fail("refused", &format!("{e:?}")))?;
    if ids.asked {
        return Err(fail("not as executed", &"it needs a generated id or key"));
    }
    let after = plan
        .writes()
        .find(|write| *write.id == document)
        .map(|write| write.after.cloned());
    // A mutation naming the document that does not write it (a
    // `createIfNotExists` that found it) leaves the copy as it was.
    Ok(after.unwrap_or_else(|| doc.cloned()))
}

/// `body` as the store holds it: its `_rev` and `_updatedAt` read back.
fn stored(body: &Value) -> Result<StoredDocument, String> {
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .ok_or_else(|| format!("the copy has no {key}: {}", body.to_json_string()))
    };
    let rev: Rev = text("_rev")?.parse().map_err(|e| format!("_rev: {e}"))?;
    let updated_at: Timestamp = text("_updatedAt")?
        .parse()
        .map_err(|e| format!("_updatedAt: {e}"))?;
    Ok(StoredDocument {
        rev,
        updated_at,
        body: body.clone(),
    })
}

/// The one document an event's mutations name.
struct OneDocument {
    id: DocumentId,
    stored: Option<StoredDocument>,
}

impl TxnSource for OneDocument {
    type Error = String;

    fn document(&mut self, id: &DocumentId) -> Result<Option<StoredDocument>, String> {
        if *id == self.id {
            return Ok(self.stored.clone());
        }
        Err(format!("the event of {} names {id} too", self.id))
    }

    fn select(
        &mut self,
        query: &str,
        _params: &Object,
        _view: &TxnView<'_>,
        _limit: usize,
    ) -> Result<Vec<DocumentId>, String> {
        Err(format!("executed mutations select nothing, got {query}"))
    }
}

/// Executed mutations carry every id and key: asking for one is a defect.
#[derive(Default)]
struct NoIds {
    asked: bool,
}

impl IdGenerator for NoIds {
    fn document_id(&mut self) -> Str {
        self.asked = true;
        Str::from("generated")
    }

    fn array_key(&mut self) -> Str {
        self.asked = true;
        Str::from("generated")
    }
}
