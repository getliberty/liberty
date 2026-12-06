//! The mutations a transaction logs (`txn_log.mutations`, history and
//! listener `mutations`): the request's mutations
//! **as executed**, so every logged mutation names the one document it
//! changed. A create or a replace logs the document as it wrote it (a
//! generated `_id`, stamped system fields, generated keys); a delete or
//! patch by query logs one mutation per selected document, `{"id": …}` in
//! place of `query`/`params`; anything else is logged as sent (a patch
//! that relied on generated keys therefore replays without them: audit
//! `store/patch-keys-unlogged`). Unverified against
//! Sanity's exact form (OQ-12).

use liberty_mutate::{Mutation, MutationResult};
use liberty_value::{Array, JsFormatter, Object, Value};
use serde::Serialize as _;

use crate::error::StoreError;

/// The executed mutations of `wire` (the request's mutation objects) given
/// the plan's `results` (in mutation order): O(mutations + results).
pub(crate) fn executed<'p>(
    wire: &Array,
    results: impl Iterator<Item = MutationResult<'p>>,
) -> Value {
    let mut out = Array::new();
    let mut results = results.peekable();
    for (index, sent) in wire.iter().enumerate() {
        let mut logged_any = false;
        while let Some(result) = results.next_if(|result| result.mutation == index) {
            logged_any = true;
            out.push(as_executed(sent, &result));
        }
        if !logged_any {
            // A selection that matched nothing, kept as sent.
            out.push(sent.clone());
        }
    }
    Value::Array(out)
}

/// One result's mutation: `sent` with its one key's body rewritten where
/// the request left the document to the server.
fn as_executed(sent: &Value, result: &MutationResult<'_>) -> Value {
    let Some((kind, body)) = sent.as_object().and_then(|object| object.get_index(0)) else {
        return sent.clone();
    };
    // A create or replace logs the document as it wrote it (system fields
    // stamped, keys generated), not as sent (a replay would lack them)
    // nor as later mutations of the transaction left it (a replay would
    // apply those twice).
    let body = match (kind.as_str(), result.written) {
        ("create" | "createOrReplace" | "createIfNotExists", Some(doc)) => doc.clone(),
        ("delete" | "patch", _) if body.get("query").is_some() => by_id(body, result),
        _ => return sent.clone(),
    };
    let mut object = Object::new();
    object.insert(kind.clone(), body);
    Value::Object(object)
}

/// A by-query `body` turned into the same mutation by id.
fn by_id(body: &Value, result: &MutationResult<'_>) -> Value {
    let mut object = Object::new();
    object.insert("id", Value::from(result.id.to_string()));
    if let Some(fields) = body.as_object() {
        for (key, value) in fields.iter() {
            if !matches!(key.as_str(), "query" | "params" | "id") {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    Value::Object(object)
}

/// Serializes the mutations a transaction logs as JS-formatted JSON for
/// `txn_log.mutations`: one writer for document actions, content variant
/// actions and release actions. O(logged bytes).
pub(crate) fn serialize_logged_mutations(mutations: &[Mutation]) -> Result<String, StoreError> {
    let mut logged = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut logged, JsFormatter);
    mutations.serialize(&mut serializer).map_err(|error| {
        // Only a patch with two `insert`s has no wire form, and no action
        // (document, variant or release) builds one.
        tracing::error!(%error, "a logged mutation has no wire form");
        StoreError::Invariant("every logged mutation has a wire form")
    })?;
    String::from_utf8(logged).map_err(|error| {
        tracing::error!(%error, "serde_json wrote text that is not UTF-8");
        StoreError::Invariant("serde_json writes UTF-8")
    })
}
